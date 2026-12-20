use crate::log;
use crate::screen::{
    apply_dark_rounded_dwm, capture_rect, copy_text_to_clipboard, create_top_down_dib,
    draw_rounded_pill, draw_text_str, get_cursor_pos, get_monitor_work_area_at, hinstance,
    pump_pending_messages, restore_text_alpha, sample_pixel_rgb, track_mouse_leave,
    trim_working_set, VirtualRect,
};
use crate::theme::{self, scale_px, WEIGHT_BOLD, WEIGHT_NORMAL, WEIGHT_SEMIBOLD};
use std::cell::RefCell;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, AtomicU8, Ordering};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreatePen, CreateSolidBrush,
    DeleteDC, DeleteObject, EndPaint, FillRect, GetDC, GetStockObject, InvalidateRect, Rectangle,
    ReleaseDC, RoundRect, SelectObject, SetBkMode, SetTextColor, UpdateWindow, AC_SRC_ALPHA,
    AC_SRC_OVER, BLENDFUNCTION, DT_CENTER, DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE,
    DT_VCENTER, NULL_BRUSH, PAINTSTRUCT, PS_SOLID, SRCCOPY, TRANSPARENT,
};
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, VK_DOWN, VK_ESCAPE, VK_LBUTTON, VK_LEFT, VK_RBUTTON, VK_RETURN, VK_RIGHT,
    VK_SPACE, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, CreateWindowExW, DefWindowProcW, DestroyWindow, IsWindow, KillTimer,
    LoadCursorW, PostMessageW, RegisterClassExW, SendMessageW, SetCursor, SetCursorPos,
    SetForegroundWindow, SetTimer, SetWindowsHookExW, ShowWindow, UnhookWindowsHookEx,
    UpdateLayeredWindow, CS_HREDRAW, CS_VREDRAW, HHOOK, HTCAPTION, IDC_ARROW, IDC_HAND,
    KBDLLHOOKSTRUCT, MSLLHOOKSTRUCT, SW_SHOW, SW_SHOWNOACTIVATE, ULW_ALPHA, WH_KEYBOARD_LL,
    WH_MOUSE_LL, WM_APP, WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCLBUTTONDOWN, WM_PAINT, WM_RBUTTONDOWN, WM_RBUTTONUP,
    WM_SETCURSOR, WM_SYSKEYDOWN, WM_TIMER, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

pub const WM_APP_COLOR_MOVE: u32 = WM_APP + 20;
pub const WM_APP_COLOR_PICK: u32 = WM_APP + 21;
pub const WM_APP_COLOR_CANCEL: u32 = WM_APP + 22;
pub const WM_APP_COLOR_ZOOM: u32 = WM_APP + 23;
pub const WM_APP_COLOR_REPICK: u32 = WM_APP + 24;

const LOUPE_CLASS: PCWSTR = w!("RunaToysColorLoupe");
const CARD_CLASS: PCWSTR = w!("RunaToysColorCard");
const LOUPE_W_LOGICAL: i32 = 248;
const LOUPE_H_LOGICAL: i32 = 336;
const CARD_W_LOGICAL: i32 = 388;
const CARD_H_LOGICAL: i32 = 436;
const COPY_FEEDBACK_TIMER: usize = 7101;

// Zoom presets: (grid_cells, label)
const ZOOM_LEVELS: [(i32, &str); 3] = [(7, "7x"), (11, "11x"), (15, "15x")];

static HUB_HWND: AtomicIsize = AtomicIsize::new(0);
static MOVE_PENDING: AtomicBool = AtomicBool::new(false);
static PICK_DOWN_ARMED: AtomicBool = AtomicBool::new(false);
static PICK_HAS_COORDS: AtomicBool = AtomicBool::new(false);
static PICK_X: AtomicI32 = AtomicI32::new(0);
static PICK_Y: AtomicI32 = AtomicI32::new(0);
static CANCEL_DOWN_ARMED: AtomicBool = AtomicBool::new(false);
static ZOOM_INDEX: AtomicU8 = AtomicU8::new(1); // Default 11x11

pub fn rgb_to_hex(r: u8, g: u8, b: u8) -> String {
    format!("#{:02X}{:02X}{:02X}", r, g, b)
}

pub fn parse_hex_rgb(hex: &str) -> Option<(u8, u8, u8)> {
    let clean = hex.trim().trim_start_matches('#');
    if clean.len() != 6 {
        return None;
    }
    let r = u8::from_str_radix(&clean[0..2], 16).ok()?;
    let g = u8::from_str_radix(&clean[2..4], 16).ok()?;
    let b = u8::from_str_radix(&clean[4..6], 16).ok()?;
    Some((r, g, b))
}

pub fn rgb_to_rgb_string(r: u8, g: u8, b: u8) -> String {
    format!("rgb({r}, {g}, {b})")
}

pub fn rgb_to_hsl(r: u8, g: u8, b: u8) -> (u16, u8, u8) {
    let rf = r as f64 / 255.0;
    let gf = g as f64 / 255.0;
    let bf = b as f64 / 255.0;

    let max = rf.max(gf).max(bf);
    let min = rf.min(gf).min(bf);
    let delta = max - min;
    let l = (max + min) * 0.5;

    let s = if delta == 0.0 {
        0.0
    } else {
        delta / (1.0 - (2.0 * l - 1.0).abs())
    };

    let h = if delta == 0.0 {
        0.0
    } else if (max - rf).abs() < f64::EPSILON {
        60.0 * (((gf - bf) / delta).rem_euclid(6.0))
    } else if (max - gf).abs() < f64::EPSILON {
        60.0 * (((bf - rf) / delta) + 2.0)
    } else {
        60.0 * (((rf - gf) / delta) + 4.0)
    };

    let h_deg = (h.round() as i32).rem_euclid(360) as u16;
    let s_pct = (s * 100.0).round().clamp(0.0, 100.0) as u8;
    let l_pct = (l * 100.0).round().clamp(0.0, 100.0) as u8;
    (h_deg, s_pct, l_pct)
}

pub fn rgb_to_hsl_string(r: u8, g: u8, b: u8) -> String {
    let (h, s, l) = rgb_to_hsl(r, g, b);
    format!("hsl({h}, {s}%, {l}%)")
}

pub fn rgb_to_hsv(r: u8, g: u8, b: u8) -> (u16, u8, u8) {
    let rf = r as f64 / 255.0;
    let gf = g as f64 / 255.0;
    let bf = b as f64 / 255.0;
    let max = rf.max(gf).max(bf);
    let min = rf.min(gf).min(bf);
    let delta = max - min;

    let h = if delta == 0.0 {
        0.0
    } else if (max - rf).abs() < f64::EPSILON {
        60.0 * (((gf - bf) / delta).rem_euclid(6.0))
    } else if (max - gf).abs() < f64::EPSILON {
        60.0 * (((bf - rf) / delta) + 2.0)
    } else {
        60.0 * (((rf - gf) / delta) + 4.0)
    };
    let s = if max == 0.0 { 0.0 } else { delta / max };
    let v = max;

    let h_deg = (h.round() as i32).rem_euclid(360) as u16;
    let s_pct = (s * 100.0).round().clamp(0.0, 100.0) as u8;
    let v_pct = (v * 100.0).round().clamp(0.0, 100.0) as u8;
    (h_deg, s_pct, v_pct)
}

pub fn rgb_to_hsv_string(r: u8, g: u8, b: u8) -> String {
    let (h, s, v) = rgb_to_hsv(r, g, b);
    format!("hsv({h}, {s}%, {v}%)")
}

fn srgb_channel_linear(c: u8) -> f64 {
    let v = c as f64 / 255.0;
    if v <= 0.03928 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

pub fn relative_luminance(r: u8, g: u8, b: u8) -> f64 {
    0.2126 * srgb_channel_linear(r)
        + 0.7152 * srgb_channel_linear(g)
        + 0.0722 * srgb_channel_linear(b)
}

pub fn wcag_contrast_ratio(c1: (u8, u8, u8), c2: (u8, u8, u8)) -> f64 {
    let l1 = relative_luminance(c1.0, c1.1, c1.2);
    let l2 = relative_luminance(c2.0, c2.1, c2.2);
    let (hi, lo) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
    (hi + 0.05) / (lo + 0.05)
}

pub fn wcag_grade(ratio: f64) -> &'static str {
    if ratio >= 7.0 {
        "AAA"
    } else if ratio >= 4.5 {
        "AA"
    } else if ratio >= 3.0 {
        "AA+"
    } else {
        "Low"
    }
}

pub fn contrast_text_is_dark(r: u8, g: u8, b: u8) -> bool {
    let on_dark = wcag_contrast_ratio((r, g, b), (6, 7, 13));
    let on_light = wcag_contrast_ratio((r, g, b), (248, 250, 252));
    on_dark > on_light
}

/// Generates a 5-step shade/tint strip around the base color: [-36%, -18%, Base, +18%, +36%].
pub fn generate_shade_strip(r: u8, g: u8, b: u8) -> [(u8, u8, u8); 5] {
    let blend = |target: (u8, u8, u8), t: f64| -> (u8, u8, u8) {
        let mix = |a: u8, b: u8| -> u8 {
            ((a as f64) * (1.0 - t) + (b as f64) * t)
                .round()
                .clamp(0.0, 255.0) as u8
        };
        (mix(r, target.0), mix(g, target.1), mix(b, target.2))
    };
    [
        blend((6, 7, 13), 0.42),
        blend((6, 7, 13), 0.21),
        (r, g, b),
        blend((248, 250, 252), 0.22),
        blend((248, 250, 252), 0.44),
    ]
}

#[derive(Default)]
struct PickerState {
    classes_registered: bool,
    loupe_hwnd: HWND,
    mouse_hook: HHOOK,
    kbd_hook: HHOOK,
    active: bool,
    card_hwnd: HWND,
    card_dpi: u32,
    card_rgb: (u8, u8, u8),
    card_base_rgb: (u8, u8, u8),
    selected_shade_idx: Option<usize>,
    card_recent: Vec<String>,
    copied_row: Option<usize>,
    hover_target: Option<CardHit>,
    mouse_tracked: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CardHit {
    Close,
    PickAgain,
    Shade(usize),
    CopyRow(usize),
    Recent(usize),
}

thread_local! {
    static PICKER: RefCell<PickerState> = RefCell::new(PickerState::default());
}

fn ensure_classes() {
    PICKER.with(|p| {
        let mut st = p.borrow_mut();
        if st.classes_registered {
            return;
        }
        unsafe {
            let wc_loupe = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(loupe_wnd_proc),
                hInstance: hinstance(),
                lpszClassName: LOUPE_CLASS,
                ..Default::default()
            };
            let _ = RegisterClassExW(&wc_loupe);

            let wc_card = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(card_wnd_proc),
                hInstance: hinstance(),
                lpszClassName: CARD_CLASS,
                ..Default::default()
            };
            let _ = RegisterClassExW(&wc_card);
        }
        st.classes_registered = true;
    });
}

pub fn start(hub_hwnd: HWND) {
    ensure_classes();
    HUB_HWND.store(hub_hwnd.0 as isize, Ordering::SeqCst);
    PICK_HAS_COORDS.store(false, Ordering::SeqCst);

    let already_active = PICKER.with(|p| p.borrow().active);
    if already_active {
        cancel();
        return;
    }

    close_card();

    let (cx, cy) = get_cursor_pos();
    let dpi = theme::point_dpi(cx, cy);
    let lw = scale_px(LOUPE_W_LOGICAL, dpi);
    let lh = scale_px(LOUPE_H_LOGICAL, dpi);
    let (lx, ly) = compute_loupe_origin(cx, cy, lw, lh, dpi);

    let loupe = unsafe {
        match CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST,
            LOUPE_CLASS,
            w!(""),
            WS_POPUP,
            lx,
            ly,
            lw,
            lh,
            HWND::default(),
            None,
            hinstance(),
            None,
        ) {
            Ok(h) => h,
            Err(e) => {
                log::error(&format!("ColorPicker CreateWindowExW(loupe) failed: {e}"));
                return;
            }
        }
    };

    let mouse_hook = match unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_ll_proc), hinstance(), 0) } {
        Ok(h) => h,
        Err(e) => {
            log::error(&format!("ColorPicker WH_MOUSE_LL failed: {e}"));
            unsafe {
                let _ = DestroyWindow(loupe);
            }
            return;
        }
    };
    let kbd_hook = match unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(kbd_ll_proc), hinstance(), 0) } {
        Ok(h) => h,
        Err(e) => {
            log::error(&format!("ColorPicker WH_KEYBOARD_LL failed: {e}"));
            unsafe {
                let _ = UnhookWindowsHookEx(mouse_hook);
                let _ = DestroyWindow(loupe);
            }
            return;
        }
    };

    PICKER.with(|p| {
        let mut st = p.borrow_mut();
        st.loupe_hwnd = loupe;
        st.mouse_hook = mouse_hook;
        st.kbd_hook = kbd_hook;
        st.active = true;
    });

    if let Err(e) = update_loupe_at(cx, cy) {
        log::error(&format!("ColorPicker update_loupe_at failed: {e}"));
    }
    unsafe {
        let _ = ShowWindow(loupe, SW_SHOWNOACTIVATE);
    }
}

pub fn handle_move() {
    MOVE_PENDING.store(false, Ordering::SeqCst);
    let active = PICKER.with(|p| p.borrow().active);
    if !active {
        return;
    }
    let (cx, cy) = get_cursor_pos();
    let _ = update_loupe_at(cx, cy);
}

pub fn handle_zoom(delta: i32) {
    let active = PICKER.with(|p| p.borrow().active);
    if !active {
        return;
    }
    let cur = ZOOM_INDEX.load(Ordering::Relaxed) as i32;
    // Scroll up = zoom in (fewer cells = bigger pixels), scroll down = zoom out (more cells)
    let next = if delta > 0 {
        (cur - 1).max(0)
    } else {
        (cur + 1).min((ZOOM_LEVELS.len() as i32) - 1)
    } as u8;
    if next != cur as u8 {
        ZOOM_INDEX.store(next, Ordering::Relaxed);
        let (cx, cy) = get_cursor_pos();
        let _ = update_loupe_at(cx, cy);
    }
}

pub fn complete_pick() -> Option<((u8, u8, u8), String, i32, i32)> {
    let active = PICKER.with(|p| p.borrow().active);
    if !active {
        return None;
    }
    let (cx, cy) = if PICK_HAS_COORDS.swap(false, Ordering::SeqCst) {
        (PICK_X.load(Ordering::SeqCst), PICK_Y.load(Ordering::SeqCst))
    } else {
        get_cursor_pos()
    };
    stop_loupe_and_hooks();

    let rgb = sample_pixel_rgb(cx, cy).unwrap_or((0, 0, 0));
    let hex = rgb_to_hex(rgb.0, rgb.1, rgb.2);
    let _ = copy_text_to_clipboard(&hex);
    Some((rgb, hex, cx, cy))
}

pub fn cancel() {
    stop_loupe_and_hooks();
}

pub fn cleanup_all() {
    stop_loupe_and_hooks();
    close_card();
}

fn stop_loupe_and_hooks() {
    MOVE_PENDING.store(false, Ordering::SeqCst);
    PICK_DOWN_ARMED.store(false, Ordering::SeqCst);
    PICK_HAS_COORDS.store(false, Ordering::SeqCst);
    CANCEL_DOWN_ARMED.store(false, Ordering::SeqCst);

    let (mouse_hook, kbd_hook, loupe_hwnd) = PICKER.with(|p| {
        let mut st = p.borrow_mut();
        st.active = false;
        let mh = st.mouse_hook;
        let kh = st.kbd_hook;
        let lh = st.loupe_hwnd;
        st.mouse_hook = HHOOK::default();
        st.kbd_hook = HHOOK::default();
        st.loupe_hwnd = HWND::default();
        (mh, kh, lh)
    });

    unsafe {
        if !mouse_hook.is_invalid() {
            let _ = UnhookWindowsHookEx(mouse_hook);
        }
        if !kbd_hook.is_invalid() {
            let _ = UnhookWindowsHookEx(kbd_hook);
        }
        if !loupe_hwnd.0.is_null() && IsWindow(loupe_hwnd).as_bool() {
            let _ = DestroyWindow(loupe_hwnd);
        }
    }
}

fn close_card() {
    let hwnd = PICKER.with(|p| {
        let mut st = p.borrow_mut();
        let h = st.card_hwnd;
        st.card_hwnd = HWND::default();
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
    ensure_classes();
    close_card();
    stop_loupe_and_hooks();

    let (cx, cy) = get_cursor_pos();
    let dpi = theme::point_dpi(cx, cy);
    let lw = scale_px(LOUPE_W_LOGICAL, dpi);
    let lh = scale_px(LOUPE_H_LOGICAL, dpi);
    let (lx, ly) = compute_loupe_origin(cx, cy, lw, lh, dpi);

    let loupe = unsafe {
        CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST,
            LOUPE_CLASS,
            w!(""),
            WS_POPUP,
            lx,
            ly,
            lw,
            lh,
            HWND::default(),
            None,
            hinstance(),
            None,
        )
    }
    .map_err(|e| format!("loupe CreateWindowExW failed: {e}"))?;

    PICKER.with(|p| {
        let mut st = p.borrow_mut();
        st.loupe_hwnd = loupe;
        st.active = true;
    });

    let loupe_res = update_loupe_at(cx, cy);
    unsafe {
        let _ = ShowWindow(loupe, SW_SHOWNOACTIVATE);
    }
    pump_pending_messages();
    stop_loupe_and_hooks();
    pump_pending_messages();
    loupe_res?;

    let card = open_inspector_card_checked(
        (251, 191, 36),
        vec![
            "#FBBF24".to_string(),
            "#38BDF8".to_string(),
            "#34D399".to_string(),
            "#FF4FA3".to_string(),
        ],
        cx,
        cy,
    )?;
    unsafe {
        let _ = UpdateWindow(card);
    }
    pump_pending_messages();
    close_card();
    pump_pending_messages();

    let leaked = PICKER.with(|p| !p.borrow().card_hwnd.0.is_null() || !p.borrow().loupe_hwnd.0.is_null());
    if leaked {
        return Err("ColorPicker state still holds window handles after cleanup".to_string());
    }
    Ok(())
}

fn compute_loupe_origin(cx: i32, cy: i32, lw: i32, lh: i32, dpi: u32) -> (i32, i32) {
    let work = get_monitor_work_area_at(cx, cy);
    let offset = scale_px(24, dpi);
    let mut lx = cx + offset;
    let mut ly = cy + offset;
    if lx + lw > work.right() {
        lx = cx - lw - offset;
    }
    if ly + lh > work.bottom() {
        ly = cy - lh - offset;
    }
    work.clamp_rect(lx, ly, lw, lh)
}

fn update_loupe_at(cx: i32, cy: i32) -> Result<(), String> {
    let loupe = PICKER.with(|p| p.borrow().loupe_hwnd);
    if loupe.0.is_null() {
        return Err("loupe HWND is null".to_string());
    }

    let dpi = theme::point_dpi(cx, cy);
    let lw = scale_px(LOUPE_W_LOGICAL, dpi);
    let lh = scale_px(LOUPE_H_LOGICAL, dpi);
    let zoom_idx = (ZOOM_INDEX.load(Ordering::Relaxed) as usize).min(ZOOM_LEVELS.len() - 1);
    let (grid_cells, zoom_label) = ZOOM_LEVELS[zoom_idx];
    let half = grid_cells / 2;

    let sample_rect = VirtualRect::new(cx - half, cy - half, grid_cells, grid_cells);
    let cap = capture_rect(sample_rect)?;
    let (r, g, b) = cap.pixel_rgb(half, half).unwrap_or((0, 0, 0));
    let hex = rgb_to_hex(r, g, b);
    let rgb_str = rgb_to_rgb_string(r, g, b);
    let hsl_str = rgb_to_hsl_string(r, g, b);
    let coords_str = format!("({cx}, {cy})");
    let (lx, ly) = compute_loupe_origin(cx, cy, lw, lh, dpi);

    unsafe {
        let screen_dc = GetDC(HWND::default());
        if screen_dc.is_invalid() {
            return Err("GetDC(screen) failed".to_string());
        }
        let mem_dc = CreateCompatibleDC(screen_dc);
        if mem_dc.is_invalid() {
            ReleaseDC(HWND::default(), screen_dc);
            return Err("CreateCompatibleDC failed".to_string());
        }
        let (hbm, bits) = match create_top_down_dib(screen_dc, lw, lh) {
            Ok(v) => v,
            Err(e) => {
                let _ = DeleteDC(mem_dc);
                ReleaseDC(HWND::default(), screen_dc);
                return Err(e);
            }
        };

        let old = SelectObject(mem_dc, hbm);
        let pixels = std::slice::from_raw_parts_mut(bits, (lw as usize) * (lh as usize) * 4);
        let radius = scale_px(14, dpi);
        draw_rounded_pill(
            pixels,
            lw,
            lh,
            radius,
            (
                theme::BG_SURFACE_RGB.0,
                theme::BG_SURFACE_RGB.1,
                theme::BG_SURFACE_RGB.2,
                248,
            ),
            (
                theme::BORDER_STRONG_RGB.0,
                theme::BORDER_STRONG_RGB.1,
                theme::BORDER_STRONG_RGB.2,
                245,
            ),
        );

        // Zoomed pixel viewport with crisp 1px OLED inner frame
        let pad_x = scale_px(14, dpi);
        let target_grid = lw - pad_x * 2;
        let cell_px = (target_grid / grid_cells).max(6);
        let grid_px = grid_cells * cell_px;
        let gx0 = (lw - grid_px) / 2;
        let gy0 = scale_px(14, dpi);

        // Outer 1px frame around grid so pure black pixels stay distinct
        for fx in (gx0 - 1)..=(gx0 + grid_px) {
            for fy in [gy0 - 1, gy0 + grid_px] {
                if fx >= 0 && fx < lw && fy >= 0 && fy < lh {
                    let idx = ((fy * lw + fx) * 4) as usize;
                    pixels[idx] = theme::BORDER_STRONG_RGB.2;
                    pixels[idx + 1] = theme::BORDER_STRONG_RGB.1;
                    pixels[idx + 2] = theme::BORDER_STRONG_RGB.0;
                    pixels[idx + 3] = 255;
                }
            }
        }
        for fy in (gy0 - 1)..=(gy0 + grid_px) {
            for fx in [gx0 - 1, gx0 + grid_px] {
                if fx >= 0 && fx < lw && fy >= 0 && fy < lh {
                    let idx = ((fy * lw + fx) * 4) as usize;
                    pixels[idx] = theme::BORDER_STRONG_RGB.2;
                    pixels[idx + 1] = theme::BORDER_STRONG_RGB.1;
                    pixels[idx + 2] = theme::BORDER_STRONG_RGB.0;
                    pixels[idx + 3] = 255;
                }
            }
        }

        for gy in 0..grid_cells {
            for gx in 0..grid_cells {
                let (pr, pg, pb) = cap.pixel_rgb(gx, gy).unwrap_or((0, 0, 0));
                let px0 = gx0 + gx * cell_px;
                let py0 = gy0 + gy * cell_px;
                for dy in 0..cell_px {
                    for dx in 0..cell_px {
                        let is_grid_line = dx == 0 || dy == 0;
                        let (fr, fg, fb) = if is_grid_line {
                            // Subtle adaptive grid line (visible on both #000 and #FFF)
                            let lum = (pr as u16 + pg as u16 + pb as u16) / 3;
                            if lum < 40 {
                                (
                                    pr.saturating_add(18),
                                    pg.saturating_add(20),
                                    pb.saturating_add(26),
                                )
                            } else {
                                (
                                    ((pr as u16 * 7 + 20) / 8) as u8,
                                    ((pg as u16 * 7 + 22) / 8) as u8,
                                    ((pb as u16 * 7 + 28) / 8) as u8,
                                )
                            }
                        } else {
                            (pr, pg, pb)
                        };
                        let idx = (((py0 + dy) * lw + (px0 + dx)) * 4) as usize;
                        pixels[idx] = fb;
                        pixels[idx + 1] = fg;
                        pixels[idx + 2] = fr;
                        pixels[idx + 3] = 255;
                    }
                }
            }
        }

        // Solar Cyber Gold outer reticle + dark contrast inner hairline on center pixel
        let cx0 = gx0 + half * cell_px;
        let cy0 = gy0 + half * cell_px;
        let inner_reticle = if contrast_text_is_dark(r, g, b) {
            (6u8, 7u8, 13u8)
        } else {
            (248u8, 250u8, 252u8)
        };
        for dy in 0..cell_px {
            for dx in 0..cell_px {
                let on_edge = dx == 0 || dy == 0 || dx == cell_px - 1 || dy == cell_px - 1;
                let on_inner = dx == 1 || dy == 1 || dx == cell_px - 2 || dy == cell_px - 2;
                if on_edge || on_inner {
                    let (rr, rg, rb) = if on_edge {
                        theme::ACCENT_GOLD_RGB
                    } else {
                        inner_reticle
                    };
                    let idx = (((cy0 + dy) * lw + (cx0 + dx)) * 4) as usize;
                    pixels[idx] = rb;
                    pixels[idx + 1] = rg;
                    pixels[idx + 2] = rr;
                    pixels[idx + 3] = 255;
                }
            }
        }

        // Swatch rounded pill + readout section
        let info_top = gy0 + grid_px + scale_px(12, dpi);
        let sw_x = pad_x;
        let sw_y = info_top;
        let sw_s = scale_px(38, dpi);
        let sw_rad = scale_px(8, dpi) as f32;
        let sw_hw = sw_s as f32 * 0.5;
        for dy in 0..sw_s {
            let py = (dy as f32 + 0.5 - sw_hw).abs() - (sw_hw - sw_rad);
            for dx in 0..sw_s {
                let px = (dx as f32 + 0.5 - sw_hw).abs() - (sw_hw - sw_rad);
                let dist = (px.max(0.0).hypot(py.max(0.0)) + px.max(py).min(0.0)) - sw_rad;
                if dist <= 0.5 {
                    let idx = (((sw_y + dy) * lw + (sw_x + dx)) * 4) as usize;
                    if dist > -1.3 {
                        pixels[idx] = theme::BORDER_STRONG_RGB.2;
                        pixels[idx + 1] = theme::BORDER_STRONG_RGB.1;
                        pixels[idx + 2] = theme::BORDER_STRONG_RGB.0;
                        pixels[idx + 3] = 255;
                    } else {
                        pixels[idx] = b;
                        pixels[idx + 1] = g;
                        pixels[idx + 2] = r;
                        pixels[idx + 3] = 255;
                    }
                }
            }
        }

        let _ = SetBkMode(mem_dc, TRANSPARENT);
        let f_hex = theme::create_mono_font(scale_px(16, dpi), WEIGHT_BOLD);
        let f_sub = theme::create_mono_font(scale_px(11, dpi), WEIGHT_NORMAL);
        let f_hint = theme::create_ui_font(scale_px(10, dpi), WEIGHT_SEMIBOLD);

        let old_font = SelectObject(mem_dc, f_hex);
        SetTextColor(mem_dc, theme::INK_PRIMARY);
        let text_x = sw_x + sw_s + scale_px(10, dpi);
        let mut r_hex = RECT {
            left: text_x,
            top: sw_y - scale_px(1, dpi),
            right: lw - scale_px(46, dpi),
            bottom: sw_y + scale_px(20, dpi),
        };
        draw_text_str(
            mem_dc,
            &hex,
            &mut r_hex,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );

        // Zoom badge on right of HEX
        SelectObject(mem_dc, f_hint);
        let z_rect = RECT {
            left: lw - pad_x - scale_px(32, dpi),
            top: sw_y + scale_px(1, dpi),
            right: lw - pad_x,
            bottom: sw_y + scale_px(19, dpi),
        };
        theme::draw_pill_button(
            mem_dc,
            z_rect,
            scale_px(6, dpi),
            zoom_label,
            theme::ACCENT_GOLD_MUTED,
            theme::ACCENT_GOLD,
            theme::ACCENT_GOLD,
        );

        // RGB line
        SelectObject(mem_dc, f_sub);
        SetTextColor(mem_dc, theme::INK_SECONDARY);
        let mut r_rgb = RECT {
            left: text_x,
            top: sw_y + scale_px(20, dpi),
            right: lw - pad_x,
            bottom: sw_y + sw_s,
        };
        draw_text_str(
            mem_dc,
            &rgb_str,
            &mut r_rgb,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );

        // HSL left + (x, y) coords right
        let meta_y = sw_y + sw_s + scale_px(7, dpi);
        let meta_h = scale_px(18, dpi);
        SetTextColor(mem_dc, theme::INK_MUTED);
        let mut r_hsl = RECT {
            left: pad_x,
            top: meta_y,
            right: lw - scale_px(86, dpi),
            bottom: meta_y + meta_h,
        };
        draw_text_str(
            mem_dc,
            &hsl_str,
            &mut r_hsl,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );

        SetTextColor(mem_dc, theme::INK_FAINT);
        let mut r_xy = RECT {
            left: lw - scale_px(92, dpi),
            top: meta_y,
            right: lw - pad_x,
            bottom: meta_y + meta_h,
        };
        draw_text_str(
            mem_dc,
            &coords_str,
            &mut r_xy,
            DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );

        // Subtle footer shortcut hint (well clear of HSL/coords row)
        SelectObject(mem_dc, f_hint);
        SetTextColor(mem_dc, theme::INK_FAINT);
        let mut r_hint = RECT {
            left: pad_x,
            top: lh - scale_px(24, dpi),
            right: lw - pad_x,
            bottom: lh - scale_px(8, dpi),
        };
        draw_text_str(
            mem_dc,
            "Click Pick  ·  Scroll Zoom  ·  Esc Cancel",
            &mut r_hint,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );

        restore_text_alpha(pixels, lw, lh, radius, 248);

        SelectObject(mem_dc, old_font);
        let _ = DeleteObject(f_hex);
        let _ = DeleteObject(f_sub);
        let _ = DeleteObject(f_hint);

        let pt_dst = POINT { x: lx, y: ly };
        let pt_src = POINT { x: 0, y: 0 };
        let size = SIZE { cx: lw, cy: lh };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let ulw_res = UpdateLayeredWindow(
            loupe,
            screen_dc,
            Some(&pt_dst),
            Some(&size),
            mem_dc,
            Some(&pt_src),
            COLORREF(0),
            Some(&blend),
            ULW_ALPHA,
        );

        SelectObject(mem_dc, old);
        let _ = DeleteObject(hbm);
        let _ = DeleteDC(mem_dc);
        ReleaseDC(HWND::default(), screen_dc);

        ulw_res.map_err(|e| format!("UpdateLayeredWindow(loupe) failed: {e}"))
    }
}

pub fn open_inspector_card(rgb: (u8, u8, u8), recent: Vec<String>, cx: i32, cy: i32) {
    if let Err(e) = open_inspector_card_checked(rgb, recent, cx, cy) {
        log::error(&format!("ColorPicker open_inspector_card failed: {e}"));
    }
}

fn open_inspector_card_checked(
    rgb: (u8, u8, u8),
    recent: Vec<String>,
    cx: i32,
    cy: i32,
) -> Result<HWND, String> {
    ensure_classes();
    close_card();

    let dpi = theme::point_dpi(cx, cy);
    let cw = scale_px(CARD_W_LOGICAL, dpi);
    let ch = scale_px(CARD_H_LOGICAL, dpi);
    let work = get_monitor_work_area_at(cx, cy);
    let (wx, wy) = work.clamp_rect(cx - cw / 2, cy - ch / 2, cw, ch);

    PICKER.with(|p| {
        let mut st = p.borrow_mut();
        st.card_dpi = dpi;
        st.card_rgb = rgb;
        st.card_base_rgb = rgb;
        st.selected_shade_idx = Some(2);
        st.card_recent = recent;
        st.copied_row = Some(0);
        st.hover_target = None;
        st.mouse_tracked = false;
    });

    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            CARD_CLASS,
            w!("Runa Color Picker"),
            WS_POPUP,
            wx,
            wy,
            cw,
            ch,
            HWND::default(),
            None,
            hinstance(),
            None,
        )
    }
    .map_err(|e| format!("CreateWindowExW(card) failed: {e}"))?;

    apply_dark_rounded_dwm(hwnd);
    PICKER.with(|p| {
        p.borrow_mut().card_hwnd = hwnd;
    });

    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetTimer(hwnd, COPY_FEEDBACK_TIMER, 1400, None);
    }
    Ok(hwnd)
}

fn close_button_rect(dpi: u32) -> RECT {
    let cw = scale_px(CARD_W_LOGICAL, dpi);
    RECT {
        left: cw - scale_px(40, dpi),
        top: scale_px(12, dpi),
        right: cw - scale_px(12, dpi),
        bottom: scale_px(40, dpi),
    }
}

fn pick_again_button_rect(dpi: u32) -> RECT {
    let cw = scale_px(CARD_W_LOGICAL, dpi);
    RECT {
        left: cw - scale_px(74, dpi),
        top: scale_px(12, dpi),
        right: cw - scale_px(46, dpi),
        bottom: scale_px(40, dpi),
    }
}

fn shade_rect(idx: usize, dpi: u32) -> RECT {
    let pad = scale_px(16, dpi);
    let gap = scale_px(6, dpi);
    let cw = scale_px(CARD_W_LOGICAL, dpi);
    let total_w = cw - pad * 2;
    let sw = (total_w - gap * 4) / 5;
    let x = pad + (idx as i32) * (sw + gap);
    let top = scale_px(96, dpi);
    RECT {
        left: x,
        top,
        right: x + sw,
        bottom: top + scale_px(26, dpi),
    }
}

fn format_row_rect(row: usize, dpi: u32) -> RECT {
    let cw = scale_px(CARD_W_LOGICAL, dpi);
    let pad = scale_px(16, dpi);
    let y = scale_px(134, dpi) + (row as i32) * scale_px(44, dpi);
    RECT {
        left: pad,
        top: y,
        right: cw - pad,
        bottom: y + scale_px(38, dpi),
    }
}

fn copy_button_rect(row: usize, dpi: u32) -> RECT {
    let rr = format_row_rect(row, dpi);
    let inset = scale_px(5, dpi);
    RECT {
        left: rr.right - scale_px(76, dpi),
        top: rr.top + inset,
        right: rr.right - inset,
        bottom: rr.bottom - inset,
    }
}

fn recent_swatch_rect(idx: usize, dpi: u32) -> RECT {
    let pad = scale_px(16, dpi);
    let cw = scale_px(CARD_W_LOGICAL, dpi);
    let gap = scale_px(6, dpi);
    let sw = (cw - pad * 2 - gap * 9) / 10;
    let x = pad + (idx as i32) * (sw + gap);
    let top = scale_px(352, dpi);
    RECT {
        left: x,
        top,
        right: x + sw,
        bottom: top + scale_px(28, dpi),
    }
}

fn rect_contains(r: RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

fn hit_test_card(x: i32, y: i32, recent_len: usize, dpi: u32) -> Option<CardHit> {
    if rect_contains(close_button_rect(dpi), x, y) {
        return Some(CardHit::Close);
    }
    if rect_contains(pick_again_button_rect(dpi), x, y) {
        return Some(CardHit::PickAgain);
    }
    for i in 0..5 {
        if rect_contains(shade_rect(i, dpi), x, y) {
            return Some(CardHit::Shade(i));
        }
    }
    for row in 0..4 {
        if rect_contains(format_row_rect(row, dpi), x, y) {
            return Some(CardHit::CopyRow(row));
        }
    }
    for i in 0..recent_len.min(10) {
        if rect_contains(recent_swatch_rect(i, dpi), x, y) {
            return Some(CardHit::Recent(i));
        }
    }
    None
}

fn copy_format_row(hwnd: HWND, row: usize) {
    let text = PICKER.with(|p| {
        let mut st = p.borrow_mut();
        st.copied_row = Some(row);
        let (r, g, b) = st.card_rgb;
        match row {
            0 => rgb_to_hex(r, g, b),
            1 => rgb_to_rgb_string(r, g, b),
            2 => rgb_to_hsl_string(r, g, b),
            _ => rgb_to_hsv_string(r, g, b),
        }
    });
    let _ = copy_text_to_clipboard(&text);
    unsafe {
        let _ = SetTimer(hwnd, COPY_FEEDBACK_TIMER, 1300, None);
        let _ = InvalidateRect(hwnd, None, false);
    }
}

unsafe extern "system" fn card_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match catch_unwind(AssertUnwindSafe(|| card_wnd_proc_inner(hwnd, msg, wparam, lparam))) {
        Ok(r) => r,
        Err(p) => {
            log::log_caught_panic("color_picker::card_wnd_proc", p.as_ref());
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
    }
}

unsafe fn card_wnd_proc_inner(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            let vk = wparam.0 as u16;
            if vk == VK_ESCAPE.0 {
                let _ = DestroyWindow(hwnd);
                return LRESULT(0);
            }
            if vk == b'1' as u16 {
                copy_format_row(hwnd, 0);
                return LRESULT(0);
            }
            if vk == b'2' as u16 {
                copy_format_row(hwnd, 1);
                return LRESULT(0);
            }
            if vk == b'3' as u16 {
                copy_format_row(hwnd, 2);
                return LRESULT(0);
            }
            if vk == b'4' as u16 {
                copy_format_row(hwnd, 3);
                return LRESULT(0);
            }
            if vk == b'P' as u16 {
                let hub = HWND(HUB_HWND.load(Ordering::Relaxed) as *mut _);
                let _ = DestroyWindow(hwnd);
                if !hub.0.is_null() {
                    let _ = PostMessageW(hub, WM_APP_COLOR_REPICK, WPARAM(0), LPARAM(0));
                }
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_MOUSEMOVE => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let (changed, need_track) = PICKER.with(|p| {
                let mut st = p.borrow_mut();
                let dpi = st.card_dpi.max(96);
                let nt = !st.mouse_tracked;
                st.mouse_tracked = true;
                let hit = hit_test_card(x, y, st.card_recent.len(), dpi);
                if hit != st.hover_target {
                    st.hover_target = hit;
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
            let changed = PICKER.with(|p| {
                let mut st = p.borrow_mut();
                st.mouse_tracked = false;
                if st.hover_target.is_some() {
                    st.hover_target = None;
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
            let over_btn = PICKER.with(|p| p.borrow().hover_target.is_some());
            let cursor = LoadCursorW(None, if over_btn { IDC_HAND } else { IDC_ARROW })
                .unwrap_or_default();
            SetCursor(cursor);
            LRESULT(1)
        }
        WM_LBUTTONDOWN => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let (action, dpi) = PICKER.with(|p| {
                let st = p.borrow();
                let d = st.card_dpi.max(96);
                (hit_test_card(x, y, st.card_recent.len(), d), d)
            });
            match action {
                Some(CardHit::Close) => {
                    let _ = DestroyWindow(hwnd);
                }
                Some(CardHit::PickAgain) => {
                    let hub = HWND(HUB_HWND.load(Ordering::Relaxed) as *mut _);
                    let _ = DestroyWindow(hwnd);
                    if !hub.0.is_null() {
                        let _ = PostMessageW(hub, WM_APP_COLOR_REPICK, WPARAM(0), LPARAM(0));
                    }
                }
                Some(CardHit::Shade(idx)) => {
                    let hex = PICKER.with(|p| {
                        let mut st = p.borrow_mut();
                        let shades = generate_shade_strip(
                            st.card_base_rgb.0,
                            st.card_base_rgb.1,
                            st.card_base_rgb.2,
                        );
                        let clamped = idx.min(4);
                        let chosen = shades[clamped];
                        st.card_rgb = chosen;
                        st.selected_shade_idx = Some(clamped);
                        st.copied_row = Some(0);
                        rgb_to_hex(chosen.0, chosen.1, chosen.2)
                    });
                    let _ = copy_text_to_clipboard(&hex);
                    let _ = SetTimer(hwnd, COPY_FEEDBACK_TIMER, 1300, None);
                    let _ = InvalidateRect(hwnd, None, false);
                }
                Some(CardHit::CopyRow(row)) => {
                    copy_format_row(hwnd, row);
                }
                Some(CardHit::Recent(idx)) => {
                    let picked = PICKER.with(|p| {
                        let mut st = p.borrow_mut();
                        let hex = st.card_recent.get(idx).cloned()?;
                        let rgb = parse_hex_rgb(&hex)?;
                        st.card_rgb = rgb;
                        st.card_base_rgb = rgb;
                        st.selected_shade_idx = Some(2);
                        st.copied_row = Some(0);
                        Some(hex)
                    });
                    if let Some(hex) = picked {
                        let _ = copy_text_to_clipboard(&hex);
                        let _ = SetTimer(hwnd, COPY_FEEDBACK_TIMER, 1300, None);
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
                None => {
                    if y < scale_px(86, dpi) {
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
        WM_TIMER => {
            if wparam.0 == COPY_FEEDBACK_TIMER {
                let _ = KillTimer(hwnd, COPY_FEEDBACK_TIMER);
                PICKER.with(|p| {
                    p.borrow_mut().copied_row = None;
                });
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_PAINT => {
            paint_inspector_card(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            PICKER.with(|p| {
                let mut st = p.borrow_mut();
                if st.card_hwnd == hwnd {
                    st.card_hwnd = HWND::default();
                    st.mouse_tracked = false;
                }
            });
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn paint_inspector_card(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = BeginPaint(hwnd, &mut ps);

    let (rgb, base_rgb, sel_shade, recent, copied_row, hover, dpi) = PICKER.with(|p| {
        let st = p.borrow();
        (
            st.card_rgb,
            st.card_base_rgb,
            st.selected_shade_idx,
            st.card_recent.clone(),
            st.copied_row,
            st.hover_target,
            st.card_dpi.max(96),
        )
    });
    let (r, g, b) = rgb;
    let cw = scale_px(CARD_W_LOGICAL, dpi);
    let ch = scale_px(CARD_H_LOGICAL, dpi);

    // Double-buffered paint surface (zero flicker)
    let mem_dc = CreateCompatibleDC(hdc);
    let mem_bm = CreateCompatibleBitmap(hdc, cw, ch);
    let old_bm = SelectObject(mem_dc, mem_bm);

    let full = RECT {
        left: 0,
        top: 0,
        right: cw,
        bottom: ch,
    };
    let bg_brush = CreateSolidBrush(theme::BG_SURFACE);
    FillRect(mem_dc, &full, bg_brush);
    let _ = DeleteObject(bg_brush);

    // Top color hero banner
    let banner_h = scale_px(86, dpi);
    let swatch_color = theme::rgb(r, g, b);
    let banner_brush = CreateSolidBrush(swatch_color);
    let banner = RECT {
        left: 0,
        top: 0,
        right: cw,
        bottom: banner_h,
    };
    FillRect(mem_dc, &banner, banner_brush);
    let _ = DeleteObject(banner_brush);

    let _ = SetBkMode(mem_dc, TRANSPARENT);
    let f_banner = theme::create_mono_font(scale_px(24, dpi), WEIGHT_BOLD);
    let f_badge = theme::create_mono_font(scale_px(11, dpi), WEIGHT_SEMIBOLD);
    let f_label = theme::create_ui_font(scale_px(12, dpi), WEIGHT_SEMIBOLD);
    let f_val = theme::create_mono_font(scale_px(14, dpi), WEIGHT_NORMAL);
    let f_hint = theme::create_ui_font(scale_px(11, dpi), WEIGHT_NORMAL);

    let dark_ink = contrast_text_is_dark(r, g, b);
    let banner_text_color = if dark_ink {
        theme::INK_ON_ACCENT
    } else {
        theme::INK_PRIMARY
    };
    let old_font = SelectObject(mem_dc, f_banner);
    SetTextColor(mem_dc, banner_text_color);
    let hex_str = rgb_to_hex(r, g, b);
    let mut r_banner_txt = RECT {
        left: scale_px(18, dpi),
        top: scale_px(12, dpi),
        right: cw - scale_px(86, dpi),
        bottom: scale_px(48, dpi),
    };
    draw_text_str(
        mem_dc,
        &hex_str,
        &mut r_banner_txt,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    // WCAG contrast badges in banner footer
    let ratio_light = wcag_contrast_ratio(rgb, (248, 250, 252));
    let ratio_dark = wcag_contrast_ratio(rgb, (6, 7, 13));
    let wcag_text = format!(
        "vs White {:.1}:1 {}  ·  vs Dark {:.1}:1 {}",
        ratio_light,
        wcag_grade(ratio_light),
        ratio_dark,
        wcag_grade(ratio_dark)
    );
    SelectObject(mem_dc, f_badge);
    let pill_bg = if dark_ink {
        theme::rgb(6, 7, 13)
    } else {
        theme::rgb(13, 15, 26)
    };
    let wcag_pill = RECT {
        left: scale_px(16, dpi),
        top: scale_px(53, dpi),
        right: cw - scale_px(16, dpi),
        bottom: scale_px(76, dpi),
    };
    theme::draw_pill_button(
        mem_dc,
        wcag_pill,
        scale_px(7, dpi),
        &wcag_text,
        pill_bg,
        theme::BORDER_STRONG,
        theme::INK_SECONDARY,
    );

    // Pick Again (Eyedropper) button on banner
    let pick_r = pick_again_button_rect(dpi);
    let pick_hover = hover == Some(CardHit::PickAgain);
    theme::draw_rounded_box(
        mem_dc,
        pick_r,
        scale_px(8, dpi),
        if pick_hover {
            theme::ACCENT_GOLD
        } else {
            theme::BG_SURFACE
        },
        if pick_hover {
            theme::ACCENT_GOLD
        } else {
            theme::BORDER_STRONG
        },
    );
    theme::draw_eyedropper_icon(
        mem_dc,
        pick_r,
        if pick_hover {
            theme::INK_ON_ACCENT
        } else {
            theme::INK_PRIMARY
        },
        scale_px(2, dpi).max(1),
    );

    // Close button on banner (crisp vector X)
    let close_r = close_button_rect(dpi);
    let close_hover = hover == Some(CardHit::Close);
    theme::draw_rounded_box(
        mem_dc,
        close_r,
        scale_px(8, dpi),
        if close_hover {
            theme::STATUS_DANGER
        } else {
            theme::BG_SURFACE
        },
        if close_hover {
            theme::STATUS_DANGER
        } else {
            theme::BORDER_STRONG
        },
    );
    theme::draw_close_icon(
        mem_dc,
        close_r,
        theme::INK_PRIMARY,
        scale_px(2, dpi).max(1),
    );

    // 5-Step Tint / Shade Strip
    let shades = generate_shade_strip(base_rgb.0, base_rgb.1, base_rgb.2);
    for (idx, sc) in shades.iter().enumerate() {
        let sr = shade_rect(idx, dpi);
        let is_selected = sel_shade == Some(idx);
        let is_hover = hover == Some(CardHit::Shade(idx));
        let border = if is_selected {
            theme::ACCENT_GOLD
        } else if is_hover {
            theme::INK_PRIMARY
        } else {
            theme::BORDER_SUBTLE
        };
        let b = CreateSolidBrush(theme::rgb(sc.0, sc.1, sc.2));
        let p = CreatePen(PS_SOLID, if is_selected { 2 } else { 1 }, border);
        let ob = SelectObject(mem_dc, b);
        let op = SelectObject(mem_dc, p);
        let rad = scale_px(7, dpi);
        let _ = RoundRect(mem_dc, sr.left, sr.top, sr.right, sr.bottom, rad, rad);
        SelectObject(mem_dc, ob);
        SelectObject(mem_dc, op);
        let _ = DeleteObject(b);
        let _ = DeleteObject(p);
    }

    // 4 Format rows: HEX, RGB, HSL, HSV
    let rows = [
        ("HEX", hex_str),
        ("RGB", rgb_to_rgb_string(r, g, b)),
        ("HSL", rgb_to_hsl_string(r, g, b)),
        ("HSV", rgb_to_hsv_string(r, g, b)),
    ];
    for (idx, (label, val)) in rows.iter().enumerate() {
        let rr = format_row_rect(idx, dpi);
        let is_copied = copied_row == Some(idx);
        let is_hover = hover == Some(CardHit::CopyRow(idx));
        let row_fill = if is_hover {
            theme::BG_HOVER
        } else {
            theme::BG_ELEVATED
        };
        let row_border = if is_copied {
            theme::STATUS_LIVE
        } else if is_hover {
            theme::ACCENT_GOLD
        } else {
            theme::BORDER_SUBTLE
        };
        theme::draw_rounded_box(mem_dc, rr, scale_px(8, dpi), row_fill, row_border);

        SelectObject(mem_dc, f_label);
        SetTextColor(mem_dc, theme::INK_MUTED);
        let mut rl = RECT {
            left: rr.left + scale_px(12, dpi),
            top: rr.top,
            right: rr.left + scale_px(52, dpi),
            bottom: rr.bottom,
        };
        draw_text_str(
            mem_dc,
            label,
            &mut rl,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );

        SelectObject(mem_dc, f_val);
        SetTextColor(mem_dc, theme::INK_PRIMARY);
        let mut rv = RECT {
            left: rr.left + scale_px(56, dpi),
            top: rr.top,
            right: rr.right - scale_px(82, dpi),
            bottom: rr.bottom,
        };
        draw_text_str(
            mem_dc,
            val,
            &mut rv,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );

        let btn_r = copy_button_rect(idx, dpi);
        let (btn_bg, btn_border, btn_fg, btn_label) = if is_copied {
            (
                theme::STATUS_LIVE,
                theme::STATUS_LIVE,
                theme::INK_ON_ACCENT,
                "Copied",
            )
        } else if is_hover {
            (
                theme::ACCENT_GOLD,
                theme::ACCENT_GOLD,
                theme::INK_ON_ACCENT,
                "Copy",
            )
        } else {
            (
                theme::BG_SURFACE,
                theme::BORDER_STRONG,
                theme::INK_SECONDARY,
                "Copy",
            )
        };
        SelectObject(mem_dc, f_label);
        theme::draw_pill_button(
            mem_dc,
            btn_r,
            scale_px(6, dpi),
            btn_label,
            btn_bg,
            btn_border,
            btn_fg,
        );
    }

    // Recent colors header + swatches
    SelectObject(mem_dc, f_label);
    SetTextColor(mem_dc, theme::INK_MUTED);
    let mut r_rec = RECT {
        left: scale_px(16, dpi),
        top: scale_px(322, dpi),
        right: cw - scale_px(16, dpi),
        bottom: scale_px(344, dpi),
    };
    draw_text_str(
        mem_dc,
        "Recent History",
        &mut r_rec,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    for (idx, hex) in recent.iter().take(10).enumerate() {
        let Some((sr, sg, sb)) = parse_hex_rgb(hex) else {
            continue;
        };
        let sr_rect = recent_swatch_rect(idx, dpi);
        let is_hover = hover == Some(CardHit::Recent(idx));
        let is_cur = (sr, sg, sb) == rgb;
        let border_col = if is_hover {
            theme::INK_PRIMARY
        } else if is_cur {
            theme::ACCENT_GOLD
        } else {
            theme::BORDER_STRONG
        };
        let s_brush = CreateSolidBrush(theme::rgb(sr, sg, sb));
        let s_pen = CreatePen(PS_SOLID, if is_cur || is_hover { 2 } else { 1 }, border_col);
        let ob = SelectObject(mem_dc, s_brush);
        let op = SelectObject(mem_dc, s_pen);
        let rad = scale_px(7, dpi);
        let _ = RoundRect(
            mem_dc,
            sr_rect.left,
            sr_rect.top,
            sr_rect.right,
            sr_rect.bottom,
            rad,
            rad,
        );
        SelectObject(mem_dc, ob);
        SelectObject(mem_dc, op);
        let _ = DeleteObject(s_brush);
        let _ = DeleteObject(s_pen);
    }

    // Footer keyboard hints
    SelectObject(mem_dc, f_hint);
    SetTextColor(mem_dc, theme::INK_FAINT);
    let mut r_footer = RECT {
        left: scale_px(16, dpi),
        top: ch - scale_px(34, dpi),
        right: cw - scale_px(16, dpi),
        bottom: ch - scale_px(10, dpi),
    };
    draw_text_str(
        mem_dc,
        "1-4 Copy Format  ·  P Pick Again  ·  Esc Close",
        &mut r_footer,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    // Subtle 1px outer frame
    let frame_pen = CreatePen(PS_SOLID, 1, theme::BORDER_STRONG);
    let null_brush = GetStockObject(NULL_BRUSH);
    let ob = SelectObject(mem_dc, null_brush);
    let op = SelectObject(mem_dc, frame_pen);
    let _ = Rectangle(mem_dc, 0, 0, cw, ch);
    SelectObject(mem_dc, ob);
    SelectObject(mem_dc, op);
    let _ = DeleteObject(frame_pen);

    SelectObject(mem_dc, old_font);
    let _ = DeleteObject(f_banner);
    let _ = DeleteObject(f_badge);
    let _ = DeleteObject(f_label);
    let _ = DeleteObject(f_val);
    let _ = DeleteObject(f_hint);

    let _ = BitBlt(hdc, 0, 0, cw, ch, mem_dc, 0, 0, SRCCOPY);
    SelectObject(mem_dc, old_bm);
    let _ = DeleteObject(mem_bm);
    let _ = DeleteDC(mem_dc);

    let _ = EndPaint(hwnd, &ps);
}

unsafe extern "system" fn loupe_wnd_proc(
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
            log::log_caught_panic("color_picker::loupe_wnd_proc", p.as_ref());
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
    }
}

unsafe extern "system" fn mouse_ll_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match catch_unwind(AssertUnwindSafe(|| {
        if code >= 0 {
            let hub = HWND(HUB_HWND.load(Ordering::Relaxed) as *mut _);
            match wparam.0 as u32 {
                WM_MOUSEMOVE => {
                    if !MOVE_PENDING.swap(true, Ordering::AcqRel) && !hub.0.is_null() {
                        let _ = PostMessageW(hub, WM_APP_COLOR_MOVE, WPARAM(0), LPARAM(0));
                    }
                }
                WM_MOUSEWHEEL => {
                    if lparam.0 != 0 && !hub.0.is_null() {
                        let ms = &*(lparam.0 as *const MSLLHOOKSTRUCT);
                        let wheel_delta = ((ms.mouseData >> 16) as u16 as i16) as i32;
                        let _ = PostMessageW(
                            hub,
                            WM_APP_COLOR_ZOOM,
                            WPARAM(if wheel_delta >= 0 { 1 } else { 0 }),
                            LPARAM(0),
                        );
                        return LRESULT(1);
                    }
                }
                WM_LBUTTONDOWN => {
                    let (cx, cy) = get_cursor_pos();
                    PICK_X.store(cx, Ordering::SeqCst);
                    PICK_Y.store(cy, Ordering::SeqCst);
                    PICK_HAS_COORDS.store(true, Ordering::SeqCst);
                    PICK_DOWN_ARMED.store(true, Ordering::SeqCst);
                    return LRESULT(1);
                }
                WM_LBUTTONUP => {
                    if PICK_DOWN_ARMED.swap(false, Ordering::SeqCst) {
                        if !hub.0.is_null() {
                            let _ = PostMessageW(hub, WM_APP_COLOR_PICK, WPARAM(0), LPARAM(0));
                        }
                        return LRESULT(1);
                    }
                }
                WM_RBUTTONDOWN => {
                    CANCEL_DOWN_ARMED.store(true, Ordering::SeqCst);
                    return LRESULT(1);
                }
                WM_RBUTTONUP => {
                    if CANCEL_DOWN_ARMED.swap(false, Ordering::SeqCst) {
                        if !hub.0.is_null() {
                            let _ = PostMessageW(hub, WM_APP_COLOR_CANCEL, WPARAM(0), LPARAM(0));
                        }
                        return LRESULT(1);
                    }
                }
                _ => {}
            }
        }
        CallNextHookEx(None, code, wparam, lparam)
    })) {
        Ok(r) => r,
        Err(p) => {
            log::log_caught_panic("color_picker::mouse_ll_proc", p.as_ref());
            CallNextHookEx(None, code, wparam, lparam)
        }
    }
}

unsafe extern "system" fn kbd_ll_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match catch_unwind(AssertUnwindSafe(|| {
        if code >= 0 && (wparam.0 as u32 == WM_KEYDOWN || wparam.0 as u32 == WM_SYSKEYDOWN) {
            let kb = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
            let vk = kb.vkCode as u16;
            let hub = HWND(HUB_HWND.load(Ordering::Relaxed) as *mut _);
            if vk == VK_ESCAPE.0 || vk == VK_RBUTTON.0 {
                if !hub.0.is_null() {
                    let _ = PostMessageW(hub, WM_APP_COLOR_CANCEL, WPARAM(0), LPARAM(0));
                }
                return LRESULT(1);
            }
            if vk == VK_RETURN.0 || vk == VK_SPACE.0 {
                let (cx, cy) = get_cursor_pos();
                PICK_X.store(cx, Ordering::SeqCst);
                PICK_Y.store(cy, Ordering::SeqCst);
                PICK_HAS_COORDS.store(true, Ordering::SeqCst);
                if !hub.0.is_null() {
                    let _ = PostMessageW(hub, WM_APP_COLOR_PICK, WPARAM(0), LPARAM(0));
                }
                return LRESULT(1);
            }
            if vk == VK_LEFT.0 || vk == VK_RIGHT.0 || vk == VK_UP.0 || vk == VK_DOWN.0 {
                let (cx, cy) = get_cursor_pos();
                let nx = if vk == VK_LEFT.0 {
                    cx - 1
                } else if vk == VK_RIGHT.0 {
                    cx + 1
                } else {
                    cx
                };
                let ny = if vk == VK_UP.0 {
                    cy - 1
                } else if vk == VK_DOWN.0 {
                    cy + 1
                } else {
                    cy
                };
                let _ = SetCursorPos(nx, ny);
                if !MOVE_PENDING.swap(true, Ordering::AcqRel) && !hub.0.is_null() {
                    let _ = PostMessageW(hub, WM_APP_COLOR_MOVE, WPARAM(0), LPARAM(0));
                }
                return LRESULT(1);
            }
            if vk == VK_LBUTTON.0 {
                return LRESULT(1);
            }
        }
        CallNextHookEx(None, code, wparam, lparam)
    })) {
        Ok(r) => r,
        Err(p) => {
            log::log_caught_panic("color_picker::kbd_ll_proc", p.as_ref());
            CallNextHookEx(None, code, wparam, lparam)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_and_rgb_conversions_are_exact() {
        assert_eq!(rgb_to_hex(255, 105, 180), "#FF69B4");
        assert_eq!(parse_hex_rgb("#ff69b4"), Some((255, 105, 180)));
        assert_eq!(parse_hex_rgb("000000"), Some((0, 0, 0)));
        assert_eq!(parse_hex_rgb("invalid"), None);
        assert_eq!(rgb_to_rgb_string(255, 105, 180), "rgb(255, 105, 180)");
    }

    #[test]
    fn hsl_and_hsv_conversions_match_standard_reference_values() {
        assert_eq!(rgb_to_hsl(255, 0, 0), (0, 100, 50));
        assert_eq!(rgb_to_hsl(0, 255, 0), (120, 100, 50));
        assert_eq!(rgb_to_hsl(0, 0, 255), (240, 100, 50));
        assert_eq!(rgb_to_hsl(255, 255, 255), (0, 0, 100));
        assert_eq!(rgb_to_hsl(0, 0, 0), (0, 0, 0));
        assert_eq!(rgb_to_hsl_string(255, 105, 180), "hsl(330, 100%, 71%)");

        assert_eq!(rgb_to_hsv(255, 0, 0), (0, 100, 100));
        assert_eq!(rgb_to_hsv(0, 255, 0), (120, 100, 100));
        assert_eq!(rgb_to_hsv(251, 191, 36), (43, 86, 98));
        assert_eq!(rgb_to_hsv_string(251, 191, 36), "hsv(43, 86%, 98%)");
    }

    #[test]
    fn wcag_contrast_and_shade_strip_work_accurately() {
        assert!(contrast_text_is_dark(255, 255, 255));
        assert!(contrast_text_is_dark(251, 191, 36));
        assert!(!contrast_text_is_dark(6, 7, 13));
        assert!(!contrast_text_is_dark(30, 60, 160));

        let ratio_bw = wcag_contrast_ratio((255, 255, 255), (0, 0, 0));
        assert!((ratio_bw - 21.0).abs() < 0.01);
        assert_eq!(wcag_grade(ratio_bw), "AAA");

        let shades = generate_shade_strip(251, 191, 36);
        assert_eq!(shades[2], (251, 191, 36));
        assert!(shades[0].0 < shades[1].0 && shades[1].0 < shades[2].0);
        assert!(shades[4].2 > shades[3].2 && shades[3].2 > shades[2].2);
    }
}
