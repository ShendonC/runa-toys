use crate::log;
use crate::screen::{
    capture_rect, copy_text_to_clipboard, create_top_down_dib, draw_text_str, get_cursor_pos,
    get_monitor_work_area_at, get_virtual_screen_rect, hinstance, show_osd_toast_styled,
    trim_working_set, ScreenCapture, ToastKind, VirtualRect,
};
use crate::theme::{self, scale_px, WEIGHT_SEMIBOLD};
use std::cell::RefCell;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Mutex, OnceLock};
use windows::core::{w, PCWSTR};
use windows::Graphics::Imaging::{BitmapAlphaMode, BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::DataWriter;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreatePen, CreateSolidBrush,
    DeleteDC, DeleteObject, EndPaint, FrameRect, GetDC, InvalidateRect, LineTo, MoveToEx,
    ReleaseDC, RoundRect, SelectObject, SetBkMode, SetTextColor, DT_CENTER, DT_NOPREFIX,
    DT_SINGLELINE, DT_VCENTER, HBITMAP, PAINTSTRUCT, PS_SOLID, SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::WinRT::{RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED};
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, VK_ESCAPE};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, LoadCursorW, PostMessageW, RegisterClassExW,
    SetCursor, SetForegroundWindow, ShowWindow, CS_HREDRAW, CS_VREDRAW, IDC_CROSS, SW_SHOW,
    WM_APP, WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
    WM_PAINT, WM_RBUTTONDOWN, WM_SETCURSOR, WM_SYSKEYDOWN, WNDCLASSEXW, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};

pub const WM_APP_OCR_DONE: u32 = WM_APP + 30;

const OVERLAY_CLASS: PCWSTR = w!("RunaToysTextExtractorOverlay");

static HUB_HWND: AtomicIsize = AtomicIsize::new(0);
static LAST_OCR_RESULT: OnceLock<Mutex<Option<OcrOutcome>>> = OnceLock::new();

#[derive(Debug, Clone)]
pub struct OcrOutcome {
    pub title: String,
    pub subtitle: String,
    pub ok: bool,
}

#[derive(Debug, Clone)]
pub struct OcrSelfTestInfo {
    pub available: bool,
    pub language_tag: String,
    pub display_name: String,
    pub max_image_dimension: u32,
}

struct OverlaySession {
    class_registered: bool,
    hwnd: HWND,
    capture: Option<ScreenCapture>,
    orig_hbm: HBITMAP,
    dim_hbm: HBITMAP,
    back_hbm: HBITMAP,
    dragging: bool,
    start_x: i32,
    start_y: i32,
    cur_x: i32,
    cur_y: i32,
}

impl Default for OverlaySession {
    fn default() -> Self {
        Self {
            class_registered: false,
            hwnd: HWND::default(),
            capture: None,
            orig_hbm: HBITMAP::default(),
            dim_hbm: HBITMAP::default(),
            back_hbm: HBITMAP::default(),
            dragging: false,
            start_x: 0,
            start_y: 0,
            cur_x: 0,
            cur_y: 0,
        }
    }
}

thread_local! {
    static SESSION: RefCell<OverlaySession> = RefCell::new(OverlaySession::default());
}

fn outcome_slot() -> &'static Mutex<Option<OcrOutcome>> {
    LAST_OCR_RESULT.get_or_init(|| Mutex::new(None))
}

pub fn start(hub_hwnd: HWND) {
    HUB_HWND.store(hub_hwnd.0 as isize, Ordering::SeqCst);

    let already_open = SESSION.with(|s| !s.borrow().hwnd.0.is_null());
    if already_open {
        cancel();
        return;
    }

    ensure_overlay_class();
    let vscreen = get_virtual_screen_rect();
    let capture = match capture_rect(vscreen) {
        Ok(c) => c,
        Err(e) => {
            show_osd_toast_styled("Text Extractor Failed", &e, ToastKind::Error);
            return;
        }
    };

    let (orig_hbm, dim_hbm, back_hbm) = match create_session_bitmaps(&capture) {
        Ok(triple) => triple,
        Err(e) => {
            show_osd_toast_styled("Text Extractor Failed", &e, ToastKind::Error);
            return;
        }
    };

    SESSION.with(|s| {
        let mut st = s.borrow_mut();
        st.capture = Some(capture);
        st.orig_hbm = orig_hbm;
        st.dim_hbm = dim_hbm;
        st.back_hbm = back_hbm;
        st.dragging = false;
    });

    let hwnd = unsafe {
        match CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            OVERLAY_CLASS,
            w!("Runa TextExtractor"),
            WS_POPUP,
            vscreen.x,
            vscreen.y,
            vscreen.width,
            vscreen.height,
            HWND::default(),
            None,
            hinstance(),
            None,
        ) {
            Ok(h) => h,
            Err(_) => {
                free_session_resources();
                return;
            }
        }
    };

    SESSION.with(|s| {
        s.borrow_mut().hwnd = hwnd;
    });

    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
    }
}

pub fn cancel() {
    let hwnd = SESSION.with(|s| s.borrow().hwnd);
    if !hwnd.0.is_null() {
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    } else {
        free_session_resources();
    }
}

pub fn handle_ocr_done() {
    let outcome = outcome_slot().lock().ok().and_then(|mut g| g.take());
    if let Some(o) = outcome {
        show_osd_toast_styled(
            &o.title,
            &o.subtitle,
            if o.ok {
                ToastKind::Success
            } else {
                ToastKind::Error
            },
        );
    }
}

pub fn check_ocr_available() -> Result<OcrSelfTestInfo, String> {
    let engine = OcrEngine::TryCreateFromUserProfileLanguages()
        .map_err(|e| format!("OcrEngine::TryCreateFromUserProfileLanguages failed: {e}"))?;
    let lang = engine
        .RecognizerLanguage()
        .map_err(|e| format!("RecognizerLanguage failed: {e}"))?;
    let tag = lang
        .LanguageTag()
        .map(|s| s.to_string())
        .unwrap_or_else(|_| "unknown".to_string());
    let display = lang
        .DisplayName()
        .map(|s| s.to_string())
        .unwrap_or_else(|_| tag.clone());
    let max_dim = OcrEngine::MaxImageDimension().unwrap_or(2600);
    Ok(OcrSelfTestInfo {
        available: true,
        language_tag: tag,
        display_name: display,
        max_image_dimension: max_dim,
    })
}

fn ensure_overlay_class() {
    SESSION.with(|s| {
        let mut st = s.borrow_mut();
        if st.class_registered {
            return;
        }
        unsafe {
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(overlay_wnd_proc),
                hInstance: hinstance(),
                hCursor: LoadCursorW(None, IDC_CROSS).unwrap_or_default(),
                lpszClassName: OVERLAY_CLASS,
                ..Default::default()
            };
            let _ = RegisterClassExW(&wc);
        }
        st.class_registered = true;
    });
}

fn create_session_bitmaps(cap: &ScreenCapture) -> Result<(HBITMAP, HBITMAP, HBITMAP), String> {
    unsafe {
        let screen_dc = GetDC(HWND::default());
        if screen_dc.is_invalid() {
            return Err("GetDC failed".to_string());
        }
        let (orig_hbm, orig_bits) =
            match create_top_down_dib(screen_dc, cap.rect.width, cap.rect.height) {
                Ok(v) => v,
                Err(e) => {
                    ReleaseDC(HWND::default(), screen_dc);
                    return Err(e);
                }
            };
        let (dim_hbm, dim_bits) =
            match create_top_down_dib(screen_dc, cap.rect.width, cap.rect.height) {
                Ok(v) => v,
                Err(e) => {
                    let _ = DeleteObject(orig_hbm);
                    ReleaseDC(HWND::default(), screen_dc);
                    return Err(e);
                }
            };
        let back_hbm = CreateCompatibleBitmap(screen_dc, cap.rect.width, cap.rect.height);

        let len = cap.bgra.len();
        std::ptr::copy_nonoverlapping(cap.bgra.as_ptr(), orig_bits, len);
        let dim_slice = std::slice::from_raw_parts_mut(dim_bits, len);
        for (dst, src) in dim_slice.chunks_exact_mut(4).zip(cap.bgra.chunks_exact(4)) {
            dst[0] = ((src[0] as u16 * 132) >> 8) as u8;
            dst[1] = ((src[1] as u16 * 132) >> 8) as u8;
            dst[2] = ((src[2] as u16 * 132) >> 8) as u8;
            dst[3] = 255;
        }

        ReleaseDC(HWND::default(), screen_dc);
        Ok((orig_hbm, dim_hbm, back_hbm))
    }
}

fn free_session_resources() {
    let (orig, dim, back) = SESSION.with(|s| {
        let mut st = s.borrow_mut();
        st.hwnd = HWND::default();
        st.capture = None;
        st.dragging = false;
        let orig = st.orig_hbm;
        let dim = st.dim_hbm;
        let back = st.back_hbm;
        st.orig_hbm = HBITMAP::default();
        st.dim_hbm = HBITMAP::default();
        st.back_hbm = HBITMAP::default();
        (orig, dim, back)
    });
    unsafe {
        if !orig.is_invalid() {
            let _ = DeleteObject(orig);
        }
        if !dim.is_invalid() {
            let _ = DeleteObject(dim);
        }
        if !back.is_invalid() {
            let _ = DeleteObject(back);
        }
    }
    trim_working_set();
}

pub fn crop_bgra(src: &[u8], src_w: i32, src_h: i32, crop: VirtualRect) -> Option<Vec<u8>> {
    if crop.is_empty()
        || crop.x < 0
        || crop.y < 0
        || crop.right() > src_w
        || crop.bottom() > src_h
    {
        return None;
    }
    let row_bytes = (crop.width as usize) * 4;
    let src_stride = (src_w as usize) * 4;
    let mut out = vec![0u8; row_bytes * (crop.height as usize)];
    for row in 0..crop.height as usize {
        let src_off = ((crop.y as usize) + row) * src_stride + (crop.x as usize) * 4;
        let dst_off = row * row_bytes;
        out[dst_off..dst_off + row_bytes].copy_from_slice(&src[src_off..src_off + row_bytes]);
    }
    Some(out)
}

pub fn upscale_bgra_2x(src: &[u8], w: i32, h: i32) -> (Vec<u8>, i32, i32) {
    let nw = w * 2;
    let nh = h * 2;
    let mut out = vec![0u8; (nw as usize) * (nh as usize) * 4];
    for y in 0..h as usize {
        for x in 0..w as usize {
            let s = (y * (w as usize) + x) * 4;
            let px = &src[s..s + 4];
            for dy in 0..2 {
                for dx in 0..2 {
                    let d = ((y * 2 + dy) * (nw as usize) + (x * 2 + dx)) * 4;
                    out[d..d + 4].copy_from_slice(px);
                }
            }
        }
    }
    (out, nw, nh)
}

pub fn format_ocr_lines(lines: &[String]) -> String {
    lines
        .iter()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\r\n")
}

fn finish_selection_and_ocr(hwnd: HWND) {
    let job = SESSION.with(|s| {
        let st = s.borrow();
        let cap = st.capture.as_ref()?;
        let local_bounds = VirtualRect::new(0, 0, cap.rect.width, cap.rect.height);
        let crop = VirtualRect::normalize_drag(
            st.start_x,
            st.start_y,
            st.cur_x,
            st.cur_y,
            local_bounds,
            6,
        )?;
        let bgra = crop_bgra(&cap.bgra, cap.rect.width, cap.rect.height, crop)?;
        Some((bgra, crop.width, crop.height))
    });

    unsafe {
        let _ = DestroyWindow(hwnd);
    }

    let Some((bgra, width, height)) = job else {
        return;
    };

    run_ocr_on_bgra(HWND(HUB_HWND.load(Ordering::Relaxed) as *mut _), bgra, width, height);
}

/// Runs native WinRT OCR asynchronously on a raw BGRA8 buffer and notifies the hub window
/// via WM_APP_OCR_DONE with an OSD toast and copied clipboard text.
pub fn run_ocr_on_bgra(hub_hwnd: HWND, bgra: Vec<u8>, width: i32, height: i32) {
    HUB_HWND.store(hub_hwnd.0 as isize, Ordering::SeqCst);
    std::thread::spawn(move || {
        let ro_ok = unsafe { RoInitialize(RO_INIT_MULTITHREADED).is_ok() };
        let outcome = match run_winrt_ocr(&bgra, width, height) {
            Ok(text) if !text.is_empty() => {
                let char_count = text.chars().count();
                match copy_text_to_clipboard(&text) {
                    Ok(()) => {
                        let preview: String = text
                            .replace("\r\n", " ")
                            .chars()
                            .take(46)
                            .collect();
                        OcrOutcome {
                            title: format!("Text Copied — {char_count} chars"),
                            subtitle: preview,
                            ok: true,
                        }
                    }
                    Err(e) => OcrOutcome {
                        title: "Clipboard Copy Failed".to_string(),
                        subtitle: e,
                        ok: false,
                    },
                }
            }
            Ok(_) => OcrOutcome {
                title: "No Text Detected".to_string(),
                subtitle: "Try selecting a region with higher text contrast.".to_string(),
                ok: false,
            },
            Err(e) => OcrOutcome {
                title: "OCR Unavailable".to_string(),
                subtitle: e,
                ok: false,
            },
        };

        if let Ok(mut guard) = outcome_slot().lock() {
            *guard = Some(outcome);
        }
        let hub = HWND(HUB_HWND.load(Ordering::Relaxed) as *mut _);
        if !hub.0.is_null() {
            unsafe {
                let _ = PostMessageW(hub, WM_APP_OCR_DONE, WPARAM(0), LPARAM(0));
            }
        }
        if ro_ok {
            unsafe {
                RoUninitialize();
            }
        }
    });
}

fn run_winrt_ocr(bgra: &[u8], width: i32, height: i32) -> Result<String, String> {
    let engine = OcrEngine::TryCreateFromUserProfileLanguages()
        .map_err(|e| format!("Falha ao iniciar WinRT OcrEngine: {e}"))?;
    let max_dim = OcrEngine::MaxImageDimension().unwrap_or(2600) as i32;

    let (pixels, w, h) = if (width < 64 || height < 64)
        && width * 2 <= max_dim
        && height * 2 <= max_dim
    {
        upscale_bgra_2x(bgra, width, height)
    } else if width > max_dim || height > max_dim {
        downscale_bgra_to_fit(bgra, width, height, max_dim)
    } else {
        (bgra.to_vec(), width, height)
    };

    let writer = DataWriter::new().map_err(|e| format!("DataWriter::new: {e}"))?;
    writer
        .WriteBytes(&pixels)
        .map_err(|e| format!("DataWriter::WriteBytes: {e}"))?;
    let ibuf = writer
        .DetachBuffer()
        .map_err(|e| format!("DataWriter::DetachBuffer: {e}"))?;

    let bitmap = SoftwareBitmap::CreateCopyWithAlphaFromBuffer(
        &ibuf,
        BitmapPixelFormat::Bgra8,
        w,
        h,
        BitmapAlphaMode::Premultiplied,
    )
    .map_err(|e| format!("SoftwareBitmap::CreateCopyWithAlphaFromBuffer: {e}"))?;

    let async_op = engine
        .RecognizeAsync(&bitmap)
        .map_err(|e| format!("RecognizeAsync: {e}"))?;
    let result = async_op
        .get()
        .map_err(|e| format!("RecognizeAsync.get: {e}"))?;

    let mut lines = Vec::new();
    if let Ok(ocr_lines) = result.Lines() {
        let count = ocr_lines.Size().unwrap_or(0);
        for i in 0..count {
            if let Ok(line) = ocr_lines.GetAt(i) {
                if let Ok(t) = line.Text() {
                    lines.push(t.to_string());
                }
            }
        }
    }

    Ok(format_ocr_lines(&lines))
}

fn downscale_bgra_to_fit(src: &[u8], w: i32, h: i32, max_dim: i32) -> (Vec<u8>, i32, i32) {
    let scale = (max_dim as f64 / w.max(h) as f64).min(1.0);
    let nw = ((w as f64 * scale).floor() as i32).max(1);
    let nh = ((h as f64 * scale).floor() as i32).max(1);
    let mut out = vec![0u8; (nw as usize) * (nh as usize) * 4];
    for y in 0..nh {
        let sy = ((y as f64 / nh as f64) * h as f64).min((h - 1) as f64) as i32;
        for x in 0..nw {
            let sx = ((x as f64 / nw as f64) * w as f64).min((w - 1) as f64) as i32;
            let s = ((sy as usize) * (w as usize) + (sx as usize)) * 4;
            let d = ((y as usize) * (nw as usize) + (x as usize)) * 4;
            out[d..d + 4].copy_from_slice(&src[s..s + 4]);
        }
    }
    (out, nw, nh)
}

unsafe extern "system" fn overlay_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match catch_unwind(AssertUnwindSafe(|| overlay_wnd_proc_inner(hwnd, msg, wparam, lparam))) {
        Ok(r) => r,
        Err(p) => {
            log::log_caught_panic("text_extractor::overlay_wnd_proc", p.as_ref());
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
    }
}

unsafe fn overlay_wnd_proc_inner(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_SETCURSOR => {
            if let Ok(c) = LoadCursorW(None, IDC_CROSS) {
                SetCursor(c);
            }
            LRESULT(1)
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            if wparam.0 as u16 == VK_ESCAPE.0 {
                let _ = DestroyWindow(hwnd);
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_RBUTTONDOWN => {
            let _ = ReleaseCapture();
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            SESSION.with(|s| {
                let mut st = s.borrow_mut();
                st.dragging = true;
                st.start_x = x;
                st.start_y = y;
                st.cur_x = x;
                st.cur_y = y;
            });
            SetCapture(hwnd);
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let dragging = SESSION.with(|s| {
                let mut st = s.borrow_mut();
                if st.dragging {
                    st.cur_x = (lparam.0 & 0xFFFF) as i16 as i32;
                    st.cur_y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                    true
                } else {
                    false
                }
            });
            if dragging {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let was_dragging = SESSION.with(|s| {
                let mut st = s.borrow_mut();
                if st.dragging {
                    st.cur_x = (lparam.0 & 0xFFFF) as i16 as i32;
                    st.cur_y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                    st.dragging = false;
                    true
                } else {
                    false
                }
            });
            let _ = ReleaseCapture();
            if was_dragging {
                finish_selection_and_ocr(hwnd);
            }
            LRESULT(0)
        }
        WM_PAINT => {
            paint_overlay(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            let _ = ReleaseCapture();
            free_session_resources();
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn paint_overlay(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = BeginPaint(hwnd, &mut ps);

    SESSION.with(|s| {
        let st = s.borrow();
        let Some(cap) = st.capture.as_ref() else {
            return;
        };
        let w = cap.rect.width;
        let h = cap.rect.height;

        let buf_dc = CreateCompatibleDC(hdc);
        let old_buf = SelectObject(buf_dc, st.back_hbm);

        let src_dc = CreateCompatibleDC(hdc);
        let old_src = SelectObject(src_dc, st.dim_hbm);
        let _ = BitBlt(buf_dc, 0, 0, w, h, src_dc, 0, 0, SRCCOPY);

        // Floating instruction pill centered at top of the active cursor monitor
        let (cur_gx, cur_gy) = get_cursor_pos();
        let active_mon = get_monitor_work_area_at(cur_gx, cur_gy);
        let dpi = theme::point_dpi(cur_gx, cur_gy);
        let pill_w = scale_px(430, dpi).min(active_mon.width - scale_px(32, dpi));
        let pill_h = scale_px(34, dpi);
        let local_mon_x = active_mon.x - cap.rect.x;
        let local_mon_y = active_mon.y - cap.rect.y;
        let px = (local_mon_x + (active_mon.width - pill_w) / 2).clamp(8, (w - pill_w - 8).max(8));
        let py = (local_mon_y + scale_px(20, dpi)).clamp(8, (h - pill_h - 8).max(8));
        let f_hud = theme::create_ui_font(scale_px(13, dpi), WEIGHT_SEMIBOLD);
        let of_hud = SelectObject(buf_dc, f_hud);
        let _ = SetBkMode(buf_dc, TRANSPARENT);
        theme::draw_pill_button(
            buf_dc,
            RECT {
                left: px,
                top: py,
                right: px + pill_w,
                bottom: py + pill_h,
            },
            scale_px(10, dpi),
            "Text Extractor (OCR)  ·  Drag to capture  ·  Esc / Right-click to cancel",
            theme::BG_SURFACE,
            theme::ACCENT_GOLD,
            theme::INK_PRIMARY,
        );
        SelectObject(buf_dc, of_hud);
        let _ = DeleteObject(f_hud);

        if st.dragging {
            let bounds = VirtualRect::new(0, 0, w, h);
            if let Some(sel) =
                VirtualRect::normalize_drag(st.start_x, st.start_y, st.cur_x, st.cur_y, bounds, 2)
            {
                SelectObject(src_dc, st.orig_hbm);
                let _ = BitBlt(
                    buf_dc,
                    sel.x,
                    sel.y,
                    sel.width,
                    sel.height,
                    src_dc,
                    sel.x,
                    sel.y,
                    SRCCOPY,
                );

                // Crisp 2px Solar Cyber Gold frame around bright cutout
                let frame_brush = CreateSolidBrush(theme::ACCENT_GOLD);
                let outer = RECT {
                    left: sel.x,
                    top: sel.y,
                    right: sel.right(),
                    bottom: sel.bottom(),
                };
                FrameRect(buf_dc, &outer, frame_brush);
                let inner = RECT {
                    left: (sel.x + 1).min(sel.right()),
                    top: (sel.y + 1).min(sel.bottom()),
                    right: (sel.right() - 1).max(sel.x),
                    bottom: (sel.bottom() - 1).max(sel.y),
                };
                FrameRect(buf_dc, &inner, frame_brush);
                let _ = DeleteObject(frame_brush);

                // Precision corner brackets
                let arm = scale_px(12, dpi).min(sel.width / 3).min(sel.height / 3);
                if arm >= 4 {
                    let cpen = CreatePen(PS_SOLID, 3, theme::INK_PRIMARY);
                    let ocp = SelectObject(buf_dc, cpen);
                    let _ = MoveToEx(buf_dc, sel.x, sel.y + arm, None);
                    let _ = LineTo(buf_dc, sel.x, sel.y);
                    let _ = LineTo(buf_dc, sel.x + arm, sel.y);
                    let _ = MoveToEx(buf_dc, sel.right() - arm, sel.y, None);
                    let _ = LineTo(buf_dc, sel.right() - 1, sel.y);
                    let _ = LineTo(buf_dc, sel.right() - 1, sel.y + arm);
                    let _ = MoveToEx(buf_dc, sel.x, sel.bottom() - arm, None);
                    let _ = LineTo(buf_dc, sel.x, sel.bottom() - 1);
                    let _ = LineTo(buf_dc, sel.x + arm, sel.bottom() - 1);
                    let _ = MoveToEx(buf_dc, sel.right() - arm, sel.bottom() - 1, None);
                    let _ = LineTo(buf_dc, sel.right() - 1, sel.bottom() - 1);
                    let _ = LineTo(buf_dc, sel.right() - 1, sel.bottom() - arm);
                    SelectObject(buf_dc, ocp);
                    let _ = DeleteObject(cpen);
                }

                // Obsidian OLED dimension badge
                let badge_w = scale_px(116, dpi);
                let badge_h = scale_px(26, dpi);
                let bx = sel.x.clamp(4, (w - badge_w - 4).max(4));
                let by = if sel.y >= badge_h + 10 {
                    sel.y - badge_h - 8
                } else {
                    (sel.bottom() + 8).min(h - badge_h - 4)
                };

                let pill_b = CreateSolidBrush(theme::BG_SURFACE);
                let pill_p = CreatePen(PS_SOLID, 1, theme::ACCENT_GOLD);
                let ob = SelectObject(buf_dc, pill_b);
                let op = SelectObject(buf_dc, pill_p);
                let _ = RoundRect(buf_dc, bx, by, bx + badge_w, by + badge_h, 7, 7);
                SelectObject(buf_dc, ob);
                SelectObject(buf_dc, op);
                let _ = DeleteObject(pill_b);
                let _ = DeleteObject(pill_p);

                let font = theme::create_mono_font(scale_px(12, dpi), WEIGHT_SEMIBOLD);
                let of = SelectObject(buf_dc, font);
                let _ = SetBkMode(buf_dc, TRANSPARENT);
                SetTextColor(buf_dc, theme::ACCENT_GOLD);
                let mut rb = RECT {
                    left: bx,
                    top: by,
                    right: bx + badge_w,
                    bottom: by + badge_h,
                };
                draw_text_str(
                    buf_dc,
                    &format!("{} x {} px", sel.width, sel.height),
                    &mut rb,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
                SelectObject(buf_dc, of);
                let _ = DeleteObject(font);
            }
        }

        let _ = BitBlt(hdc, 0, 0, w, h, buf_dc, 0, 0, SRCCOPY);

        SelectObject(src_dc, old_src);
        let _ = DeleteDC(src_dc);
        SelectObject(buf_dc, old_buf);
        let _ = DeleteDC(buf_dc);
    });

    let _ = EndPaint(hwnd, &ps);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crop_bgra_extracts_exact_subregion() {
        // 4x4 synthetic BGRA image where each pixel encodes (x, y, 100, 255)
        let mut src = Vec::with_capacity(4 * 4 * 4);
        for y in 0..4u8 {
            for x in 0..4u8 {
                src.extend_from_slice(&[x, y, 100, 255]);
            }
        }
        let crop = VirtualRect::new(1, 2, 2, 2);
        let sub = crop_bgra(&src, 4, 4, crop).expect("valid crop");
        assert_eq!(sub.len(), 2 * 2 * 4);
        // Top-left of crop is (1, 2)
        assert_eq!(&sub[0..4], &[1, 2, 100, 255]);
        // Bottom-right of crop is (2, 3)
        assert_eq!(&sub[12..16], &[2, 3, 100, 255]);
    }

    #[test]
    fn crop_bgra_rejects_out_of_bounds() {
        let src = vec![0u8; 4 * 4 * 4];
        assert!(crop_bgra(&src, 4, 4, VirtualRect::new(-1, 0, 2, 2)).is_none());
        assert!(crop_bgra(&src, 4, 4, VirtualRect::new(3, 3, 2, 2)).is_none());
    }

    #[test]
    fn format_ocr_lines_trims_and_joins_with_crlf() {
        let lines = vec![
            "  Hello World  ".to_string(),
            "   ".to_string(),
            "Runa Toys".to_string(),
        ];
        assert_eq!(format_ocr_lines(&lines), "Hello World\r\nRuna Toys");
    }

    #[test]
    fn upscale_2x_doubles_dimensions() {
        let src = vec![10, 20, 30, 255, 40, 50, 60, 255];
        let (out, nw, nh) = upscale_bgra_2x(&src, 2, 1);
        assert_eq!((nw, nh), (4, 2));
        assert_eq!(out.len(), 4 * 2 * 4);
        assert_eq!(&out[0..4], &[10, 20, 30, 255]);
        assert_eq!(&out[8..12], &[40, 50, 60, 255]);
    }
}
