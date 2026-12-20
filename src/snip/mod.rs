pub mod capture;
pub mod clipboard;
pub mod markup;
pub mod pin;

use crate::log;
use crate::screen::{
    create_top_down_dib, draw_text_str, get_cursor_pos, get_monitor_bounds_at_point, hinstance,
    show_osd_toast_styled, trim_working_set, ScreenCapture, ToastKind, VirtualRect,
};
use crate::theme::{
    self, create_ui_font, draw_close_icon, draw_eyedropper_icon, draw_rounded_box, point_dpi, rgb,
    scale_px, WEIGHT_BOLD, WEIGHT_NORMAL, WEIGHT_SEMIBOLD,
};
use capture::{capture_virtual_screen, enumerate_snap_windows, hit_test_window, WindowSnapRect};
use clipboard::{
    encode_clipboard_bundle, read_clipboard_text, save_png_dialog, write_encoded_to_clipboard,
    write_png_bytes_quick,
};
use markup::{
    constrain_shift, render_composition_rgba, Annotation, MarkupDoc, MarkupTool, Pt, Rgba,
    PALETTE_SWATCHES, STROKE_SIZES,
};
use std::cell::RefCell;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Mutex, OnceLock};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreatePen, CreateSolidBrush,
    DeleteDC, DeleteObject, Ellipse, EndPaint, FillRect, GetDC, GetStockObject, InvalidateRect,
    LineTo, MoveToEx, Polygon, Rectangle, ReleaseDC, RoundRect, SelectObject, SetBkMode,
    SetTextColor, UpdateWindow, DT_CENTER, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER,
    HBITMAP, HDC, NULL_BRUSH, PAINTSTRUCT, PS_DOT, PS_SOLID, SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, SetFocus, VK_BACK, VK_CONTROL, VK_DELETE, VK_ESCAPE,
    VK_F4, VK_MENU, VK_RETURN, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, CreateWindowExW, DefWindowProcW, DestroyWindow, GetForegroundWindow,
    GetWindowThreadProcessId, LoadCursorW, PostMessageW, RegisterClassExW, SetCursor,
    SetForegroundWindow, ShowWindow, CS_HREDRAW, CS_VREDRAW, IDC_ARROW, IDC_CROSS, IDC_HAND,
    IDC_IBEAM, IDC_SIZEALL, IDC_SIZENESW, IDC_SIZENS, IDC_SIZENWSE, IDC_SIZEWE, SW_SHOW, WM_APP,
    WM_CANCELMODE, WM_CAPTURECHANGED, WM_CHAR, WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_RBUTTONDOWN,
    WM_SETCURSOR, WM_SYSKEYDOWN, WNDCLASSEXW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

pub const WM_APP_SNIP_TO_COLOR: u32 = WM_APP + 50;
pub const WM_APP_SNIP_TO_OCR: u32 = WM_APP + 51;
pub const WM_APP_SNIP_MARKUP_CHANGED: u32 = WM_APP + 52;
pub const WM_APP_SNIP_TOAST: u32 = WM_APP + 53;
pub const WM_APP_SNIP_SAVE_AS: u32 = WM_APP + 54;
pub const WM_APP_CLI_SNIP_QUICK: u32 = WM_APP + 55;
pub const WM_APP_CLI_SNIP_EDIT: u32 = WM_APP + 56;

const OVERLAY_CLASS: PCWSTR = w!("RunaToysSnipOverlay");

static HUB_HWND: AtomicIsize = AtomicIsize::new(0);
static SNIP_ACTIVE: AtomicBool = AtomicBool::new(false);
static SAVE_DIALOG_OPEN: AtomicBool = AtomicBool::new(false);

struct PendingToast {
    title: String,
    subtitle: String,
    kind: ToastKind,
    clipboard_bundle: Option<(Vec<u8>, Vec<u8>)>,
}

struct PendingSaveAs {
    rgba: Vec<u8>,
    width: u32,
    height: u32,
    save_dir: Option<PathBuf>,
}

static PENDING_TOAST: OnceLock<Mutex<Option<PendingToast>>> = OnceLock::new();
static PENDING_SAVE_AS: OnceLock<Mutex<Option<PendingSaveAs>>> = OnceLock::new();

fn toast_slot() -> &'static Mutex<Option<PendingToast>> {
    PENDING_TOAST.get_or_init(|| Mutex::new(None))
}

fn save_as_slot() -> &'static Mutex<Option<PendingSaveAs>> {
    PENDING_SAVE_AS.get_or_init(|| Mutex::new(None))
}

fn post_async_toast(
    title: String,
    subtitle: String,
    kind: ToastKind,
    clipboard_bundle: Option<(Vec<u8>, Vec<u8>)>,
) {
    if let Ok(mut g) = toast_slot().lock() {
        *g = Some(PendingToast {
            title,
            subtitle,
            kind,
            clipboard_bundle,
        });
    }
    let hub = HWND(HUB_HWND.load(Ordering::Relaxed) as *mut _);
    if !hub.0.is_null() {
        unsafe {
            let _ = PostMessageW(hub, WM_APP_SNIP_TOAST, WPARAM(0), LPARAM(0));
        }
    }
}

pub fn handle_snip_toast(hub_hwnd: HWND) {
    let item = toast_slot().lock().ok().and_then(|mut g| g.take());
    if let Some(t) = item {
        if let Some((png_bytes, dib_bytes)) = t.clipboard_bundle {
            if let Err(e) = write_encoded_to_clipboard(hub_hwnd, &png_bytes, &dib_bytes) {
                show_osd_toast_styled("Falha no Ctrl+C", &e, ToastKind::Error);
                return;
            }
        }
        show_osd_toast_styled(&t.title, &t.subtitle, t.kind);
    }
}

pub fn handle_snip_save_as(owner: HWND) {
    let Some(job) = save_as_slot().lock().ok().and_then(|mut g| g.take()) else {
        return;
    };
    if SAVE_DIALOG_OPEN.swap(true, Ordering::AcqRel) {
        return;
    }
    let res = save_png_dialog(
        owner,
        &job.rgba,
        job.width,
        job.height,
        job.save_dir.as_deref(),
    );
    SAVE_DIALOG_OPEN.store(false, Ordering::Release);
    match res {
        Ok(Some(path)) => show_osd_toast_styled(
            "Captura salva",
            &path.file_name().unwrap_or_default().to_string_lossy(),
            ToastKind::Success,
        ),
        Ok(None) => {}
        Err(e) => show_osd_toast_styled("Falha ao salvar", &e, ToastKind::Error),
    }
}

/// Offloads PNG + CF_DIB encoding and optional auto-save to a worker thread, then posts the
/// ready bundle back to HUB_HWND so OpenClipboard(hub_hwnd) runs with a valid owning HWND (< 2 ms).
pub fn dispatch_async_export_copy(
    rgba: Vec<u8>,
    w: u32,
    h: u32,
    auto_save: bool,
    save_dir: Option<PathBuf>,
) {
    std::thread::spawn(move || match encode_clipboard_bundle(&rgba, w, h) {
        Ok((png_bytes, dib_bytes)) => {
            let mut sub = format!("{w} x {h} px na area de transferencia");
            if auto_save {
                if let Ok(path) = write_png_bytes_quick(&png_bytes, save_dir.as_deref()) {
                    let fname = path.file_name().unwrap_or_default().to_string_lossy();
                    sub = format!("{w} x {h} px  |  Salvo: {fname}");
                }
            }
            post_async_toast(
                "Captura copiada".to_string(),
                sub,
                ToastKind::Success,
                Some((png_bytes, dib_bytes)),
            );
        }
        Err(e) => post_async_toast("Falha no Ctrl+C".to_string(), e, ToastKind::Error, None),
    });
}

/// Offloads single-pass PNG encode + quick save to a worker thread and copies on HUB_HWND.
pub fn dispatch_async_export_save_quick(
    rgba: Vec<u8>,
    w: u32,
    h: u32,
    save_dir: Option<PathBuf>,
) {
    std::thread::spawn(move || match encode_clipboard_bundle(&rgba, w, h) {
        Ok((png_bytes, dib_bytes)) => match write_png_bytes_quick(&png_bytes, save_dir.as_deref()) {
            Ok(path) => post_async_toast(
                "Captura salva e copiada".to_string(),
                path.file_name().unwrap_or_default().to_string_lossy().into_owned(),
                ToastKind::Success,
                Some((png_bytes, dib_bytes)),
            ),
            Err(e) => post_async_toast("Falha ao salvar".to_string(), e, ToastKind::Error, None),
        },
        Err(e) => post_async_toast("Falha ao salvar".to_string(), e, ToastKind::Error, None),
    });
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureShape {
    Rectangle,
    Window,
    FullScreen,
    Freeform,
}

impl CaptureShape {
    fn label(self) -> &'static str {
        match self {
            Self::Rectangle => "Retangulo",
            Self::Window => "Janela",
            Self::FullScreen => "Tela inteira",
            Self::Freeform => "Forma livre",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OverlayPhase {
    Selecting,
    Editing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResizeHandle {
    TopLeft,
    Top,
    TopRight,
    Right,
    BottomRight,
    Bottom,
    BottomLeft,
    Left,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OpenPopup {
    None,
    CaptureShape,
    CaptureAction,
    FillColor,
    StrokeColor,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HitAction {
    // Top bar
    ShapeDropdown,
    ToggleQuickMarkup,
    LaunchColorPicker,
    LaunchOcr,
    CloseOverlay,
    // Shape dropdown items
    PickShape(CaptureShape),
    // Editing toolbar Row 1
    CapturePrimary,
    CaptureMenu,
    QuickSave,
    OcrSelection,
    PinSelection,
    Tool(MarkupTool),
    Undo,
    Redo,
    Discard,
    // Capture dropdown items
    ActionCopy,
    ActionSaveQuick,
    ActionSaveAs,
    ActionPin,
    // Row 2 controls
    OpenFillMenu,
    OpenStrokeMenu,
    PickStrokeSize(usize),
    PickInlineColor(usize),
    ToggleTextPill,
    // Color popups
    PickFillNone,
    PickFillColor(usize),
    PickStrokeColor(usize),
    // Resize handles
    Resize(ResizeHandle),
}

#[derive(Debug, Clone)]
struct UiButton {
    rect: RECT,
    action: HitAction,
    tooltip: &'static str,
}

#[derive(Debug, Clone)]
pub struct SnipLaunchOptions {
    pub quick_markup: bool,
    pub auto_save: bool,
    pub save_dir: Option<PathBuf>,
}

enum DragOp {
    None,
    SelectRect { start_x: i32, start_y: i32 },
    SelectFreeform,
    ResizeCrop { handle: ResizeHandle, start_x: i32, start_y: i32, orig: VirtualRect },
    DrawDraft { start_x: f32, start_y: f32 },
    MoveSelected { idx: usize, last_x: f32, last_y: f32, snapshotted: bool },
    Erasing { last_x: f32, last_y: f32, snapshotted: bool },
}

struct SnipSession {
    class_registered: bool,
    hwnd: HWND,
    capture: Option<ScreenCapture>,
    snap_windows: Vec<WindowSnapRect>,
    orig_hbm: HBITMAP,
    dim_hbm: HBITMAP,
    back_hbm: HBITMAP,
    comp_hbm: HBITMAP,
    comp_bits: *mut u8,
    comp_w: i32,
    comp_h: i32,
    comp_dirty: bool,
    phase: OverlayPhase,
    shape: CaptureShape,
    quick_markup: bool,
    auto_save: bool,
    save_dir: Option<PathBuf>,
    active_work: VirtualRect,
    dpi: u32,
    // Selection in overlay-local coordinates (0..vscreen.width, 0..vscreen.height)
    crop: Option<VirtualRect>,
    hover_rect: Option<VirtualRect>,
    hover_title: String,
    freeform_raw: Vec<Pt>,
    freeform_local: Option<Vec<Pt>>,
    // Markup editing state
    doc: MarkupDoc,
    tool: MarkupTool,
    shapes_tray_open: bool,
    last_shape_tool: MarkupTool,
    stroke_color: Rgba,
    fill_color: Option<Rgba>,
    stroke_size_idx: usize,
    text_pill_bg: bool,
    draft: Option<Annotation>,
    active_text: Option<(f32, f32, String)>,
    pending_high_surrogate: Option<u16>,
    drag: DragOp,
    // Pointer & UI chrome
    open_popup: OpenPopup,
    buttons: Vec<UiButton>,
    hover_action: Option<HitAction>,
    hover_tooltip: Option<(RECT, &'static str)>,
}

impl Default for SnipSession {
    fn default() -> Self {
        Self {
            class_registered: false,
            hwnd: HWND::default(),
            capture: None,
            snap_windows: Vec::new(),
            orig_hbm: HBITMAP::default(),
            dim_hbm: HBITMAP::default(),
            back_hbm: HBITMAP::default(),
            comp_hbm: HBITMAP::default(),
            comp_bits: std::ptr::null_mut(),
            comp_w: 0,
            comp_h: 0,
            comp_dirty: true,
            phase: OverlayPhase::Selecting,
            shape: CaptureShape::Rectangle,
            quick_markup: false,
            auto_save: false,
            save_dir: None,
            active_work: VirtualRect::new(0, 0, 1920, 1080),
            dpi: 96,
            crop: None,
            hover_rect: None,
            hover_title: String::new(),
            freeform_raw: Vec::new(),
            freeform_local: None,
            doc: MarkupDoc::new(),
            tool: MarkupTool::Pen,
            shapes_tray_open: false,
            last_shape_tool: MarkupTool::Arrow,
            stroke_color: PALETTE_SWATCHES[0].1,
            fill_color: None,
            stroke_size_idx: 1, // 4 px default
            text_pill_bg: true,
            draft: None,
            active_text: None,
            pending_high_surrogate: None,
            drag: DragOp::None,
            open_popup: OpenPopup::None,
            buttons: Vec::new(),
            hover_action: None,
            hover_tooltip: None,
        }
    }
}

thread_local! {
    static SESSION: RefCell<SnipSession> = RefCell::new(SnipSession::default());
}

/// Lock-free check safe to call from WH_KEYBOARD_LL.
pub fn is_active() -> bool {
    SNIP_ACTIVE.load(Ordering::Acquire)
}

/// Forces foreground activation even when triggered via WH_KEYBOARD_LL PostMessageW.
unsafe fn force_foreground(hwnd: HWND) {
    let fg = GetForegroundWindow();
    let cur_tid = GetCurrentThreadId();
    let fg_tid = if !fg.0.is_null() {
        GetWindowThreadProcessId(fg, None)
    } else {
        0
    };
    let attached = fg_tid != 0 && fg_tid != cur_tid && AttachThreadInput(fg_tid, cur_tid, true).as_bool();
    let _ = BringWindowToTop(hwnd);
    let _ = SetForegroundWindow(hwnd);
    let _ = SetFocus(hwnd);
    if attached {
        let _ = AttachThreadInput(fg_tid, cur_tid, false);
    }
}

pub fn start(hub_hwnd: HWND, opts: SnipLaunchOptions) {
    HUB_HWND.store(hub_hwnd.0 as isize, Ordering::SeqCst);

    if is_active() {
        cancel();
        return;
    }

    // Cancel any peer fullscreen overlay first so two WS_EX_TOPMOST overlays never stack.
    crate::color_picker::cancel();
    crate::text_extractor::cancel();
    unsafe {
        let _ = DwmFlush();
    }

    ensure_overlay_class();
    let (cx, cy) = get_cursor_pos();
    let (_mon_bounds, mon_work) = get_monitor_bounds_at_point(cx, cy);
    let dpi = point_dpi(cx, cy);

    let capture = match capture_virtual_screen() {
        Ok(c) => c,
        Err(e) => {
            show_osd_toast_styled("Captura falhou", &e, ToastKind::Error);
            return;
        }
    };
    let snap_windows = enumerate_snap_windows(capture.rect);

    let (orig_hbm, dim_hbm, back_hbm) = match create_session_bitmaps(&capture) {
        Ok(triple) => triple,
        Err(e) => {
            show_osd_toast_styled("Captura falhou", &e, ToastKind::Error);
            return;
        }
    };

    let vrect = capture.rect;
    SESSION.with(|s| {
        let mut st = s.borrow_mut();
        st.capture = Some(capture);
        st.snap_windows = snap_windows;
        st.orig_hbm = orig_hbm;
        st.dim_hbm = dim_hbm;
        st.back_hbm = back_hbm;
        st.comp_hbm = HBITMAP::default();
        st.comp_bits = std::ptr::null_mut();
        st.comp_w = 0;
        st.comp_h = 0;
        st.comp_dirty = true;
        st.phase = OverlayPhase::Selecting;
        st.quick_markup = opts.quick_markup;
        st.auto_save = opts.auto_save;
        st.save_dir = opts.save_dir;
        st.active_work = VirtualRect::new(
            mon_work.x - vrect.x,
            mon_work.y - vrect.y,
            mon_work.width,
            mon_work.height,
        );
        st.dpi = dpi;
        st.crop = None;
        st.hover_rect = None;
        st.hover_title.clear();
        st.freeform_raw.clear();
        st.freeform_local = None;
        st.doc = MarkupDoc::new();
        st.draft = None;
        st.active_text = None;
        st.pending_high_surrogate = None;
        st.drag = DragOp::None;
        st.open_popup = OpenPopup::None;
        st.buttons.clear();
        st.hover_action = None;
        st.hover_tooltip = None;
    });

    let hwnd = unsafe {
        match CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            OVERLAY_CLASS,
            w!("Runa Snip"),
            WS_POPUP,
            vrect.x,
            vrect.y,
            vrect.width,
            vrect.height,
            HWND::default(),
            None,
            hinstance(),
            None,
        ) {
            Ok(h) => h,
            Err(e) => {
                log::error(&format!("snip CreateWindowExW failed: {e}"));
                free_session_resources();
                return;
            }
        }
    };

    SESSION.with(|s| {
        s.borrow_mut().hwnd = hwnd;
    });
    SNIP_ACTIVE.store(true, Ordering::Release);

    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        force_foreground(hwnd);
        let _ = InvalidateRect(hwnd, None, false);
        let _ = UpdateWindow(hwnd);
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

pub fn cleanup_all() {
    cancel();
    pin::cleanup_all();
}

pub fn self_test_gui_lifecycle() -> Result<String, String> {
    let live_cap = capture_virtual_screen()?;
    let lit = capture::sample_non_black_pixels(&live_cap);
    if lit == 0 {
        return Err("capture_virtual_screen returned all-black buffer".to_string());
    }
    let full_w = 120;
    let full_h = 80;
    let full_bgra = vec![220u8; (full_w * full_h * 4) as usize];
    let mut doc = MarkupDoc::new();
    doc.push(Annotation::Rect {
        x1: 10.0,
        y1: 10.0,
        x2: 60.0,
        y2: 50.0,
        stroke: Some(PALETTE_SWATCHES[0].1),
        fill: None,
        width: 3.0,
    });
    doc.push(Annotation::Line {
        x1: 65.0,
        y1: 40.0,
        x2: 105.0,
        y2: 20.0,
        color: PALETTE_SWATCHES[2].1,
        width: 4.0,
        arrow: true,
    });
    doc.push(Annotation::StepBadge {
        cx: 24.0,
        cy: 24.0,
        number: 1,
        color: PALETTE_SWATCHES[1].1,
        radius: 11.0,
    });
    doc.push(Annotation::Text {
        x: 10.0,
        y: 52.0,
        text: "Runa Snip OK".to_string(),
        color: PALETTE_SWATCHES[6].1,
        font_px: 14,
        pill_bg: true,
    });
    let rgba = render_composition_rgba(
        &full_bgra,
        full_w,
        full_h,
        VirtualRect::new(0, 0, full_w, full_h),
        None,
        &doc,
        None,
        false,
    )
    .ok_or_else(|| "render_composition_rgba returned None".to_string())?;
    let png = clipboard::encode_png_bytes(&rgba, full_w as u32, full_h as u32)?;
    let dib = clipboard::build_cf_dib_payload(&rgba, full_w as u32, full_h as u32)?;
    let pin_msg = pin::self_test_pin_lifecycle()?;
    Ok(format!(
        "LiveCapture {}x{} (lit_samples={}) | Markup PNG={}B DIB={}B | {pin_msg}",
        live_cap.rect.width,
        live_cap.rect.height,
        lit,
        png.len(),
        dib.len()
    ))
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
        if back_hbm.is_invalid() {
            let _ = DeleteObject(orig_hbm);
            let _ = DeleteObject(dim_hbm);
            ReleaseDC(HWND::default(), screen_dc);
            return Err("CreateCompatibleBitmap failed".to_string());
        }

        let len = cap.bgra.len();
        std::ptr::copy_nonoverlapping(cap.bgra.as_ptr(), orig_bits, len);
        let dim_slice = std::slice::from_raw_parts_mut(dim_bits, len);
        for (dst, src) in dim_slice.chunks_exact_mut(4).zip(cap.bgra.chunks_exact(4)) {
            dst[0] = ((src[0] as u16 * 124) >> 8) as u8;
            dst[1] = ((src[1] as u16 * 124) >> 8) as u8;
            dst[2] = ((src[2] as u16 * 124) >> 8) as u8;
            dst[3] = 255;
        }

        ReleaseDC(HWND::default(), screen_dc);
        Ok((orig_hbm, dim_hbm, back_hbm))
    }
}

fn free_session_resources() {
    SNIP_ACTIVE.store(false, Ordering::Release);
    let (orig, dim, back, comp) = SESSION.with(|s| {
        let mut st = s.borrow_mut();
        st.hwnd = HWND::default();
        st.capture = None;
        st.snap_windows.clear();
        st.crop = None;
        st.freeform_raw.clear();
        st.freeform_local = None;
        st.doc = MarkupDoc::new();
        st.draft = None;
        st.active_text = None;
        st.pending_high_surrogate = None;
        st.drag = DragOp::None;
        st.buttons.clear();
        let orig = st.orig_hbm;
        let dim = st.dim_hbm;
        let back = st.back_hbm;
        let comp = st.comp_hbm;
        st.orig_hbm = HBITMAP::default();
        st.dim_hbm = HBITMAP::default();
        st.back_hbm = HBITMAP::default();
        st.comp_hbm = HBITMAP::default();
        st.comp_bits = std::ptr::null_mut();
        st.comp_w = 0;
        st.comp_h = 0;
        (orig, dim, back, comp)
    });
    unsafe {
        for hbm in [orig, dim, back, comp] {
            if !hbm.is_invalid() {
                let _ = DeleteObject(hbm);
            }
        }
    }
    trim_working_set();
}

// ============================================================================
// Finalize Export Actions (Copy, Save, Save As, Pin, OCR)
// ============================================================================

#[derive(Clone, Copy)]
enum FinishMode {
    Copy,
    SaveQuick,
    SaveAs,
    Pin,
    Ocr,
}

fn commit_active_text(st: &mut SnipSession) {
    if let Some((tx, ty, text)) = st.active_text.take() {
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            let font_px = match st.stroke_size_idx {
                0 => 15,
                1 => 20,
                2 => 26,
                _ => 34,
            };
            st.doc.push(Annotation::Text {
                x: tx,
                y: ty,
                text: trimmed.to_string(),
                color: st.stroke_color,
                font_px,
                pill_bg: st.text_pill_bg,
            });
            st.comp_dirty = true;
        }
    }
}

fn execute_finish(hwnd: HWND, mode: FinishMode) {
    let payload = SESSION.with(|s| {
        let mut st = s.borrow_mut();
        commit_active_text(&mut st);
        let cap = st.capture.as_ref()?;
        let crop = st.crop?;
        if crop.is_empty() {
            return None;
        }
        let rgba = render_composition_rgba(
            &cap.bgra,
            cap.rect.width,
            cap.rect.height,
            crop,
            st.freeform_local.as_deref(),
            &st.doc,
            None,
            false,
        )?;
        let abs_rect = VirtualRect::new(
            cap.rect.x + crop.x,
            cap.rect.y + crop.y,
            crop.width,
            crop.height,
        );
        Some((
            rgba,
            crop.width as u32,
            crop.height as u32,
            abs_rect,
            st.auto_save,
            st.save_dir.clone(),
        ))
    });

    // Destroy overlay FIRST so Windows focus returns cleanly and Save Dialog / Pin isn't behind overlay!
    unsafe {
        let _ = DestroyWindow(hwnd);
    }

    let Some((rgba, w, h, abs_rect, auto_save, save_dir)) = payload else {
        return;
    };

    match mode {
        FinishMode::Copy => {
            dispatch_async_export_copy(rgba, w, h, auto_save, save_dir);
        }
        FinishMode::SaveQuick => {
            dispatch_async_export_save_quick(rgba, w, h, save_dir);
        }
        FinishMode::SaveAs => {
            if let Ok(mut g) = save_as_slot().lock() {
                *g = Some(PendingSaveAs {
                    rgba,
                    width: w,
                    height: h,
                    save_dir,
                });
            }
            let hub = HWND(HUB_HWND.load(Ordering::Relaxed) as *mut _);
            if !hub.0.is_null() {
                unsafe {
                    let _ = PostMessageW(hub, WM_APP_SNIP_SAVE_AS, WPARAM(0), LPARAM(0));
                }
            }
        }
        FinishMode::Pin => match pin::spawn_pin(rgba, w, h, abs_rect, save_dir) {
            Ok(_) => show_osd_toast_styled(
                "Captura fixada na tela",
                "Arraste para mover  |  Scroll: zoom  |  Esc: fechar",
                ToastKind::Info,
            ),
            Err(e) => show_osd_toast_styled("Falha ao fixar", &e, ToastKind::Error),
        },
        FinishMode::Ocr => {
            let mut bgra = vec![0u8; rgba.len()];
            for (d, s) in bgra.chunks_exact_mut(4).zip(rgba.chunks_exact(4)) {
                d[0] = s[2];
                d[1] = s[1];
                d[2] = s[0];
                d[3] = 255;
            }
            let hub = HWND(HUB_HWND.load(Ordering::Relaxed) as *mut _);
            crate::text_extractor::run_ocr_on_bgra(hub, bgra, w as i32, h as i32);
        }
    }
}

// ============================================================================
// Window Procedure & Event Handling
// ============================================================================

unsafe extern "system" fn overlay_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match catch_unwind(AssertUnwindSafe(|| {
        overlay_wnd_proc_inner(hwnd, msg, wparam, lparam)
    })) {
        Ok(r) => r,
        Err(p) => {
            let _ = ReleaseCapture();
            log::log_caught_panic("snip::overlay_wnd_proc", p.as_ref());
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
    }
}

fn lparam_xy(lparam: LPARAM) -> (i32, i32) {
    let x = (lparam.0 & 0xFFFF) as i16 as i32;
    let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
    (x, y)
}

fn pt_in_rect(r: RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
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
            let cursor_id = SESSION.with(|s| {
                let st = s.borrow();
                if let Some(act) = st.hover_action {
                    return match act {
                        HitAction::Resize(ResizeHandle::TopLeft | ResizeHandle::BottomRight) => IDC_SIZENWSE,
                        HitAction::Resize(ResizeHandle::TopRight | ResizeHandle::BottomLeft) => IDC_SIZENESW,
                        HitAction::Resize(ResizeHandle::Top | ResizeHandle::Bottom) => IDC_SIZENS,
                        HitAction::Resize(ResizeHandle::Left | ResizeHandle::Right) => IDC_SIZEWE,
                        _ => IDC_HAND,
                    };
                }
                match st.phase {
                    OverlayPhase::Selecting => {
                        if matches!(st.shape, CaptureShape::Window | CaptureShape::FullScreen) {
                            IDC_HAND
                        } else {
                            IDC_CROSS
                        }
                    }
                    OverlayPhase::Editing => match st.tool {
                        MarkupTool::Select => IDC_SIZEALL,
                        MarkupTool::Text => IDC_IBEAM,
                        MarkupTool::Eraser => IDC_ARROW,
                        _ => IDC_CROSS,
                    },
                }
            });
            if let Ok(c) = LoadCursorW(None, cursor_id) {
                SetCursor(c);
            }
            LRESULT(1)
        }
        WM_CHAR => {
            let code_unit = (wparam.0 & 0xFFFF) as u16;
            let handled = SESSION.with(|s| {
                let mut st = s.borrow_mut();
                if st.active_text.is_none() {
                    st.pending_high_surrogate = None;
                    return false;
                }
                if code_unit == 0x08 {
                    st.pending_high_surrogate = None;
                    if let Some((_, _, ref mut text)) = st.active_text {
                        text.pop();
                    }
                    st.comp_dirty = true;
                    return true;
                }
                if code_unit == 0x0D || code_unit == 0x1B {
                    st.pending_high_surrogate = None;
                    return false;
                }
                if (0xD800..=0xDBFF).contains(&code_unit) {
                    st.pending_high_surrogate = Some(code_unit);
                    return false;
                }
                let decoded = if (0xDC00..=0xDFFF).contains(&code_unit) {
                    st.pending_high_surrogate
                        .take()
                        .and_then(|hi| char::decode_utf16([hi, code_unit]).next())
                        .and_then(|r| r.ok())
                } else {
                    st.pending_high_surrogate = None;
                    char::from_u32(code_unit as u32)
                };
                if let Some(c) = decoded {
                    if !c.is_control() {
                        if let Some((_, _, ref mut text)) = st.active_text {
                            if text.chars().count() < 120 {
                                text.push(c);
                                st.comp_dirty = true;
                                return true;
                            }
                        }
                    }
                }
                false
            });
            if handled {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_SYSKEYDOWN => {
            let vk = wparam.0 as u16;
            if vk == VK_F4.0 {
                let _ = DestroyWindow(hwnd);
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u16;
            let ctrl = (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0;
            let shift = (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0;
            let alt = (GetKeyState(VK_MENU.0 as i32) as u16 & 0x8000) != 0;
            if alt {
                return DefWindowProcW(hwnd, msg, wparam, lparam);
            }

            let typing_text = SESSION.with(|s| s.borrow().active_text.is_some());
            if typing_text {
                if vk == VK_ESCAPE.0 {
                    SESSION.with(|s| {
                        let mut st = s.borrow_mut();
                        st.active_text = None;
                        st.pending_high_surrogate = None;
                        st.comp_dirty = true;
                    });
                    let _ = InvalidateRect(hwnd, None, false);
                } else if vk == VK_RETURN.0 {
                    SESSION.with(|s| commit_active_text(&mut s.borrow_mut()));
                    let _ = InvalidateRect(hwnd, None, false);
                } else if ctrl && vk == b'V' as u16 {
                    if let Some(pasted) = read_clipboard_text(120) {
                        SESSION.with(|s| {
                            let mut st = s.borrow_mut();
                            if let Some((_, _, ref mut text)) = st.active_text {
                                for c in pasted.chars() {
                                    if !c.is_control() && text.chars().count() < 120 {
                                        text.push(c);
                                    }
                                }
                                st.comp_dirty = true;
                            }
                        });
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
                return LRESULT(0);
            }

            if vk == VK_ESCAPE.0 {
                let closed_popup = SESSION.with(|s| {
                    let mut st = s.borrow_mut();
                    if st.open_popup != OpenPopup::None {
                        st.open_popup = OpenPopup::None;
                        true
                    } else {
                        false
                    }
                });
                if closed_popup {
                    let _ = InvalidateRect(hwnd, None, false);
                } else {
                    let _ = DestroyWindow(hwnd);
                }
                return LRESULT(0);
            }

            let phase = SESSION.with(|s| s.borrow().phase);
            if phase == OverlayPhase::Selecting {
                if vk == VK_RETURN.0 || (ctrl && vk == b'C' as u16) {
                    let has_crop = SESSION.with(|s| s.borrow().crop.is_some());
                    if has_crop {
                        execute_finish(hwnd, FinishMode::Copy);
                    }
                    return LRESULT(0);
                }
                if ctrl && vk == b'E' as u16 {
                    toggle_quick_markup_pref();
                    let _ = InvalidateRect(hwnd, None, false);
                } else if vk == b'1' as u16 {
                    SESSION.with(|s| s.borrow_mut().shape = CaptureShape::Rectangle);
                    let _ = InvalidateRect(hwnd, None, false);
                } else if vk == b'2' as u16 {
                    SESSION.with(|s| s.borrow_mut().shape = CaptureShape::Window);
                    let _ = InvalidateRect(hwnd, None, false);
                } else if vk == b'3' as u16 {
                    SESSION.with(|s| s.borrow_mut().shape = CaptureShape::FullScreen);
                    let _ = InvalidateRect(hwnd, None, false);
                } else if vk == b'4' as u16 {
                    SESSION.with(|s| s.borrow_mut().shape = CaptureShape::Freeform);
                    let _ = InvalidateRect(hwnd, None, false);
                }
                return LRESULT(0);
            }

            // Editing phase hotkeys
            if vk == VK_RETURN.0 || (ctrl && vk == b'C' as u16) {
                execute_finish(hwnd, FinishMode::Copy);
                return LRESULT(0);
            }
            if ctrl && shift && vk == b'S' as u16 {
                execute_finish(hwnd, FinishMode::SaveAs);
                return LRESULT(0);
            }
            if ctrl && vk == b'S' as u16 {
                execute_finish(hwnd, FinishMode::SaveQuick);
                return LRESULT(0);
            }
            if ctrl && vk == b'P' as u16 {
                execute_finish(hwnd, FinishMode::Pin);
                return LRESULT(0);
            }
            if ctrl && shift && vk == b'Z' as u16 {
                SESSION.with(|s| {
                    let mut st = s.borrow_mut();
                    if st.doc.redo() {
                        st.comp_dirty = true;
                    }
                });
                let _ = InvalidateRect(hwnd, None, false);
                return LRESULT(0);
            }
            if ctrl && vk == b'Z' as u16 {
                SESSION.with(|s| {
                    let mut st = s.borrow_mut();
                    if st.doc.undo() {
                        st.comp_dirty = true;
                    }
                });
                let _ = InvalidateRect(hwnd, None, false);
                return LRESULT(0);
            }
            if ctrl && vk == b'Y' as u16 {
                SESSION.with(|s| {
                    let mut st = s.borrow_mut();
                    if st.doc.redo() {
                        st.comp_dirty = true;
                    }
                });
                let _ = InvalidateRect(hwnd, None, false);
                return LRESULT(0);
            }
            if vk == VK_DELETE.0 || vk == VK_BACK.0 {
                SESSION.with(|s| {
                    let mut st = s.borrow_mut();
                    if st.doc.delete_selected() {
                        st.comp_dirty = true;
                    }
                });
                let _ = InvalidateRect(hwnd, None, false);
                return LRESULT(0);
            }

            if !ctrl {
                let mapped = match vk as u8 {
                    b'V' => Some((MarkupTool::Select, false)),
                    b'P' => Some((MarkupTool::Pen, false)),
                    b'H' => Some((MarkupTool::Highlighter, false)),
                    b'E' => Some((MarkupTool::Eraser, false)),
                    b'R' => Some((MarkupTool::Rect, true)),
                    b'O' => Some((MarkupTool::Ellipse, true)),
                    b'L' => Some((MarkupTool::Line, true)),
                    b'A' => Some((MarkupTool::Arrow, true)),
                    b'T' => Some((MarkupTool::Text, false)),
                    b'N' => Some((MarkupTool::StepBadge, false)),
                    b'B' => Some((MarkupTool::Blur, false)),
                    _ => None,
                };
                if let Some((tool, open_shapes)) = mapped {
                    SESSION.with(|s| {
                        let mut st = s.borrow_mut();
                        let was_select = st.tool == MarkupTool::Select;
                        st.tool = tool;
                        st.shapes_tray_open = open_shapes;
                        if open_shapes {
                            st.last_shape_tool = tool;
                        }
                        if was_select != (tool == MarkupTool::Select) {
                            st.comp_dirty = true;
                        }
                        st.open_popup = OpenPopup::None;
                    });
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) as u16 as i16) as i32;
            SESSION.with(|s| {
                let mut st = s.borrow_mut();
                if st.phase == OverlayPhase::Editing {
                    if delta > 0 && st.stroke_size_idx + 1 < STROKE_SIZES.len() {
                        st.stroke_size_idx += 1;
                    } else if delta < 0 && st.stroke_size_idx > 0 {
                        st.stroke_size_idx -= 1;
                    }
                    if st.active_text.is_some() {
                        st.comp_dirty = true;
                    }
                }
            });
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_RBUTTONDOWN => {
            let should_destroy = SESSION.with(|s| {
                let mut st = s.borrow_mut();
                if !matches!(st.drag, DragOp::None) {
                    st.drag = DragOp::None;
                    st.draft = None;
                    st.freeform_raw.clear();
                    st.comp_dirty = true;
                    return false;
                }
                if st.open_popup != OpenPopup::None {
                    st.open_popup = OpenPopup::None;
                    return false;
                }
                if st.active_text.is_some() {
                    st.active_text = None;
                    st.pending_high_surrogate = None;
                    st.comp_dirty = true;
                    return false;
                }
                if st.phase == OverlayPhase::Editing {
                    if st.doc.selected.is_some() {
                        st.doc.selected = None;
                        st.comp_dirty = true;
                        return false;
                    }
                    // Never silently wipe existing markup on an accidental right-click!
                    return st.doc.items.is_empty();
                }
                true
            });
            if should_destroy {
                let _ = DestroyWindow(hwnd);
            } else {
                let _ = ReleaseCapture();
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED | WM_CANCELMODE => {
            let reset = SESSION.with(|s| {
                let mut st = s.borrow_mut();
                if !matches!(st.drag, DragOp::None) {
                    st.drag = DragOp::None;
                    st.draft = None;
                    st.freeform_raw.clear();
                    st.comp_dirty = true;
                    true
                } else {
                    false
                }
            });
            if reset {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let (x, y) = lparam_xy(lparam);
            handle_left_down(hwnd, x, y);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let (x, y) = lparam_xy(lparam);
            handle_mouse_move(hwnd, x, y);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let (x, y) = lparam_xy(lparam);
            handle_left_up(hwnd, x, y);
            LRESULT(0)
        }
        WM_PAINT => {
            paint_overlay(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            free_session_resources();
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn toggle_quick_markup_pref() {
    let new_val = SESSION.with(|s| {
        let mut st = s.borrow_mut();
        st.quick_markup = !st.quick_markup;
        st.quick_markup
    });
    let hub = HWND(HUB_HWND.load(Ordering::Relaxed) as *mut _);
    if !hub.0.is_null() {
        unsafe {
            let _ = PostMessageW(
                hub,
                WM_APP_SNIP_MARKUP_CHANGED,
                WPARAM(if new_val { 1 } else { 0 }),
                LPARAM(0),
            );
        }
    }
}

unsafe fn handle_left_down(hwnd: HWND, x: i32, y: i32) {
    // 1. Check UI buttons / popups / resize handles first (reverse order so popups win!)
    let hit = SESSION.with(|s| {
        let st = s.borrow();
        st.buttons
            .iter()
            .rev()
            .find(|b| pt_in_rect(b.rect, x, y))
            .map(|b| b.action)
    });

    if let Some(action) = hit {
        handle_button_action(hwnd, action, x, y);
        return;
    }

    // Clicking outside an open popup dismisses it cleanly
    let dismissed_popup = SESSION.with(|s| {
        let mut st = s.borrow_mut();
        if st.open_popup != OpenPopup::None {
            st.open_popup = OpenPopup::None;
            true
        } else {
            false
        }
    });
    if dismissed_popup {
        let _ = InvalidateRect(hwnd, None, false);
        return;
    }

    let phase = SESSION.with(|s| s.borrow().phase);
    match phase {
        OverlayPhase::Selecting => {
            let (shape, cap_rect) = SESSION.with(|s| {
                let st = s.borrow();
                (st.shape, st.capture.as_ref().map(|c| c.rect))
            });
            let Some(vrect) = cap_rect else {
                return;
            };
            match shape {
                CaptureShape::Rectangle => {
                    SESSION.with(|s| {
                        let mut st = s.borrow_mut();
                        st.drag = DragOp::SelectRect { start_x: x, start_y: y };
                        st.crop = None;
                        st.freeform_local = None;
                    });
                    SetCapture(hwnd);
                }
                CaptureShape::Freeform => {
                    SESSION.with(|s| {
                        let mut st = s.borrow_mut();
                        st.freeform_raw.clear();
                        st.freeform_raw.push(Pt::new(x as f32, y as f32));
                        st.drag = DragOp::SelectFreeform;
                        st.crop = None;
                    });
                    SetCapture(hwnd);
                }
                CaptureShape::Window => {
                    let chosen = SESSION.with(|s| {
                        let st = s.borrow();
                        hit_test_window(&st.snap_windows, vrect.x + x, vrect.y + y).map(|w| {
                            VirtualRect::new(
                                w.rect.x - vrect.x,
                                w.rect.y - vrect.y,
                                w.rect.width,
                                w.rect.height,
                            )
                        })
                    });
                    if let Some(crop) = chosen {
                        finalize_selection(hwnd, crop, None);
                    }
                }
                CaptureShape::FullScreen => {
                    let (mon, _) = get_monitor_bounds_at_point(vrect.x + x, vrect.y + y);
                    let left = (mon.x - vrect.x).clamp(0, vrect.width);
                    let top = (mon.y - vrect.y).clamp(0, vrect.height);
                    let right = (mon.right() - vrect.x).clamp(left, vrect.width);
                    let bottom = (mon.bottom() - vrect.y).clamp(top, vrect.height);
                    let crop = VirtualRect::new(left, top, right - left, bottom - top);
                    if !crop.is_empty() {
                        finalize_selection(hwnd, crop, None);
                    }
                }
            }
            let _ = InvalidateRect(hwnd, None, false);
        }
        OverlayPhase::Editing => {
            let start_draw = SESSION.with(|s| {
                let mut st = s.borrow_mut();
                commit_active_text(&mut st);
                let crop = st.crop?;
                if x < crop.x || x >= crop.right() || y < crop.y || y >= crop.bottom() {
                    st.doc.selected = None;
                    st.comp_dirty = true;
                    return Some(false);
                }
                let lx = (x - crop.x) as f32;
                let ly = (y - crop.y) as f32;
                let width = STROKE_SIZES[st.stroke_size_idx];

                match st.tool {
                    MarkupTool::Select => {
                        if let Some(idx) = st.doc.hit_test_topmost(lx, ly, 8.0) {
                            st.doc.selected = Some(idx);
                            st.drag = DragOp::MoveSelected {
                                idx,
                                last_x: lx,
                                last_y: ly,
                                snapshotted: false,
                            };
                            st.comp_dirty = true;
                            return Some(true);
                        } else {
                            st.doc.selected = None;
                            st.comp_dirty = true;
                            return Some(false);
                        }
                    }
                    MarkupTool::Eraser => {
                        let mut snapshotted = false;
                        if st.doc.erase_segment(lx, ly, lx, ly, 10.0, &mut snapshotted) {
                            st.comp_dirty = true;
                        }
                        st.drag = DragOp::Erasing {
                            last_x: lx,
                            last_y: ly,
                            snapshotted,
                        };
                        return Some(true);
                    }
                    MarkupTool::StepBadge => {
                        let num = st.doc.next_step;
                        let rad = (11.0 + width * 0.7).clamp(11.0, 20.0);
                        let col = st.stroke_color;
                        st.doc.push(Annotation::StepBadge {
                            cx: lx,
                            cy: ly,
                            number: num,
                            color: col,
                            radius: rad,
                        });
                        st.comp_dirty = true;
                        return Some(false);
                    }
                    MarkupTool::Text => {
                        let clamped_x = lx.clamp(4.0, (crop.width as f32 - 36.0).max(4.0));
                        let clamped_y = ly.clamp(4.0, (crop.height as f32 - 28.0).max(4.0));
                        st.active_text = Some((clamped_x, clamped_y, String::new()));
                        st.pending_high_surrogate = None;
                        st.comp_dirty = true;
                        return Some(false);
                    }
                    MarkupTool::Pen => {
                        st.draft = Some(Annotation::Stroke {
                            points: vec![Pt::new(lx, ly)],
                            color: st.stroke_color,
                            width,
                            highlighter: false,
                        });
                        st.drag = DragOp::DrawDraft { start_x: lx, start_y: ly };
                        st.comp_dirty = true;
                        return Some(true);
                    }
                    MarkupTool::Highlighter => {
                        st.draft = Some(Annotation::Stroke {
                            points: vec![Pt::new(lx, ly)],
                            color: st.stroke_color,
                            width: (width * 4.0).clamp(14.0, 36.0),
                            highlighter: true,
                        });
                        st.drag = DragOp::DrawDraft { start_x: lx, start_y: ly };
                        st.comp_dirty = true;
                        return Some(true);
                    }
                    MarkupTool::Rect => {
                        st.draft = Some(Annotation::Rect {
                            x1: lx,
                            y1: ly,
                            x2: lx,
                            y2: ly,
                            stroke: Some(st.stroke_color),
                            fill: st.fill_color,
                            width,
                        });
                        st.drag = DragOp::DrawDraft { start_x: lx, start_y: ly };
                        st.comp_dirty = true;
                        return Some(true);
                    }
                    MarkupTool::Ellipse => {
                        st.draft = Some(Annotation::Ellipse {
                            x1: lx,
                            y1: ly,
                            x2: lx,
                            y2: ly,
                            stroke: Some(st.stroke_color),
                            fill: st.fill_color,
                            width,
                        });
                        st.drag = DragOp::DrawDraft { start_x: lx, start_y: ly };
                        st.comp_dirty = true;
                        return Some(true);
                    }
                    MarkupTool::Line | MarkupTool::Arrow => {
                        st.draft = Some(Annotation::Line {
                            x1: lx,
                            y1: ly,
                            x2: lx,
                            y2: ly,
                            color: st.stroke_color,
                            width,
                            arrow: st.tool == MarkupTool::Arrow,
                        });
                        st.drag = DragOp::DrawDraft { start_x: lx, start_y: ly };
                        st.comp_dirty = true;
                        return Some(true);
                    }
                    MarkupTool::Blur => {
                        st.draft = Some(Annotation::Blur {
                            x1: lx,
                            y1: ly,
                            x2: lx,
                            y2: ly,
                            block_size: 12,
                        });
                        st.drag = DragOp::DrawDraft { start_x: lx, start_y: ly };
                        st.comp_dirty = true;
                        return Some(true);
                    }
                }
            });
            if start_draw == Some(true) {
                SetCapture(hwnd);
            }
            let _ = InvalidateRect(hwnd, None, false);
        }
    }
}

unsafe fn handle_button_action(hwnd: HWND, action: HitAction, x: i32, y: i32) {
    match action {
        HitAction::CloseOverlay | HitAction::Discard => {
            let _ = DestroyWindow(hwnd);
        }
        HitAction::LaunchColorPicker => {
            let _ = DestroyWindow(hwnd);
            let _ = DwmFlush();
            let hub = HWND(HUB_HWND.load(Ordering::Relaxed) as *mut _);
            if !hub.0.is_null() {
                let _ = PostMessageW(hub, WM_APP_SNIP_TO_COLOR, WPARAM(0), LPARAM(0));
            }
        }
        HitAction::LaunchOcr => {
            let _ = DestroyWindow(hwnd);
            let _ = DwmFlush();
            let hub = HWND(HUB_HWND.load(Ordering::Relaxed) as *mut _);
            if !hub.0.is_null() {
                let _ = PostMessageW(hub, WM_APP_SNIP_TO_OCR, WPARAM(0), LPARAM(0));
            }
        }
        HitAction::ToggleQuickMarkup => {
            toggle_quick_markup_pref();
            SESSION.with(|s| s.borrow_mut().open_popup = OpenPopup::None);
            let _ = InvalidateRect(hwnd, None, false);
        }
        HitAction::ShapeDropdown => {
            SESSION.with(|s| {
                let mut st = s.borrow_mut();
                st.open_popup = if st.open_popup == OpenPopup::CaptureShape {
                    OpenPopup::None
                } else {
                    OpenPopup::CaptureShape
                };
            });
            let _ = InvalidateRect(hwnd, None, false);
        }
        HitAction::PickShape(sh) => {
            SESSION.with(|s| {
                let mut st = s.borrow_mut();
                st.shape = sh;
                st.open_popup = OpenPopup::None;
                st.hover_rect = None;
            });
            let _ = InvalidateRect(hwnd, None, false);
        }
        HitAction::CapturePrimary | HitAction::ActionCopy => {
            execute_finish(hwnd, FinishMode::Copy);
        }
        HitAction::CaptureMenu => {
            SESSION.with(|s| {
                let mut st = s.borrow_mut();
                st.open_popup = if st.open_popup == OpenPopup::CaptureAction {
                    OpenPopup::None
                } else {
                    OpenPopup::CaptureAction
                };
            });
            let _ = InvalidateRect(hwnd, None, false);
        }
        HitAction::QuickSave | HitAction::ActionSaveQuick => {
            execute_finish(hwnd, FinishMode::SaveQuick);
        }
        HitAction::ActionSaveAs => {
            execute_finish(hwnd, FinishMode::SaveAs);
        }
        HitAction::PinSelection | HitAction::ActionPin => {
            execute_finish(hwnd, FinishMode::Pin);
        }
        HitAction::OcrSelection => {
            execute_finish(hwnd, FinishMode::Ocr);
        }
        HitAction::Tool(t) => {
            SESSION.with(|s| {
                let mut st = s.borrow_mut();
                commit_active_text(&mut st);
                let was_select = st.tool == MarkupTool::Select;
                st.tool = t;
                if was_select != (t == MarkupTool::Select) {
                    st.comp_dirty = true;
                }
                st.open_popup = OpenPopup::None;
            });
            let _ = InvalidateRect(hwnd, None, false);
        }
        HitAction::Undo => {
            SESSION.with(|s| {
                let mut st = s.borrow_mut();
                if st.doc.undo() {
                    st.comp_dirty = true;
                }
            });
            let _ = InvalidateRect(hwnd, None, false);
        }
        HitAction::Redo => {
            SESSION.with(|s| {
                let mut st = s.borrow_mut();
                if st.doc.redo() {
                    st.comp_dirty = true;
                }
            });
            let _ = InvalidateRect(hwnd, None, false);
        }
        HitAction::OpenFillMenu => {
            SESSION.with(|s| {
                let mut st = s.borrow_mut();
                st.open_popup = if st.open_popup == OpenPopup::FillColor {
                    OpenPopup::None
                } else {
                    OpenPopup::FillColor
                };
            });
            let _ = InvalidateRect(hwnd, None, false);
        }
        HitAction::OpenStrokeMenu => {
            SESSION.with(|s| {
                let mut st = s.borrow_mut();
                st.open_popup = if st.open_popup == OpenPopup::StrokeColor {
                    OpenPopup::None
                } else {
                    OpenPopup::StrokeColor
                };
            });
            let _ = InvalidateRect(hwnd, None, false);
        }
        HitAction::PickFillNone => {
            SESSION.with(|s| {
                let mut st = s.borrow_mut();
                st.fill_color = None;
                st.open_popup = OpenPopup::None;
            });
            let _ = InvalidateRect(hwnd, None, false);
        }
        HitAction::PickFillColor(idx) => {
            SESSION.with(|s| {
                let mut st = s.borrow_mut();
                if let Some((_, col)) = PALETTE_SWATCHES.get(idx) {
                    st.fill_color = Some(col.with_alpha(150));
                }
                st.open_popup = OpenPopup::None;
            });
            let _ = InvalidateRect(hwnd, None, false);
        }
        HitAction::PickStrokeColor(idx) | HitAction::PickInlineColor(idx) => {
            SESSION.with(|s| {
                let mut st = s.borrow_mut();
                if let Some((_, col)) = PALETTE_SWATCHES.get(idx) {
                    st.stroke_color = *col;
                    if st.active_text.is_some() {
                        st.comp_dirty = true;
                    }
                }
                st.open_popup = OpenPopup::None;
            });
            let _ = InvalidateRect(hwnd, None, false);
        }
        HitAction::PickStrokeSize(idx) => {
            SESSION.with(|s| {
                let mut st = s.borrow_mut();
                if idx < STROKE_SIZES.len() {
                    st.stroke_size_idx = idx;
                    if st.active_text.is_some() {
                        st.comp_dirty = true;
                    }
                }
            });
            let _ = InvalidateRect(hwnd, None, false);
        }
        HitAction::ToggleTextPill => {
            SESSION.with(|s| {
                let mut st = s.borrow_mut();
                st.text_pill_bg = !st.text_pill_bg;
                if st.active_text.is_some() {
                    st.comp_dirty = true;
                }
            });
            let _ = InvalidateRect(hwnd, None, false);
        }
        HitAction::Resize(handle) => {
            let started = SESSION.with(|s| {
                let mut st = s.borrow_mut();
                commit_active_text(&mut st);
                let Some(orig) = st.crop else {
                    return false;
                };
                st.open_popup = OpenPopup::None;
                st.drag = DragOp::ResizeCrop {
                    handle,
                    start_x: x,
                    start_y: y,
                    orig,
                };
                true
            });
            if started {
                SetCapture(hwnd);
            }
        }
    }
}

unsafe fn handle_mouse_move(hwnd: HWND, x: i32, y: i32) {
    let shift = (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0;
    let needs_repaint = SESSION.with(|s| {
        let mut st = s.borrow_mut();

        // Update hover action when not dragging
        if matches!(st.drag, DragOp::None) {
            let found = st
                .buttons
                .iter()
                .rev()
                .find(|b| pt_in_rect(b.rect, x, y))
                .map(|b| (b.action, b.rect, b.tooltip));
            let prev_act = st.hover_action;
            let prev_rect = st.hover_rect;
            match found {
                Some((act, r, tip)) => {
                    st.hover_action = Some(act);
                    st.hover_tooltip = if tip.is_empty() { None } else { Some((r, tip)) };
                }
                None => {
                    st.hover_action = None;
                    st.hover_tooltip = None;
                }
            }

            if st.phase == OverlayPhase::Selecting && st.hover_action.is_none() {
                if let Some(cap_rect) = st.capture.as_ref().map(|c| c.rect) {
                    match st.shape {
                        CaptureShape::Window => {
                            let hit = hit_test_window(&st.snap_windows, cap_rect.x + x, cap_rect.y + y)
                                .map(|w| {
                                    (
                                        VirtualRect::new(
                                            w.rect.x - cap_rect.x,
                                            w.rect.y - cap_rect.y,
                                            w.rect.width,
                                            w.rect.height,
                                        ),
                                        w.title.clone(),
                                    )
                                });
                            if let Some((local, title)) = hit {
                                st.hover_rect = Some(local);
                                st.hover_title = title;
                            } else {
                                st.hover_rect = None;
                                st.hover_title.clear();
                            }
                        }
                        CaptureShape::FullScreen => {
                            let (mon, _) = get_monitor_bounds_at_point(cap_rect.x + x, cap_rect.y + y);
                            let l = (mon.x - cap_rect.x).clamp(0, cap_rect.width);
                            let t = (mon.y - cap_rect.y).clamp(0, cap_rect.height);
                            let r = (mon.right() - cap_rect.x).clamp(l, cap_rect.width);
                            let b = (mon.bottom() - cap_rect.y).clamp(t, cap_rect.height);
                            st.hover_rect = Some(VirtualRect::new(l, t, r - l, b - t));
                            st.hover_title = format!("Monitor {} x {}", mon.width, mon.height);
                        }
                        _ => {
                            st.hover_rect = None;
                        }
                    }
                }
            }

            return prev_act != st.hover_action || prev_rect != st.hover_rect;
        }

        // Active drag operation
        let cap_bounds = match st.capture.as_ref() {
            Some(c) => VirtualRect::new(0, 0, c.rect.width, c.rect.height),
            None => return false,
        };

        let drag = std::mem::replace(&mut st.drag, DragOp::None);
        match drag {
            DragOp::SelectRect { start_x, start_y } => {
                st.crop = VirtualRect::normalize_drag(start_x, start_y, x, y, cap_bounds, 4);
                st.drag = DragOp::SelectRect { start_x, start_y };
            }
            DragOp::SelectFreeform => {
                let last = st.freeform_raw.last().copied();
                let should_push = match last {
                    Some(p) => (p.x - x as f32).hypot(p.y - y as f32) >= 3.0,
                    None => true,
                };
                if should_push {
                    st.freeform_raw.push(Pt::new(x as f32, y as f32));
                }
                st.drag = DragOp::SelectFreeform;
            }
            DragOp::ResizeCrop {
                handle,
                start_x,
                start_y,
                orig,
            } => {
                let dx = x - start_x;
                let dy = y - start_y;
                let mut l = orig.x;
                let mut t = orig.y;
                let mut r = orig.right();
                let mut b = orig.bottom();
                let min_w = 24.min(orig.width).max(1);
                let min_h = 24.min(orig.height).max(1);
                let max_l = (r - min_w).max(0);
                let max_t = (b - min_h).max(0);
                let min_r = (l + min_w).min(cap_bounds.width);
                let min_b = (t + min_h).min(cap_bounds.height);
                match handle {
                    ResizeHandle::TopLeft => {
                        l = (orig.x + dx).clamp(0, max_l);
                        t = (orig.y + dy).clamp(0, max_t);
                    }
                    ResizeHandle::Top => {
                        t = (orig.y + dy).clamp(0, max_t);
                    }
                    ResizeHandle::TopRight => {
                        r = (orig.right() + dx).clamp(min_r, cap_bounds.width);
                        t = (orig.y + dy).clamp(0, max_t);
                    }
                    ResizeHandle::Right => {
                        r = (orig.right() + dx).clamp(min_r, cap_bounds.width);
                    }
                    ResizeHandle::BottomRight => {
                        r = (orig.right() + dx).clamp(min_r, cap_bounds.width);
                        b = (orig.bottom() + dy).clamp(min_b, cap_bounds.height);
                    }
                    ResizeHandle::Bottom => {
                        b = (orig.bottom() + dy).clamp(min_b, cap_bounds.height);
                    }
                    ResizeHandle::BottomLeft => {
                        l = (orig.x + dx).clamp(0, max_l);
                        b = (orig.bottom() + dy).clamp(min_b, cap_bounds.height);
                    }
                    ResizeHandle::Left => {
                        l = (orig.x + dx).clamp(0, max_l);
                    }
                }
                let prev_crop = st.crop.unwrap_or(orig);
                let new_crop = VirtualRect::new(l, t, r - l, b - t);
                let shift_x = (prev_crop.x - new_crop.x) as f32;
                let shift_y = (prev_crop.y - new_crop.y) as f32;
                if shift_x != 0.0 || shift_y != 0.0 {
                    st.doc.shift_all(shift_x, shift_y);
                    if let Some(poly) = st.freeform_local.as_mut() {
                        for p in poly {
                            p.x += shift_x;
                            p.y += shift_y;
                        }
                    }
                }
                st.crop = Some(new_crop);
                st.comp_dirty = true;
                st.drag = DragOp::ResizeCrop {
                    handle,
                    start_x,
                    start_y,
                    orig,
                };
            }
            DragOp::DrawDraft { start_x, start_y } => {
                if let Some(crop) = st.crop {
                    let lx = (x - crop.x).clamp(0, crop.width) as f32;
                    let ly = (y - crop.y).clamp(0, crop.height) as f32;
                    if let Some(ref mut d) = st.draft {
                        match d {
                            Annotation::Stroke { points, .. } => {
                                let ok = points
                                    .last()
                                    .map(|p| (p.x - lx).hypot(p.y - ly) >= 2.0)
                                    .unwrap_or(true);
                                if ok {
                                    points.push(Pt::new(lx, ly));
                                }
                            }
                            Annotation::Rect { x2, y2, .. } | Annotation::Ellipse { x2, y2, .. } => {
                                let (nx, ny) = if shift {
                                    constrain_shift(start_x, start_y, lx, ly, false)
                                } else {
                                    (lx, ly)
                                };
                                *x2 = nx;
                                *y2 = ny;
                            }
                            Annotation::Line { x2, y2, .. } => {
                                let (nx, ny) = if shift {
                                    constrain_shift(start_x, start_y, lx, ly, true)
                                } else {
                                    (lx, ly)
                                };
                                *x2 = nx;
                                *y2 = ny;
                            }
                            Annotation::Blur { x2, y2, .. } => {
                                *x2 = lx;
                                *y2 = ly;
                            }
                            _ => {}
                        }
                        st.comp_dirty = true;
                    }
                }
                st.drag = DragOp::DrawDraft { start_x, start_y };
            }
            DragOp::MoveSelected {
                idx,
                last_x,
                last_y,
                mut snapshotted,
            } => {
                if let Some(crop) = st.crop {
                    let lx = (x - crop.x) as f32;
                    let ly = (y - crop.y) as f32;
                    let dx = lx - last_x;
                    let dy = ly - last_y;
                    if (dx != 0.0 || dy != 0.0) && idx < st.doc.items.len() {
                        if !snapshotted {
                            st.doc.snapshot_for_undo();
                            snapshotted = true;
                        }
                        st.doc.items[idx].translate(dx, dy);
                        st.comp_dirty = true;
                    }
                    st.drag = DragOp::MoveSelected {
                        idx,
                        last_x: lx,
                        last_y: ly,
                        snapshotted,
                    };
                }
            }
            DragOp::Erasing {
                last_x,
                last_y,
                mut snapshotted,
            } => {
                if let Some(crop) = st.crop {
                    let lx = (x - crop.x) as f32;
                    let ly = (y - crop.y) as f32;
                    if st.doc.erase_segment(last_x, last_y, lx, ly, 10.0, &mut snapshotted) {
                        st.comp_dirty = true;
                    }
                    st.drag = DragOp::Erasing {
                        last_x: lx,
                        last_y: ly,
                        snapshotted,
                    };
                }
            }
            DragOp::None => {}
        }
        true
    });

    if needs_repaint {
        let _ = InvalidateRect(hwnd, None, false);
    }
}

unsafe fn handle_left_up(hwnd: HWND, x: i32, y: i32) {
    let finish_sel = SESSION.with(|s| {
        let mut st = s.borrow_mut();
        let drag = std::mem::replace(&mut st.drag, DragOp::None);
        match drag {
            DragOp::SelectRect { start_x, start_y } => {
                let bounds = st
                    .capture
                    .as_ref()
                    .map(|c| VirtualRect::new(0, 0, c.rect.width, c.rect.height))?;
                let crop = VirtualRect::normalize_drag(start_x, start_y, x, y, bounds, 6)?;
                Some((crop, None))
            }
            DragOp::SelectFreeform => {
                if st.freeform_raw.len() < 4 {
                    st.freeform_raw.clear();
                    return None;
                }
                let bounds = st
                    .capture
                    .as_ref()
                    .map(|c| VirtualRect::new(0, 0, c.rect.width, c.rect.height))?;
                let mut min_x = f32::MAX;
                let mut min_y = f32::MAX;
                let mut max_x = f32::MIN;
                let mut max_y = f32::MIN;
                for p in &st.freeform_raw {
                    min_x = min_x.min(p.x);
                    min_y = min_y.min(p.y);
                    max_x = max_x.max(p.x);
                    max_y = max_y.max(p.y);
                }
                let l = (min_x.floor() as i32).clamp(0, bounds.width);
                let t = (min_y.floor() as i32).clamp(0, bounds.height);
                let r = (max_x.ceil() as i32).clamp(0, bounds.width);
                let b = (max_y.ceil() as i32).clamp(0, bounds.height);
                if r - l < 8 || b - t < 8 {
                    st.freeform_raw.clear();
                    return None;
                }
                let crop = VirtualRect::new(l, t, r - l, b - t);
                let local_poly: Vec<Pt> = st
                    .freeform_raw
                    .iter()
                    .map(|p| Pt::new(p.x - l as f32, p.y - t as f32))
                    .collect();
                st.freeform_raw.clear();
                Some((crop, Some(local_poly)))
            }
            DragOp::DrawDraft { .. } => {
                if let Some(d) = st.draft.take() {
                    let valid = match &d {
                        Annotation::Stroke { points, .. } => !points.is_empty(),
                        Annotation::Rect { x1, y1, x2, y2, .. }
                        | Annotation::Ellipse { x1, y1, x2, y2, .. }
                        | Annotation::Blur { x1, y1, x2, y2, .. } => {
                            (x2 - x1).abs() >= 3.0 || (y2 - y1).abs() >= 3.0
                        }
                        Annotation::Line { x1, y1, x2, y2, .. } => {
                            (x2 - x1).hypot(y2 - y1) >= 4.0
                        }
                        _ => true,
                    };
                    if valid {
                        st.doc.push(d);
                    }
                    st.comp_dirty = true;
                }
                None
            }
            _ => None,
        }
    });

    let _ = ReleaseCapture();
    if let Some((crop, freeform)) = finish_sel {
        finalize_selection(hwnd, crop, freeform);
    } else {
        let _ = InvalidateRect(hwnd, None, false);
    }
}

unsafe fn finalize_selection(hwnd: HWND, crop: VirtualRect, freeform: Option<Vec<Pt>>) {
    let quick_markup = SESSION.with(|s| {
        let mut st = s.borrow_mut();
        st.crop = Some(crop);
        st.freeform_local = freeform;
        st.comp_dirty = true;
        st.open_popup = OpenPopup::None;
        if st.quick_markup {
            st.phase = OverlayPhase::Editing;
            // Anchor work area to the monitor containing the crop center
            if let Some(cap_rect) = st.capture.as_ref().map(|c| c.rect) {
                let vx = cap_rect.x + crop.x + crop.width / 2;
                let vy = cap_rect.y + crop.y + crop.height / 2;
                let (_mb, mw) = get_monitor_bounds_at_point(vx, vy);
                st.active_work = VirtualRect::new(mw.x - cap_rect.x, mw.y - cap_rect.y, mw.width, mw.height);
                st.dpi = point_dpi(vx, vy);
            }
        }
        st.quick_markup
    });

    if quick_markup {
        let _ = InvalidateRect(hwnd, None, false);
    } else {
        execute_finish(hwnd, FinishMode::Copy);
    }
}

// ============================================================================
// Composition Cache & Double-Buffered Win32 Painting
// ============================================================================

unsafe fn refresh_composition_bitmap(st: &mut SnipSession, screen_dc: HDC) {
    let Some(crop) = st.crop else {
        return;
    };
    let Some(cap) = st.capture.as_ref() else {
        return;
    };
    if !st.comp_dirty && !st.comp_hbm.is_invalid() && st.comp_w == crop.width && st.comp_h == crop.height {
        return;
    }

    // Include live typing preview if active
    let live_text_draft = st.active_text.as_ref().map(|(tx, ty, txt)| {
        let font_px = match st.stroke_size_idx {
            0 => 15,
            1 => 20,
            2 => 26,
            _ => 34,
        };
        Annotation::Text {
            x: *tx,
            y: *ty,
            text: format!("{txt}|"),
            color: st.stroke_color,
            font_px,
            pill_bg: st.text_pill_bg,
        }
    });
    let active_draft = st.draft.as_ref().or(live_text_draft.as_ref());

    let Some(rgba) = render_composition_rgba(
        &cap.bgra,
        cap.rect.width,
        cap.rect.height,
        crop,
        st.freeform_local.as_deref(),
        &st.doc,
        active_draft,
        st.phase == OverlayPhase::Editing && st.tool == MarkupTool::Select,
    ) else {
        return;
    };

    // Reuse existing DIBSection when crop dimensions match (zero per-mousemove GDI churn!)
    let need_alloc =
        st.comp_hbm.is_invalid() || st.comp_bits.is_null() || st.comp_w != crop.width || st.comp_h != crop.height;
    if need_alloc {
        if !st.comp_hbm.is_invalid() {
            let _ = DeleteObject(st.comp_hbm);
            st.comp_hbm = HBITMAP::default();
            st.comp_bits = std::ptr::null_mut();
        }
        let Ok((hbm, bits)) = create_top_down_dib(screen_dc, crop.width, crop.height) else {
            return;
        };
        st.comp_hbm = hbm;
        st.comp_bits = bits;
        st.comp_w = crop.width;
        st.comp_h = crop.height;
    }

    // Blend over dimmed backdrop where freeform mask has alpha < 255 so cutout looks crisp
    let dst = std::slice::from_raw_parts_mut(
        st.comp_bits,
        (crop.width as usize) * (crop.height as usize) * 4,
    );
    let src_stride = (cap.rect.width as usize) * 4;
    for row in 0..crop.height as usize {
        for col in 0..crop.width as usize {
            let p_idx = (row * (crop.width as usize) + col) * 4;
            let a = rgba[p_idx + 3] as u16;
            if a == 255 {
                dst[p_idx] = rgba[p_idx + 2];
                dst[p_idx + 1] = rgba[p_idx + 1];
                dst[p_idx + 2] = rgba[p_idx];
                dst[p_idx + 3] = 255;
            } else {
                let bg_off = ((crop.y as usize + row) * src_stride) + (crop.x as usize + col) * 4;
                let bg_b = ((cap.bgra[bg_off] as u16 * 124) >> 8) as u16;
                let bg_g = ((cap.bgra[bg_off + 1] as u16 * 124) >> 8) as u16;
                let bg_r = ((cap.bgra[bg_off + 2] as u16 * 124) >> 8) as u16;
                let inv = 255 - a;
                dst[p_idx] = ((rgba[p_idx + 2] as u16 * a + bg_b * inv) / 255) as u8;
                dst[p_idx + 1] = ((rgba[p_idx + 1] as u16 * a + bg_g * inv) / 255) as u8;
                dst[p_idx + 2] = ((rgba[p_idx] as u16 * a + bg_r * inv) / 255) as u8;
                dst[p_idx + 3] = 255;
            }
        }
    }

    st.comp_dirty = false;
}

unsafe fn paint_overlay(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = BeginPaint(hwnd, &mut ps);

    SESSION.with(|s| {
        let mut st = s.borrow_mut();
        let Some(cap) = st.capture.as_ref() else {
            return;
        };
        let vw = cap.rect.width;
        let vh = cap.rect.height;
        if st.back_hbm.is_invalid() || st.dim_hbm.is_invalid() || st.orig_hbm.is_invalid() {
            return;
        }

        if st.phase == OverlayPhase::Editing {
            refresh_composition_bitmap(&mut st, hdc);
        }

        let back_dc = CreateCompatibleDC(hdc);
        let src_dc = CreateCompatibleDC(hdc);
        if back_dc.is_invalid() || src_dc.is_invalid() {
            if !back_dc.is_invalid() {
                let _ = DeleteDC(back_dc);
            }
            if !src_dc.is_invalid() {
                let _ = DeleteDC(src_dc);
            }
            return;
        }

        let old_back = SelectObject(back_dc, st.back_hbm);
        let old_src = SelectObject(src_dc, st.dim_hbm);

        // 1. Fill full virtual desktop with dimmed capture
        let _ = BitBlt(back_dc, 0, 0, vw, vh, src_dc, 0, 0, SRCCOPY);
        let _ = SetBkMode(back_dc, TRANSPARENT);

        // 2. Cutout bright selection or composed markup bitmap
        match st.phase {
            OverlayPhase::Selecting => {
                let active_box = st.crop.or(st.hover_rect);
                if let Some(r) = active_box {
                    SelectObject(src_dc, st.orig_hbm);
                    let _ = BitBlt(back_dc, r.x, r.y, r.width, r.height, src_dc, r.x, r.y, SRCCOPY);
                    draw_selection_border(back_dc, r, false, vw, vh, st.dpi);
                    draw_dim_badge(back_dc, r, &st.hover_title, st.active_work, st.dpi);
                }
                if !st.freeform_raw.is_empty() {
                    draw_freeform_lasso(back_dc, &st.freeform_raw);
                }
            }
            OverlayPhase::Editing => {
                if let Some(r) = st.crop {
                    if !st.comp_hbm.is_invalid() {
                        SelectObject(src_dc, st.comp_hbm);
                        let _ = BitBlt(back_dc, r.x, r.y, r.width, r.height, src_dc, 0, 0, SRCCOPY);
                    } else {
                        SelectObject(src_dc, st.orig_hbm);
                        let _ = BitBlt(back_dc, r.x, r.y, r.width, r.height, src_dc, r.x, r.y, SRCCOPY);
                    }
                    draw_selection_border(back_dc, r, true, vw, vh, st.dpi);
                }
            }
        }

        // 3. Rebuild interactive button hit-boxes & paint floating toolbars
        st.buttons.clear();
        match st.phase {
            OverlayPhase::Selecting => {
                paint_top_capture_bar(back_dc, &mut st);
                if st.open_popup == OpenPopup::CaptureShape {
                    paint_shape_dropdown(back_dc, &mut st);
                }
            }
            OverlayPhase::Editing => {
                register_resize_handle_hitboxes(&mut st);
                paint_editing_toolbars(back_dc, &mut st);
            }
        }

        // 4. Hover tooltip (above everything)
        if let Some((btn_rc, tip)) = st.hover_tooltip {
            if st.open_popup == OpenPopup::None {
                paint_tooltip(back_dc, btn_rc, tip, st.active_work, st.dpi);
            }
        }

        // 5. Present backbuffer atomically
        let _ = BitBlt(hdc, 0, 0, vw, vh, back_dc, 0, 0, SRCCOPY);

        SelectObject(src_dc, old_src);
        SelectObject(back_dc, old_back);
        let _ = DeleteDC(src_dc);
        let _ = DeleteDC(back_dc);
    });

    let _ = EndPaint(hwnd, &ps);
}

unsafe fn draw_selection_border(
    hdc: HDC,
    r: VirtualRect,
    editing: bool,
    vw: i32,
    vh: i32,
    dpi: u32,
) {
    let old_b = SelectObject(hdc, GetStockObject(NULL_BRUSH));
    if editing {
        let pen = CreatePen(PS_DOT, 1, rgb(245, 248, 255));
        let old_p = SelectObject(hdc, pen);
        let _ = Rectangle(
            hdc,
            (r.x - 1).max(0),
            (r.y - 1).max(0),
            (r.right() + 1).min(vw),
            (r.bottom() + 1).min(vh),
        );
        SelectObject(hdc, old_p);
        let _ = DeleteObject(pen);

        let arm = scale_px(14, dpi).min(r.width / 3).min(r.height / 3).max(6);
        let thick = scale_px(3, dpi).max(2);
        let white_brush = CreateSolidBrush(rgb(248, 250, 252));
        let fill_bar = |left: i32, top: i32, right: i32, bottom: i32| {
            let rc = RECT { left, top, right, bottom };
            let _ = FillRect(hdc, &rc, white_brush);
        };
        // Inset handles inside crop edges when selection touches screen boundary (e.g. FullScreen)
        let l = (r.x - thick).max(0);
        let t = (r.y - thick).max(0);
        let rr = (r.right() + thick).min(vw);
        let bb = (r.bottom() + thick).min(vh);
        fill_bar(l, t, l + arm, t + thick);
        fill_bar(l, t, l + thick, t + arm);
        fill_bar(rr - arm, t, rr, t + thick);
        fill_bar(rr - thick, t, rr, t + arm);
        fill_bar(l, bb - thick, l + arm, bb);
        fill_bar(l, bb - arm, l + thick, bb);
        fill_bar(rr - arm, bb - thick, rr, bb);
        fill_bar(rr - thick, bb - arm, rr, bb);
        let mid_x = r.x + r.width / 2;
        let mid_y = r.y + r.height / 2;
        let half_bar = scale_px(11, dpi).min(r.width / 5).max(5);
        let half_v = scale_px(11, dpi).min(r.height / 5).max(5);
        fill_bar(mid_x - half_bar, t, mid_x + half_bar, t + thick);
        fill_bar(mid_x - half_bar, bb - thick, mid_x + half_bar, bb);
        fill_bar(l, mid_y - half_v, l + thick, mid_y + half_v);
        fill_bar(rr - thick, mid_y - half_v, rr, mid_y + half_v);
        let _ = DeleteObject(white_brush);
    } else {
        let pen = CreatePen(PS_SOLID, 2, theme::ACCENT_GOLD);
        let old_p = SelectObject(hdc, pen);
        let _ = Rectangle(
            hdc,
            (r.x - 1).max(0),
            (r.y - 1).max(0),
            (r.right() + 1).min(vw),
            (r.bottom() + 1).min(vh),
        );
        SelectObject(hdc, old_p);
        let _ = DeleteObject(pen);
    }
    SelectObject(hdc, old_b);
}

unsafe fn draw_dim_badge(
    hdc: HDC,
    r: VirtualRect,
    extra_title: &str,
    work: VirtualRect,
    dpi: u32,
) {
    let label = if extra_title.is_empty() {
        format!("{} x {} px", r.width, r.height)
    } else {
        let short: String = extra_title.chars().take(28).collect();
        format!("{short}  ({} x {})", r.width, r.height)
    };
    let h = scale_px(24, dpi);
    let w = (scale_px(label.chars().count() as i32 * 7 + 20, dpi))
        .clamp(scale_px(88, dpi), scale_px(320, dpi));
    let desired_y = if r.y - h - 6 >= work.y + 4 { r.y - h - 6 } else { r.y + 6 };
    let (bx, by) = work.clamp_rect(r.x, desired_y, w, h);
    let rc = RECT {
        left: bx,
        top: by,
        right: bx + w,
        bottom: by + h,
    };
    draw_rounded_box(hdc, rc, scale_px(8, dpi), theme::BG_SURFACE, theme::ACCENT_GOLD);
    let font = create_ui_font(scale_px(12, dpi), WEIGHT_SEMIBOLD);
    let old_f = SelectObject(hdc, font);
    SetTextColor(hdc, theme::ACCENT_GOLD);
    let mut tr = rc;
    draw_text_str(hdc, &label, &mut tr, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
    SelectObject(hdc, old_f);
    let _ = DeleteObject(font);
}

unsafe fn draw_freeform_lasso(hdc: HDC, pts: &[Pt]) {
    if pts.len() < 2 {
        return;
    }
    let pen = CreatePen(PS_SOLID, 2, theme::ACCENT_GOLD);
    let old_p = SelectObject(hdc, pen);
    let _ = MoveToEx(hdc, pts[0].x.round() as i32, pts[0].y.round() as i32, None);
    for p in &pts[1..] {
        let _ = LineTo(hdc, p.x.round() as i32, p.y.round() as i32);
    }
    if pts.len() >= 3 {
        let _ = LineTo(hdc, pts[0].x.round() as i32, pts[0].y.round() as i32);
    }
    SelectObject(hdc, old_p);
    let _ = DeleteObject(pen);
}

// ============================================================================
// Top Floating Capture Pill (zip1 1:1 layout)
// ============================================================================

unsafe fn paint_top_capture_bar(hdc: HDC, st: &mut SnipSession) {
    let dpi = st.dpi;
    let btn_s = scale_px(36, dpi);
    let gap = scale_px(6, dpi);
    let pad = scale_px(8, dpi);
    let shape_w = scale_px(124, dpi);
    let markup_w = scale_px(154, dpi);
    let sep_w = scale_px(9, dpi);

    let total_w = pad * 2 + shape_w + gap + markup_w + gap + btn_s * 2 + gap + sep_w + btn_s;
    let total_h = btn_s + pad * 2;
    let bx = st.active_work.x + (st.active_work.width - total_w) / 2;
    let by = st.active_work.y + scale_px(14, dpi);

    let bar_rc = RECT {
        left: bx,
        top: by,
        right: bx + total_w,
        bottom: by + total_h,
    };
    draw_rounded_box(hdc, bar_rc, scale_px(14, dpi), rgb(15, 18, 30), rgb(52, 62, 96));

    let mut cur_x = bx + pad;
    let y0 = by + pad;

    // 1. Capture Shape dropdown pill (icon + active mode label + caret)
    let rc_shape = RECT {
        left: cur_x,
        top: y0,
        right: cur_x + shape_w,
        bottom: y0 + btn_s,
    };
    let shape_active = st.open_popup == OpenPopup::CaptureShape;
    paint_icon_button_bg(hdc, rc_shape, shape_active, st.hover_action == Some(HitAction::ShapeDropdown), false, dpi);
    draw_capture_shape_icon(
        hdc,
        RECT {
            left: rc_shape.left + scale_px(6, dpi),
            top: rc_shape.top,
            right: rc_shape.left + scale_px(30, dpi),
            bottom: rc_shape.bottom,
        },
        st.shape,
        theme::INK_PRIMARY,
        dpi,
    );
    let font_lbl = create_ui_font(scale_px(12, dpi), WEIGHT_SEMIBOLD);
    let old_f = SelectObject(hdc, font_lbl);
    SetTextColor(hdc, theme::INK_PRIMARY);
    let mut shape_txt = RECT {
        left: rc_shape.left + scale_px(32, dpi),
        top: rc_shape.top,
        right: rc_shape.right - scale_px(18, dpi),
        bottom: rc_shape.bottom,
    };
    draw_text_str(hdc, st.shape.label(), &mut shape_txt, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
    SelectObject(hdc, old_f);
    let _ = DeleteObject(font_lbl);
    draw_down_caret(hdc, rc_shape.right - scale_px(10, dpi), (rc_shape.top + rc_shape.bottom) / 2, theme::INK_SECONDARY, dpi);
    st.buttons.push(UiButton {
        rect: rc_shape,
        action: HitAction::ShapeDropdown,
        tooltip: "Modo de captura (1-4)",
    });
    cur_x += shape_w + gap;

    // 2. Marcação rápida (Ctrl + E) toggle pill (crystal-clear ON/OFF visual state)
    let rc_markup = RECT {
        left: cur_x,
        top: y0,
        right: cur_x + markup_w,
        bottom: y0 + btn_s,
    };
    if st.quick_markup {
        let fill = if st.hover_action == Some(HitAction::ToggleQuickMarkup) {
            rgb(252, 211, 77)
        } else {
            theme::ACCENT_GOLD
        };
        draw_rounded_box(hdc, rc_markup, scale_px(8, dpi), fill, fill);
    } else {
        let bg = if st.hover_action == Some(HitAction::ToggleQuickMarkup) {
            rgb(32, 38, 62)
        } else {
            rgb(22, 26, 44)
        };
        draw_rounded_box(hdc, rc_markup, scale_px(8, dpi), bg, rgb(58, 68, 102));
    }
    let markup_ink = if st.quick_markup { theme::INK_ON_ACCENT } else { theme::INK_PRIMARY };
    draw_quick_markup_icon(
        hdc,
        RECT {
            left: rc_markup.left + scale_px(6, dpi),
            top: rc_markup.top,
            right: rc_markup.left + scale_px(30, dpi),
            bottom: rc_markup.bottom,
        },
        markup_ink,
        dpi,
    );
    let font_m = create_ui_font(scale_px(12, dpi), if st.quick_markup { WEIGHT_BOLD } else { WEIGHT_SEMIBOLD });
    let old_fm = SelectObject(hdc, font_m);
    SetTextColor(hdc, markup_ink);
    let mut m_txt = RECT {
        left: rc_markup.left + scale_px(32, dpi),
        top: rc_markup.top,
        right: rc_markup.right - scale_px(6, dpi),
        bottom: rc_markup.bottom,
    };
    draw_text_str(hdc, "Marcacao rapida", &mut m_txt, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
    SelectObject(hdc, old_fm);
    let _ = DeleteObject(font_m);
    st.buttons.push(UiButton {
        rect: rc_markup,
        action: HitAction::ToggleQuickMarkup,
        tooltip: if st.quick_markup {
            "LIGADO: abre editor com formas/setas/caneta (Ctrl+E)"
        } else {
            "DESLIGADO: Print rapido copia direto pro Ctrl+C (Ctrl+E)"
        },
    });
    cur_x += markup_w + gap;

    // 3. Seletor de cores (native runa-toys ColorPicker!)
    let rc_color = RECT {
        left: cur_x,
        top: y0,
        right: cur_x + btn_s,
        bottom: y0 + btn_s,
    };
    paint_icon_button_bg(
        hdc,
        rc_color,
        false,
        st.hover_action == Some(HitAction::LaunchColorPicker),
        false,
        dpi,
    );
    draw_eyedropper_icon(hdc, rc_color, theme::INK_PRIMARY, scale_px(2, dpi).max(1));
    st.buttons.push(UiButton {
        rect: rc_color,
        action: HitAction::LaunchColorPicker,
        tooltip: "Seletor de cores (Runa Toys)",
    });
    cur_x += btn_s + gap;

    // 4. Extrator de texto (native runa-toys WinRT OCR!)
    let rc_ocr = RECT {
        left: cur_x,
        top: y0,
        right: cur_x + btn_s,
        bottom: y0 + btn_s,
    };
    paint_icon_button_bg(
        hdc,
        rc_ocr,
        false,
        st.hover_action == Some(HitAction::LaunchOcr),
        false,
        dpi,
    );
    draw_ocr_icon(hdc, rc_ocr, theme::INK_PRIMARY, dpi);
    st.buttons.push(UiButton {
        rect: rc_ocr,
        action: HitAction::LaunchOcr,
        tooltip: "Extrator de Texto OCR",
    });
    cur_x += btn_s;

    // Divider
    draw_vsep(hdc, cur_x + sep_w / 2, y0 + scale_px(6, dpi), y0 + btn_s - scale_px(6, dpi));
    cur_x += sep_w;

    // 5. Close X
    let rc_close = RECT {
        left: cur_x,
        top: y0,
        right: cur_x + btn_s,
        bottom: y0 + btn_s,
    };
    paint_icon_button_bg(
        hdc,
        rc_close,
        false,
        st.hover_action == Some(HitAction::CloseOverlay),
        false,
        dpi,
    );
    draw_close_icon(hdc, rc_close, theme::INK_PRIMARY, scale_px(2, dpi).max(1));
    st.buttons.push(UiButton {
        rect: rc_close,
        action: HitAction::CloseOverlay,
        tooltip: "Fechar (Esc)",
    });

    // Subtle 1-line mode hint below top bar when idle (disappears during drag or popup)
    if st.open_popup == OpenPopup::None && matches!(st.drag, DragOp::None) && st.hover_tooltip.is_none() {
        let hint = if st.quick_markup {
            "Marcacao rapida ATIVA  |  Arraste para abrir caneta, circulo, seta, texto, blur e pin"
        } else {
            "Print rapido  |  Arraste e solte para copiar direto (Ctrl+C)  |  Ctrl+E para editar"
        };
        let hw = scale_px(510, dpi).min(st.active_work.width - 24);
        let hh = scale_px(24, dpi);
        let hx = st.active_work.x + (st.active_work.width - hw) / 2;
        let hy = bar_rc.bottom + scale_px(6, dpi);
        let hrc = RECT { left: hx, top: hy, right: hx + hw, bottom: hy + hh };
        draw_rounded_box(
            hdc,
            hrc,
            scale_px(8, dpi),
            rgb(13, 16, 28),
            if st.quick_markup { theme::ACCENT_GOLD } else { rgb(46, 55, 89) },
        );
        let hf = create_ui_font(scale_px(11, dpi), WEIGHT_SEMIBOLD);
        let old_hf = SelectObject(hdc, hf);
        SetTextColor(hdc, if st.quick_markup { theme::ACCENT_GOLD } else { theme::INK_SECONDARY });
        let mut tr = hrc;
        draw_text_str(hdc, hint, &mut tr, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
        SelectObject(hdc, old_hf);
        let _ = DeleteObject(hf);
    }
}

unsafe fn paint_shape_dropdown(hdc: HDC, st: &mut SnipSession) {
    let dpi = st.dpi;
    let anchor = st
        .buttons
        .iter()
        .find(|b| b.action == HitAction::ShapeDropdown)
        .map(|b| b.rect)
        .unwrap_or(RECT {
            left: st.active_work.x + 100,
            top: st.active_work.y + 60,
            right: st.active_work.x + 150,
            bottom: st.active_work.y + 96,
        });

    let item_h = scale_px(36, dpi);
    let drop_w = scale_px(174, dpi);
    let pad = scale_px(6, dpi);
    let modes = [
        CaptureShape::Rectangle,
        CaptureShape::Window,
        CaptureShape::FullScreen,
        CaptureShape::Freeform,
    ];
    let drop_h = pad * 2 + item_h * (modes.len() as i32);
    let (dx, dy) = st
        .active_work
        .clamp_rect(anchor.left, anchor.bottom + scale_px(6, dpi), drop_w, drop_h);
    let drop_rc = RECT {
        left: dx,
        top: dy,
        right: dx + drop_w,
        bottom: dy + drop_h,
    };
    draw_rounded_box(hdc, drop_rc, scale_px(12, dpi), rgb(20, 24, 38), rgb(58, 68, 102));

    let font = create_ui_font(scale_px(14, dpi), WEIGHT_SEMIBOLD);
    let old_f = SelectObject(hdc, font);

    for (i, mode) in modes.iter().enumerate() {
        let ry = drop_rc.top + pad + (i as i32) * item_h;
        let rc = RECT {
            left: drop_rc.left + pad,
            top: ry,
            right: drop_rc.right - pad,
            bottom: ry + item_h - scale_px(2, dpi),
        };
        let selected = st.shape == *mode;
        let hovered = st.hover_action == Some(HitAction::PickShape(*mode));
        if selected || hovered {
            let bg = if hovered { rgb(42, 50, 78) } else { rgb(30, 38, 62) };
            draw_rounded_box(hdc, rc, scale_px(8, dpi), bg, bg);
        }
        if selected {
            let pill = RECT {
                left: rc.left + scale_px(3, dpi),
                top: rc.top + scale_px(7, dpi),
                right: rc.left + scale_px(6, dpi),
                bottom: rc.bottom - scale_px(7, dpi),
            };
            let br = CreateSolidBrush(theme::ACCENT_GOLD);
            let _ = FillRect(hdc, &pill, br);
            let _ = DeleteObject(br);
        }
        let icon_rc = RECT {
            left: rc.left + scale_px(10, dpi),
            top: rc.top,
            right: rc.left + scale_px(38, dpi),
            bottom: rc.bottom,
        };
        draw_capture_shape_icon(hdc, icon_rc, *mode, theme::INK_PRIMARY, dpi);

        SetTextColor(hdc, theme::INK_PRIMARY);
        let mut text_rc = RECT {
            left: rc.left + scale_px(42, dpi),
            top: rc.top,
            right: rc.right - scale_px(8, dpi),
            bottom: rc.bottom,
        };
        draw_text_str(hdc, mode.label(), &mut text_rc, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
        st.buttons.push(UiButton {
            rect: rc,
            action: HitAction::PickShape(*mode),
            tooltip: "",
        });
    }

    SelectObject(hdc, old_f);
    let _ = DeleteObject(font);
}

// ============================================================================
// Editing Floating Toolbars (zip2 1:1 layout + power upgrades)
// ============================================================================

fn register_resize_handle_hitboxes(st: &mut SnipSession) {
    let Some(r) = st.crop else {
        return;
    };
    // Bias handles outward (-3px inward, +14px outward) so small crops stay drawable inside!
    let out = scale_px(14, st.dpi);
    let inn = scale_px(3, st.dpi).min(r.width / 6).min(r.height / 6);
    let span_x = scale_px(10, st.dpi).min(r.width / 4).max(4);
    let span_y = scale_px(10, st.dpi).min(r.height / 4).max(4);
    let mx = r.x + r.width / 2;
    let my = r.y + r.height / 2;

    let handles = [
        (ResizeHandle::TopLeft, RECT { left: r.x - out, top: r.y - out, right: r.x + inn, bottom: r.y + inn }),
        (ResizeHandle::Top, RECT { left: mx - span_x, top: r.y - out, right: mx + span_x, bottom: r.y + inn }),
        (ResizeHandle::TopRight, RECT { left: r.right() - inn, top: r.y - out, right: r.right() + out, bottom: r.y + inn }),
        (ResizeHandle::Right, RECT { left: r.right() - inn, top: my - span_y, right: r.right() + out, bottom: my + span_y }),
        (ResizeHandle::BottomRight, RECT { left: r.right() - inn, top: r.bottom() - inn, right: r.right() + out, bottom: r.bottom() + out }),
        (ResizeHandle::Bottom, RECT { left: mx - span_x, top: r.bottom() - inn, right: mx + span_x, bottom: r.bottom() + out }),
        (ResizeHandle::BottomLeft, RECT { left: r.x - out, top: r.bottom() - inn, right: r.x + inn, bottom: r.bottom() + out }),
        (ResizeHandle::Left, RECT { left: r.x - out, top: my - span_y, right: r.x + inn, bottom: my + span_y }),
    ];
    for (h, rect) in handles {
        st.buttons.push(UiButton {
            rect,
            action: HitAction::Resize(h),
            tooltip: "",
        });
    }
}

unsafe fn paint_editing_toolbars(hdc: HDC, st: &mut SnipSession) {
    let Some(crop) = st.crop else {
        return;
    };
    let dpi = st.dpi;
    let btn_s = scale_px(32, dpi);
    let gap = scale_px(4, dpi);
    let pad = scale_px(7, dpi);
    let sep_w = scale_px(9, dpi);
    let cap_main_w = scale_px(72, dpi);
    let cap_drop_w = scale_px(22, dpi);

    // Row 1 items (ALL tools directly visible on 1 click — zero hidden shapes!):
    // [Copiar][v] | Save OCR Pin | Select Pen Highlight Rect Ellipse Arrow Line Text Step Blur Eraser | Undo Redo | Discard
    let row1_w = pad * 2
        + cap_main_w
        + cap_drop_w
        + gap
        + (btn_s + gap) * 3
        + sep_w
        + (btn_s + gap) * 11
        + sep_w
        + (btn_s + gap) * 2
        + sep_w
        + btn_s;
    let row1_h = btn_s + pad * 2;
    let show_row2 = !matches!(st.tool, MarkupTool::Select | MarkupTool::Eraser | MarkupTool::Blur);
    let row2_h = if show_row2 { btn_s + pad * 2 } else { 0 };
    let stack_h = row1_h + if show_row2 { scale_px(6, dpi) + row2_h } else { 0 };

    let desired_x = crop.x + (crop.width - row1_w) / 2;
    let below_y = crop.bottom() + scale_px(12, dpi);
    let above_y = crop.y - stack_h - scale_px(12, dpi);
    let chosen_y = if below_y + stack_h <= st.active_work.bottom() - 6 {
        below_y
    } else if above_y >= st.active_work.y + 6 {
        above_y
    } else {
        (st.active_work.bottom() - stack_h - 10).max(st.active_work.y + 8)
    };
    let (bx, by) = st.active_work.clamp_rect(desired_x, chosen_y, row1_w, stack_h);

    let bar1_rc = RECT {
        left: bx,
        top: by,
        right: bx + row1_w,
        bottom: by + row1_h,
    };
    draw_rounded_box(hdc, bar1_rc, scale_px(12, dpi), rgb(16, 19, 32), rgb(56, 66, 102));

    let mut cx = bx + pad;
    let y0 = by + pad;

    // 1. Primary split button: [ Copiar ][ v ]
    let rc_cap = RECT {
        left: cx,
        top: y0,
        right: cx + cap_main_w,
        bottom: y0 + btn_s,
    };
    let cap_bg = if st.hover_action == Some(HitAction::CapturePrimary) {
        rgb(252, 211, 77)
    } else {
        theme::ACCENT_GOLD
    };
    draw_rounded_box(hdc, rc_cap, scale_px(8, dpi), cap_bg, cap_bg);
    let font = create_ui_font(scale_px(13, dpi), WEIGHT_BOLD);
    let old_f = SelectObject(hdc, font);
    SetTextColor(hdc, theme::INK_ON_ACCENT);
    let mut cap_txt = rc_cap;
    draw_text_str(hdc, "Copiar", &mut cap_txt, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
    SelectObject(hdc, old_f);
    let _ = DeleteObject(font);
    st.buttons.push(UiButton {
        rect: rc_cap,
        action: HitAction::CapturePrimary,
        tooltip: "Copiar captura (Ctrl+C / Enter)",
    });
    cx += cap_main_w;

    let rc_cap_drop = RECT {
        left: cx + 1,
        top: y0,
        right: cx + cap_drop_w,
        bottom: y0 + btn_s,
    };
    let cap_drop_bg = if st.open_popup == OpenPopup::CaptureAction
        || st.hover_action == Some(HitAction::CaptureMenu)
    {
        rgb(252, 211, 77)
    } else {
        theme::ACCENT_AMBER
    };
    draw_rounded_box(hdc, rc_cap_drop, scale_px(8, dpi), cap_drop_bg, cap_drop_bg);
    draw_down_caret(hdc, (rc_cap_drop.left + rc_cap_drop.right) / 2, (rc_cap_drop.top + rc_cap_drop.bottom) / 2, theme::INK_ON_ACCENT, dpi);
    st.buttons.push(UiButton {
        rect: rc_cap_drop,
        action: HitAction::CaptureMenu,
        tooltip: "Mais acoes: Copiar, Salvar, Salvar como, Pin",
    });
    cx += cap_drop_w + gap;

    // 2. Quick Save / OCR Selection / Pin
    let action_btns = [
        (HitAction::QuickSave, "Salvar PNG (Ctrl+S)", 0u8),
        (HitAction::OcrSelection, "Extrair texto OCR da selecao", 1u8),
        (HitAction::PinSelection, "Fixar na tela / Pin (Ctrl+P)", 2u8),
    ];
    for (act, tip, icon_kind) in action_btns {
        let rc = RECT { left: cx, top: y0, right: cx + btn_s, bottom: y0 + btn_s };
        paint_icon_button_bg(hdc, rc, false, st.hover_action == Some(act), false, dpi);
        match icon_kind {
            0 => draw_save_icon(hdc, rc, theme::INK_PRIMARY, dpi),
            1 => draw_ocr_icon(hdc, rc, theme::INK_PRIMARY, dpi),
            _ => draw_pin_icon(hdc, rc, theme::ACCENT_GOLD, dpi),
        }
        st.buttons.push(UiButton { rect: rc, action: act, tooltip: tip });
        cx += btn_s + gap;
    }

    draw_vsep(hdc, cx + sep_w / 2 - gap / 2, y0 + scale_px(6, dpi), y0 + btn_s - scale_px(6, dpi));
    cx += sep_w;

    // 3. Direct drawing & shapes tools (ALL immediately visible — Retangulo, Circulo, Seta, Linha!)
    let active_stroke_col = rgb(st.stroke_color.r, st.stroke_color.g, st.stroke_color.b);
    let tools: [(HitAction, bool, &'static str, u8); 11] = [
        (HitAction::Tool(MarkupTool::Select), st.tool == MarkupTool::Select, "Selecionar / Mover objeto (V)", 0),
        (HitAction::Tool(MarkupTool::Pen), st.tool == MarkupTool::Pen, "Caneta / Lapis (P)", 1),
        (HitAction::Tool(MarkupTool::Highlighter), st.tool == MarkupTool::Highlighter, "Marca-texto (H)", 2),
        (HitAction::Tool(MarkupTool::Rect), st.tool == MarkupTool::Rect, "Retangulo (R)", 3),
        (HitAction::Tool(MarkupTool::Ellipse), st.tool == MarkupTool::Ellipse, "Circulo / Elipse (O)", 4),
        (HitAction::Tool(MarkupTool::Arrow), st.tool == MarkupTool::Arrow, "Seta (A)", 5),
        (HitAction::Tool(MarkupTool::Line), st.tool == MarkupTool::Line, "Linha reta (L)", 6),
        (HitAction::Tool(MarkupTool::Text), st.tool == MarkupTool::Text, "Texto (T)", 7),
        (HitAction::Tool(MarkupTool::StepBadge), st.tool == MarkupTool::StepBadge, "Passos numerados 1-2-3 (N)", 8),
        (HitAction::Tool(MarkupTool::Blur), st.tool == MarkupTool::Blur, "Censurar / Pixelar (B)", 9),
        (HitAction::Tool(MarkupTool::Eraser), st.tool == MarkupTool::Eraser, "Borracha vetorial (E)", 10),
    ];
    for (act, active, tip, kind) in tools {
        let rc = RECT { left: cx, top: y0, right: cx + btn_s, bottom: y0 + btn_s };
        paint_icon_button_bg(hdc, rc, active, st.hover_action == Some(act), false, dpi);
        match kind {
            0 => draw_select_cursor_icon(hdc, rc, theme::INK_PRIMARY, dpi),
            1 => draw_pen_icon(hdc, rc, active_stroke_col, dpi),
            2 => draw_highlighter_icon(hdc, rc, rgb(251, 191, 36), dpi),
            3 => draw_shape_tool_icon(hdc, rc, 0, active_stroke_col, dpi),
            4 => draw_shape_tool_icon(hdc, rc, 1, active_stroke_col, dpi),
            5 => draw_shape_tool_icon(hdc, rc, 3, active_stroke_col, dpi),
            6 => draw_shape_tool_icon(hdc, rc, 2, active_stroke_col, dpi),
            7 => draw_letter_badge(hdc, rc, "T", theme::INK_PRIMARY, dpi),
            8 => draw_step_tool_icon(hdc, rc, theme::ACCENT_GOLD, dpi),
            9 => draw_blur_icon(hdc, rc, theme::INK_PRIMARY, dpi),
            _ => draw_eraser_icon(hdc, rc, theme::INK_PRIMARY, dpi),
        }
        st.buttons.push(UiButton { rect: rc, action: act, tooltip: tip });
        cx += btn_s + gap;
    }

    draw_vsep(hdc, cx + sep_w / 2 - gap / 2, y0 + scale_px(6, dpi), y0 + btn_s - scale_px(6, dpi));
    cx += sep_w;

    // 4. Undo / Redo
    let rc_undo = RECT { left: cx, top: y0, right: cx + btn_s, bottom: y0 + btn_s };
    paint_icon_button_bg(hdc, rc_undo, false, st.hover_action == Some(HitAction::Undo) && st.doc.can_undo(), false, dpi);
    draw_undo_redo_icon(hdc, rc_undo, true, if st.doc.can_undo() { theme::INK_PRIMARY } else { theme::INK_FAINT }, dpi);
    st.buttons.push(UiButton { rect: rc_undo, action: HitAction::Undo, tooltip: "Desfazer (Ctrl+Z)" });
    cx += btn_s + gap;

    let rc_redo = RECT { left: cx, top: y0, right: cx + btn_s, bottom: y0 + btn_s };
    paint_icon_button_bg(hdc, rc_redo, false, st.hover_action == Some(HitAction::Redo) && st.doc.can_redo(), false, dpi);
    draw_undo_redo_icon(hdc, rc_redo, false, if st.doc.can_redo() { theme::INK_PRIMARY } else { theme::INK_FAINT }, dpi);
    st.buttons.push(UiButton { rect: rc_redo, action: HitAction::Redo, tooltip: "Refazer (Ctrl+Y)" });
    cx += btn_s + gap;

    draw_vsep(hdc, cx + sep_w / 2 - gap / 2, y0 + scale_px(6, dpi), y0 + btn_s - scale_px(6, dpi));
    cx += sep_w;

    // 5. Discard (Trash)
    let rc_trash = RECT { left: cx, top: y0, right: cx + btn_s, bottom: y0 + btn_s };
    paint_icon_button_bg(hdc, rc_trash, false, st.hover_action == Some(HitAction::Discard), false, dpi);
    draw_trash_icon(hdc, rc_trash, theme::STATUS_DANGER, dpi);
    st.buttons.push(UiButton { rect: rc_trash, action: HitAction::Discard, tooltip: "Descartar captura de tela (Esc)" });

    // Row 2 Inline Style Bar (8 colors + thickness + Preencher/Fundo when applicable)
    if show_row2 {
        let r2_y = bar1_rc.bottom + scale_px(6, dpi);
        paint_inline_style_subbar(hdc, st, bx, r2_y, btn_s, pad, gap, sep_w);
    }

    // Active Popups (rendered last so they sit above Row 1 & Row 2)
    match st.open_popup {
        OpenPopup::CaptureAction => paint_capture_action_popup(hdc, st, rc_cap),
        OpenPopup::FillColor => paint_color_popup(hdc, st, true),
        OpenPopup::StrokeColor => paint_color_popup(hdc, st, false),
        _ => {}
    }
}

unsafe fn paint_inline_style_subbar(
    hdc: HDC,
    st: &mut SnipSession,
    bx: i32,
    by: i32,
    btn_s: i32,
    pad: i32,
    gap: i32,
    sep_w: i32,
) {
    let dpi = st.dpi;
    let sw_s = scale_px(24, dpi);
    let size_btn = scale_px(24, dpi);
    let show_fill = matches!(st.tool, MarkupTool::Rect | MarkupTool::Ellipse);
    let fill_w = if show_fill { scale_px(108, dpi) + sep_w } else { 0 };
    let pill_w = if st.tool == MarkupTool::Text { scale_px(68, dpi) + sep_w } else { 0 };
    let total_w = pad * 2
        + (sw_s + gap) * (PALETTE_SWATCHES.len() as i32)
        + sep_w
        + (size_btn + gap) * 4
        + fill_w
        + pill_w;

    let bar_rc = RECT {
        left: bx,
        top: by,
        right: bx + total_w,
        bottom: by + btn_s + pad * 2,
    };
    draw_rounded_box(hdc, bar_rc, scale_px(12, dpi), rgb(16, 19, 32), rgb(56, 66, 102));

    let mut cx = bx + pad;
    let y0 = by + pad;
    let sw_top = y0 + (btn_s - sw_s) / 2;

    for (idx, (_, col)) in PALETTE_SWATCHES.iter().enumerate() {
        let rc = RECT {
            left: cx,
            top: sw_top,
            right: cx + sw_s,
            bottom: sw_top + sw_s,
        };
        let active = st.stroke_color == *col;
        let hovered = st.hover_action == Some(HitAction::PickInlineColor(idx));
        let border = if active {
            theme::ACCENT_GOLD
        } else if hovered {
            rgb(248, 250, 252)
        } else {
            rgb(52, 60, 88)
        };
        draw_rounded_box(hdc, rc, scale_px(12, dpi), rgb(col.r, col.g, col.b), border);
        if active {
            let inner = RECT {
                left: rc.left + 3,
                top: rc.top + 3,
                right: rc.right - 3,
                bottom: rc.bottom - 3,
            };
            let old_b = SelectObject(hdc, GetStockObject(NULL_BRUSH));
            let p = CreatePen(PS_SOLID, 2, rgb(255, 255, 255));
            let old_p = SelectObject(hdc, p);
            let _ = Ellipse(hdc, inner.left, inner.top, inner.right, inner.bottom);
            SelectObject(hdc, old_p);
            SelectObject(hdc, old_b);
            let _ = DeleteObject(p);
        }
        st.buttons.push(UiButton {
            rect: rc,
            action: HitAction::PickInlineColor(idx),
            tooltip: PALETTE_SWATCHES[idx].0,
        });
        cx += sw_s + gap;
    }

    draw_vsep(hdc, cx + sep_w / 2 - gap / 2, y0 + scale_px(6, dpi), y0 + btn_s - scale_px(6, dpi));
    cx += sep_w;

    cx = paint_thickness_pills(hdc, st, cx, y0, size_btn, btn_s, gap);

    if show_fill {
        draw_vsep(hdc, cx + sep_w / 2 - gap / 2, y0 + scale_px(6, dpi), y0 + btn_s - scale_px(6, dpi));
        cx += sep_w;
        let rc_fill = RECT {
            left: cx,
            top: y0,
            right: cx + scale_px(108, dpi),
            bottom: y0 + btn_s,
        };
        paint_icon_button_bg(
            hdc,
            rc_fill,
            st.open_popup == OpenPopup::FillColor,
            st.hover_action == Some(HitAction::OpenFillMenu),
            false,
            dpi,
        );
        draw_color_dropdown_label(hdc, rc_fill, "Preencher", st.fill_color, dpi);
        st.buttons.push(UiButton {
            rect: rc_fill,
            action: HitAction::OpenFillMenu,
            tooltip: "Cor de preenchimento da forma",
        });
    }

    if st.tool == MarkupTool::Text {
        draw_vsep(hdc, cx + sep_w / 2 - gap / 2, y0 + scale_px(6, dpi), y0 + btn_s - scale_px(6, dpi));
        cx += sep_w;
        let rc_pill = RECT {
            left: cx,
            top: y0 + scale_px(3, dpi),
            right: cx + scale_px(64, dpi),
            bottom: y0 + btn_s - scale_px(3, dpi),
        };
        paint_icon_button_bg(
            hdc,
            rc_pill,
            st.text_pill_bg,
            st.hover_action == Some(HitAction::ToggleTextPill),
            false,
            dpi,
        );
        let font = create_ui_font(scale_px(12, dpi), WEIGHT_SEMIBOLD);
        let old_f = SelectObject(hdc, font);
        SetTextColor(hdc, theme::INK_PRIMARY);
        let mut tr = rc_pill;
        draw_text_str(hdc, "Fundo", &mut tr, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
        SelectObject(hdc, old_f);
        let _ = DeleteObject(font);
        st.buttons.push(UiButton {
            rect: rc_pill,
            action: HitAction::ToggleTextPill,
            tooltip: "Ativar/desativar fundo escuro no texto",
        });
    }
}

unsafe fn paint_thickness_pills(
    hdc: HDC,
    st: &mut SnipSession,
    mut cx: i32,
    y0: i32,
    size_btn: i32,
    btn_s: i32,
    gap: i32,
) -> i32 {
    let dpi = st.dpi;
    let top = y0 + (btn_s - size_btn) / 2;
    let dots = [scale_px(3, dpi), scale_px(5, dpi), scale_px(7, dpi), scale_px(10, dpi)];
    for (idx, dot_d) in dots.iter().enumerate() {
        let rc = RECT {
            left: cx,
            top,
            right: cx + size_btn,
            bottom: top + size_btn,
        };
        let active = st.stroke_size_idx == idx;
        paint_icon_button_bg(
            hdc,
            rc,
            active,
            st.hover_action == Some(HitAction::PickStrokeSize(idx)),
            false,
            dpi,
        );
        let mid_x = (rc.left + rc.right) / 2;
        let mid_y = (rc.top + rc.bottom) / 2;
        let r = (*dot_d / 2).max(2);
        let b = CreateSolidBrush(if active { theme::ACCENT_GOLD } else { theme::INK_PRIMARY });
        let p = CreatePen(PS_SOLID, 1, if active { theme::ACCENT_GOLD } else { theme::INK_PRIMARY });
        let ob = SelectObject(hdc, b);
        let op = SelectObject(hdc, p);
        let _ = Ellipse(hdc, mid_x - r, mid_y - r, mid_x + r, mid_y + r);
        SelectObject(hdc, ob);
        SelectObject(hdc, op);
        let _ = DeleteObject(b);
        let _ = DeleteObject(p);
        st.buttons.push(UiButton {
            rect: rc,
            action: HitAction::PickStrokeSize(idx),
            tooltip: "Espessura do traco (ou roda do mouse)",
        });
        cx += size_btn + gap;
    }
    cx
}

unsafe fn paint_capture_action_popup(hdc: HDC, st: &mut SnipSession, anchor: RECT) {
    let dpi = st.dpi;
    let item_h = scale_px(34, dpi);
    let w = scale_px(214, dpi);
    let pad = scale_px(6, dpi);
    let items = [
        (HitAction::ActionCopy, "Copiar (Ctrl+C)"),
        (HitAction::ActionSaveQuick, "Salvar em Capturas (Ctrl+S)"),
        (HitAction::ActionSaveAs, "Salvar como... (Ctrl+Shift+S)"),
        (HitAction::ActionPin, "Fixar na tela / Pin (Ctrl+P)"),
    ];
    let h = pad * 2 + item_h * (items.len() as i32);
    let top = if anchor.bottom + 6 + h <= st.active_work.bottom() {
        anchor.bottom + 6
    } else {
        (anchor.top - h - 6).max(st.active_work.y + 4)
    };
    let (px, py) = st.active_work.clamp_rect(anchor.left, top, w, h);
    let box_rc = RECT {
        left: px,
        top: py,
        right: px + w,
        bottom: py + h,
    };
    draw_rounded_box(hdc, box_rc, scale_px(10, dpi), rgb(20, 24, 38), rgb(64, 76, 114));

    let font = create_ui_font(scale_px(13, dpi), WEIGHT_SEMIBOLD);
    let old_f = SelectObject(hdc, font);
    for (i, (act, label)) in items.iter().enumerate() {
        let ry = py + pad + (i as i32) * item_h;
        let rc = RECT {
            left: px + pad,
            top: ry,
            right: px + w - pad,
            bottom: ry + item_h - 2,
        };
        if st.hover_action == Some(*act) {
            draw_rounded_box(hdc, rc, scale_px(6, dpi), rgb(40, 48, 76), rgb(40, 48, 76));
        }
        SetTextColor(hdc, theme::INK_PRIMARY);
        let mut tr = RECT {
            left: rc.left + scale_px(10, dpi),
            top: rc.top,
            right: rc.right - scale_px(8, dpi),
            bottom: rc.bottom,
        };
        draw_text_str(hdc, label, &mut tr, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
        st.buttons.push(UiButton { rect: rc, action: *act, tooltip: "" });
    }
    SelectObject(hdc, old_f);
    let _ = DeleteObject(font);
}

unsafe fn paint_color_popup(hdc: HDC, st: &mut SnipSession, is_fill: bool) {
    let dpi = st.dpi;
    let target_action = if is_fill {
        HitAction::OpenFillMenu
    } else {
        HitAction::OpenStrokeMenu
    };
    let anchor = st
        .buttons
        .iter()
        .find(|b| b.action == target_action)
        .map(|b| b.rect)
        .unwrap_or(RECT {
            left: st.active_work.x + 120,
            top: st.active_work.y + 120,
            right: st.active_work.x + 220,
            bottom: st.active_work.y + 154,
        });

    let sw = scale_px(28, dpi);
    let gap = scale_px(6, dpi);
    let pad = scale_px(10, dpi);
    let cols = 4i32;
    let rows = if is_fill { 3i32 } else { 2i32 };
    let w = pad * 2 + cols * sw + (cols - 1) * gap;
    let h = pad * 2 + rows * sw + (rows - 1) * gap;
    let top = if anchor.bottom + 6 + h <= st.active_work.bottom() {
        anchor.bottom + 6
    } else {
        (anchor.top - h - 6).max(st.active_work.y + 4)
    };
    let (px, py) = st.active_work.clamp_rect(anchor.left, top, w, h);
    let box_rc = RECT {
        left: px,
        top: py,
        right: px + w,
        bottom: py + h,
    };
    draw_rounded_box(hdc, box_rc, scale_px(10, dpi), rgb(20, 24, 38), rgb(64, 76, 114));

    let mut row_start = 0i32;
    if is_fill {
        let none_rc = RECT {
            left: px + pad,
            top: py + pad,
            right: px + w - pad,
            bottom: py + pad + sw,
        };
        let active = st.fill_color.is_none();
        paint_icon_button_bg(
            hdc,
            none_rc,
            active,
            st.hover_action == Some(HitAction::PickFillNone),
            false,
            dpi,
        );
        let font = create_ui_font(scale_px(12, dpi), WEIGHT_SEMIBOLD);
        let old_f = SelectObject(hdc, font);
        SetTextColor(hdc, theme::INK_PRIMARY);
        let mut tr = none_rc;
        draw_text_str(hdc, "Sem preenchimento", &mut tr, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
        SelectObject(hdc, old_f);
        let _ = DeleteObject(font);
        st.buttons.push(UiButton {
            rect: none_rc,
            action: HitAction::PickFillNone,
            tooltip: "",
        });
        row_start = 1;
    }

    for (idx, (_, col)) in PALETTE_SWATCHES.iter().enumerate() {
        let r = row_start + (idx as i32) / cols;
        let c = (idx as i32) % cols;
        let sx = px + pad + c * (sw + gap);
        let sy = py + pad + r * (sw + gap);
        let rc = RECT {
            left: sx,
            top: sy,
            right: sx + sw,
            bottom: sy + sw,
        };
        let act = if is_fill {
            HitAction::PickFillColor(idx)
        } else {
            HitAction::PickStrokeColor(idx)
        };
        let selected = if is_fill {
            st.fill_color.map(|fc| fc.r == col.r && fc.g == col.g && fc.b == col.b).unwrap_or(false)
        } else {
            st.stroke_color == *col
        };
        let border = if selected {
            theme::ACCENT_GOLD
        } else if st.hover_action == Some(act) {
            rgb(248, 250, 252)
        } else {
            rgb(54, 62, 92)
        };
        draw_rounded_box(hdc, rc, scale_px(8, dpi), rgb(col.r, col.g, col.b), border);
        st.buttons.push(UiButton { rect: rc, action: act, tooltip: "" });
    }
}

unsafe fn paint_tooltip(hdc: HDC, anchor: RECT, text: &str, work: VirtualRect, dpi: u32) {
    let font = create_ui_font(scale_px(12, dpi), WEIGHT_NORMAL);
    let old_f = SelectObject(hdc, font);
    let w = scale_px(text.chars().count() as i32 * 7 + 20, dpi).clamp(scale_px(76, dpi), scale_px(290, dpi));
    let h = scale_px(26, dpi);
    let desired_x = (anchor.left + anchor.right - w) / 2;
    let desired_y = if anchor.bottom + 8 + h <= work.bottom() {
        anchor.bottom + 8
    } else {
        anchor.top - h - 8
    };
    let (tx, ty) = work.clamp_rect(desired_x, desired_y, w, h);
    let rc = RECT {
        left: tx,
        top: ty,
        right: tx + w,
        bottom: ty + h,
    };
    draw_rounded_box(hdc, rc, scale_px(7, dpi), rgb(24, 28, 44), rgb(64, 74, 110));
    SetTextColor(hdc, theme::INK_PRIMARY);
    let mut tr = rc;
    draw_text_str(hdc, text, &mut tr, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
    SelectObject(hdc, old_f);
    let _ = DeleteObject(font);
}

// ============================================================================
// Crisp Vector GDI Icon Helpers (Zero Image Assets, Per-Monitor DPI Sharp)
// ============================================================================

unsafe fn paint_icon_button_bg(
    hdc: HDC,
    rc: RECT,
    active: bool,
    hovered: bool,
    accent_fill_when_active: bool,
    dpi: u32,
) {
    let (bg, border) = if active {
        if accent_fill_when_active {
            (theme::ACCENT_GOLD, rgb(253, 224, 71))
        } else {
            (theme::ACCENT_GOLD_MUTED, theme::ACCENT_GOLD)
        }
    } else if hovered {
        (theme::BG_HOVER, theme::BORDER_STRONG)
    } else {
        return;
    };
    draw_rounded_box(hdc, rc, scale_px(8, dpi), bg, border);
}

unsafe fn draw_vsep(hdc: HDC, x: i32, y1: i32, y2: i32) {
    let pen = CreatePen(PS_SOLID, 1, rgb(46, 54, 84));
    let op = SelectObject(hdc, pen);
    let _ = MoveToEx(hdc, x, y1, None);
    let _ = LineTo(hdc, x, y2);
    SelectObject(hdc, op);
    let _ = DeleteObject(pen);
}

unsafe fn draw_down_caret(hdc: HDC, cx: i32, cy: i32, col: COLORREF, dpi: u32) {
    let d = scale_px(3, dpi).max(2);
    let pen = CreatePen(PS_SOLID, scale_px(2, dpi).max(1), col);
    let op = SelectObject(hdc, pen);
    let _ = MoveToEx(hdc, cx - d, cy - d / 2, None);
    let _ = LineTo(hdc, cx, cy + d / 2 + 1);
    let _ = LineTo(hdc, cx + d + 1, cy - d / 2);
    SelectObject(hdc, op);
    let _ = DeleteObject(pen);
}

unsafe fn draw_capture_shape_icon(hdc: HDC, rc: RECT, shape: CaptureShape, col: COLORREF, dpi: u32) {
    let cx = (rc.left + rc.right) / 2;
    let cy = (rc.top + rc.bottom) / 2;
    let s = scale_px(7, dpi).max(5);
    let pen = CreatePen(PS_SOLID, scale_px(2, dpi).max(1), col);
    let op = SelectObject(hdc, pen);
    let ob = SelectObject(hdc, GetStockObject(NULL_BRUSH));
    match shape {
        CaptureShape::Rectangle => {
            let _ = Rectangle(hdc, cx - s, cy - s + 1, cx + s, cy + s - 1);
        }
        CaptureShape::Window => {
            let _ = Rectangle(hdc, cx - s, cy - s + 1, cx + s, cy + s - 1);
            let _ = MoveToEx(hdc, cx - s, cy - s + scale_px(5, dpi), None);
            let _ = LineTo(hdc, cx + s, cy - s + scale_px(5, dpi));
        }
        CaptureShape::FullScreen => {
            let a = scale_px(4, dpi);
            let _ = MoveToEx(hdc, cx - s, cy - s + a, None);
            let _ = LineTo(hdc, cx - s, cy - s);
            let _ = LineTo(hdc, cx - s + a, cy - s);
            let _ = MoveToEx(hdc, cx + s - a, cy - s, None);
            let _ = LineTo(hdc, cx + s, cy - s);
            let _ = LineTo(hdc, cx + s, cy - s + a);
            let _ = MoveToEx(hdc, cx - s, cy + s - a, None);
            let _ = LineTo(hdc, cx - s, cy + s);
            let _ = LineTo(hdc, cx - s + a, cy + s);
            let _ = MoveToEx(hdc, cx + s - a, cy + s, None);
            let _ = LineTo(hdc, cx + s, cy + s);
            let _ = LineTo(hdc, cx + s, cy + s - a);
        }
        CaptureShape::Freeform => {
            let _ = Ellipse(hdc, cx - s, cy - s, cx + s, cy + s);
        }
    }
    SelectObject(hdc, ob);
    SelectObject(hdc, op);
    let _ = DeleteObject(pen);
}

unsafe fn draw_quick_markup_icon(hdc: HDC, rc: RECT, col: COLORREF, dpi: u32) {
    let cx = (rc.left + rc.right) / 2;
    let cy = (rc.top + rc.bottom) / 2;
    let s = scale_px(7, dpi).max(5);
    let pen = CreatePen(PS_SOLID, scale_px(2, dpi).max(1), col);
    let op = SelectObject(hdc, pen);
    let ob = SelectObject(hdc, GetStockObject(NULL_BRUSH));
    let _ = RoundRect(hdc, cx - s, cy - s, cx + s, cy + s, 4, 4);
    let _ = MoveToEx(hdc, cx - s + 3, cy + s - 3, None);
    let _ = LineTo(hdc, cx + s - 2, cy - s + 3);
    SelectObject(hdc, ob);
    SelectObject(hdc, op);
    let _ = DeleteObject(pen);
}

unsafe fn draw_ocr_icon(hdc: HDC, rc: RECT, col: COLORREF, dpi: u32) {
    let cx = (rc.left + rc.right) / 2;
    let cy = (rc.top + rc.bottom) / 2;
    let s = scale_px(7, dpi).max(5);
    let pen = CreatePen(PS_SOLID, scale_px(2, dpi).max(1), col);
    let op = SelectObject(hdc, pen);
    // Corner brackets + 3 text lines
    let _ = MoveToEx(hdc, cx - s, cy - s + 4, None);
    let _ = LineTo(hdc, cx - s, cy - s);
    let _ = LineTo(hdc, cx - s + 4, cy - s);
    let _ = MoveToEx(hdc, cx + s - 4, cy - s, None);
    let _ = LineTo(hdc, cx + s, cy - s);
    let _ = LineTo(hdc, cx + s, cy - s + 4);
    let _ = MoveToEx(hdc, cx - s, cy + s - 4, None);
    let _ = LineTo(hdc, cx - s, cy + s);
    let _ = LineTo(hdc, cx - s + 4, cy + s);
    let _ = MoveToEx(hdc, cx + s - 4, cy + s, None);
    let _ = LineTo(hdc, cx + s, cy + s);
    let _ = LineTo(hdc, cx + s, cy + s - 4);
    for dy in [-3, 0, 3] {
        let _ = MoveToEx(hdc, cx - 3, cy + dy, None);
        let _ = LineTo(hdc, cx + 4, cy + dy);
    }
    SelectObject(hdc, op);
    let _ = DeleteObject(pen);
}

unsafe fn draw_save_icon(hdc: HDC, rc: RECT, col: COLORREF, dpi: u32) {
    let cx = (rc.left + rc.right) / 2;
    let cy = (rc.top + rc.bottom) / 2;
    let s = scale_px(7, dpi).max(5);
    let pen = CreatePen(PS_SOLID, scale_px(2, dpi).max(1), col);
    let op = SelectObject(hdc, pen);
    let ob = SelectObject(hdc, GetStockObject(NULL_BRUSH));
    let _ = Rectangle(hdc, cx - s, cy - s, cx + s, cy + s);
    let _ = Rectangle(hdc, cx - s + 3, cy - s, cx + s - 3, cy - 1);
    let _ = Rectangle(hdc, cx - s + 3, cy + 2, cx + s - 3, cy + s);
    SelectObject(hdc, ob);
    SelectObject(hdc, op);
    let _ = DeleteObject(pen);
}

unsafe fn draw_pin_icon(hdc: HDC, rc: RECT, col: COLORREF, dpi: u32) {
    let cx = (rc.left + rc.right) / 2;
    let cy = (rc.top + rc.bottom) / 2;
    let s = scale_px(6, dpi).max(5);
    let pen = CreatePen(PS_SOLID, scale_px(2, dpi).max(1), col);
    let op = SelectObject(hdc, pen);
    let _ = MoveToEx(hdc, cx - s + 2, cy - s, None);
    let _ = LineTo(hdc, cx + s - 2, cy - s);
    let _ = MoveToEx(hdc, cx, cy - s, None);
    let _ = LineTo(hdc, cx, cy + 1);
    let _ = MoveToEx(hdc, cx - s + 1, cy + 1, None);
    let _ = LineTo(hdc, cx + s - 1, cy + 1);
    let _ = MoveToEx(hdc, cx, cy + 1, None);
    let _ = LineTo(hdc, cx, cy + s + 1);
    SelectObject(hdc, op);
    let _ = DeleteObject(pen);
}

unsafe fn draw_select_cursor_icon(hdc: HDC, rc: RECT, col: COLORREF, dpi: u32) {
    let cx = (rc.left + rc.right) / 2;
    let cy = (rc.top + rc.bottom) / 2;
    let s = scale_px(6, dpi).max(5);
    let pts = [
        POINT { x: cx - s + 2, y: cy - s },
        POINT { x: cx - s + 2, y: cy + s },
        POINT { x: cx, y: cy + 2 },
        POINT { x: cx + s, y: cy + 2 },
    ];
    let pen = CreatePen(PS_SOLID, 1, col);
    let br = CreateSolidBrush(col);
    let op = SelectObject(hdc, pen);
    let ob = SelectObject(hdc, br);
    let _ = Polygon(hdc, &pts);
    SelectObject(hdc, ob);
    SelectObject(hdc, op);
    let _ = DeleteObject(br);
    let _ = DeleteObject(pen);
}

unsafe fn draw_pen_icon(hdc: HDC, rc: RECT, col: COLORREF, dpi: u32) {
    let cx = (rc.left + rc.right) / 2;
    let cy = (rc.top + rc.bottom) / 2;
    let s = scale_px(7, dpi).max(5);
    let pen = CreatePen(PS_SOLID, scale_px(2, dpi).max(2), col);
    let op = SelectObject(hdc, pen);
    let _ = MoveToEx(hdc, cx - s + 1, cy + s - 1, None);
    let _ = LineTo(hdc, cx + s - 1, cy - s + 1);
    SelectObject(hdc, op);
    let _ = DeleteObject(pen);

    let tip = CreatePen(PS_SOLID, 1, theme::INK_PRIMARY);
    let op2 = SelectObject(hdc, tip);
    let _ = MoveToEx(hdc, cx - s, cy + s, None);
    let _ = LineTo(hdc, cx - s + 3, cy + s - 3);
    SelectObject(hdc, op2);
    let _ = DeleteObject(tip);
}

unsafe fn draw_highlighter_icon(hdc: HDC, rc: RECT, col: COLORREF, dpi: u32) {
    let cx = (rc.left + rc.right) / 2;
    let cy = (rc.top + rc.bottom) / 2;
    let s = scale_px(6, dpi).max(5);
    let pen = CreatePen(PS_SOLID, scale_px(4, dpi).max(3), col);
    let op = SelectObject(hdc, pen);
    let _ = MoveToEx(hdc, cx - s + 1, cy + s - 2, None);
    let _ = LineTo(hdc, cx + s - 2, cy - s + 2);
    SelectObject(hdc, op);
    let _ = DeleteObject(pen);
}

unsafe fn draw_eraser_icon(hdc: HDC, rc: RECT, col: COLORREF, dpi: u32) {
    let cx = (rc.left + rc.right) / 2;
    let cy = (rc.top + rc.bottom) / 2;
    let s = scale_px(6, dpi).max(5);
    let pen = CreatePen(PS_SOLID, scale_px(2, dpi).max(1), col);
    let op = SelectObject(hdc, pen);
    let ob = SelectObject(hdc, GetStockObject(NULL_BRUSH));
    let _ = RoundRect(hdc, cx - s, cy - s + 2, cx + s, cy + s - 1, 4, 4);
    let _ = MoveToEx(hdc, cx - 1, cy - s + 2, None);
    let _ = LineTo(hdc, cx - 1, cy + s - 1);
    SelectObject(hdc, ob);
    SelectObject(hdc, op);
    let _ = DeleteObject(pen);
}

unsafe fn draw_shape_tool_icon(hdc: HDC, rc: RECT, kind: u8, col: COLORREF, dpi: u32) {
    let cx = (rc.left + rc.right) / 2;
    let cy = (rc.top + rc.bottom) / 2;
    let s = scale_px(6, dpi).max(5);
    let pen = CreatePen(PS_SOLID, scale_px(2, dpi).max(1), col);
    let op = SelectObject(hdc, pen);
    let ob = SelectObject(hdc, GetStockObject(NULL_BRUSH));
    match kind {
        0 => {
            let _ = Rectangle(hdc, cx - s, cy - s + 1, cx + s, cy + s - 1);
        }
        1 => {
            let _ = Ellipse(hdc, cx - s, cy - s, cx + s, cy + s);
        }
        2 => {
            let _ = MoveToEx(hdc, cx - s, cy + s, None);
            let _ = LineTo(hdc, cx + s, cy - s);
        }
        _ => {
            let _ = MoveToEx(hdc, cx - s, cy + s, None);
            let _ = LineTo(hdc, cx + s, cy - s);
            let _ = MoveToEx(hdc, cx + s, cy - s, None);
            let _ = LineTo(hdc, cx + 1, cy - s);
            let _ = MoveToEx(hdc, cx + s, cy - s, None);
            let _ = LineTo(hdc, cx + s, cy - 1);
        }
    }
    SelectObject(hdc, ob);
    SelectObject(hdc, op);
    let _ = DeleteObject(pen);
}

unsafe fn draw_letter_badge(hdc: HDC, rc: RECT, letter: &str, col: COLORREF, dpi: u32) {
    let font = create_ui_font(scale_px(16, dpi), WEIGHT_BOLD);
    let old_f = SelectObject(hdc, font);
    SetTextColor(hdc, col);
    let mut tr = rc;
    draw_text_str(hdc, letter, &mut tr, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
    SelectObject(hdc, old_f);
    let _ = DeleteObject(font);
}

unsafe fn draw_step_tool_icon(hdc: HDC, rc: RECT, col: COLORREF, dpi: u32) {
    let cx = (rc.left + rc.right) / 2;
    let cy = (rc.top + rc.bottom) / 2;
    let r = scale_px(8, dpi).max(6);
    let br = CreateSolidBrush(col);
    let pen = CreatePen(PS_SOLID, 1, col);
    let ob = SelectObject(hdc, br);
    let op = SelectObject(hdc, pen);
    let _ = Ellipse(hdc, cx - r, cy - r, cx + r, cy + r);
    SelectObject(hdc, ob);
    SelectObject(hdc, op);
    let _ = DeleteObject(br);
    let _ = DeleteObject(pen);

    let font = create_ui_font(scale_px(11, dpi), WEIGHT_BOLD);
    let old_f = SelectObject(hdc, font);
    SetTextColor(hdc, rgb(8, 10, 18));
    let mut tr = rc;
    draw_text_str(hdc, "1", &mut tr, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
    SelectObject(hdc, old_f);
    let _ = DeleteObject(font);
}

unsafe fn draw_blur_icon(hdc: HDC, rc: RECT, col: COLORREF, dpi: u32) {
    let cx = (rc.left + rc.right) / 2;
    let cy = (rc.top + rc.bottom) / 2;
    let c = scale_px(4, dpi).max(3);
    let br_hi = CreateSolidBrush(col);
    let br_lo = CreateSolidBrush(rgb(96, 108, 144));
    for r in 0..3 {
        for k in 0..3 {
            let x0 = cx - (c * 3) / 2 + k * c;
            let y0 = cy - (c * 3) / 2 + r * c;
            let cell = RECT {
                left: x0,
                top: y0,
                right: x0 + c - 1,
                bottom: y0 + c - 1,
            };
            let _ = FillRect(hdc, &cell, if (r + k) % 2 == 0 { br_hi } else { br_lo });
        }
    }
    let _ = DeleteObject(br_hi);
    let _ = DeleteObject(br_lo);
}

unsafe fn draw_undo_redo_icon(hdc: HDC, rc: RECT, undo: bool, col: COLORREF, dpi: u32) {
    let cx = (rc.left + rc.right) / 2;
    let cy = (rc.top + rc.bottom) / 2;
    let s = scale_px(6, dpi).max(4);
    let pen = CreatePen(PS_SOLID, scale_px(2, dpi).max(1), col);
    let op = SelectObject(hdc, pen);
    if undo {
        let _ = MoveToEx(hdc, cx - s, cy - 1, None);
        let _ = LineTo(hdc, cx + s - 1, cy - 1);
        let _ = LineTo(hdc, cx + s - 1, cy + s - 1);
        let _ = MoveToEx(hdc, cx - s, cy - 1, None);
        let _ = LineTo(hdc, cx - s + 4, cy - 5);
        let _ = MoveToEx(hdc, cx - s, cy - 1, None);
        let _ = LineTo(hdc, cx - s + 4, cy + 3);
    } else {
        let _ = MoveToEx(hdc, cx + s, cy - 1, None);
        let _ = LineTo(hdc, cx - s + 1, cy - 1);
        let _ = LineTo(hdc, cx - s + 1, cy + s - 1);
        let _ = MoveToEx(hdc, cx + s, cy - 1, None);
        let _ = LineTo(hdc, cx + s - 4, cy - 5);
        let _ = MoveToEx(hdc, cx + s, cy - 1, None);
        let _ = LineTo(hdc, cx + s - 4, cy + 3);
    }
    SelectObject(hdc, op);
    let _ = DeleteObject(pen);
}

unsafe fn draw_trash_icon(hdc: HDC, rc: RECT, col: COLORREF, dpi: u32) {
    let cx = (rc.left + rc.right) / 2;
    let cy = (rc.top + rc.bottom) / 2;
    let s = scale_px(6, dpi).max(5);
    let pen = CreatePen(PS_SOLID, scale_px(2, dpi).max(1), col);
    let op = SelectObject(hdc, pen);
    let ob = SelectObject(hdc, GetStockObject(NULL_BRUSH));
    let _ = MoveToEx(hdc, cx - s, cy - s + 2, None);
    let _ = LineTo(hdc, cx + s, cy - s + 2);
    let _ = MoveToEx(hdc, cx - 2, cy - s, None);
    let _ = LineTo(hdc, cx + 2, cy - s);
    let _ = Rectangle(hdc, cx - s + 2, cy - s + 2, cx + s - 2, cy + s);
    SelectObject(hdc, ob);
    SelectObject(hdc, op);
    let _ = DeleteObject(pen);
}

unsafe fn draw_color_dropdown_label(
    hdc: HDC,
    rc: RECT,
    label: &str,
    col: Option<Rgba>,
    dpi: u32,
) {
    let cy = (rc.top + rc.bottom) / 2;
    let r = scale_px(6, dpi).max(5);
    let sx = rc.left + scale_px(13, dpi);
    match col {
        Some(c) => {
            let br = CreateSolidBrush(rgb(c.r, c.g, c.b));
            let pen = CreatePen(PS_SOLID, 1, rgb(220, 226, 240));
            let ob = SelectObject(hdc, br);
            let op = SelectObject(hdc, pen);
            let _ = Ellipse(hdc, sx - r, cy - r, sx + r, cy + r);
            SelectObject(hdc, ob);
            SelectObject(hdc, op);
            let _ = DeleteObject(br);
            let _ = DeleteObject(pen);
        }
        None => {
            let pen = CreatePen(PS_SOLID, 1, theme::INK_SECONDARY);
            let ob = SelectObject(hdc, GetStockObject(NULL_BRUSH));
            let op = SelectObject(hdc, pen);
            let _ = Ellipse(hdc, sx - r, cy - r, sx + r, cy + r);
            let _ = MoveToEx(hdc, sx - r + 2, cy + r - 2, None);
            let _ = LineTo(hdc, sx + r - 2, cy - r + 2);
            SelectObject(hdc, ob);
            SelectObject(hdc, op);
            let _ = DeleteObject(pen);
        }
    }

    let font = create_ui_font(scale_px(12, dpi), WEIGHT_SEMIBOLD);
    let old_f = SelectObject(hdc, font);
    SetTextColor(hdc, theme::INK_PRIMARY);
    let mut tr = RECT {
        left: sx + r + scale_px(6, dpi),
        top: rc.top,
        right: rc.right - scale_px(14, dpi),
        bottom: rc.bottom,
    };
    draw_text_str(hdc, label, &mut tr, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
    SelectObject(hdc, old_f);
    let _ = DeleteObject(font);
    draw_down_caret(hdc, rc.right - scale_px(8, dpi), cy, theme::INK_SECONDARY, dpi);
}
