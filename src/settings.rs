use crate::config::Config;
use crate::log;
use crate::screen::{
    apply_dark_rounded_dwm, draw_text_str, get_cursor_pos, get_monitor_work_area_at,
    get_process_working_set_bytes, hinstance, pump_pending_messages, shell_open_path,
    track_mouse_leave, trim_working_set,
};
use crate::theme::{
    self, scale_px, BORDER_PRESETS, WEIGHT_BOLD, WEIGHT_NORMAL, WEIGHT_SEMIBOLD,
};
use std::cell::RefCell;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicIsize, Ordering};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreatePen, CreateSolidBrush,
    DeleteDC, DeleteObject, EndPaint, FillRect, GetStockObject, InvalidateRect, LineTo, MoveToEx,
    Rectangle, RoundRect, SelectObject, SetBkMode, SetTextColor, UpdateWindow, DT_CENTER,
    DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, NULL_BRUSH,
    PAINTSTRUCT, PS_SOLID, SRCCOPY, TRANSPARENT,
};
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, VK_ESCAPE};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, IsWindow, LoadCursorW, PostMessageW,
    RegisterClassExW, SendMessageW, SetCursor, SetForegroundWindow, ShowWindow, CS_HREDRAW,
    CS_VREDRAW, HTCAPTION, IDC_ARROW, IDC_HAND, SW_SHOW, WM_APP, WM_DESTROY, WM_ERASEBKGND,
    WM_KEYDOWN, WM_LBUTTONDOWN, WM_MOUSEMOVE, WM_NCLBUTTONDOWN, WM_PAINT, WM_SETCURSOR,
    WM_SYSKEYDOWN, WNDCLASSEXW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

pub const WM_APP_OPEN_SETTINGS: u32 = WM_APP + 70;
pub const WM_APP_SETTINGS_CHANGED: u32 = WM_APP + 71;
pub const WM_APP_LAUNCH_COLOR: u32 = WM_APP + 72;
pub const WM_APP_LAUNCH_OCR: u32 = WM_APP + 73;
pub const WM_APP_LAUNCH_SNIP: u32 = WM_APP + 74;

const SETTINGS_CLASS: PCWSTR = w!("RunaToysSettingsHud");
const WIN_W_LOGICAL: i32 = 504;
const WIN_H_LOGICAL: i32 = 612;
const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

static HUB_HWND: AtomicIsize = AtomicIsize::new(0);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Hit {
    Close,
    ToggleModule(usize),
    LaunchSnip,
    LaunchColor,
    LaunchOcr,
    PresetColor(usize),
    ThickMinus,
    ThickPlus,
    ToggleSound,
    OpenConfig,
    OpenLog,
}

#[derive(Default)]
struct SettingsState {
    class_registered: bool,
    hwnd: HWND,
    dpi: u32,
    cfg: Config,
    pinned_count: usize,
    warnings: Vec<String>,
    hover: Option<Hit>,
    mouse_tracked: bool,
}

thread_local! {
    static STATE: RefCell<SettingsState> = RefCell::new(SettingsState::default());
}

fn ensure_class() {
    STATE.with(|s| {
        let mut st = s.borrow_mut();
        if st.class_registered {
            return;
        }
        unsafe {
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(settings_wnd_proc),
                hInstance: hinstance(),
                lpszClassName: SETTINGS_CLASS,
                ..Default::default()
            };
            let _ = RegisterClassExW(&wc);
        }
        st.class_registered = true;
    });
}

pub fn open_or_focus(hub_hwnd: HWND, cfg: &Config, warnings: &[String], pinned_count: usize) {
    HUB_HWND.store(hub_hwnd.0 as isize, Ordering::SeqCst);
    ensure_class();

    let existing = STATE.with(|s| {
        let mut st = s.borrow_mut();
        st.cfg = cfg.clone();
        st.pinned_count = pinned_count;
        st.warnings = warnings.to_vec();
        st.hwnd
    });

    if !existing.0.is_null() && unsafe { IsWindow(existing).as_bool() } {
        unsafe {
            let _ = ShowWindow(existing, SW_SHOW);
            let _ = SetForegroundWindow(existing);
            let _ = InvalidateRect(existing, None, false);
        }
        return;
    }

    let (cx, cy) = get_cursor_pos();
    let dpi = theme::point_dpi(cx, cy);
    let w = scale_px(WIN_W_LOGICAL, dpi);
    let h = scale_px(WIN_H_LOGICAL, dpi);
    let work = get_monitor_work_area_at(cx, cy);
    let (wx, wy) = work.clamp_rect(
        work.x + (work.width - w) / 2,
        work.y + (work.height - h) / 2,
        w,
        h,
    );

    STATE.with(|s| {
        let mut st = s.borrow_mut();
        st.dpi = dpi;
        st.hover = None;
        st.mouse_tracked = false;
    });

    let hwnd = match unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            SETTINGS_CLASS,
            w!("Runa Toys Control Panel"),
            WS_POPUP,
            wx,
            wy,
            w,
            h,
            HWND::default(),
            None,
            hinstance(),
            None,
        )
    } {
        Ok(h) => h,
        Err(e) => {
            log::error(&format!("Settings CreateWindowExW failed: {e}"));
            return;
        }
    };

    apply_dark_rounded_dwm(hwnd);
    STATE.with(|s| {
        s.borrow_mut().hwnd = hwnd;
    });

    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
    }
}

pub fn sync_external_state(cfg: &Config, warnings: &[String], pinned_count: usize) {
    let hwnd = STATE.with(|s| {
        let mut st = s.borrow_mut();
        st.cfg = cfg.clone();
        st.warnings = warnings.to_vec();
        st.pinned_count = pinned_count;
        st.hwnd
    });
    if !hwnd.0.is_null() && unsafe { IsWindow(hwnd).as_bool() } {
        unsafe {
            let _ = InvalidateRect(hwnd, None, false);
        }
    }
}

pub fn take_updated_config() -> Config {
    STATE.with(|s| s.borrow().cfg.clone())
}

pub fn close_if_open() {
    let hwnd = STATE.with(|s| {
        let mut st = s.borrow_mut();
        let h = st.hwnd;
        st.hwnd = HWND::default();
        st.mouse_tracked = false;
        h
    });
    if !hwnd.0.is_null() {
        unsafe {
            if IsWindow(hwnd).as_bool() {
                let _ = DestroyWindow(hwnd);
            }
        }
        trim_working_set();
    }
}

pub fn self_test_gui_lifecycle() -> Result<(), String> {
    ensure_class();
    close_if_open();
    let cfg = Config::default();
    open_or_focus(HWND::default(), &cfg, &[], 0);
    let hwnd = STATE.with(|s| s.borrow().hwnd);
    if hwnd.0.is_null() {
        return Err("Settings HUD failed to create HWND".to_string());
    }
    unsafe {
        let _ = UpdateWindow(hwnd);
    }
    pump_pending_messages();
    close_if_open();
    pump_pending_messages();
    if STATE.with(|s| !s.borrow().hwnd.0.is_null()) {
        return Err("Settings HUD handle leaked after close".to_string());
    }
    Ok(())
}

fn close_rect(dpi: u32) -> RECT {
    let w = scale_px(WIN_W_LOGICAL, dpi);
    RECT {
        left: w - scale_px(42, dpi),
        top: scale_px(14, dpi),
        right: w - scale_px(14, dpi),
        bottom: scale_px(42, dpi),
    }
}

fn module_row_rect(idx: usize, dpi: u32) -> RECT {
    let w = scale_px(WIN_W_LOGICAL, dpi);
    let pad = scale_px(18, dpi);
    let top = scale_px(76, dpi) + (idx as i32) * scale_px(64, dpi);
    RECT {
        left: pad,
        top,
        right: w - pad,
        bottom: top + scale_px(56, dpi),
    }
}

fn toggle_switch_rect(idx: usize, dpi: u32) -> RECT {
    let r = module_row_rect(idx, dpi);
    let sw = scale_px(42, dpi);
    let sh = scale_px(22, dpi);
    let cy = (r.top + r.bottom) / 2;
    RECT {
        left: r.right - scale_px(14, dpi) - sw,
        top: cy - sh / 2,
        right: r.right - scale_px(14, dpi),
        bottom: cy + sh / 2,
    }
}

fn launch_btn_rect(idx: usize, dpi: u32) -> RECT {
    let sw = toggle_switch_rect(idx, dpi);
    let bw = scale_px(58, dpi);
    let bh = scale_px(24, dpi);
    let cy = (sw.top + sw.bottom) / 2;
    RECT {
        left: sw.left - scale_px(10, dpi) - bw,
        top: cy - bh / 2,
        right: sw.left - scale_px(10, dpi),
        bottom: cy + bh / 2,
    }
}

fn preset_swatch_rect(idx: usize, dpi: u32) -> RECT {
    let x = scale_px(32, dpi) + (idx as i32) * scale_px(36, dpi);
    let y = scale_px(448, dpi);
    let sz = scale_px(26, dpi);
    RECT {
        left: x,
        top: y,
        right: x + sz,
        bottom: y + sz,
    }
}

fn thick_minus_rect(dpi: u32) -> RECT {
    let w = scale_px(WIN_W_LOGICAL, dpi);
    let y = scale_px(448, dpi);
    RECT {
        left: w - scale_px(124, dpi),
        top: y,
        right: w - scale_px(96, dpi),
        bottom: y + scale_px(26, dpi),
    }
}

fn thick_plus_rect(dpi: u32) -> RECT {
    let w = scale_px(WIN_W_LOGICAL, dpi);
    let y = scale_px(448, dpi);
    RECT {
        left: w - scale_px(58, dpi),
        top: y,
        right: w - scale_px(30, dpi),
        bottom: y + scale_px(26, dpi),
    }
}

fn sound_toggle_rect(dpi: u32) -> RECT {
    let w = scale_px(WIN_W_LOGICAL, dpi);
    let y = scale_px(494, dpi);
    RECT {
        left: w - scale_px(74, dpi),
        top: y,
        right: w - scale_px(32, dpi),
        bottom: y + scale_px(22, dpi),
    }
}

fn open_config_rect(dpi: u32) -> RECT {
    let y = scale_px(550, dpi);
    RECT {
        left: scale_px(18, dpi),
        top: y,
        right: scale_px(164, dpi),
        bottom: y + scale_px(32, dpi),
    }
}

fn open_log_rect(dpi: u32) -> RECT {
    let y = scale_px(550, dpi);
    RECT {
        left: scale_px(174, dpi),
        top: y,
        right: scale_px(304, dpi),
        bottom: y + scale_px(32, dpi),
    }
}

fn rect_contains(r: RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

fn hit_test(x: i32, y: i32, dpi: u32) -> Option<Hit> {
    if rect_contains(close_rect(dpi), x, y) {
        return Some(Hit::Close);
    }
    if rect_contains(launch_btn_rect(0, dpi), x, y) {
        return Some(Hit::LaunchSnip);
    }
    if rect_contains(launch_btn_rect(2, dpi), x, y) {
        return Some(Hit::LaunchColor);
    }
    if rect_contains(launch_btn_rect(4, dpi), x, y) {
        return Some(Hit::LaunchOcr);
    }
    for i in 0..5 {
        if rect_contains(toggle_switch_rect(i, dpi), x, y) {
            return Some(Hit::ToggleModule(i));
        }
    }
    for i in 0..BORDER_PRESETS.len() {
        if rect_contains(preset_swatch_rect(i, dpi), x, y) {
            return Some(Hit::PresetColor(i));
        }
    }
    if rect_contains(thick_minus_rect(dpi), x, y) {
        return Some(Hit::ThickMinus);
    }
    if rect_contains(thick_plus_rect(dpi), x, y) {
        return Some(Hit::ThickPlus);
    }
    if rect_contains(sound_toggle_rect(dpi), x, y) {
        return Some(Hit::ToggleSound);
    }
    if rect_contains(open_config_rect(dpi), x, y) {
        return Some(Hit::OpenConfig);
    }
    if rect_contains(open_log_rect(dpi), x, y) {
        return Some(Hit::OpenLog);
    }
    None
}

fn notify_hub_changed() {
    let hub = HWND(HUB_HWND.load(Ordering::Relaxed) as *mut _);
    if !hub.0.is_null() {
        unsafe {
            let _ = PostMessageW(hub, WM_APP_SETTINGS_CHANGED, WPARAM(0), LPARAM(0));
        }
    }
}

unsafe extern "system" fn settings_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match catch_unwind(AssertUnwindSafe(|| {
        settings_wnd_proc_inner(hwnd, msg, wparam, lparam)
    })) {
        Ok(r) => r,
        Err(p) => {
            log::log_caught_panic("settings::settings_wnd_proc", p.as_ref());
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
    }
}

unsafe fn settings_wnd_proc_inner(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            if wparam.0 as u16 == VK_ESCAPE.0 {
                let _ = DestroyWindow(hwnd);
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_MOUSEMOVE => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let (changed, need_track) = STATE.with(|s| {
                let mut st = s.borrow_mut();
                let dpi = st.dpi.max(96);
                let nt = !st.mouse_tracked;
                st.mouse_tracked = true;
                let h = hit_test(x, y, dpi);
                if h != st.hover {
                    st.hover = h;
                    (true, nt)
                } else {
                    (false, nt)
                }
            });
            if need_track {
                track_mouse_leave(hwnd);
            }
            if changed {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            let changed = STATE.with(|s| {
                let mut st = s.borrow_mut();
                st.mouse_tracked = false;
                if st.hover.is_some() {
                    st.hover = None;
                    true
                } else {
                    false
                }
            });
            if changed {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_SETCURSOR => {
            let over = STATE.with(|s| s.borrow().hover.is_some());
            let cur = LoadCursorW(None, if over { IDC_HAND } else { IDC_ARROW }).unwrap_or_default();
            SetCursor(cur);
            LRESULT(1)
        }
        WM_LBUTTONDOWN => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let dpi = STATE.with(|s| s.borrow().dpi.max(96));
            match hit_test(x, y, dpi) {
                Some(Hit::Close) => {
                    let _ = DestroyWindow(hwnd);
                }
                Some(Hit::ToggleModule(idx)) => {
                    STATE.with(|s| {
                        let mut st = s.borrow_mut();
                        match idx {
                            0 => {
                                let next = !(st.cfg.snip_enabled && st.cfg.snip_replace_printscreen);
                                st.cfg.snip_enabled = next;
                                st.cfg.snip_replace_printscreen = next;
                            }
                            1 => st.cfg.always_on_top_enabled = !st.cfg.always_on_top_enabled,
                            2 => st.cfg.color_picker_enabled = !st.cfg.color_picker_enabled,
                            3 => st.cfg.peek_enabled = !st.cfg.peek_enabled,
                            _ => st.cfg.text_extractor_enabled = !st.cfg.text_extractor_enabled,
                        }
                        let _ = st.cfg.save();
                    });
                    notify_hub_changed();
                    let _ = InvalidateRect(hwnd, None, false);
                }
                Some(Hit::LaunchSnip) => {
                    let hub = HWND(HUB_HWND.load(Ordering::Relaxed) as *mut _);
                    let _ = DestroyWindow(hwnd);
                    if !hub.0.is_null() {
                        let _ = PostMessageW(hub, WM_APP_LAUNCH_SNIP, WPARAM(0), LPARAM(0));
                    }
                }
                Some(Hit::LaunchColor) => {
                    let hub = HWND(HUB_HWND.load(Ordering::Relaxed) as *mut _);
                    let _ = DestroyWindow(hwnd);
                    if !hub.0.is_null() {
                        let _ = PostMessageW(hub, WM_APP_LAUNCH_COLOR, WPARAM(0), LPARAM(0));
                    }
                }
                Some(Hit::LaunchOcr) => {
                    let hub = HWND(HUB_HWND.load(Ordering::Relaxed) as *mut _);
                    let _ = DestroyWindow(hwnd);
                    if !hub.0.is_null() {
                        let _ = PostMessageW(hub, WM_APP_LAUNCH_OCR, WPARAM(0), LPARAM(0));
                    }
                }
                Some(Hit::PresetColor(idx)) => {
                    if let Some((_, rgb)) = BORDER_PRESETS.get(idx) {
                        STATE.with(|s| {
                            let mut st = s.borrow_mut();
                            st.cfg.border_color_rgb = *rgb;
                            let _ = st.cfg.save();
                        });
                        notify_hub_changed();
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
                Some(Hit::ThickMinus) => {
                    STATE.with(|s| {
                        let mut st = s.borrow_mut();
                        st.cfg.border_thickness = (st.cfg.border_thickness - 1).clamp(2, 10);
                        let _ = st.cfg.save();
                    });
                    notify_hub_changed();
                    let _ = InvalidateRect(hwnd, None, false);
                }
                Some(Hit::ThickPlus) => {
                    STATE.with(|s| {
                        let mut st = s.borrow_mut();
                        st.cfg.border_thickness = (st.cfg.border_thickness + 1).clamp(2, 10);
                        let _ = st.cfg.save();
                    });
                    notify_hub_changed();
                    let _ = InvalidateRect(hwnd, None, false);
                }
                Some(Hit::ToggleSound) => {
                    STATE.with(|s| {
                        let mut st = s.borrow_mut();
                        st.cfg.play_sound = !st.cfg.play_sound;
                        let _ = st.cfg.save();
                    });
                    notify_hub_changed();
                    let _ = InvalidateRect(hwnd, None, false);
                }
                Some(Hit::OpenConfig) => {
                    let cfg = STATE.with(|s| s.borrow().cfg.clone());
                    cfg.open_in_editor();
                }
                Some(Hit::OpenLog) => {
                    let lp = log::log_path();
                    if lp.exists() {
                        shell_open_path(&lp);
                    }
                }
                None => {
                    if y < scale_px(60, dpi) {
                        let _ = ReleaseCapture();
                        let _ = SendMessageW(
                            hwnd,
                            WM_NCLBUTTONDOWN,
                            WPARAM(HTCAPTION as usize),
                            LPARAM(0),
                        );
                    }
                }
            }
            LRESULT(0)
        }
        WM_PAINT => {
            paint_settings(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            STATE.with(|s| {
                let mut st = s.borrow_mut();
                if st.hwnd == hwnd {
                    st.hwnd = HWND::default();
                    st.mouse_tracked = false;
                }
            });
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn draw_toggle(hdc: windows::Win32::Graphics::Gdi::HDC, r: RECT, on: bool, hovered: bool, dpi: u32) {
    let track_bg = if on {
        theme::ACCENT_GOLD
    } else if hovered {
        theme::BG_HOVER
    } else {
        theme::BG_VOID
    };
    let track_border = if on {
        theme::ACCENT_GOLD
    } else if hovered {
        theme::ACCENT_GOLD
    } else {
        theme::BORDER_STRONG
    };
    let rad = (r.bottom - r.top).max(8);
    theme::draw_rounded_box(hdc, r, rad, track_bg, track_border);

    let pad = scale_px(3, dpi);
    let knob = (r.bottom - r.top) - pad * 2;
    let kx = if on { r.right - pad - knob } else { r.left + pad };
    let kr = RECT {
        left: kx,
        top: r.top + pad,
        right: kx + knob,
        bottom: r.top + pad + knob,
    };
    let knob_col = if on {
        theme::INK_ON_ACCENT
    } else {
        theme::INK_SECONDARY
    };
    theme::draw_rounded_box(hdc, kr, knob, knob_col, knob_col);
}

unsafe fn paint_settings(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = BeginPaint(hwnd, &mut ps);

    let (cfg, pinned_count, hover, dpi) = STATE.with(|s| {
        let st = s.borrow();
        (st.cfg.clone(), st.pinned_count, st.hover, st.dpi.max(96))
    });

    let w = scale_px(WIN_W_LOGICAL, dpi);
    let h = scale_px(WIN_H_LOGICAL, dpi);
    let mem_dc = CreateCompatibleDC(hdc);
    let mem_bm = CreateCompatibleBitmap(hdc, w, h);
    let old_bm = SelectObject(mem_dc, mem_bm);

    // Obsidian OLED base (#06070D)
    let bg = CreateSolidBrush(theme::BG_VOID);
    FillRect(
        mem_dc,
        &RECT {
            left: 0,
            top: 0,
            right: w,
            bottom: h,
        },
        bg,
    );
    let _ = DeleteObject(bg);

    // Header surface (#0D0F1A)
    let hdr_h = scale_px(60, dpi);
    let h_bg = CreateSolidBrush(theme::BG_SURFACE);
    FillRect(
        mem_dc,
        &RECT {
            left: 0,
            top: 0,
            right: w,
            bottom: hdr_h,
        },
        h_bg,
    );
    let _ = DeleteObject(h_bg);

    let div_pen = CreatePen(PS_SOLID, 1, theme::BORDER_SUBTLE);
    let odp = SelectObject(mem_dc, div_pen);
    let _ = MoveToEx(mem_dc, 0, hdr_h - 1, None);
    let _ = LineTo(mem_dc, w, hdr_h - 1);
    SelectObject(mem_dc, odp);
    let _ = DeleteObject(div_pen);

    let _ = SetBkMode(mem_dc, TRANSPARENT);
    let f_title = theme::create_ui_font(scale_px(17, dpi), WEIGHT_BOLD);
    let f_sec = theme::create_ui_font(scale_px(12, dpi), WEIGHT_SEMIBOLD);
    let f_row = theme::create_ui_font(scale_px(14, dpi), WEIGHT_SEMIBOLD);
    let f_sub = theme::create_ui_font(scale_px(11, dpi), WEIGHT_NORMAL);
    let f_mono = theme::create_mono_font(scale_px(11, dpi), WEIGHT_SEMIBOLD);

    let old_font = SelectObject(mem_dc, f_title);

    // Solar Cyber Gold brand emblem dot
    let emblem_r = RECT {
        left: scale_px(18, dpi),
        top: scale_px(18, dpi),
        right: scale_px(42, dpi),
        bottom: scale_px(42, dpi),
    };
    theme::draw_rounded_box(
        mem_dc,
        emblem_r,
        scale_px(7, dpi),
        theme::BG_ELEVATED,
        theme::ACCENT_GOLD,
    );
    // Tiny 2x2 golden grid inside emblem
    let cell = scale_px(5, dpi);
    let g_off = scale_px(5, dpi);
    for gy in 0..2 {
        for gx in 0..2 {
            let cx = emblem_r.left + g_off + gx * (cell + scale_px(3, dpi));
            let cy = emblem_r.top + g_off + gy * (cell + scale_px(3, dpi));
            let col = if gx == 1 && gy == 0 {
                theme::ACCENT_GOLD
            } else {
                theme::INK_PRIMARY
            };
            theme::draw_rounded_box(
                mem_dc,
                RECT {
                    left: cx,
                    top: cy,
                    right: cx + cell,
                    bottom: cy + cell,
                },
                scale_px(2, dpi),
                col,
                col,
            );
        }
    }

    SetTextColor(mem_dc, theme::INK_PRIMARY);
    let mut r_title = RECT {
        left: scale_px(52, dpi),
        top: scale_px(10, dpi),
        right: w - scale_px(160, dpi),
        bottom: scale_px(34, dpi),
    };
    draw_text_str(
        mem_dc,
        "Runa Toys",
        &mut r_title,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    SelectObject(mem_dc, f_sub);
    SetTextColor(mem_dc, theme::INK_MUTED);
    let mut r_ver = RECT {
        left: scale_px(52, dpi),
        top: scale_px(33, dpi),
        right: w - scale_px(160, dpi),
        bottom: scale_px(50, dpi),
    };
    draw_text_str(
        mem_dc,
        &format!("v{APP_VERSION}  ·  Native Win32 Utility Suite"),
        &mut r_ver,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    // Live RAM badge (tabular-nums)
    let ram_mb = (get_process_working_set_bytes() as f64) / (1024.0 * 1024.0);
    SelectObject(mem_dc, f_mono);
    let ram_r = RECT {
        left: w - scale_px(142, dpi),
        top: scale_px(16, dpi),
        right: w - scale_px(52, dpi),
        bottom: scale_px(40, dpi),
    };
    theme::draw_pill_button(
        mem_dc,
        ram_r,
        scale_px(7, dpi),
        &format!("{ram_mb:.1} MB RAM"),
        theme::STATUS_LIVE_BG,
        theme::STATUS_LIVE,
        theme::STATUS_LIVE,
    );

    // Close button
    let cr = close_rect(dpi);
    let c_hov = hover == Some(Hit::Close);
    theme::draw_rounded_box(
        mem_dc,
        cr,
        scale_px(7, dpi),
        if c_hov {
            theme::STATUS_DANGER
        } else {
            theme::BG_ELEVATED
        },
        if c_hov {
            theme::STATUS_DANGER
        } else {
            theme::BORDER_STRONG
        },
    );
    theme::draw_close_icon(mem_dc, cr, theme::INK_PRIMARY, scale_px(2, dpi).max(1));

    // 5 Module Rows
    let aot_sub = if pinned_count > 0 {
        format!("{pinned_count} window(s) pinned  ·  Event-driven border")
    } else {
        "Pin active window with rounded frame".to_string()
    };
    let snip_active = cfg.snip_enabled && cfg.snip_replace_printscreen;
    let modules: [(&str, &str, &str, bool, Option<Hit>); 5] = [
        (
            "Snip & Quick Markup",
            "Instant capture, vector markup, blur & pin",
            "PrtScr / Win+Shift+S",
            snip_active,
            Some(Hit::LaunchSnip),
        ),
        (
            "Always on Top",
            &aot_sub,
            "Win+Ctrl+T",
            cfg.always_on_top_enabled,
            None,
        ),
        (
            "Color Picker",
            "Zoomed loupe, WCAG contrast & shade strip",
            "Win+Shift+C",
            cfg.color_picker_enabled,
            Some(Hit::LaunchColor),
        ),
        (
            "Peek Preview",
            "Instant Quick Look in File Explorer & Desktop",
            "Space",
            cfg.peek_enabled,
            None,
        ),
        (
            "Text Extractor (OCR)",
            "Off preserves Win11 Snipping Tool OCR",
            "Win+Shift+T",
            cfg.text_extractor_enabled,
            Some(Hit::LaunchOcr),
        ),
    ];

    for (idx, (name, desc, hotkey, enabled, launch_hit)) in modules.iter().enumerate() {
        let rr = module_row_rect(idx, dpi);
        theme::draw_rounded_box(
            mem_dc,
            rr,
            scale_px(10, dpi),
            theme::BG_SURFACE,
            if *enabled {
                theme::BORDER_STRONG
            } else {
                theme::BORDER_SUBTLE
            },
        );

        SelectObject(mem_dc, f_row);
        SetTextColor(
            mem_dc,
            if *enabled {
                theme::INK_PRIMARY
            } else {
                theme::INK_MUTED
            },
        );
        let mut r_name = RECT {
            left: rr.left + scale_px(14, dpi),
            top: rr.top + scale_px(7, dpi),
            right: rr.left + scale_px(182, dpi),
            bottom: rr.top + scale_px(28, dpi),
        };
        draw_text_str(
            mem_dc,
            name,
            &mut r_name,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );

        // Hotkey pill next to module title
        SelectObject(mem_dc, f_mono);
        let hk_w = scale_px((hotkey.len() as i32) * 7 + 16, dpi);
        let hk_left = rr.left + scale_px(184, dpi);
        let hk_max_r = rr.right - scale_px(134, dpi);
        let hk_r = RECT {
            left: hk_left,
            top: rr.top + scale_px(9, dpi),
            right: (hk_left + hk_w).min(hk_max_r),
            bottom: rr.top + scale_px(27, dpi),
        };
        theme::draw_pill_button(
            mem_dc,
            hk_r,
            scale_px(5, dpi),
            hotkey,
            theme::BG_ELEVATED,
            theme::BORDER_SUBTLE,
            if *enabled {
                theme::ACCENT_GOLD
            } else {
                theme::INK_FAINT
            },
        );

        SelectObject(mem_dc, f_sub);
        SetTextColor(mem_dc, theme::INK_MUTED);
        let mut r_desc = RECT {
            left: rr.left + scale_px(14, dpi),
            top: rr.top + scale_px(30, dpi),
            right: rr.right - scale_px(136, dpi),
            bottom: rr.bottom - scale_px(7, dpi),
        };
        draw_text_str(
            mem_dc,
            desc,
            &mut r_desc,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );

        if let Some(l_hit) = *launch_hit {
            let lr = launch_btn_rect(idx, dpi);
            let l_hov = hover == Some(l_hit);
            SelectObject(mem_dc, f_sec);
            theme::draw_pill_button(
                mem_dc,
                lr,
                scale_px(6, dpi),
                "Run",
                if l_hov {
                    theme::ACCENT_GOLD
                } else {
                    theme::BG_ELEVATED
                },
                if l_hov {
                    theme::ACCENT_GOLD
                } else {
                    theme::BORDER_STRONG
                },
                if l_hov {
                    theme::INK_ON_ACCENT
                } else {
                    theme::INK_SECONDARY
                },
            );
        }

        let sw_r = toggle_switch_rect(idx, dpi);
        draw_toggle(
            mem_dc,
            sw_r,
            *enabled,
            hover == Some(Hit::ToggleModule(idx)),
            dpi,
        );
    }

    // Always on Top Customization Panel
    let pref_r = RECT {
        left: scale_px(18, dpi),
        top: scale_px(408, dpi),
        right: w - scale_px(18, dpi),
        bottom: scale_px(532, dpi),
    };
    theme::draw_rounded_box(
        mem_dc,
        pref_r,
        scale_px(10, dpi),
        theme::BG_SURFACE,
        theme::BORDER_SUBTLE,
    );

    SelectObject(mem_dc, f_sec);
    SetTextColor(mem_dc, theme::INK_SECONDARY);
    let mut r_p_title = RECT {
        left: scale_px(32, dpi),
        top: scale_px(418, dpi),
        right: w / 2 + scale_px(20, dpi),
        bottom: scale_px(440, dpi),
    };
    draw_text_str(
        mem_dc,
        "Always on Top Frame Accent",
        &mut r_p_title,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    let mut r_t_lbl = RECT {
        left: w - scale_px(140, dpi),
        top: scale_px(418, dpi),
        right: w - scale_px(32, dpi),
        bottom: scale_px(440, dpi),
    };
    draw_text_str(
        mem_dc,
        "Border Width",
        &mut r_t_lbl,
        DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    // 5 Suite Border Presets
    for (idx, (_label, rgb)) in BORDER_PRESETS.iter().enumerate() {
        let sr = preset_swatch_rect(idx, dpi);
        let active = cfg.border_color_rgb == *rgb;
        let hov = hover == Some(Hit::PresetColor(idx));
        let b = CreateSolidBrush(theme::rgb(rgb[0], rgb[1], rgb[2]));
        let p = CreatePen(
            PS_SOLID,
            if active { 2 } else { 1 },
            if active || hov {
                theme::INK_PRIMARY
            } else {
                theme::BORDER_STRONG
            },
        );
        let ob = SelectObject(mem_dc, b);
        let op = SelectObject(mem_dc, p);
        let rad = scale_px(7, dpi);
        let _ = RoundRect(mem_dc, sr.left, sr.top, sr.right, sr.bottom, rad, rad);
        SelectObject(mem_dc, ob);
        SelectObject(mem_dc, op);
        let _ = DeleteObject(b);
        let _ = DeleteObject(p);
    }

    // Thickness stepper (- / 4px / +)
    let tm = thick_minus_rect(dpi);
    let tp = thick_plus_rect(dpi);
    SelectObject(mem_dc, f_row);
    theme::draw_pill_button(
        mem_dc,
        tm,
        scale_px(6, dpi),
        "-",
        if hover == Some(Hit::ThickMinus) {
            theme::BG_HOVER
        } else {
            theme::BG_ELEVATED
        },
        theme::BORDER_STRONG,
        theme::INK_PRIMARY,
    );
    theme::draw_pill_button(
        mem_dc,
        tp,
        scale_px(6, dpi),
        "+",
        if hover == Some(Hit::ThickPlus) {
            theme::BG_HOVER
        } else {
            theme::BG_ELEVATED
        },
        theme::BORDER_STRONG,
        theme::INK_PRIMARY,
    );

    SelectObject(mem_dc, f_mono);
    SetTextColor(mem_dc, theme::ACCENT_GOLD);
    let mut r_tv = RECT {
        left: tm.right,
        top: tm.top,
        right: tp.left,
        bottom: tm.bottom,
    };
    draw_text_str(
        mem_dc,
        &format!("{}px", cfg.border_thickness),
        &mut r_tv,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    // Audio feedback row
    SelectObject(mem_dc, f_sec);
    SetTextColor(mem_dc, theme::INK_SECONDARY);
    let mut r_snd = RECT {
        left: scale_px(32, dpi),
        top: scale_px(492, dpi),
        right: w - scale_px(90, dpi),
        bottom: scale_px(518, dpi),
    };
    draw_text_str(
        mem_dc,
        "Subtle audio chime on pin / unpin",
        &mut r_snd,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    draw_toggle(
        mem_dc,
        sound_toggle_rect(dpi),
        cfg.play_sound,
        hover == Some(Hit::ToggleSound),
        dpi,
    );

    // Footer action buttons
    SelectObject(mem_dc, f_sec);
    let oc = open_config_rect(dpi);
    theme::draw_pill_button(
        mem_dc,
        oc,
        scale_px(7, dpi),
        "Open config.json",
        if hover == Some(Hit::OpenConfig) {
            theme::BG_HOVER
        } else {
            theme::BG_SURFACE
        },
        if hover == Some(Hit::OpenConfig) {
            theme::ACCENT_GOLD
        } else {
            theme::BORDER_STRONG
        },
        theme::INK_PRIMARY,
    );

    let ol = open_log_rect(dpi);
    theme::draw_pill_button(
        mem_dc,
        ol,
        scale_px(7, dpi),
        "Open Runtime Log",
        if hover == Some(Hit::OpenLog) {
            theme::BG_HOVER
        } else {
            theme::BG_SURFACE
        },
        if hover == Some(Hit::OpenLog) {
            theme::ACCENT_GOLD
        } else {
            theme::BORDER_STRONG
        },
        theme::INK_PRIMARY,
    );

    SelectObject(mem_dc, f_sub);
    SetTextColor(mem_dc, theme::INK_FAINT);
    let mut r_esc = RECT {
        left: scale_px(312, dpi),
        top: scale_px(550, dpi),
        right: w - scale_px(18, dpi),
        bottom: scale_px(582, dpi),
    };
    draw_text_str(
        mem_dc,
        "Esc to close",
        &mut r_esc,
        DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    // Crisp 1px outer frame
    let frame_pen = CreatePen(PS_SOLID, 1, theme::BORDER_STRONG);
    let null_b = GetStockObject(NULL_BRUSH);
    let ob = SelectObject(mem_dc, null_b);
    let op = SelectObject(mem_dc, frame_pen);
    let _ = Rectangle(mem_dc, 0, 0, w, h);
    SelectObject(mem_dc, ob);
    SelectObject(mem_dc, op);
    let _ = DeleteObject(frame_pen);

    SelectObject(mem_dc, old_font);
    let _ = DeleteObject(f_title);
    let _ = DeleteObject(f_sec);
    let _ = DeleteObject(f_row);
    let _ = DeleteObject(f_sub);
    let _ = DeleteObject(f_mono);

    let _ = BitBlt(hdc, 0, 0, w, h, mem_dc, 0, 0, SRCCOPY);
    SelectObject(mem_dc, old_bm);
    let _ = DeleteObject(mem_bm);
    let _ = DeleteDC(mem_dc);

    let _ = EndPaint(hwnd, &ps);
}
