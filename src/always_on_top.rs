use crate::config::Config;
use crate::log;
use crate::screen::{
    create_top_down_dib, from_wide_slice, get_monitor_bounds_at_hwnd, hinstance,
    play_feedback_sound, pump_pending_messages, show_osd_toast_styled, ToastKind, VirtualRect,
};
use crate::theme;
use std::cell::RefCell;
use std::collections::HashMap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, ReleaseDC, SelectObject, AC_SRC_ALPHA,
    AC_SRC_OVER, BLENDFUNCTION,
};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::Shell::{SHQueryUserNotificationState, QUNS_RUNNING_D3D_FULL_SCREEN};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClassNameW, GetForegroundWindow,
    GetWindowLongW, GetWindowRect, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow,
    IsWindowVisible, RegisterClassExW, SetWindowPos, ShowWindow, UpdateLayeredWindow, CS_HREDRAW,
    CS_VREDRAW, EVENT_OBJECT_CLOAKED, EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE,
    EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_SHOW, EVENT_OBJECT_UNCLOAKED,
    EVENT_SYSTEM_MINIMIZEEND, EVENT_SYSTEM_MINIMIZESTART, GWL_STYLE, HWND_NOTOPMOST, HWND_TOPMOST,
    OBJID_WINDOW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SW_HIDE, SW_SHOWNOACTIVATE, ULW_ALPHA,
    WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WNDCLASSEXW, WS_CAPTION, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP, WS_THICKFRAME,
};

const BORDER_CLASS: PCWSTR = w!("RunaToysAlwaysOnTopBorder");

struct PinnedWindow {
    target: HWND,
    overlay: HWND,
    last_rect: VirtualRect,
    color_rgb: [u8; 3],
    thickness: i32,
    radius: i32,
}

struct AlwaysOnTopState {
    class_registered: bool,
    pinned: HashMap<isize, PinnedWindow>,
    hooks: Vec<HWINEVENTHOOK>,
}

impl Default for AlwaysOnTopState {
    fn default() -> Self {
        Self {
            class_registered: false,
            pinned: HashMap::new(),
            hooks: Vec::new(),
        }
    }
}

thread_local! {
    static STATE: RefCell<AlwaysOnTopState> = RefCell::new(AlwaysOnTopState::default());
}

pub fn toggle_foreground(cfg: &Config) {
    let fg = unsafe { GetForegroundWindow() };
    if fg.0.is_null() {
        return;
    }

    let key = fg.0 as isize;
    let already_pinned = STATE.with(|s| s.borrow().pinned.contains_key(&key));

    if already_pinned {
        unpin_window(fg, cfg.play_sound);
        return;
    }

    if !is_pinnable_window(fg) {
        return;
    }

    let frame = get_window_frame_rect(fg);
    if frame.is_empty() {
        return;
    }

    unsafe {
        let _ = SetWindowPos(
            fg,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }

    let overlay = match create_border_overlay(
        frame,
        cfg.border_color_rgb,
        cfg.border_thickness,
        cfg.border_radius,
    ) {
        Ok(h) => h,
        Err(_) => return,
    };

    STATE.with(|s| {
        let mut st = s.borrow_mut();
        st.pinned.insert(
            key,
            PinnedWindow {
                target: fg,
                overlay,
                last_rect: frame,
                color_rgb: cfg.border_color_rgb,
                thickness: cfg.border_thickness,
                radius: cfg.border_radius,
            },
        );
        ensure_hooks_installed(&mut st);
    });

    let title = window_title_or_fallback(fg);
    if cfg.play_sound {
        play_feedback_sound(true);
    }
    show_osd_toast_styled("Pinned Always on Top", &title, ToastKind::Info);
}

fn window_title_or_fallback(hwnd: HWND) -> String {
    let mut buf = [0u16; 160];
    let len = unsafe { GetWindowTextW(hwnd, &mut buf) };
    if len > 0 {
        from_wide_slice(&buf[..len as usize])
    } else {
        "Active Window".to_string()
    }
}

pub fn refresh_all_overlays(cfg: &Config) {
    let items: Vec<(isize, HWND, HWND, VirtualRect)> = STATE.with(|s| {
        let mut st = s.borrow_mut();
        for entry in st.pinned.values_mut() {
            entry.color_rgb = cfg.border_color_rgb;
            entry.thickness = cfg.border_thickness;
            entry.radius = cfg.border_radius;
        }
        st.pinned
            .iter()
            .map(|(&k, e)| (k, e.target, e.overlay, e.last_rect))
            .collect()
    });

    for (_k, target, overlay, _last) in items {
        unsafe {
            if !IsWindow(target).as_bool() || !IsWindow(overlay).as_bool() {
                continue;
            }
        }
        let frame = get_window_frame_rect(target);
        if frame.is_empty() {
            continue;
        }
        let pad = cfg.border_thickness.max(2);
        paint_border_overlay(
            overlay,
            frame.x - pad,
            frame.y - pad,
            frame.width + pad * 2,
            frame.height + pad * 2,
            cfg.border_color_rgb,
            cfg.border_thickness,
            cfg.border_radius,
        );
    }
}

pub fn unpin_window(target: HWND, play_sound: bool) {
    let key = target.0 as isize;
    let removed = STATE.with(|s| {
        let mut st = s.borrow_mut();
        let item = st.pinned.remove(&key);
        if st.pinned.is_empty() {
            uninstall_hooks(&mut st);
        }
        item
    });

    if let Some(entry) = removed {
        unsafe {
            if IsWindow(entry.overlay).as_bool() {
                let _ = DestroyWindow(entry.overlay);
            }
            if IsWindow(entry.target).as_bool() {
                let _ = SetWindowPos(
                    entry.target,
                    HWND_NOTOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
        }
        if play_sound {
            play_feedback_sound(false);
        }
        let title = window_title_or_fallback(entry.target);
        show_osd_toast_styled("Unpinned Window", &title, ToastKind::Success);
    }
}

pub fn cleanup_all() {
    let entries: Vec<PinnedWindow> = STATE.with(|s| {
        let mut st = s.borrow_mut();
        uninstall_hooks(&mut st);
        st.pinned.drain().map(|(_, v)| v).collect()
    });

    for entry in entries {
        unsafe {
            if IsWindow(entry.overlay).as_bool() {
                let _ = DestroyWindow(entry.overlay);
            }
            if IsWindow(entry.target).as_bool() {
                let _ = SetWindowPos(
                    entry.target,
                    HWND_NOTOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
        }
    }
}

pub fn pinned_count() -> usize {
    STATE.with(|s| s.borrow().pinned.len())
}

pub fn self_test_border_lifecycle() -> Result<(), String> {
    let rect = VirtualRect::new(120, 120, 320, 200);
    let overlay = create_border_overlay(
        rect,
        [
            theme::ACCENT_GOLD_RGB.0,
            theme::ACCENT_GOLD_RGB.1,
            theme::ACCENT_GOLD_RGB.2,
        ],
        4,
        10,
    )?;
    pump_pending_messages();
    unsafe {
        if !IsWindow(overlay).as_bool() {
            return Err("border overlay HWND invalid after creation".to_string());
        }
        let _ = DestroyWindow(overlay);
    }
    pump_pending_messages();
    Ok(())
}

fn is_shell_or_blocked_class(class_name: &str) -> bool {
    matches!(
        class_name,
        "Progman"
            | "WorkerW"
            | "Shell_TrayWnd"
            | "Shell_SecondaryTrayWnd"
            | "NotifyIconOverflowWindow"
            | "TopLevelWindowForOverflowXamlIsland"
            | "Windows.UI.Core.CoreWindow"
            | "MultitaskingViewFrame"
            | "TaskListThumbnailWnd"
    )
}

fn is_pinnable_window(hwnd: HWND) -> bool {
    unsafe {
        if !IsWindow(hwnd).as_bool() || !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool()
        {
            return false;
        }

        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == GetCurrentProcessId() {
            return false;
        }

        let mut class_buf = [0u16; 128];
        let len = GetClassNameW(hwnd, &mut class_buf);
        if len > 0 {
            let class_name = from_wide_slice(&class_buf[..len as usize]);
            if is_shell_or_blocked_class(&class_name) {
                return false;
            }
        }

        if let Ok(state) = SHQueryUserNotificationState() {
            if state == QUNS_RUNNING_D3D_FULL_SCREEN {
                return false;
            }
        }

        // Skip borderless fullscreen games / fullscreen video windows.
        let frame = get_window_frame_rect(hwnd);
        let (monitor_rect, _) = get_monitor_bounds_at_hwnd(hwnd);
        let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
        if is_borderless_fullscreen(frame, monitor_rect, style) {
            return false;
        }

        true
    }
}

fn is_borderless_fullscreen(frame: VirtualRect, monitor: VirtualRect, style: u32) -> bool {
    let covers_monitor = frame.x <= monitor.x
        && frame.y <= monitor.y
        && frame.right() >= monitor.right()
        && frame.bottom() >= monitor.bottom();
    let has_standard_chrome = (style & WS_CAPTION.0) != 0 || (style & WS_THICKFRAME.0) != 0;
    covers_monitor && !has_standard_chrome
}

fn get_window_frame_rect(hwnd: HWND) -> VirtualRect {
    let mut rect = RECT::default();
    unsafe {
        let dwm_ok = DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut rect as *mut RECT as *mut _,
            std::mem::size_of::<RECT>() as u32,
        )
        .is_ok();
        if !dwm_ok && GetWindowRect(hwnd, &mut rect).is_err() {
            return VirtualRect::new(0, 0, 0, 0);
        }
    }
    VirtualRect::from_rect(rect)
}

fn ensure_border_class_registered() {
    STATE.with(|s| {
        let mut st = s.borrow_mut();
        if st.class_registered {
            return;
        }
        unsafe {
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(border_wnd_proc),
                hInstance: hinstance(),
                lpszClassName: BORDER_CLASS,
                ..Default::default()
            };
            let _ = RegisterClassExW(&wc);
        }
        st.class_registered = true;
    });
}

fn create_border_overlay(
    target_rect: VirtualRect,
    color_rgb: [u8; 3],
    thickness: i32,
    radius: i32,
) -> Result<HWND, String> {
    ensure_border_class_registered();
    let pad = thickness.max(2);
    let ox = target_rect.x - pad;
    let oy = target_rect.y - pad;
    let ow = target_rect.width + pad * 2;
    let oh = target_rect.height + pad * 2;

    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST,
            BORDER_CLASS,
            w!(""),
            WS_POPUP,
            ox,
            oy,
            ow,
            oh,
            HWND::default(),
            None,
            hinstance(),
            None,
        )
    }
    .map_err(|e| format!("CreateWindowExW border overlay failed: {e}"))?;

    paint_border_overlay(hwnd, ox, oy, ow, oh, color_rgb, thickness, radius);
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    }
    Ok(hwnd)
}

fn paint_border_overlay(
    overlay: HWND,
    ox: i32,
    oy: i32,
    ow: i32,
    oh: i32,
    color_rgb: [u8; 3],
    thickness: i32,
    radius: i32,
) {
    if ow <= 0 || oh <= 0 {
        return;
    }
    unsafe {
        let screen_dc = GetDC(HWND::default());
        if screen_dc.is_invalid() {
            return;
        }
        let mem_dc = CreateCompatibleDC(screen_dc);
        if mem_dc.is_invalid() {
            ReleaseDC(HWND::default(), screen_dc);
            return;
        }
        let Ok((hbm, bits)) = create_top_down_dib(screen_dc, ow, oh) else {
            let _ = DeleteDC(mem_dc);
            ReleaseDC(HWND::default(), screen_dc);
            return;
        };

        let old = SelectObject(mem_dc, hbm);
        let pixels = std::slice::from_raw_parts_mut(bits, (ow as usize) * (oh as usize) * 4);
        render_rounded_border_ring(pixels, ow, oh, thickness, radius, color_rgb);

        let pt_dst = POINT { x: ox, y: oy };
        let pt_src = POINT { x: 0, y: 0 };
        let size = SIZE { cx: ow, cy: oh };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let _ = UpdateLayeredWindow(
            overlay,
            screen_dc,
            Some(&pt_dst),
            Some(&size),
            mem_dc,
            Some(&pt_src),
            COLORREF(0),
            Some(&blend),
            ULW_ALPHA,
        );
        let _ = SetWindowPos(
            overlay,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );

        SelectObject(mem_dc, old);
        let _ = DeleteObject(hbm);
        let _ = DeleteDC(mem_dc);
        ReleaseDC(HWND::default(), screen_dc);
    }
}

fn render_rounded_border_ring(
    bgra: &mut [u8],
    w: i32,
    h: i32,
    thickness: i32,
    radius: i32,
    color_rgb: [u8; 3],
) {
    bgra.fill(0);
    let t = thickness.max(2) as f32;
    let r = radius.clamp(0, w.min(h) / 2) as f32;
    let hw = w as f32 * 0.5;
    let hh = h as f32 * 0.5;
    let [cr, cg, cb] = color_rgb;

    // Fast path: only evaluate pixels within the border band around the perimeter.
    let band = (thickness + radius + 3).min(w.min(h) / 2 + 1);
    for y in 0..h {
        let near_v = y < band || y >= h - band;
        let py = (y as f32 + 0.5 - hh).abs() - (hh - r);
        for x in 0..w {
            if !near_v && x >= band && x < w - band {
                continue;
            }
            let px = (x as f32 + 0.5 - hw).abs() - (hw - r);
            let outer_dist = (px.max(0.0).hypot(py.max(0.0)) + px.max(py).min(0.0)) - r;
            if outer_dist <= 0.6 && outer_dist >= -(t + 0.6) {
                let outer_cov = (0.6 - outer_dist).clamp(0.0, 1.0);
                let inner_cov = (outer_dist + t + 0.6).clamp(0.0, 1.0);
                let alpha = (235.0 * outer_cov * inner_cov).round().clamp(0.0, 255.0) as u8;
                if alpha > 0 {
                    let idx = ((y as usize) * (w as usize) + (x as usize)) * 4;
                    let a = alpha as u16;
                    bgra[idx] = ((cb as u16 * a) / 255) as u8;
                    bgra[idx + 1] = ((cg as u16 * a) / 255) as u8;
                    bgra[idx + 2] = ((cr as u16 * a) / 255) as u8;
                    bgra[idx + 3] = alpha;
                }
            }
        }
    }
}

fn ensure_hooks_installed(st: &mut AlwaysOnTopState) {
    if !st.hooks.is_empty() {
        return;
    }
    let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
    let ranges = [
        (EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND),
        (EVENT_OBJECT_DESTROY, EVENT_OBJECT_LOCATIONCHANGE),
        (EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED),
    ];
    for (min_ev, max_ev) in ranges {
        let hook = unsafe {
            SetWinEventHook(
                min_ev,
                max_ev,
                None,
                Some(win_event_proc),
                0,
                0,
                flags,
            )
        };
        if !hook.is_invalid() {
            st.hooks.push(hook);
        }
    }
}

fn uninstall_hooks(st: &mut AlwaysOnTopState) {
    for hook in st.hooks.drain(..) {
        unsafe {
            let _ = UnhookWinEvent(hook);
        }
    }
}

enum WinEventAction {
    None,
    DestroyOverlay {
        overlay: HWND,
        hooks_to_unhook: Vec<HWINEVENTHOOK>,
    },
    HideOverlay(HWND),
    SyncLocation {
        target: HWND,
        overlay: HWND,
        last_rect: VirtualRect,
        color_rgb: [u8; 3],
        thickness: i32,
        radius: i32,
    },
}

unsafe extern "system" fn win_event_proc(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    _id_child: i32,
    _event_thread: u32,
    _event_time: u32,
) {
    let res = catch_unwind(AssertUnwindSafe(|| {
        if id_object != OBJID_WINDOW.0 || hwnd.0.is_null() {
            return;
        }
        let key = hwnd.0 as isize;

        // Extract action and drop RefCell borrow BEFORE invoking any Win32 API that could re-enter.
        let action = STATE.with(|s| {
            let Ok(mut st) = s.try_borrow_mut() else {
                return WinEventAction::None;
            };
            if !st.pinned.contains_key(&key) {
                return WinEventAction::None;
            }
            match event {
                EVENT_OBJECT_DESTROY => {
                    let overlay = st
                        .pinned
                        .remove(&key)
                        .map(|e| e.overlay)
                        .unwrap_or_default();
                    let hooks_to_unhook = if st.pinned.is_empty() {
                        st.hooks.drain(..).collect()
                    } else {
                        Vec::new()
                    };
                    WinEventAction::DestroyOverlay {
                        overlay,
                        hooks_to_unhook,
                    }
                }
                EVENT_OBJECT_HIDE | EVENT_SYSTEM_MINIMIZESTART | EVENT_OBJECT_CLOAKED => st
                    .pinned
                    .get(&key)
                    .map(|e| WinEventAction::HideOverlay(e.overlay))
                    .unwrap_or(WinEventAction::None),
                EVENT_OBJECT_SHOW
                | EVENT_SYSTEM_MINIMIZEEND
                | EVENT_OBJECT_UNCLOAKED
                | EVENT_OBJECT_LOCATIONCHANGE => st
                    .pinned
                    .get(&key)
                    .map(|e| WinEventAction::SyncLocation {
                        target: e.target,
                        overlay: e.overlay,
                        last_rect: e.last_rect,
                        color_rgb: e.color_rgb,
                        thickness: e.thickness,
                        radius: e.radius,
                    })
                    .unwrap_or(WinEventAction::None),
                _ => WinEventAction::None,
            }
        });

        match action {
            WinEventAction::None => {}
            WinEventAction::DestroyOverlay {
                overlay,
                hooks_to_unhook,
            } => {
                for hook in hooks_to_unhook {
                    let _ = UnhookWinEvent(hook);
                }
                if !overlay.0.is_null() && IsWindow(overlay).as_bool() {
                    let _ = DestroyWindow(overlay);
                }
            }
            WinEventAction::HideOverlay(overlay) => {
                if !overlay.0.is_null() && IsWindow(overlay).as_bool() {
                    let _ = ShowWindow(overlay, SW_HIDE);
                }
            }
            WinEventAction::SyncLocation {
                target,
                overlay,
                last_rect,
                color_rgb,
                thickness,
                radius,
            } => {
                if !IsWindow(target).as_bool() || !IsWindow(overlay).as_bool() {
                    return;
                }
                if IsIconic(target).as_bool() || !IsWindowVisible(target).as_bool() {
                    let _ = ShowWindow(overlay, SW_HIDE);
                    return;
                }
                let frame = get_window_frame_rect(target);
                if frame.is_empty() {
                    return;
                }
                let pad = thickness.max(2);
                let ox = frame.x - pad;
                let oy = frame.y - pad;
                let ow = frame.width + pad * 2;
                let oh = frame.height + pad * 2;

                if frame.width != last_rect.width || frame.height != last_rect.height {
                    paint_border_overlay(overlay, ox, oy, ow, oh, color_rgb, thickness, radius);
                } else if frame.x != last_rect.x || frame.y != last_rect.y {
                    let pt = POINT { x: ox, y: oy };
                    let _ = UpdateLayeredWindow(
                        overlay,
                        None,
                        Some(&pt),
                        None,
                        None,
                        None,
                        COLORREF(0),
                        None,
                        ULW_ALPHA,
                    );
                }
                let _ = SetWindowPos(
                    overlay,
                    HWND_TOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
                STATE.with(|s| {
                    if let Ok(mut st) = s.try_borrow_mut() {
                        if let Some(entry) = st.pinned.get_mut(&key) {
                            entry.last_rect = frame;
                        }
                    }
                });
                let _ = ShowWindow(overlay, SW_SHOWNOACTIVATE);
            }
        }
    }));
    if let Err(p) = res {
        log::log_caught_panic("always_on_top::win_event_proc", p.as_ref());
    }
}

unsafe extern "system" fn border_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match catch_unwind(AssertUnwindSafe(|| {
        DefWindowProcW(hwnd, msg, wparam, lparam)
    })) {
        Ok(r) => r,
        Err(p) => {
            log::log_caught_panic("always_on_top::border_wnd_proc", p.as_ref());
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_classes_are_blocked() {
        assert!(is_shell_or_blocked_class("Progman"));
        assert!(is_shell_or_blocked_class("Shell_TrayWnd"));
        assert!(!is_shell_or_blocked_class("Notepad"));
        assert!(!is_shell_or_blocked_class("CabinetWClass"));
    }

    #[test]
    fn borderless_fullscreen_detection_works_on_negative_monitor() {
        let mon = VirtualRect::new(-2160, -386, 1440, 2560);
        // Borderless fullscreen game: no caption or thickframe, covers full monitor
        assert!(is_borderless_fullscreen(mon, mon, WS_POPUP.0));
        // Normal maximized window has WS_CAPTION -> allowed to pin
        assert!(!is_borderless_fullscreen(mon, mon, WS_CAPTION.0 | WS_THICKFRAME.0));
        // Smaller borderless window -> allowed to pin
        let small = VirtualRect::new(-2000, 0, 800, 600);
        assert!(!is_borderless_fullscreen(small, mon, WS_POPUP.0));
    }
}
