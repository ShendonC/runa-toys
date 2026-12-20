use crate::log;
use crate::screen::{
    create_top_down_dib, get_monitor_work_area_at, hinstance, pump_pending_messages, to_wide,
    trim_working_set, VirtualRect,
};
use crate::theme;
use std::cell::RefCell;
use std::collections::HashMap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateCompatibleDC, CreatePen, DeleteDC, DeleteObject, EndPaint, GetStockObject,
    InvalidateRect, Rectangle, SelectObject, SetBrushOrgEx, SetStretchBltMode, StretchBlt,
    UpdateWindow, HALFTONE, HBITMAP, NULL_BRUSH, PAINTSTRUCT, PS_SOLID, SRCCOPY,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, VK_CONTROL, VK_ESCAPE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    GetCursorPos, GetWindowRect, LoadCursorW, PostMessageW, RegisterClassExW, SendMessageW,
    SetCursor, SetForegroundWindow, SetLayeredWindowAttributes, SetWindowPos, ShowWindow,
    TrackPopupMenu, CS_DBLCLKS, CS_HREDRAW, CS_VREDRAW, HTCAPTION, HWND_TOPMOST, IDC_SIZEALL,
    LWA_ALPHA, MF_SEPARATOR, MF_STRING, SWP_NOACTIVATE, SWP_NOZORDER, SW_SHOW, TPM_LEFTALIGN,
    TPM_TOPALIGN, WM_COMMAND, WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDBLCLK,
    WM_LBUTTONDOWN, WM_MOUSEWHEEL, WM_NCLBUTTONDOWN, WM_NULL, WM_PAINT, WM_RBUTTONUP,
    WM_SETCURSOR, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

const PIN_CLASS: PCWSTR = w!("RunaToysSnipPinWindow");
const CMD_PIN_COPY: usize = 4101;
const CMD_PIN_SAVE: usize = 4102;
const CMD_PIN_RESET: usize = 4103;
const CMD_PIN_CLOSE: usize = 4104;

struct PinInstance {
    rgba: Vec<u8>,
    src_w: i32,
    src_h: i32,
    hbm: HBITMAP,
    zoom: f32,
    opacity: u8,
    save_dir: Option<PathBuf>,
}

struct PinManager {
    class_registered: bool,
    windows: HashMap<isize, PinInstance>,
}

impl Default for PinManager {
    fn default() -> Self {
        Self {
            class_registered: false,
            windows: HashMap::new(),
        }
    }
}

thread_local! {
    static PINS: RefCell<PinManager> = RefCell::new(PinManager::default());
}

fn ensure_pin_class() {
    PINS.with(|p| {
        let mut mgr = p.borrow_mut();
        if mgr.class_registered {
            return;
        }
        unsafe {
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS,
                lpfnWndProc: Some(pin_wnd_proc),
                hInstance: hinstance(),
                hCursor: LoadCursorW(None, IDC_SIZEALL).unwrap_or_default(),
                lpszClassName: PIN_CLASS,
                ..Default::default()
            };
            let _ = RegisterClassExW(&wc);
        }
        mgr.class_registered = true;
    });
}

fn create_dib_from_rgba(rgba: &[u8], w: i32, h: i32) -> Result<HBITMAP, String> {
    unsafe {
        let screen_dc = windows::Win32::Graphics::Gdi::GetDC(HWND::default());
        if screen_dc.is_invalid() {
            return Err("GetDC failed for pin bitmap".to_string());
        }
        let res = create_top_down_dib(screen_dc, w, h);
        windows::Win32::Graphics::Gdi::ReleaseDC(HWND::default(), screen_dc);
        let (hbm, bits) = res?;
        let dst = std::slice::from_raw_parts_mut(bits, (w as usize) * (h as usize) * 4);
        for (d, s) in dst.chunks_exact_mut(4).zip(rgba.chunks_exact(4)) {
            let a = s[3] as u16;
            d[0] = ((s[2] as u16 * a) / 255) as u8;
            d[1] = ((s[1] as u16 * a) / 255) as u8;
            d[2] = ((s[0] as u16 * a) / 255) as u8;
            d[3] = 255;
        }
        Ok(hbm)
    }
}

/// Opens a borderless HWND_TOPMOST floating pin window at the captured virtual coordinates.
pub fn spawn_pin(
    rgba: Vec<u8>,
    width: u32,
    height: u32,
    origin_rect: VirtualRect,
    save_dir: Option<PathBuf>,
) -> Result<HWND, String> {
    if width == 0 || height == 0 {
        return Err("cannot pin empty image".to_string());
    }
    ensure_pin_class();
    let w = width as i32;
    let h = height as i32;
    let hbm = create_dib_from_rgba(&rgba, w, h)?;

    let work = get_monitor_work_area_at(origin_rect.x + origin_rect.width / 2, origin_rect.y + origin_rect.height / 2);
    let max_w = (work.width - 20).max(120);
    let max_h = (work.height - 20).max(120);
    let fit_scale = ((max_w as f32 / w as f32).min(max_h as f32 / h as f32)).min(1.0);
    let win_w = ((w as f32 * fit_scale).round() as i32).max(24) + 2;
    let win_h = ((h as f32 * fit_scale).round() as i32).max(24) + 2;
    let (wx, wy) = work.clamp_rect(origin_rect.x - 1, origin_rect.y - 1, win_w, win_h);

    let hwnd = unsafe {
        match CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED,
            PIN_CLASS,
            w!("Runa Snip Pin"),
            WS_POPUP,
            wx,
            wy,
            win_w,
            win_h,
            HWND::default(),
            None,
            hinstance(),
            None,
        ) {
            Ok(h) => h,
            Err(e) => {
                let _ = DeleteObject(hbm);
                return Err(format!("CreateWindowExW(pin) failed: {e}"));
            }
        }
    };

    PINS.with(|p| {
        p.borrow_mut().windows.insert(
            hwnd.0 as isize,
            PinInstance {
                rgba,
                src_w: w,
                src_h: h,
                hbm,
                zoom: fit_scale,
                opacity: 255,
                save_dir,
            },
        );
    });

    unsafe {
        let _ = SetLayeredWindowAttributes(hwnd, windows::Win32::Foundation::COLORREF(0), 255, LWA_ALPHA);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        let _ = UpdateWindow(hwnd);
    }

    Ok(hwnd)
}

pub fn pinned_snip_count() -> usize {
    PINS.with(|p| p.borrow().windows.len())
}

pub fn cleanup_all() {
    let hwnds: Vec<HWND> = PINS.with(|p| {
        p.borrow()
            .windows
            .keys()
            .map(|&raw| HWND(raw as *mut _))
            .collect()
    });
    for hwnd in hwnds {
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }
    trim_working_set();
}

pub fn self_test_pin_lifecycle() -> Result<String, String> {
    let mut rgba = vec![0u8; 64 * 48 * 4];
    for px in rgba.chunks_exact_mut(4) {
        px[0] = 56;
        px[1] = 189;
        px[2] = 248;
        px[3] = 255;
    }
    let hwnd = spawn_pin(rgba, 64, 48, VirtualRect::new(40, 40, 64, 48), None)?;
    pump_pending_messages();
    let count_open = pinned_snip_count();
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
    pump_pending_messages();
    let count_closed = pinned_snip_count();
    if count_open != 1 || count_closed != 0 {
        return Err(format!(
            "pin lifecycle count mismatch: open={count_open} closed={count_closed}"
        ));
    }
    Ok("Pin window created, painted, and destroyed cleanly".to_string())
}

unsafe extern "system" fn pin_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match catch_unwind(AssertUnwindSafe(|| {
        pin_wnd_proc_inner(hwnd, msg, wparam, lparam)
    })) {
        Ok(r) => r,
        Err(p) => {
            log::log_caught_panic("snip::pin::pin_wnd_proc", p.as_ref());
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
    }
}

unsafe fn pin_wnd_proc_inner(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let key = hwnd.0 as isize;
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_SETCURSOR => {
            if let Ok(c) = LoadCursorW(None, IDC_SIZEALL) {
                SetCursor(c);
            }
            LRESULT(1)
        }
        WM_LBUTTONDOWN => {
            let _ = SendMessageW(hwnd, WM_NCLBUTTONDOWN, WPARAM(HTCAPTION as usize), LPARAM(0));
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u16;
            let ctrl = (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0;
            if vk == VK_ESCAPE.0 {
                let _ = DestroyWindow(hwnd);
            } else if ctrl && vk == b'C' as u16 {
                copy_pin(key);
            } else if ctrl && vk == b'S' as u16 {
                save_pin(key);
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) as u16 as i16) as i32;
            let ctrl = (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0;
            if ctrl {
                let new_alpha = PINS.with(|p| {
                    let mut mgr = p.borrow_mut();
                    let inst = mgr.windows.get_mut(&key)?;
                    let step = if delta > 0 { 20i32 } else { -20i32 };
                    inst.opacity = (inst.opacity as i32 + step).clamp(64, 255) as u8;
                    Some(inst.opacity)
                });
                if let Some(alpha) = new_alpha {
                    let _ = SetLayeredWindowAttributes(
                        hwnd,
                        windows::Win32::Foundation::COLORREF(0),
                        alpha,
                        LWA_ALPHA,
                    );
                }
            } else {
                let mut r = RECT::default();
                let (cx, cy, work) = if GetWindowRect(hwnd, &mut r).is_ok() {
                    let cx = (r.left + r.right) / 2;
                    let cy = (r.top + r.bottom) / 2;
                    (cx, cy, get_monitor_work_area_at(cx, cy))
                } else {
                    (0, 0, get_monitor_work_area_at(0, 0))
                };
                let resize = PINS.with(|p| {
                    let mut mgr = p.borrow_mut();
                    let inst = mgr.windows.get_mut(&key)?;
                    let factor = if delta > 0 { 1.1f32 } else { 1.0 / 1.1f32 };
                    let min_zoom = (48.0 / inst.src_w.max(inst.src_h).max(1) as f32).min(0.25);
                    let max_zoom = ((work.width as f32 / inst.src_w.max(1) as f32)
                        .min(work.height as f32 / inst.src_h.max(1) as f32)
                        .min(4.0))
                    .max(min_zoom);
                    inst.zoom = (inst.zoom * factor).clamp(min_zoom, max_zoom);
                    let nw = ((inst.src_w as f32 * inst.zoom).round() as i32).max(24) + 2;
                    let nh = ((inst.src_h as f32 * inst.zoom).round() as i32).max(24) + 2;
                    Some((nw, nh))
                });
                if let Some((nw, nh)) = resize {
                    let (nx, ny) = work.clamp_rect(cx - nw / 2, cy - nh / 2, nw, nh);
                    let _ = SetWindowPos(
                        hwnd,
                        HWND_TOPMOST,
                        nx,
                        ny,
                        nw,
                        nh,
                        SWP_NOACTIVATE | SWP_NOZORDER,
                    );
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            show_pin_context_menu(hwnd);
            LRESULT(0)
        }
        WM_COMMAND => {
            match wparam.0 & 0xFFFF {
                CMD_PIN_COPY => copy_pin(key),
                CMD_PIN_SAVE => save_pin(key),
                CMD_PIN_RESET => {
                    let mut r = RECT::default();
                    let (cx, cy, work) = if GetWindowRect(hwnd, &mut r).is_ok() {
                        let cx = (r.left + r.right) / 2;
                        let cy = (r.top + r.bottom) / 2;
                        (cx, cy, get_monitor_work_area_at(cx, cy))
                    } else {
                        (0, 0, get_monitor_work_area_at(0, 0))
                    };
                    let dims = PINS.with(|p| {
                        let mut mgr = p.borrow_mut();
                        let inst = mgr.windows.get_mut(&key)?;
                        let fit = ((work.width - 20).max(120) as f32 / inst.src_w.max(1) as f32)
                            .min((work.height - 20).max(120) as f32 / inst.src_h.max(1) as f32)
                            .min(1.0);
                        inst.zoom = fit;
                        inst.opacity = 255;
                        let nw = ((inst.src_w as f32 * fit).round() as i32).max(24) + 2;
                        let nh = ((inst.src_h as f32 * fit).round() as i32).max(24) + 2;
                        Some((nw, nh))
                    });
                    if let Some((nw, nh)) = dims {
                        let _ = SetLayeredWindowAttributes(
                            hwnd,
                            windows::Win32::Foundation::COLORREF(0),
                            255,
                            LWA_ALPHA,
                        );
                        let (nx, ny) = work.clamp_rect(cx - nw / 2, cy - nh / 2, nw, nh);
                        let _ = SetWindowPos(
                            hwnd,
                            HWND_TOPMOST,
                            nx,
                            ny,
                            nw,
                            nh,
                            SWP_NOACTIVATE | SWP_NOZORDER,
                        );
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
                CMD_PIN_CLOSE => {
                    let _ = DestroyWindow(hwnd);
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = windows::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &mut rc);
            let cw = (rc.right - rc.left).max(1);
            let ch = (rc.bottom - rc.top).max(1);

            let bmp = PINS.with(|p| {
                p.borrow()
                    .windows
                    .get(&key)
                    .map(|i| (i.hbm, i.src_w, i.src_h))
            });
            if let Some((hbm, sw, sh)) = bmp {
                let mem_dc = CreateCompatibleDC(hdc);
                if !mem_dc.is_invalid() {
                    let old = SelectObject(mem_dc, hbm);
                    SetStretchBltMode(hdc, HALFTONE);
                    let _ = SetBrushOrgEx(hdc, 0, 0, None);
                    let _ = StretchBlt(
                        hdc,
                        1,
                        1,
                        (cw - 2).max(1),
                        (ch - 2).max(1),
                        mem_dc,
                        0,
                        0,
                        sw,
                        sh,
                        SRCCOPY,
                    );
                    SelectObject(mem_dc, old);
                    let _ = DeleteDC(mem_dc);
                }
            }

            let pen = CreatePen(PS_SOLID, 1, theme::ACCENT_GOLD);
            let old_p = SelectObject(hdc, pen);
            let old_b = SelectObject(hdc, GetStockObject(NULL_BRUSH));
            let _ = Rectangle(hdc, 0, 0, cw, ch);
            SelectObject(hdc, old_b);
            SelectObject(hdc, old_p);
            let _ = DeleteObject(pen);

            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_DESTROY => {
            let removed = PINS.with(|p| p.borrow_mut().windows.remove(&key));
            if let Some(inst) = removed {
                if !inst.hbm.is_invalid() {
                    let _ = DeleteObject(inst.hbm);
                }
            }
            trim_working_set();
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn copy_pin(key: isize) {
    let data = PINS.with(|p| {
        p.borrow()
            .windows
            .get(&key)
            .map(|i| (i.rgba.clone(), i.src_w as u32, i.src_h as u32))
    });
    if let Some((rgba, w, h)) = data {
        crate::snip::dispatch_async_export_copy(rgba, w, h, false, None);
    }
}

fn save_pin(key: isize) {
    let data = PINS.with(|p| {
        p.borrow()
            .windows
            .get(&key)
            .map(|i| (i.rgba.clone(), i.src_w as u32, i.src_h as u32, i.save_dir.clone()))
    });
    if let Some((rgba, w, h, dir)) = data {
        crate::snip::dispatch_async_export_save_quick(rgba, w, h, dir);
    }
}

unsafe fn show_pin_context_menu(hwnd: HWND) {
    let Ok(menu) = CreatePopupMenu() else {
        return;
    };
    let entries = [
        (CMD_PIN_COPY, "Copiar (Ctrl+C)"),
        (CMD_PIN_SAVE, "Salvar PNG (Ctrl+S)"),
        (CMD_PIN_RESET, "Resetar zoom / opacidade"),
    ];
    for (id, label) in entries {
        let wl = to_wide(label);
        let _ = AppendMenuW(menu, MF_STRING, id, PCWSTR(wl.as_ptr()));
    }
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
    let w_close = to_wide("Fechar pin (Esc)");
    let _ = AppendMenuW(menu, MF_STRING, CMD_PIN_CLOSE, PCWSTR(w_close.as_ptr()));

    let mut pt = POINT::default();
    let _ = GetCursorPos(&mut pt);
    let _ = SetForegroundWindow(hwnd);
    let _ = TrackPopupMenu(menu, TPM_LEFTALIGN | TPM_TOPALIGN, pt.x, pt.y, 0, hwnd, None);
    let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));
    let _ = DestroyMenu(menu);
}
