use crate::config::Config;
use crate::screen::{create_top_down_dib, to_wide};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::Graphics::Gdi::{
    CreateBitmap, DeleteObject, GetDC, ReleaseDC, HBITMAP,
};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconIndirect, CreatePopupMenu, DestroyIcon, DestroyMenu, GetCursorPos,
    PostMessageW, SetForegroundWindow, SetMenuDefaultItem, TrackPopupMenu, HICON, ICONINFO,
    MF_CHECKED, MF_GRAYED, MF_SEPARATOR, MF_STRING, MF_UNCHECKED, TPM_BOTTOMALIGN, TPM_LEFTALIGN,
    WM_APP, WM_NULL,
};

pub const WM_TRAYICON: u32 = WM_APP + 1;

pub const ID_OPEN_SETTINGS: usize = 1000;
pub const ID_TOGGLE_AOT: usize = 1001;
pub const ID_TOGGLE_COLOR: usize = 1002;
pub const ID_TOGGLE_OCR: usize = 1003;
pub const ID_TOGGLE_PEEK: usize = 1004;
pub const ID_OPEN_CONFIG: usize = 1005;
pub const ID_EXIT: usize = 1006;
pub const ID_OPEN_LOG: usize = 1007;
pub const ID_LAUNCH_COLOR: usize = 1008;
pub const ID_LAUNCH_OCR: usize = 1009;
pub const ID_LAUNCH_SNIP_QUICK: usize = 1010;
pub const ID_LAUNCH_SNIP_EDIT: usize = 1011;
pub const ID_TOGGLE_SNIP: usize = 1012;
pub const ID_TOGGLE_SNIP_REPLACE: usize = 1013;
pub const ID_TOGGLE_SNIP_AUTOSAVE: usize = 1014;

const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
const TRAY_UID: u32 = 1;

// Bespoke Runa Suite Solar Cyber Gold 32x32 optically snapped tray icon
const TRAY_ICON_PNG_32: &[u8] = include_bytes!("../assets/runa-toys_tray_32.png");

pub struct TrayIcon {
    hwnd: HWND,
    icon: HICON,
}

impl TrayIcon {
    pub fn new(hwnd: HWND) -> Result<Self, String> {
        let icon = create_tray_icon_from_png(TRAY_ICON_PNG_32)?;
        let tray = Self { hwnd, icon };
        tray.add()?;
        Ok(tray)
    }

    pub fn add(&self) -> Result<(), String> {
        let mut nid = self.build_nid();
        nid.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
        let tip = to_wide("Runa Toys - Snip & Markup, Always on Top, Color Picker, Peek, OCR");
        let len = tip.len().min(nid.szTip.len());
        nid.szTip[..len].copy_from_slice(&tip[..len]);

        let ok = unsafe { Shell_NotifyIconW(NIM_ADD, &nid) };
        if !ok.as_bool() {
            return Err("Shell_NotifyIconW(NIM_ADD) failed".to_string());
        }
        Ok(())
    }

    fn build_nid(&self) -> NOTIFYICONDATAW {
        NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: TRAY_UID,
            uCallbackMessage: WM_TRAYICON,
            hIcon: self.icon,
            ..Default::default()
        }
    }
}

pub fn show_context_menu(hwnd: HWND, cfg: &Config, warnings: &[String], pinned: usize) {
    unsafe {
        let Ok(menu) = CreatePopupMenu() else {
            return;
        };

        let header = if pinned > 0 {
            format!("Runa Toys v{APP_VERSION} ({pinned} pinned)")
        } else {
            format!("Runa Toys v{APP_VERSION}")
        };
        let w_hdr = to_wide(&header);
        let _ = AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, PCWSTR(w_hdr.as_ptr()));

        if !warnings.is_empty() {
            let warn_label = format!("Warning: {} hotkey(s) in use", warnings.len());
            let w_warn = to_wide(&warn_label);
            let _ = AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, PCWSTR(w_warn.as_ptr()));
        }

        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());

        let w_panel = to_wide("Open Control Panel...");
        let _ = AppendMenuW(menu, MF_STRING, ID_OPEN_SETTINGS, PCWSTR(w_panel.as_ptr()));
        let _ = SetMenuDefaultItem(menu, ID_OPEN_SETTINGS as u32, 0);

        let w_snip_q = to_wide("Capture Screen (Ctrl+Alt+S)");
        let _ = AppendMenuW(menu, MF_STRING, ID_LAUNCH_SNIP_QUICK, PCWSTR(w_snip_q.as_ptr()));

        let w_snip_e = to_wide("Capture & Markup (Ctrl+Alt+Shift+S)");
        let _ = AppendMenuW(menu, MF_STRING, ID_LAUNCH_SNIP_EDIT, PCWSTR(w_snip_e.as_ptr()));

        let w_pick = to_wide("Launch Color Picker (Win+Shift+C)");
        let _ = AppendMenuW(menu, MF_STRING, ID_LAUNCH_COLOR, PCWSTR(w_pick.as_ptr()));

        let w_ocr_run = to_wide("Launch Text Extractor OCR");
        let _ = AppendMenuW(menu, MF_STRING, ID_LAUNCH_OCR, PCWSTR(w_ocr_run.as_ptr()));

        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());

        let items = [
            (
                ID_TOGGLE_SNIP,
                cfg.snip_enabled,
                "Snip & Quick Markup (Ctrl+Alt+S)",
            ),
            (
                ID_TOGGLE_SNIP_REPLACE,
                cfg.snip_replace_printscreen,
                "Take Over PrintScreen / Win+Shift+S",
            ),
            (
                ID_TOGGLE_SNIP_AUTOSAVE,
                cfg.snip_auto_save,
                "Auto-save Snips as PNG",
            ),
            (
                ID_TOGGLE_AOT,
                cfg.always_on_top_enabled,
                "Always on Top (Win+Ctrl+T)",
            ),
            (
                ID_TOGGLE_COLOR,
                cfg.color_picker_enabled,
                "Color Picker (Win+Shift+C)",
            ),
            (
                ID_TOGGLE_PEEK,
                cfg.peek_enabled,
                "Peek Preview (Space / Ctrl+Space)",
            ),
            (
                ID_TOGGLE_OCR,
                cfg.text_extractor_enabled,
                "Text Extractor OCR (Win+Shift+T)",
            ),
        ];
        for (id, enabled, label) in items {
            let flags = MF_STRING | if enabled { MF_CHECKED } else { MF_UNCHECKED };
            let wl = to_wide(label);
            let _ = AppendMenuW(menu, flags, id, PCWSTR(wl.as_ptr()));
        }

        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());

        let w_cfg = to_wide("Open config.json");
        let _ = AppendMenuW(menu, MF_STRING, ID_OPEN_CONFIG, PCWSTR(w_cfg.as_ptr()));

        let w_log = to_wide("Open runa-toys.log");
        let _ = AppendMenuW(menu, MF_STRING, ID_OPEN_LOG, PCWSTR(w_log.as_ptr()));

        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());

        let w_exit = to_wide("Exit Runa Toys");
        let _ = AppendMenuW(menu, MF_STRING, ID_EXIT, PCWSTR(w_exit.as_ptr()));

        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(hwnd);
        let _ = TrackPopupMenu(menu, TPM_LEFTALIGN | TPM_BOTTOMALIGN, pt.x, pt.y, 0, hwnd, None);
        let _ = PostMessageW(
            hwnd,
            WM_NULL,
            windows::Win32::Foundation::WPARAM(0),
            windows::Win32::Foundation::LPARAM(0),
        );
        let _ = DestroyMenu(menu);
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        unsafe {
            let nid = self.build_nid();
            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
            if !self.icon.is_invalid() {
                let _ = DestroyIcon(self.icon);
            }
        }
    }
}

fn create_tray_icon_from_png(png_bytes: &[u8]) -> Result<HICON, String> {
    let img = image::load_from_memory(png_bytes)
        .map_err(|e| format!("failed to decode embedded tray PNG: {e}"))?
        .to_rgba8();
    let (w, h) = img.dimensions();
    let width = w as i32;
    let height = h as i32;

    unsafe {
        let screen_dc = GetDC(HWND::default());
        if screen_dc.is_invalid() {
            return Err("GetDC failed for tray icon".to_string());
        }
        let Ok((color_bm, bits)) = create_top_down_dib(screen_dc, width, height) else {
            ReleaseDC(HWND::default(), screen_dc);
            return Err("create_top_down_dib failed for tray icon".to_string());
        };
        ReleaseDC(HWND::default(), screen_dc);

        let pixels = std::slice::from_raw_parts_mut(bits, (width as usize) * (height as usize) * 4);
        for (dst, src) in pixels.chunks_exact_mut(4).zip(img.as_raw().chunks_exact(4)) {
            // Convert straight RGBA to BGRA for Win32 CreateIconIndirect 32bpp DIB
            dst[0] = src[2];
            dst[1] = src[1];
            dst[2] = src[0];
            dst[3] = src[3];
        }

        let mask_bm: HBITMAP = CreateBitmap(width, height, 1, 1, None);
        let icon_info = ICONINFO {
            fIcon: true.into(),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask_bm,
            hbmColor: color_bm,
        };
        let icon = CreateIconIndirect(&icon_info);
        let _ = DeleteObject(color_bm);
        let _ = DeleteObject(mask_bm);
        icon.map_err(|e| format!("CreateIconIndirect failed: {e}"))
    }
}
