use crate::log;
use crate::theme;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{
    GlobalFree, COLORREF, HGLOBAL, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM,
};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject,
    DrawTextW, GetDC, GetMonitorInfoW, MonitorFromPoint, MonitorFromWindow, ReleaseDC,
    SelectObject, SetBkMode, SetTextColor, AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS,
    DIB_RGB_COLORS, DRAW_TEXT_FORMAT, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE,
    DT_VCENTER, FF_DONTCARE, FW_NORMAL, FW_SEMIBOLD, HBITMAP, HDC, MONITORINFO,
    MONITOR_DEFAULTTONEAREST, OUT_DEFAULT_PRECIS, SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Diagnostics::Debug::MessageBeep;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::ProcessStatus::{
    K32EmptyWorkingSet, K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
};
use windows::Win32::System::SystemInformation::{GetLocalTime, GetSystemTime};
use windows::Win32::System::Threading::GetCurrentProcess;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, TrackMouseEvent, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP,
    TME_LEAVE, TRACKMOUSEEVENT, VIRTUAL_KEY,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetCursorPos,
    GetSystemMetrics, IsWindow, KillTimer, PeekMessageW, RegisterClassExW, SetTimer, ShowWindow,
    TranslateMessage, UpdateLayeredWindow, CS_HREDRAW, CS_VREDRAW, MB_ICONASTERISK, MB_OK, MSG,
    PM_REMOVE, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
    SW_SHOWNOACTIVATE, ULW_ALPHA, WM_DESTROY, WM_NCCREATE, WM_TIMER, WNDCLASSEXW, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

const CF_UNICODETEXT: u32 = 13;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirtualRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl VirtualRect {
    pub const fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub const fn right(&self) -> i32 {
        self.x.saturating_add(self.width)
    }

    pub const fn bottom(&self) -> i32 {
        self.y.saturating_add(self.height)
    }

    pub const fn is_empty(&self) -> bool {
        self.width <= 0 || self.height <= 0
    }

    pub fn from_rect(r: RECT) -> Self {
        Self {
            x: r.left,
            y: r.top,
            width: (r.right - r.left).max(0),
            height: (r.bottom - r.top).max(0),
        }
    }

    #[cfg(test)]
    pub fn contains_point(&self, px: i32, py: i32) -> bool {
        px >= self.x && px < self.right() && py >= self.y && py < self.bottom()
    }

    pub fn clamp_point(&self, px: i32, py: i32) -> (i32, i32) {
        if self.is_empty() {
            return (self.x, self.y);
        }
        let cx = px.clamp(self.x, self.right() - 1);
        let cy = py.clamp(self.y, self.bottom() - 1);
        (cx, cy)
    }

    pub fn clamp_rect(&self, rx: i32, ry: i32, rw: i32, rh: i32) -> (i32, i32) {
        let max_x = (self.right() - rw).max(self.x);
        let max_y = (self.bottom() - rh).max(self.y);
        (rx.clamp(self.x, max_x), ry.clamp(self.y, max_y))
    }

    pub fn normalize_drag(
        x1: i32,
        y1: i32,
        x2: i32,
        y2: i32,
        bounds: VirtualRect,
        min_dim: i32,
    ) -> Option<VirtualRect> {
        if bounds.is_empty() {
            return None;
        }
        let left = x1.min(x2).clamp(bounds.x, bounds.right());
        let right = x1.max(x2).clamp(bounds.x, bounds.right());
        let top = y1.min(y2).clamp(bounds.y, bounds.bottom());
        let bottom = y1.max(y2).clamp(bounds.y, bounds.bottom());
        let w = right - left;
        let h = bottom - top;
        if w < min_dim || h < min_dim {
            return None;
        }
        Some(VirtualRect::new(left, top, w, h))
    }
}

pub struct ScreenCapture {
    pub rect: VirtualRect,
    pub bgra: Vec<u8>,
}

impl ScreenCapture {
    pub fn pixel_rgb(&self, local_x: i32, local_y: i32) -> Option<(u8, u8, u8)> {
        if local_x < 0
            || local_y < 0
            || local_x >= self.rect.width
            || local_y >= self.rect.height
        {
            return None;
        }
        let idx = ((local_y as usize) * (self.rect.width as usize) + (local_x as usize)) * 4;
        if idx + 3 >= self.bgra.len() {
            return None;
        }
        let b = self.bgra[idx];
        let g = self.bgra[idx + 1];
        let r = self.bgra[idx + 2];
        Some((r, g, b))
    }
}

pub fn to_wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

pub fn from_wide_slice(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

pub fn draw_text_str(hdc: HDC, text: &str, rect: &mut RECT, flags: DRAW_TEXT_FORMAT) {
    if text.is_empty() || rect.right <= rect.left || rect.bottom <= rect.top {
        return;
    }
    // Always allocate a NUL-terminated buffer so USER32 DrawTextW/DrawTextExW never
    // dereferences Rust's dangling NonNull::dangling() (0x2) on empty slices or scans past end.
    let mut wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let char_len = wide.len().saturating_sub(1);
    if char_len == 0 {
        return;
    }
    unsafe {
        let _ = DrawTextW(hdc, &mut wide[..char_len], rect, flags);
    }
}

pub fn pump_pending_messages() {
    let mut msg = MSG::default();
    unsafe {
        while PeekMessageW(&mut msg, HWND::default(), 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

pub const MASK_EXTRA_INFO: usize = 0x5255_4E41; // "RUNA" tag so WH_KEYBOARD_LL ignores only our own mask injection

pub fn suppress_win_key_start_menu() {
    // Classic 0xE8 unassigned mask-key injection so consuming Win+* in WH_KEYBOARD_LL never triggers Start menu on Win key-up.
    let inputs = [
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(0xE8),
                    dwExtraInfo: MASK_EXTRA_INFO,
                    ..Default::default()
                },
            },
        },
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(0xE8),
                    dwFlags: KEYEVENTF_KEYUP,
                    dwExtraInfo: MASK_EXTRA_INFO,
                    ..Default::default()
                },
            },
        },
    ];
    unsafe {
        let _ = SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

pub fn self_test_draw_text_empty_safe() -> Result<(), String> {
    unsafe {
        let screen_dc = GetDC(HWND::default());
        if screen_dc.is_invalid() {
            return Err("GetDC failed".to_string());
        }
        let mem_dc = CreateCompatibleDC(screen_dc);
        if mem_dc.is_invalid() {
            ReleaseDC(HWND::default(), screen_dc);
            return Err("CreateCompatibleDC failed".to_string());
        }
        let Ok((hbm, _bits)) = create_top_down_dib(screen_dc, 128, 32) else {
            let _ = DeleteDC(mem_dc);
            ReleaseDC(HWND::default(), screen_dc);
            return Err("create_top_down_dib failed".to_string());
        };
        let old = SelectObject(mem_dc, hbm);
        let mut r = RECT {
            left: 0,
            top: 0,
            right: 128,
            bottom: 32,
        };
        draw_text_str(
            mem_dc,
            "",
            &mut r,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
        draw_text_str(
            mem_dc,
            "Regression test: empty & ellipsis safe",
            &mut r,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
        SelectObject(mem_dc, old);
        let _ = DeleteObject(hbm);
        let _ = DeleteDC(mem_dc);
        ReleaseDC(HWND::default(), screen_dc);
    }
    Ok(())
}

pub fn hinstance() -> HINSTANCE {
    unsafe { GetModuleHandleW(None).unwrap_or_default().into() }
}

pub fn get_virtual_screen_rect() -> VirtualRect {
    unsafe {
        let x = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let y = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let width = GetSystemMetrics(SM_CXVIRTUALSCREEN);
        let height = GetSystemMetrics(SM_CYVIRTUALSCREEN);
        VirtualRect::new(x, y, width, height)
    }
}

pub fn get_cursor_pos() -> (i32, i32) {
    let mut pt = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut pt);
    }
    (pt.x, pt.y)
}

pub fn get_monitor_work_area_at(x: i32, y: i32) -> VirtualRect {
    get_monitor_bounds_at_point(x, y).1
}

pub fn get_monitor_bounds_at_point(x: i32, y: i32) -> (VirtualRect, VirtualRect) {
    unsafe {
        let hmon = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(hmon, &mut info).as_bool() {
            (
                VirtualRect::from_rect(info.rcMonitor),
                VirtualRect::from_rect(info.rcWork),
            )
        } else {
            let v = get_virtual_screen_rect();
            (v, v)
        }
    }
}

pub fn get_monitor_bounds_at_hwnd(hwnd: HWND) -> (VirtualRect, VirtualRect) {
    unsafe {
        let hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(hmon, &mut info).as_bool() {
            (
                VirtualRect::from_rect(info.rcMonitor),
                VirtualRect::from_rect(info.rcWork),
            )
        } else {
            let v = get_virtual_screen_rect();
            (v, v)
        }
    }
}

pub fn create_top_down_dib(hdc: HDC, width: i32, height: i32) -> Result<(HBITMAP, *mut u8), String> {
    if width <= 0 || height <= 0 {
        return Err("invalid DIB dimensions".to_string());
    }
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
    let hbm = unsafe { CreateDIBSection(hdc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) }
        .map_err(|e| format!("CreateDIBSection failed: {e}"))?;
    if bits.is_null() {
        unsafe {
            let _ = DeleteObject(hbm);
        }
        return Err("CreateDIBSection returned null pixel buffer".to_string());
    }
    Ok((hbm, bits as *mut u8))
}

pub fn capture_rect(rect: VirtualRect) -> Result<ScreenCapture, String> {
    if rect.is_empty() {
        return Err("empty capture rect".to_string());
    }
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

        let (hbm, bits) = match create_top_down_dib(screen_dc, rect.width, rect.height) {
            Ok(v) => v,
            Err(e) => {
                let _ = DeleteDC(mem_dc);
                ReleaseDC(HWND::default(), screen_dc);
                return Err(e);
            }
        };

        let old = SelectObject(mem_dc, hbm);
        let blt_res = BitBlt(
            mem_dc,
            0,
            0,
            rect.width,
            rect.height,
            screen_dc,
            rect.x,
            rect.y,
            SRCCOPY,
        );

        let byte_len = (rect.width as usize) * (rect.height as usize) * 4;
        let mut bgra = vec![0u8; byte_len];
        if blt_res.is_ok() {
            std::ptr::copy_nonoverlapping(bits, bgra.as_mut_ptr(), byte_len);
            for px in bgra.chunks_exact_mut(4) {
                px[3] = 255;
            }
        }

        SelectObject(mem_dc, old);
        let _ = DeleteObject(hbm);
        let _ = DeleteDC(mem_dc);
        ReleaseDC(HWND::default(), screen_dc);

        if let Err(e) = blt_res {
            return Err(format!("BitBlt failed: {e}"));
        }

        Ok(ScreenCapture { rect, bgra })
    }
}

pub fn sample_pixel_rgb(x: i32, y: i32) -> Option<(u8, u8, u8)> {
    let (cx, cy) = get_virtual_screen_rect().clamp_point(x, y);
    let cap = capture_rect(VirtualRect::new(cx, cy, 1, 1)).ok()?;
    cap.pixel_rgb(0, 0)
}

pub fn copy_text_to_clipboard(text: &str) -> Result<(), String> {
    let wide = to_wide(text);
    let byte_len = wide.len() * std::mem::size_of::<u16>();

    unsafe {
        let mut opened = false;
        for _ in 0..8 {
            if OpenClipboard(HWND::default()).is_ok() {
                opened = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(12));
        }
        if !opened {
            return Err("OpenClipboard failed".to_string());
        }

        if let Err(e) = EmptyClipboard() {
            let _ = CloseClipboard();
            return Err(format!("EmptyClipboard failed: {e}"));
        }

        let hmem: HGLOBAL = match GlobalAlloc(GMEM_MOVEABLE, byte_len) {
            Ok(h) => h,
            Err(e) => {
                let _ = CloseClipboard();
                return Err(format!("GlobalAlloc failed: {e}"));
            }
        };

        let ptr = GlobalLock(hmem) as *mut u16;
        if ptr.is_null() {
            let _ = GlobalFree(hmem);
            let _ = CloseClipboard();
            return Err("GlobalLock failed".to_string());
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
        let _ = GlobalUnlock(hmem);

        let handle = windows::Win32::Foundation::HANDLE(hmem.0);
        if let Err(e) = SetClipboardData(CF_UNICODETEXT, handle) {
            let _ = GlobalFree(hmem);
            let _ = CloseClipboard();
            return Err(format!("SetClipboardData failed: {e}"));
        }

        let _ = CloseClipboard();
    }
    Ok(())
}

pub fn play_feedback_sound(pin: bool) {
    unsafe {
        let _ = MessageBeep(if pin { MB_OK } else { MB_ICONASTERISK });
    }
}

pub fn apply_dark_rounded_dwm(hwnd: HWND) {
    unsafe {
        let dark: u32 = 1;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark as *const u32 as *const _,
            std::mem::size_of::<u32>() as u32,
        );
        let corner = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &corner as *const _ as *const _,
            std::mem::size_of_val(&corner) as u32,
        );
        let border_col: u32 = theme::BORDER_STRONG.0;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            &border_col as *const u32 as *const _,
            std::mem::size_of::<u32>() as u32,
        );
    }
}

pub fn track_mouse_leave(hwnd: HWND) {
    let mut tme = TRACKMOUSEEVENT {
        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
        dwFlags: TME_LEAVE,
        hwndTrack: hwnd,
        dwHoverTime: 0,
    };
    unsafe {
        let _ = TrackMouseEvent(&mut tme);
    }
}

/// Computes the current Windows local UTC offset in seconds (negative west of UTC, positive east).
pub fn local_utc_offset_secs() -> i64 {
    let local = unsafe { GetLocalTime() };
    let utc = unsafe { GetSystemTime() };
    let local_days = days_from_civil(local.wYear as i64, local.wMonth as i64, local.wDay as i64);
    let utc_days = days_from_civil(utc.wYear as i64, utc.wMonth as i64, utc.wDay as i64);
    let local_secs = local_days * 86_400
        + local.wHour as i64 * 3600
        + local.wMinute as i64 * 60
        + local.wSecond as i64;
    let utc_secs = utc_days * 86_400
        + utc.wHour as i64 * 3600
        + utc.wMinute as i64 * 60
        + utc.wSecond as i64;
    // Round to nearest 15 minutes to avoid 1-second boundary drift between the two syscalls.
    let diff = local_secs - utc_secs;
    ((diff + if diff >= 0 { 450 } else { -450 }) / 900) * 900
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

pub fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (year, m, d)
}

pub fn format_system_time_local(time: Option<SystemTime>) -> String {
    let Some(t) = time else {
        return "-".to_string();
    };
    let Ok(dur) = t.duration_since(UNIX_EPOCH) else {
        return "-".to_string();
    };
    let local_secs = dur.as_secs() as i64 + local_utc_offset_secs();
    let days = local_secs.div_euclid(86_400);
    let rem = local_secs.rem_euclid(86_400);
    let hour = rem / 3600;
    let min = (rem % 3600) / 60;
    let (y, m, d) = civil_from_days(days);
    format!("{y:04}-{m:02}-{d:02} {hour:02}:{min:02}")
}

pub fn shell_open_path(path: &Path) {
    let verb = to_wide("open");
    let target = to_wide(&path.to_string_lossy());
    unsafe {
        let _ = ShellExecuteW(
            HWND::default(),
            PCWSTR(verb.as_ptr()),
            PCWSTR(target.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL,
        );
    }
}

pub fn get_process_working_set_bytes() -> u64 {
    let mut pmc = PROCESS_MEMORY_COUNTERS {
        cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        ..Default::default()
    };
    unsafe {
        if K32GetProcessMemoryInfo(
            GetCurrentProcess(),
            &mut pmc,
            std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        )
        .as_bool()
        {
            pmc.WorkingSetSize as u64
        } else {
            0
        }
    }
}

pub fn trim_working_set() {
    unsafe {
        let _ = K32EmptyWorkingSet(GetCurrentProcess());
    }
}

const OSD_CLASS_NAME: PCWSTR = w!("RunaToysOsdToast");
const OSD_TIMER_ID: usize = 9001;
static OSD_CLASS_REGISTERED: OnceLock<()> = OnceLock::new();
static LAST_OSD_HWND: AtomicIsize = AtomicIsize::new(0);

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ToastKind {
    Info,
    Success,
    Error,
}

#[allow(dead_code)]
pub fn show_osd_toast(title: &str, subtitle: &str) {
    show_osd_toast_styled(title, subtitle, ToastKind::Info);
}

pub fn show_osd_toast_styled(title: &str, subtitle: &str, kind: ToastKind) {
    OSD_CLASS_REGISTERED.get_or_init(|| unsafe {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(osd_wnd_proc),
            hInstance: hinstance(),
            lpszClassName: OSD_CLASS_NAME,
            ..Default::default()
        };
        let _ = RegisterClassExW(&wc);
    });

    // Replace any active toast so notifications never stack awkwardly.
    let prev = LAST_OSD_HWND.swap(0, Ordering::SeqCst);
    if prev != 0 {
        let prev_hwnd = HWND(prev as *mut _);
        unsafe {
            if IsWindow(prev_hwnd).as_bool() {
                let _ = DestroyWindow(prev_hwnd);
            }
        }
    }

    let (cx, cy) = get_cursor_pos();
    let dpi = theme::point_dpi(cx, cy);
    let width = theme::scale_px(360, dpi);
    let height = theme::scale_px(68, dpi);
    let margin_b = theme::scale_px(38, dpi);
    let work = get_monitor_work_area_at(cx, cy);
    let target_x = work.x + (work.width - width) / 2;
    let target_y = work.bottom() - height - margin_b;
    let (wx, wy) = work.clamp_rect(target_x, target_y, width, height);

    unsafe {
        let hwnd = match CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST,
            OSD_CLASS_NAME,
            w!(""),
            WS_POPUP,
            wx,
            wy,
            width,
            height,
            HWND::default(),
            None,
            hinstance(),
            None,
        ) {
            Ok(h) => h,
            Err(_) => return,
        };

        LAST_OSD_HWND.store(hwnd.0 as isize, Ordering::SeqCst);
        render_osd_surface(hwnd, wx, wy, width, height, dpi, title, subtitle, kind);
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let _ = SetTimer(hwnd, OSD_TIMER_ID, 2200, None);
    }
}

unsafe fn render_osd_surface(
    hwnd: HWND,
    wx: i32,
    wy: i32,
    w: i32,
    h: i32,
    dpi: u32,
    title: &str,
    subtitle: &str,
    kind: ToastKind,
) {
    let screen_dc = GetDC(HWND::default());
    if screen_dc.is_invalid() {
        return;
    }
    let mem_dc = CreateCompatibleDC(screen_dc);
    if mem_dc.is_invalid() {
        ReleaseDC(HWND::default(), screen_dc);
        return;
    }

    let Ok((hbm, bits)) = create_top_down_dib(screen_dc, w, h) else {
        let _ = DeleteDC(mem_dc);
        ReleaseDC(HWND::default(), screen_dc);
        return;
    };

    let old_bm = SelectObject(mem_dc, hbm);
    let pixels = std::slice::from_raw_parts_mut(bits, (w * h * 4) as usize);
    let radius = theme::scale_px(14, dpi);
    let (dot_r, dot_g, dot_b) = match kind {
        ToastKind::Success => theme::STATUS_LIVE_RGB,
        ToastKind::Info => theme::ACCENT_GOLD_RGB,
        ToastKind::Error => theme::STATUS_DANGER_RGB,
    };
    let border_rgba = match kind {
        ToastKind::Success => (52, 211, 153, 185),
        ToastKind::Info => (251, 191, 36, 185),
        ToastKind::Error => (244, 63, 94, 195),
    };
    draw_rounded_pill(
        pixels,
        w,
        h,
        radius,
        (
            theme::BG_SURFACE_RGB.0,
            theme::BG_SURFACE_RGB.1,
            theme::BG_SURFACE_RGB.2,
            246,
        ),
        border_rgba,
    );

    // Draw crisp anti-aliased status dot on the left
    let dot_cx = theme::scale_px(22, dpi) as f32;
    let dot_cy = (h as f32) * 0.5;
    let dot_rad = theme::scale_px(5, dpi) as f32;
    let min_x = ((dot_cx - dot_rad - 2.0).floor() as i32).max(0);
    let max_x = ((dot_cx + dot_rad + 2.0).ceil() as i32).min(w - 1);
    let min_y = ((dot_cy - dot_rad - 2.0).floor() as i32).max(0);
    let max_y = ((dot_cy + dot_rad + 2.0).ceil() as i32).min(h - 1);
    for y in min_y..=max_y {
        for x in min_x..=max_x {
            let d = ((x as f32 + 0.5 - dot_cx).hypot(y as f32 + 0.5 - dot_cy)) - dot_rad;
            if d <= 0.6 {
                let cov = (0.6 - d).clamp(0.0, 1.0);
                let idx = ((y * w + x) * 4) as usize;
                let bg_b = pixels[idx] as f32;
                let bg_g = pixels[idx + 1] as f32;
                let bg_r = pixels[idx + 2] as f32;
                pixels[idx] = (bg_b * (1.0 - cov) + dot_b as f32 * cov).round() as u8;
                pixels[idx + 1] = (bg_g * (1.0 - cov) + dot_g as f32 * cov).round() as u8;
                pixels[idx + 2] = (bg_r * (1.0 - cov) + dot_r as f32 * cov).round() as u8;
                pixels[idx + 3] = 250;
            }
        }
    }

    let _ = SetBkMode(mem_dc, TRANSPARENT);
    let title_font = CreateFontW(
        -theme::scale_px(15, dpi),
        0,
        0,
        0,
        FW_SEMIBOLD.0 as i32,
        0,
        0,
        0,
        0,
        OUT_DEFAULT_PRECIS.0 as u32,
        CLIP_DEFAULT_PRECIS.0 as u32,
        CLEARTYPE_QUALITY.0 as u32,
        FF_DONTCARE.0 as u32,
        w!("Segoe UI"),
    );
    let sub_font = CreateFontW(
        -theme::scale_px(12, dpi),
        0,
        0,
        0,
        FW_NORMAL.0 as i32,
        0,
        0,
        0,
        0,
        OUT_DEFAULT_PRECIS.0 as u32,
        CLIP_DEFAULT_PRECIS.0 as u32,
        CLEARTYPE_QUALITY.0 as u32,
        FF_DONTCARE.0 as u32,
        w!("Segoe UI"),
    );

    let text_left = theme::scale_px(38, dpi);
    let pad_r = theme::scale_px(16, dpi);
    let old_font = SelectObject(mem_dc, title_font);
    SetTextColor(mem_dc, theme::INK_PRIMARY);
    let mut r_title = RECT {
        left: text_left,
        top: theme::scale_px(11, dpi),
        right: w - pad_r,
        bottom: theme::scale_px(35, dpi),
    };
    draw_text_str(
        mem_dc,
        title,
        &mut r_title,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    SelectObject(mem_dc, sub_font);
    SetTextColor(mem_dc, theme::INK_SECONDARY);
    let mut r_sub = RECT {
        left: text_left,
        top: theme::scale_px(35, dpi),
        right: w - pad_r,
        bottom: h - theme::scale_px(10, dpi),
    };
    draw_text_str(
        mem_dc,
        subtitle,
        &mut r_sub,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    // GDI DrawText clears alpha channel on touched pixels; restore opaque alpha inside pill.
    restore_text_alpha(pixels, w, h, radius, 246);

    SelectObject(mem_dc, old_font);
    let _ = DeleteObject(title_font);
    let _ = DeleteObject(sub_font);

    let pt_dst = POINT { x: wx, y: wy };
    let pt_src = POINT { x: 0, y: 0 };
    let size = SIZE { cx: w, cy: h };
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    let _ = UpdateLayeredWindow(
        hwnd,
        screen_dc,
        Some(&pt_dst),
        Some(&size),
        mem_dc,
        Some(&pt_src),
        COLORREF(0),
        Some(&blend),
        ULW_ALPHA,
    );

    SelectObject(mem_dc, old_bm);
    let _ = DeleteObject(hbm);
    let _ = DeleteDC(mem_dc);
    ReleaseDC(HWND::default(), screen_dc);
}

pub fn draw_rounded_pill(
    bgra: &mut [u8],
    w: i32,
    h: i32,
    radius: i32,
    fill_rgba: (u8, u8, u8, u8),
    border_rgba: (u8, u8, u8, u8),
) {
    let r = radius.min(w / 2).min(h / 2) as f32;
    let hw = w as f32 * 0.5;
    let hh = h as f32 * 0.5;
    for y in 0..h {
        let py = (y as f32 + 0.5 - hh).abs() - (hh - r);
        for x in 0..w {
            let px = (x as f32 + 0.5 - hw).abs() - (hw - r);
            let dist = (px.max(0.0).hypot(py.max(0.0)) + px.max(py).min(0.0)) - r;
            let idx = ((y * w + x) * 4) as usize;
            if dist <= 0.5 {
                let edge_cov = (0.5 - dist).clamp(0.0, 1.0);
                let is_border = dist > -1.8;
                let (cr, cg, cb, ca) = if is_border { border_rgba } else { fill_rgba };
                let alpha = ((ca as f32) * edge_cov).round() as u8;
                let a = alpha as u16;
                bgra[idx] = ((cb as u16 * a) / 255) as u8;
                bgra[idx + 1] = ((cg as u16 * a) / 255) as u8;
                bgra[idx + 2] = ((cr as u16 * a) / 255) as u8;
                bgra[idx + 3] = alpha;
            } else {
                bgra[idx] = 0;
                bgra[idx + 1] = 0;
                bgra[idx + 2] = 0;
                bgra[idx + 3] = 0;
            }
        }
    }
}

pub fn restore_text_alpha(bgra: &mut [u8], w: i32, h: i32, radius: i32, min_alpha: u8) {
    let r = radius.min(w / 2).min(h / 2) as f32;
    let hw = w as f32 * 0.5;
    let hh = h as f32 * 0.5;
    for y in 0..h {
        let py = (y as f32 + 0.5 - hh).abs() - (hh - r);
        for x in 0..w {
            let px = (x as f32 + 0.5 - hw).abs() - (hw - r);
            let dist = (px.max(0.0).hypot(py.max(0.0)) + px.max(py).min(0.0)) - r;
            if dist < -2.0 {
                let idx = ((y * w + x) * 4) as usize;
                if bgra[idx + 3] < min_alpha {
                    bgra[idx + 3] = 255;
                }
            }
        }
    }
}

unsafe extern "system" fn osd_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match catch_unwind(AssertUnwindSafe(|| match msg {
        WM_NCCREATE => DefWindowProcW(hwnd, msg, wparam, lparam),
        WM_TIMER => {
            let _ = KillTimer(hwnd, OSD_TIMER_ID);
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            let _ = LAST_OSD_HWND.compare_exchange(
                hwnd.0 as isize,
                0,
                Ordering::SeqCst,
                Ordering::Relaxed,
            );
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    })) {
        Ok(r) => r,
        Err(p) => {
            log::log_caught_panic("osd_wnd_proc", p.as_ref());
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn virtual_rect_handles_negative_secondary_monitor_coords() {
        // Dual monitor setup: secondary portrait left (-2160, -386, 1440x2560) + primary (0, 0, 2560x1440)
        let vscreen = VirtualRect::new(-2160, -386, 4720, 2560);
        assert!(vscreen.contains_point(-2160, -386));
        assert!(vscreen.contains_point(-1000, 500));
        assert!(vscreen.contains_point(2559, 1439));
        assert!(!vscreen.contains_point(-2161, 0));

        assert_eq!(vscreen.clamp_point(-3000, -900), (-2160, -386));
        assert_eq!(vscreen.clamp_point(5000, 5000), (2559, 2173));
    }

    #[test]
    fn clamp_rect_keeps_popup_inside_negative_monitor() {
        let left_monitor = VirtualRect::new(-2160, -386, 1440, 2560);
        assert_eq!(left_monitor.clamp_rect(-2200, -500, 320, 200), (-2160, -386));
        assert_eq!(
            left_monitor.clamp_rect(-800, 2100, 320, 200),
            (-1040, 1974)
        );
    }

    #[test]
    fn normalize_drag_handles_inverted_and_negative_coords() {
        let vscreen = VirtualRect::new(-2160, -386, 4720, 2560);
        let r = VirtualRect::normalize_drag(-1000, 300, -1500, -100, vscreen, 4).unwrap();
        assert_eq!(r, VirtualRect::new(-1500, -100, 500, 400));

        // Too small selection returns None
        assert!(VirtualRect::normalize_drag(-100, -100, -98, -98, vscreen, 4).is_none());
    }
}
