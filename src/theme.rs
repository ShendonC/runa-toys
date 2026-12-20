#![allow(dead_code)]
use crate::screen::{create_top_down_dib, draw_text_str};
use crate::snip::hud::{HudCanvas, HudIcon};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateFontW, CreatePen, CreateSolidBrush, DeleteDC, DeleteObject,
    GdiFlush, LineTo, MoveToEx, RoundRect, SelectObject, SetTextColor, CLEARTYPE_QUALITY,
    CLIP_DEFAULT_PRECIS, DT_CENTER, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, FF_DONTCARE, FW_BOLD,
    FW_NORMAL, FW_SEMIBOLD, HDC, HFONT, OUT_DEFAULT_PRECIS, PS_SOLID, SRCCOPY,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI};
use windows::Win32::Graphics::Gdi::{MonitorFromPoint, MONITOR_DEFAULTTONEAREST};

/// Helper constructing Win32 COLORREF (0x00BBGGRR) from standard RGB bytes.
pub const fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    COLORREF((r as u32) | ((g as u32) << 8) | ((b as u32) << 16))
}

// ============================================================================
// Runa Suite Obsidian OLED 90/10 + Solar Cyber Gold (Runa Toys Signature)
// ============================================================================

pub const BG_VOID_RGB: (u8, u8, u8) = (6, 7, 13); // #06070D
pub const BG_SURFACE_RGB: (u8, u8, u8) = (13, 15, 26); // #0D0F1A
pub const BG_ELEVATED_RGB: (u8, u8, u8) = (19, 22, 38); // #131626
pub const BG_HOVER_RGB: (u8, u8, u8) = (29, 34, 56); // #1D2238
pub const BORDER_SUBTLE_RGB: (u8, u8, u8) = (31, 37, 61); // #1F253D
pub const BORDER_STRONG_RGB: (u8, u8, u8) = (46, 55, 89); // #2E3759

pub const ACCENT_GOLD_RGB: (u8, u8, u8) = (251, 191, 36); // #FBBF24
pub const ACCENT_AMBER_RGB: (u8, u8, u8) = (245, 158, 11); // #F59E0B
pub const STATUS_LIVE_RGB: (u8, u8, u8) = (52, 211, 153); // #34D399
pub const STATUS_DANGER_RGB: (u8, u8, u8) = (244, 63, 94); // #F43F5E

pub const BG_VOID: COLORREF = rgb(6, 7, 13);
pub const BG_SURFACE: COLORREF = rgb(13, 15, 26);
pub const BG_ELEVATED: COLORREF = rgb(19, 22, 38);
pub const BG_HOVER: COLORREF = rgb(29, 34, 56);
pub const BORDER_SUBTLE: COLORREF = rgb(31, 37, 61);
pub const BORDER_STRONG: COLORREF = rgb(46, 55, 89);

pub const ACCENT_GOLD: COLORREF = rgb(251, 191, 36);
pub const ACCENT_AMBER: COLORREF = rgb(245, 158, 11);
pub const ACCENT_GOLD_MUTED: COLORREF = rgb(58, 46, 18);
pub const INK_ON_ACCENT: COLORREF = rgb(6, 7, 13);

pub const INK_PRIMARY: COLORREF = rgb(248, 250, 252); // #F8FAFC (19.23:1 AAA)
pub const INK_SECONDARY: COLORREF = rgb(184, 194, 217); // #B8C2D9 (11.26:1 AAA)
pub const INK_MUTED: COLORREF = rgb(138, 149, 176); // #8A95B0 (7.0:1 AAA)
pub const INK_FAINT: COLORREF = rgb(92, 102, 128); // #5C6680

pub const STATUS_LIVE: COLORREF = rgb(52, 211, 153); // #34D399
pub const STATUS_LIVE_BG: COLORREF = rgb(16, 56, 44);
pub const STATUS_DANGER: COLORREF = rgb(244, 63, 94); // #F43F5E
pub const STATUS_DANGER_BG: COLORREF = rgb(68, 22, 34);

// Lightweight syntax highlighting palette (WCAG AAA on #06070D)
pub const SYNTAX_KEYWORD: COLORREF = rgb(192, 132, 252); // #C084FC Neural Violet
pub const SYNTAX_STRING: COLORREF = rgb(52, 211, 153); // #34D399 Emerald
pub const SYNTAX_COMMENT: COLORREF = rgb(110, 122, 148); // #6E7A94 Slate
pub const SYNTAX_NUMBER: COLORREF = rgb(251, 191, 36); // #FBBF24 Solar Gold
pub const SYNTAX_TYPE: COLORREF = rgb(56, 189, 248); // #38BDF8 Electric Cyan
pub const SYNTAX_CODE: COLORREF = rgb(226, 232, 240); // #E2E8F0 Platinum

// Suite Accent Presets for Always on Top border customization
pub const BORDER_PRESETS: [(&str, [u8; 3]); 5] = [
    ("Solar Gold", [251, 191, 36]),
    ("Electric Cyan", [56, 189, 248]),
    ("Neural Violet", [168, 85, 247]),
    ("Pure Emerald", [16, 185, 129]),
    ("Cyber Pink", [255, 79, 163]),
];

// ============================================================================
// Per-Monitor DPI Scaling
// ============================================================================

pub fn window_dpi(hwnd: HWND) -> u32 {
    if hwnd.0.is_null() {
        return 96;
    }
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi >= 72 && dpi <= 480 {
        dpi
    } else {
        96
    }
}

pub fn point_dpi(x: i32, y: i32) -> u32 {
    unsafe {
        let hmon = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        let mut dx = 96u32;
        let mut dy = 96u32;
        if GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy).is_ok() && dx >= 72 {
            dx.min(480)
        } else {
            96
        }
    }
}

pub fn scale_px(logical: i32, dpi: u32) -> i32 {
    ((logical as i64 * dpi as i64 + 48) / 96) as i32
}

// ============================================================================
// Typography & Vector GDI Drawing Primitives
// ============================================================================

pub unsafe fn create_ui_font(px_height: i32, weight: i32) -> HFONT {
    CreateFontW(
        -px_height.max(8),
        0,
        0,
        0,
        weight,
        0,
        0,
        0,
        0,
        OUT_DEFAULT_PRECIS.0 as u32,
        CLIP_DEFAULT_PRECIS.0 as u32,
        CLEARTYPE_QUALITY.0 as u32,
        FF_DONTCARE.0 as u32,
        w!("Segoe UI"),
    )
}

pub unsafe fn create_mono_font(px_height: i32, weight: i32) -> HFONT {
    CreateFontW(
        -px_height.max(8),
        0,
        0,
        0,
        weight,
        0,
        0,
        0,
        0,
        OUT_DEFAULT_PRECIS.0 as u32,
        CLIP_DEFAULT_PRECIS.0 as u32,
        CLEARTYPE_QUALITY.0 as u32,
        FF_DONTCARE.0 as u32,
        w!("Cascadia Mono"),
    )
}

pub unsafe fn create_named_font(px_height: i32, weight: i32, face: PCWSTR) -> HFONT {
    CreateFontW(
        -px_height.max(8),
        0,
        0,
        0,
        weight,
        0,
        0,
        0,
        0,
        OUT_DEFAULT_PRECIS.0 as u32,
        CLIP_DEFAULT_PRECIS.0 as u32,
        CLEARTYPE_QUALITY.0 as u32,
        FF_DONTCARE.0 as u32,
        face,
    )
}

pub const WEIGHT_NORMAL: i32 = FW_NORMAL.0 as i32;
pub const WEIGHT_SEMIBOLD: i32 = FW_SEMIBOLD.0 as i32;
pub const WEIGHT_BOLD: i32 = FW_BOLD.0 as i32;

pub unsafe fn draw_rounded_box(
    hdc: HDC,
    r: RECT,
    radius: i32,
    fill: COLORREF,
    border: COLORREF,
) {
    let b = CreateSolidBrush(fill);
    let p = CreatePen(PS_SOLID, 1, border);
    let ob = SelectObject(hdc, b);
    let op = SelectObject(hdc, p);
    let _ = RoundRect(hdc, r.left, r.top, r.right, r.bottom, radius, radius);
    SelectObject(hdc, ob);
    SelectObject(hdc, op);
    let _ = DeleteObject(b);
    let _ = DeleteObject(p);
}

pub unsafe fn draw_pill_button(
    hdc: HDC,
    rect: RECT,
    radius: i32,
    label: &str,
    bg_col: COLORREF,
    border_col: COLORREF,
    text_col: COLORREF,
) {
    draw_rounded_box(hdc, rect, radius, bg_col, border_col);
    SetTextColor(hdc, text_col);
    let mut rt = rect;
    draw_text_str(
        hdc,
        label,
        &mut rt,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
}

/// Composites an anti-aliased tiny-skia vector HudIcon cleanly over any Win32 HDC background.
unsafe fn blit_hud_icon_to_hdc(hdc: HDC, rect: RECT, icon: HudIcon, color: COLORREF) {
    let w = rect.right - rect.left;
    let h = rect.bottom - rect.top;
    if w <= 2 || h <= 2 {
        return;
    }
    let mem_dc = CreateCompatibleDC(hdc);
    if mem_dc.is_invalid() {
        return;
    }
    let Ok((hbm, bits)) = create_top_down_dib(hdc, w, h) else {
        let _ = DeleteDC(mem_dc);
        return;
    };
    let old_b = SelectObject(mem_dc, hbm);
    let _ = BitBlt(mem_dc, 0, 0, w, h, hdc, rect.left, rect.top, SRCCOPY);
    let _ = GdiFlush();

    let r = (color.0 & 0xFF) as u8;
    let g = ((color.0 >> 8) & 0xFF) as u8;
    let b = ((color.0 >> 16) & 0xFF) as u8;
    let scale = ((w.min(h) as f32) / 26.0).clamp(0.85, 2.2);
    if let Some(mut canvas) = HudCanvas::new(0, 0, w, h) {
        let local_rc = RECT {
            left: 0,
            top: 0,
            right: w,
            bottom: h,
        };
        canvas.draw_icon(local_rc, icon, (r, g, b, 255), scale);
        let slice = std::slice::from_raw_parts_mut(bits, (w as usize) * (h as usize) * 4);
        canvas.composite_onto_bgra(slice, w, h);
    }

    let _ = BitBlt(hdc, rect.left, rect.top, w, h, mem_dc, 0, 0, SRCCOPY);
    SelectObject(mem_dc, old_b);
    let _ = DeleteObject(hbm);
    let _ = DeleteDC(mem_dc);
}

/// Crisp anti-aliased Close ("X") icon drawn with tiny-skia vector strokes.
pub unsafe fn draw_close_icon(hdc: HDC, rect: RECT, color: COLORREF, _stroke: i32) {
    blit_hud_icon_to_hdc(hdc, rect, HudIcon::Close, color);
}

/// Crisp geometric Chevron Left/Right icon drawn with vector strokes.
pub unsafe fn draw_chevron_icon(hdc: HDC, rect: RECT, right: bool, color: COLORREF, stroke: i32) {
    let cx = (rect.left + rect.right) / 2;
    let cy = (rect.top + rect.bottom) / 2;
    let dx = ((rect.right - rect.left) / 6).max(3);
    let dy = ((rect.bottom - rect.top) / 5).max(4);
    let pen = CreatePen(PS_SOLID, stroke.max(1), color);
    let op = SelectObject(hdc, pen);
    if right {
        let _ = MoveToEx(hdc, cx - dx / 2, cy - dy, None);
        let _ = LineTo(hdc, cx + dx, cy);
        let _ = LineTo(hdc, cx - dx / 2, cy + dy);
    } else {
        let _ = MoveToEx(hdc, cx + dx / 2, cy - dy, None);
        let _ = LineTo(hdc, cx - dx, cy);
        let _ = LineTo(hdc, cx + dx / 2, cy + dy);
    }
    SelectObject(hdc, op);
    let _ = DeleteObject(pen);
}

/// Crisp anti-aliased Lucide-style Eyedropper (Pipette) icon for Color Picker "Pick Again" button.
pub unsafe fn draw_eyedropper_icon(hdc: HDC, rect: RECT, color: COLORREF, _stroke: i32) {
    blit_hud_icon_to_hdc(hdc, rect, HudIcon::Eyedropper, color);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rgb_packs_bgr_correctly_for_win32_colorref() {
        // #FBBF24 -> R=0xFB, G=0xBF, B=0x24 -> COLORREF = 0x0024BFFB
        assert_eq!(rgb(0xFB, 0xBF, 0x24).0, 0x0024_BFFB);
        assert_eq!(BG_VOID.0, 0x000D_0706);
    }

    #[test]
    fn scale_px_scales_cleanly_at_standard_dpis() {
        assert_eq!(scale_px(100, 96), 100);
        assert_eq!(scale_px(100, 120), 125);
        assert_eq!(scale_px(100, 144), 150);
        assert_eq!(scale_px(100, 192), 200);
    }
}
