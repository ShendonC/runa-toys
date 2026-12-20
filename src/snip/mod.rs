pub mod capture;
pub mod clipboard;
pub mod hud;
pub mod markup;
pub mod pin;

use crate::log;
use crate::screen::{
    create_top_down_dib, get_cursor_pos, get_monitor_bounds_at_point, hinstance,
    show_osd_toast_styled, trim_working_set, ScreenCapture, ToastKind, VirtualRect,
};
use crate::theme::{point_dpi, scale_px};
use capture::{capture_virtual_screen, enumerate_snap_windows, hit_test_window, WindowSnapRect};
use clipboard::{
    encode_clipboard_bundle, read_clipboard_text, save_png_dialog, write_encoded_to_clipboard,
    write_png_bytes_quick,
};
use hud::{
    draw_antialiased_freeform_lasso, draw_antialiased_selection_chrome, measure_hud_text_on_dc,
    measure_mono_text_on_dc, HudCanvas, HudIcon, COL_ACTIVE_BG, COL_BORDER, COL_DANGER,
    COL_DANGER_HOVER_BG, COL_GLASS_BG, COL_GOLD, COL_GOLD_HOVER, COL_GOLD_SPLIT, COL_HOVER_BG,
    COL_ICON_IDLE, COL_INK_DISABLED, COL_INK_MUTED, COL_INK_ON_GOLD, COL_INK_PRIMARY,
    COL_INK_SECONDARY, COL_KBD_BG, COL_POPUP_BG, COL_SUBTLE_BG,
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
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleDC, DeleteDC, DeleteObject, EndPaint, GdiFlush, GetDC,
    InvalidateRect, ReleaseDC, SelectObject, UpdateWindow, HBITMAP, HDC, PAINTSTRUCT, SRCCOPY,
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
            Self::Rectangle => "Ret\u{00e2}ngulo",
            Self::Window => "Janela",
            Self::FullScreen => "Tela inteira",
            Self::Freeform => "Forma livre",
        }
    }

    fn icon(self) -> HudIcon {
        match self {
            Self::Rectangle => HudIcon::ShapeRect,
            Self::Window => HudIcon::ShapeWindow,
            Self::FullScreen => HudIcon::ShapeFullScreen,
            Self::Freeform => HudIcon::ShapeFreeform,
        }
    }

    fn key_hint(self) -> &'static str {
        match self {
            Self::Rectangle => "1",
            Self::Window => "2",
            Self::FullScreen => "3",
            Self::Freeform => "4",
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
    back_bits: *mut u8,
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
            back_bits: std::ptr::null_mut(),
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

    let (orig_hbm, dim_hbm, back_hbm, back_bits) = match create_session_bitmaps(&capture) {
        Ok(quad) => quad,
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
        st.back_bits = back_bits;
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

fn create_session_bitmaps(
    cap: &ScreenCapture,
) -> Result<(HBITMAP, HBITMAP, HBITMAP, *mut u8), String> {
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
        let (back_hbm, back_bits) =
            match create_top_down_dib(screen_dc, cap.rect.width, cap.rect.height) {
                Ok(v) => v,
                Err(e) => {
                    let _ = DeleteObject(orig_hbm);
                    let _ = DeleteObject(dim_hbm);
                    ReleaseDC(HWND::default(), screen_dc);
                    return Err(e);
                }
            };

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
        Ok((orig_hbm, dim_hbm, back_hbm, back_bits))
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
        st.back_bits = std::ptr::null_mut();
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
        if st.back_hbm.is_invalid()
            || st.back_bits.is_null()
            || st.dim_hbm.is_invalid()
            || st.orig_hbm.is_invalid()
        {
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

        // 2. Cutout bright selection or composed markup bitmap
        match st.phase {
            OverlayPhase::Selecting => {
                if let Some(r) = st.crop.or(st.hover_rect) {
                    SelectObject(src_dc, st.orig_hbm);
                    let _ = BitBlt(back_dc, r.x, r.y, r.width, r.height, src_dc, r.x, r.y, SRCCOPY);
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
                }
            }
        }

        // Flush GDI blits before compositing anti-aliased tiny-skia HUD + native ClearType text
        let _ = GdiFlush();
        let back_ptr = st.back_bits;
        let back_slice =
            std::slice::from_raw_parts_mut(back_ptr, (vw as usize) * (vh as usize) * 4);
        render_hud_layer(&mut st, back_dc, back_slice, vw, vh);

        // 3. Present backbuffer atomically
        let _ = BitBlt(hdc, 0, 0, vw, vh, back_dc, 0, 0, SRCCOPY);

        SelectObject(src_dc, old_src);
        SelectObject(back_dc, old_back);
        let _ = DeleteDC(src_dc);
        let _ = DeleteDC(back_dc);
    });

    let _ = EndPaint(hwnd, &ps);
}

unsafe fn render_hud_layer(
    st: &mut SnipSession,
    back_dc: HDC,
    back_slice: &mut [u8],
    vw: i32,
    vh: i32,
) {
    let scale = (st.dpi as f32 / 96.0).clamp(1.0, 2.5);

    // 1. Selection border, resize handles, dimension badge & freeform lasso
    match st.phase {
        OverlayPhase::Selecting => {
            if let Some(r) = st.crop.or(st.hover_rect) {
                draw_antialiased_selection_chrome(back_slice, vw, vh, r, false, scale);
                draw_dim_badge(
                    back_dc,
                    back_slice,
                    vw,
                    vh,
                    r,
                    &st.hover_title,
                    st.active_work,
                    st.dpi,
                );
            }
            if !st.freeform_raw.is_empty() {
                draw_antialiased_freeform_lasso(back_slice, vw, vh, &st.freeform_raw, scale);
            }
        }
        OverlayPhase::Editing => {
            if let Some(r) = st.crop {
                draw_antialiased_selection_chrome(back_slice, vw, vh, r, true, scale);
            }
        }
    }

    // 2. Rebuild interactive button hit-boxes & paint floating anti-aliased toolbars
    st.buttons.clear();
    match st.phase {
        OverlayPhase::Selecting => {
            paint_top_capture_bar(back_dc, back_slice, vw, vh, st);
            if st.open_popup == OpenPopup::CaptureShape {
                paint_shape_dropdown(back_dc, back_slice, vw, vh, st);
            }
        }
        OverlayPhase::Editing => {
            register_resize_handle_hitboxes(st);
            paint_editing_toolbars(back_dc, back_slice, vw, vh, st);
        }
    }

    // 3. Hover tooltip (above Row 1 so Row 2 swatches stay uncovered; below Top Bar / Row 2)
    if let Some((btn_rc, tip)) = st.hover_tooltip {
        if st.open_popup == OpenPopup::None {
            let prefer_above = st.phase == OverlayPhase::Editing
                && !matches!(
                    st.hover_action,
                    Some(
                        HitAction::PickInlineColor(_)
                            | HitAction::PickStrokeSize(_)
                            | HitAction::OpenFillMenu
                            | HitAction::OpenStrokeMenu
                            | HitAction::ToggleTextPill
                    )
                );
            paint_tooltip(
                back_dc,
                back_slice,
                vw,
                vh,
                btn_rc,
                tip,
                st.active_work,
                st.dpi,
                prefer_above,
            );
        }
    }
}

unsafe fn draw_dim_badge(
    back_dc: HDC,
    back_slice: &mut [u8],
    vw: i32,
    vh: i32,
    r: VirtualRect,
    extra_title: &str,
    work: VirtualRect,
    dpi: u32,
) {
    let scale = (dpi as f32 / 96.0).clamp(1.0, 2.5);
    let label = if extra_title.is_empty() {
        format!("{} \u{00d7} {}", r.width, r.height)
    } else {
        let short: String = extra_title.chars().take(26).collect();
        format!("{short}  \u{00b7}  {} \u{00d7} {}", r.width, r.height)
    };
    let font_px = scale_px(12, dpi);
    let text_w = measure_mono_text_on_dc(back_dc, &label, font_px, false);
    let h = scale_px(26, dpi);
    let w = (text_w + scale_px(20, dpi)).clamp(scale_px(76, dpi), scale_px(320, dpi));
    let desired_y = if r.y - h - scale_px(8, dpi) >= work.y + 4 {
        r.y - h - scale_px(8, dpi)
    } else {
        r.y + scale_px(8, dpi)
    };
    let (bx, by) = work.clamp_rect(r.x, desired_y, w, h);
    let rc = RECT {
        left: bx,
        top: by,
        right: bx + w,
        bottom: by + h,
    };
    let margin = scale_px(16, dpi);
    let Some(mut hud) = HudCanvas::for_rect(rc, margin) else {
        return;
    };
    hud.draw_floating_panel(rc, 7.0 * scale, COL_GLASS_BG);
    hud.draw_mono_text(rc, &label, font_px, false, true, COL_INK_PRIMARY);
    hud.composite_onto_hdc(back_dc, back_slice, vw, vh);
}

// ============================================================================
// Top Floating Capture Bar (Impeccable Operate Mode: Frosted Obsidian Glass)
// ============================================================================

unsafe fn paint_top_capture_bar(
    back_dc: HDC,
    back_slice: &mut [u8],
    vw: i32,
    vh: i32,
    st: &mut SnipSession,
) {
    let dpi = st.dpi;
    let scale = (dpi as f32 / 96.0).clamp(1.0, 2.5);
    let btn_s = scale_px(32, dpi);
    let gap = scale_px(4, dpi);
    let pad = scale_px(6, dpi);
    let shape_w = scale_px(130, dpi);
    let markup_w = scale_px(158, dpi);
    let sep_w = scale_px(11, dpi);

    let total_w =
        pad * 2 + shape_w + gap + markup_w + sep_w + btn_s + gap + btn_s + sep_w + btn_s;
    let total_h = btn_s + pad * 2;
    let bx = st.active_work.x + (st.active_work.width - total_w) / 2;
    let by = st.active_work.y + scale_px(16, dpi);

    let bar_rc = RECT {
        left: bx,
        top: by,
        right: bx + total_w,
        bottom: by + total_h,
    };
    let margin = scale_px(20, dpi);
    let Some(mut hud) = HudCanvas::for_rect(bar_rc, margin) else {
        return;
    };
    hud.draw_floating_panel(bar_rc, 12.0 * scale, COL_GLASS_BG);

    let mut cur_x = bx + pad;
    let y0 = by + pad;
    let btn_r = 8.0 * scale;
    let font_px = scale_px(13, dpi);

    // 1. Capture Shape dropdown pill
    let rc_shape = RECT {
        left: cur_x,
        top: y0,
        right: cur_x + shape_w,
        bottom: y0 + btn_s,
    };
    let shape_open = st.open_popup == OpenPopup::CaptureShape;
    let shape_hover = st.hover_action == Some(HitAction::ShapeDropdown);
    if shape_open {
        hud.fill_rounded_rect(rc_shape, btn_r, COL_ACTIVE_BG, Some(COL_BORDER));
    } else if shape_hover {
        hud.fill_rounded_rect(rc_shape, btn_r, COL_HOVER_BG, None);
    }
    hud.draw_icon(
        RECT {
            left: rc_shape.left + scale_px(7, dpi),
            top: rc_shape.top,
            right: rc_shape.left + scale_px(27, dpi),
            bottom: rc_shape.bottom,
        },
        st.shape.icon(),
        if shape_open || shape_hover {
            COL_INK_PRIMARY
        } else {
            COL_ICON_IDLE
        },
        scale,
    );
    hud.draw_text(
        RECT {
            left: rc_shape.left + scale_px(31, dpi),
            top: rc_shape.top,
            right: rc_shape.right - scale_px(20, dpi),
            bottom: rc_shape.bottom,
        },
        st.shape.label(),
        font_px,
        false,
        false,
        COL_INK_PRIMARY,
    );
    hud.draw_icon(
        RECT {
            left: rc_shape.right - scale_px(20, dpi),
            top: rc_shape.top,
            right: rc_shape.right - scale_px(4, dpi),
            bottom: rc_shape.bottom,
        },
        HudIcon::CaretDown,
        COL_INK_MUTED,
        scale * 0.9,
    );
    st.buttons.push(UiButton {
        rect: rc_shape,
        action: HitAction::ShapeDropdown,
        tooltip: "Modo de captura|1-4",
    });
    cur_x += shape_w + gap;

    // 2. Quick Markup toggle pill (quiet obsidian when OFF, crisp Solar Gold when ON)
    let rc_markup = RECT {
        left: cur_x,
        top: y0,
        right: cur_x + markup_w,
        bottom: y0 + btn_s,
    };
    let mk_hover = st.hover_action == Some(HitAction::ToggleQuickMarkup);
    if st.quick_markup {
        let fill = if mk_hover { COL_GOLD_HOVER } else { COL_GOLD };
        hud.fill_rounded_rect(rc_markup, btn_r, fill, None);
    } else if mk_hover {
        hud.fill_rounded_rect(rc_markup, btn_r, COL_HOVER_BG, Some(COL_BORDER));
    } else {
        hud.fill_rounded_rect(rc_markup, btn_r, COL_SUBTLE_BG, Some(COL_BORDER));
    }
    let mk_ink = if st.quick_markup {
        COL_INK_ON_GOLD
    } else if mk_hover {
        COL_INK_PRIMARY
    } else {
        COL_ICON_IDLE
    };
    hud.draw_icon(
        RECT {
            left: rc_markup.left + scale_px(8, dpi),
            top: rc_markup.top,
            right: rc_markup.left + scale_px(28, dpi),
            bottom: rc_markup.bottom,
        },
        HudIcon::QuickMarkup,
        mk_ink,
        scale * 0.95,
    );
    hud.draw_text(
        RECT {
            left: rc_markup.left + scale_px(32, dpi),
            top: rc_markup.top,
            right: rc_markup.right - scale_px(8, dpi),
            bottom: rc_markup.bottom,
        },
        "Marca\u{00e7}\u{00e3}o r\u{00e1}pida",
        font_px,
        st.quick_markup,
        false,
        mk_ink,
    );
    st.buttons.push(UiButton {
        rect: rc_markup,
        action: HitAction::ToggleQuickMarkup,
        tooltip: if st.quick_markup {
            "Marca\u{00e7}\u{00e3}o r\u{00e1}pida ativa|Ctrl+E"
        } else {
            "Print r\u{00e1}pido (Ctrl+C ao soltar)|Ctrl+E"
        },
    });
    cur_x += markup_w;

    hud.draw_vsep(
        cur_x + sep_w / 2,
        y0 + scale_px(7, dpi),
        y0 + btn_s - scale_px(7, dpi),
    );
    cur_x += sep_w;

    // 3. Color Picker & OCR
    for (act, icon, tip) in [
        (
            HitAction::LaunchColorPicker,
            HudIcon::Eyedropper,
            "Seletor de cores",
        ),
        (HitAction::LaunchOcr, HudIcon::Ocr, "Extrator de texto OCR"),
    ] {
        let rc = RECT {
            left: cur_x,
            top: y0,
            right: cur_x + btn_s,
            bottom: y0 + btn_s,
        };
        let hovered = st.hover_action == Some(act);
        if hovered {
            hud.fill_rounded_rect(rc, btn_r, COL_HOVER_BG, None);
        }
        hud.draw_icon(
            rc,
            icon,
            if hovered {
                COL_INK_PRIMARY
            } else {
                COL_ICON_IDLE
            },
            scale,
        );
        st.buttons.push(UiButton {
            rect: rc,
            action: act,
            tooltip: tip,
        });
        cur_x += btn_s + gap;
    }
    cur_x -= gap;

    hud.draw_vsep(
        cur_x + sep_w / 2,
        y0 + scale_px(7, dpi),
        y0 + btn_s - scale_px(7, dpi),
    );
    cur_x += sep_w;

    // 4. Close X
    let rc_close = RECT {
        left: cur_x,
        top: y0,
        right: cur_x + btn_s,
        bottom: y0 + btn_s,
    };
    let close_hover = st.hover_action == Some(HitAction::CloseOverlay);
    if close_hover {
        hud.fill_rounded_rect(rc_close, btn_r, COL_DANGER_HOVER_BG, None);
    }
    hud.draw_icon(
        rc_close,
        HudIcon::Close,
        if close_hover {
            COL_DANGER
        } else {
            COL_INK_SECONDARY
        },
        scale * 0.95,
    );
    st.buttons.push(UiButton {
        rect: rc_close,
        action: HitAction::CloseOverlay,
        tooltip: "Fechar|Esc",
    });

    hud.composite_onto_hdc(back_dc, back_slice, vw, vh);
}

unsafe fn paint_shape_dropdown(
    back_dc: HDC,
    back_slice: &mut [u8],
    vw: i32,
    vh: i32,
    st: &mut SnipSession,
) {
    let dpi = st.dpi;
    let scale = (dpi as f32 / 96.0).clamp(1.0, 2.5);
    let anchor = st
        .buttons
        .iter()
        .find(|b| b.action == HitAction::ShapeDropdown)
        .map(|b| b.rect)
        .unwrap_or(RECT {
            left: st.active_work.x + 100,
            top: st.active_work.y + 60,
            right: st.active_work.x + 150,
            bottom: st.active_work.y + 92,
        });

    let item_h = scale_px(32, dpi);
    let drop_w = scale_px(196, dpi);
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
        .clamp_rect(anchor.left, anchor.bottom + scale_px(8, dpi), drop_w, drop_h);
    let drop_rc = RECT {
        left: dx,
        top: dy,
        right: dx + drop_w,
        bottom: dy + drop_h,
    };

    let margin = scale_px(20, dpi);
    let Some(mut hud) = HudCanvas::for_rect(drop_rc, margin) else {
        return;
    };
    hud.draw_floating_panel(drop_rc, 10.0 * scale, COL_POPUP_BG);

    let font_px = scale_px(13, dpi);
    let hint_px = scale_px(11, dpi);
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
        if hovered {
            hud.fill_rounded_rect(rc, 7.0 * scale, COL_HOVER_BG, None);
        } else if selected {
            hud.fill_rounded_rect(rc, 7.0 * scale, COL_ACTIVE_BG, None);
        }
        hud.draw_icon(
            RECT {
                left: rc.left + scale_px(8, dpi),
                top: rc.top,
                right: rc.left + scale_px(28, dpi),
                bottom: rc.bottom,
            },
            mode.icon(),
            if selected {
                COL_GOLD
            } else if hovered {
                COL_INK_PRIMARY
            } else {
                COL_ICON_IDLE
            },
            scale * 0.95,
        );
        hud.draw_text(
            RECT {
                left: rc.left + scale_px(34, dpi),
                top: rc.top,
                right: rc.right - scale_px(30, dpi),
                bottom: rc.bottom,
            },
            mode.label(),
            font_px,
            false,
            false,
            if selected || hovered {
                COL_INK_PRIMARY
            } else {
                COL_ICON_IDLE
            },
        );
        if selected {
            hud.draw_icon(
                RECT {
                    left: rc.right - scale_px(24, dpi),
                    top: rc.top,
                    right: rc.right - scale_px(6, dpi),
                    bottom: rc.bottom,
                },
                HudIcon::Check,
                COL_GOLD,
                scale * 0.85,
            );
        } else {
            hud.draw_mono_right(
                RECT {
                    left: rc.left,
                    top: rc.top,
                    right: rc.right - scale_px(10, dpi),
                    bottom: rc.bottom,
                },
                mode.key_hint(),
                hint_px,
                COL_INK_MUTED,
            );
        }
        st.buttons.push(UiButton {
            rect: rc,
            action: HitAction::PickShape(*mode),
            tooltip: "",
        });
    }

    hud.composite_onto_hdc(back_dc, back_slice, vw, vh);
}

// ============================================================================
// Editing Floating Toolbars (Row 1 + Centered Row 2 Style Dock + Popups)
// ============================================================================

fn register_resize_handle_hitboxes(st: &mut SnipSession) {
    let Some(r) = st.crop else {
        return;
    };
    let out = scale_px(14, st.dpi);
    let inn = scale_px(3, st.dpi).min(r.width / 6).min(r.height / 6);
    let span_x = scale_px(10, st.dpi).min(r.width / 4).max(4);
    let span_y = scale_px(10, st.dpi).min(r.height / 4).max(4);
    let mx = r.x + r.width / 2;
    let my = r.y + r.height / 2;

    let handles = [
        (
            ResizeHandle::TopLeft,
            RECT {
                left: r.x - out,
                top: r.y - out,
                right: r.x + inn,
                bottom: r.y + inn,
            },
        ),
        (
            ResizeHandle::Top,
            RECT {
                left: mx - span_x,
                top: r.y - out,
                right: mx + span_x,
                bottom: r.y + inn,
            },
        ),
        (
            ResizeHandle::TopRight,
            RECT {
                left: r.right() - inn,
                top: r.y - out,
                right: r.right() + out,
                bottom: r.y + inn,
            },
        ),
        (
            ResizeHandle::Right,
            RECT {
                left: r.right() - inn,
                top: my - span_y,
                right: r.right() + out,
                bottom: my + span_y,
            },
        ),
        (
            ResizeHandle::BottomRight,
            RECT {
                left: r.right() - inn,
                top: r.bottom() - inn,
                right: r.right() + out,
                bottom: r.bottom() + out,
            },
        ),
        (
            ResizeHandle::Bottom,
            RECT {
                left: mx - span_x,
                top: r.bottom() - inn,
                right: mx + span_x,
                bottom: r.bottom() + out,
            },
        ),
        (
            ResizeHandle::BottomLeft,
            RECT {
                left: r.x - out,
                top: r.bottom() - inn,
                right: r.x + inn,
                bottom: r.bottom() + out,
            },
        ),
        (
            ResizeHandle::Left,
            RECT {
                left: r.x - out,
                top: my - span_y,
                right: r.x + inn,
                bottom: my + span_y,
            },
        ),
    ];
    for (h, rect) in handles {
        st.buttons.push(UiButton {
            rect,
            action: HitAction::Resize(h),
            tooltip: "",
        });
    }
}

unsafe fn paint_editing_toolbars(
    back_dc: HDC,
    back_slice: &mut [u8],
    vw: i32,
    vh: i32,
    st: &mut SnipSession,
) {
    let Some(crop) = st.crop else {
        return;
    };
    let dpi = st.dpi;
    let scale = (dpi as f32 / 96.0).clamp(1.0, 2.5);
    let btn_s = scale_px(32, dpi);
    let gap = scale_px(3, dpi);
    let pad = scale_px(6, dpi);
    let sep_w = scale_px(11, dpi);
    let cap_main_w = scale_px(86, dpi);
    let cap_drop_w = scale_px(24, dpi);

    // [Copy|v] Save OCR Pin | Select Pen Highlight Rect Ellipse Arrow Line Text Step Blur Eraser | Undo Redo | Trash
    let row1_w = pad * 2
        + cap_main_w
        + cap_drop_w
        + scale_px(6, dpi)
        + btn_s * 3
        + gap * 2
        + sep_w
        + btn_s * 11
        + gap * 10
        + sep_w
        + btn_s * 2
        + gap
        + sep_w
        + btn_s;
    let row1_h = btn_s + pad * 2;
    let show_row2 = !matches!(st.tool, MarkupTool::Select | MarkupTool::Eraser | MarkupTool::Blur);
    let row2_btn_s = scale_px(28, dpi);
    let row2_pad = scale_px(5, dpi);
    let row2_h = if show_row2 {
        row2_btn_s + row2_pad * 2
    } else {
        0
    };
    let row_gap = scale_px(8, dpi);
    let stack_h = row1_h + if show_row2 { row_gap + row2_h } else { 0 };

    let desired_x = crop.x + (crop.width - row1_w) / 2;
    let below_y = crop.bottom() + scale_px(14, dpi);
    let above_y = crop.y - stack_h - scale_px(14, dpi);
    let chosen_y = if below_y + stack_h <= st.active_work.bottom() - 8 {
        below_y
    } else if above_y >= st.active_work.y + 8 {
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
    let margin = scale_px(20, dpi);
    let Some(mut hud) = HudCanvas::for_rect(bar1_rc, margin) else {
        return;
    };
    hud.draw_floating_panel(bar1_rc, 12.0 * scale, COL_GLASS_BG);

    let mut cx = bx + pad;
    let y0 = by + pad;
    let btn_r = 7.0 * scale;

    // 1. Unified Split Primary CTA: [ Copy  Copiar | v ]
    let rc_cap = RECT {
        left: cx,
        top: y0,
        right: cx + cap_main_w,
        bottom: y0 + btn_s,
    };
    let rc_cap_drop = RECT {
        left: cx + cap_main_w,
        top: y0,
        right: cx + cap_main_w + cap_drop_w,
        bottom: y0 + btn_s,
    };
    let left_fill = if st.hover_action == Some(HitAction::CapturePrimary) {
        COL_GOLD_HOVER
    } else {
        COL_GOLD
    };
    let right_fill = if st.open_popup == OpenPopup::CaptureAction
        || st.hover_action == Some(HitAction::CaptureMenu)
    {
        COL_GOLD_HOVER
    } else {
        COL_GOLD_SPLIT
    };
    hud.draw_split_cta(rc_cap, rc_cap_drop, 8.0 * scale, left_fill, right_fill);
    hud.draw_icon(
        RECT {
            left: rc_cap.left + scale_px(7, dpi),
            top: rc_cap.top,
            right: rc_cap.left + scale_px(25, dpi),
            bottom: rc_cap.bottom,
        },
        HudIcon::Copy,
        COL_INK_ON_GOLD,
        scale * 0.9,
    );
    hud.draw_text(
        RECT {
            left: rc_cap.left + scale_px(28, dpi),
            top: rc_cap.top,
            right: rc_cap.right - scale_px(4, dpi),
            bottom: rc_cap.bottom,
        },
        "Copiar",
        scale_px(13, dpi),
        true,
        false,
        COL_INK_ON_GOLD,
    );
    hud.draw_icon(rc_cap_drop, HudIcon::CaretDown, COL_INK_ON_GOLD, scale * 0.9);
    st.buttons.push(UiButton {
        rect: rc_cap,
        action: HitAction::CapturePrimary,
        tooltip: "Copiar captura|Ctrl+C",
    });
    st.buttons.push(UiButton {
        rect: rc_cap_drop,
        action: HitAction::CaptureMenu,
        tooltip: "Mais a\u{00e7}\u{00f5}es",
    });
    cx += cap_main_w + cap_drop_w + scale_px(6, dpi);

    // 2. Quick Output Actions (Save, OCR, Pin) — restrained neutral icons
    let action_btns = [
        (HitAction::QuickSave, HudIcon::Save, "Salvar PNG|Ctrl+S"),
        (
            HitAction::OcrSelection,
            HudIcon::Ocr,
            "Extrair texto OCR",
        ),
        (
            HitAction::PinSelection,
            HudIcon::Pin,
            "Fixar na tela|Ctrl+P",
        ),
    ];
    for (idx, (act, icon, tip)) in action_btns.iter().enumerate() {
        let rc = RECT {
            left: cx,
            top: y0,
            right: cx + btn_s,
            bottom: y0 + btn_s,
        };
        let hovered = st.hover_action == Some(*act);
        if hovered {
            hud.fill_rounded_rect(rc, btn_r, COL_HOVER_BG, None);
        }
        hud.draw_icon(
            rc,
            *icon,
            if hovered {
                COL_INK_PRIMARY
            } else {
                COL_ICON_IDLE
            },
            scale,
        );
        st.buttons.push(UiButton {
            rect: rc,
            action: *act,
            tooltip: tip,
        });
        cx += btn_s;
        if idx + 1 < action_btns.len() {
            cx += gap;
        }
    }

    hud.draw_vsep(
        cx + sep_w / 2,
        y0 + scale_px(7, dpi),
        y0 + btn_s - scale_px(7, dpi),
    );
    cx += sep_w;

    // 3. Markup Tools (11 cohesive monochrome tools; active gets subtle pill + Solar Gold dot)
    let tools: [(HitAction, bool, HudIcon, &'static str); 11] = [
        (
            HitAction::Tool(MarkupTool::Select),
            st.tool == MarkupTool::Select,
            HudIcon::SelectCursor,
            "Mover objeto|V",
        ),
        (
            HitAction::Tool(MarkupTool::Pen),
            st.tool == MarkupTool::Pen,
            HudIcon::Pen,
            "Caneta|P",
        ),
        (
            HitAction::Tool(MarkupTool::Highlighter),
            st.tool == MarkupTool::Highlighter,
            HudIcon::Highlighter,
            "Marca-texto|H",
        ),
        (
            HitAction::Tool(MarkupTool::Rect),
            st.tool == MarkupTool::Rect,
            HudIcon::ToolRect,
            "Ret\u{00e2}ngulo|R",
        ),
        (
            HitAction::Tool(MarkupTool::Ellipse),
            st.tool == MarkupTool::Ellipse,
            HudIcon::ToolEllipse,
            "C\u{00ed}rculo|O",
        ),
        (
            HitAction::Tool(MarkupTool::Arrow),
            st.tool == MarkupTool::Arrow,
            HudIcon::ToolArrow,
            "Seta|A",
        ),
        (
            HitAction::Tool(MarkupTool::Line),
            st.tool == MarkupTool::Line,
            HudIcon::ToolLine,
            "Linha|L",
        ),
        (
            HitAction::Tool(MarkupTool::Text),
            st.tool == MarkupTool::Text,
            HudIcon::ToolText,
            "Texto|T",
        ),
        (
            HitAction::Tool(MarkupTool::StepBadge),
            st.tool == MarkupTool::StepBadge,
            HudIcon::ToolStep,
            "Passos 1-2-3|N",
        ),
        (
            HitAction::Tool(MarkupTool::Blur),
            st.tool == MarkupTool::Blur,
            HudIcon::ToolBlur,
            "Pixelar|B",
        ),
        (
            HitAction::Tool(MarkupTool::Eraser),
            st.tool == MarkupTool::Eraser,
            HudIcon::Eraser,
            "Borracha|E",
        ),
    ];
    for (idx, (act, active, icon, tip)) in tools.iter().enumerate() {
        let rc = RECT {
            left: cx,
            top: y0,
            right: cx + btn_s,
            bottom: y0 + btn_s,
        };
        let hovered = st.hover_action == Some(*act);
        if *active {
            hud.fill_rounded_rect(rc, btn_r, COL_ACTIVE_BG, None);
        } else if hovered {
            hud.fill_rounded_rect(rc, btn_r, COL_HOVER_BG, None);
        }
        let col = if *active {
            COL_GOLD
        } else if hovered {
            COL_INK_PRIMARY
        } else {
            COL_ICON_IDLE
        };
        hud.draw_icon(rc, *icon, col, scale);
        if *active {
            hud.draw_active_dot(rc, COL_GOLD, scale);
        }
        st.buttons.push(UiButton {
            rect: rc,
            action: *act,
            tooltip: tip,
        });
        cx += btn_s;
        if idx + 1 < tools.len() {
            cx += gap;
        }
    }

    hud.draw_vsep(
        cx + sep_w / 2,
        y0 + scale_px(7, dpi),
        y0 + btn_s - scale_px(7, dpi),
    );
    cx += sep_w;

    // 4. Undo / Redo
    let rc_undo = RECT {
        left: cx,
        top: y0,
        right: cx + btn_s,
        bottom: y0 + btn_s,
    };
    let can_undo = st.doc.can_undo();
    let undo_hover = st.hover_action == Some(HitAction::Undo) && can_undo;
    if undo_hover {
        hud.fill_rounded_rect(rc_undo, btn_r, COL_HOVER_BG, None);
    }
    hud.draw_icon(
        rc_undo,
        HudIcon::Undo,
        if !can_undo {
            COL_INK_DISABLED
        } else if undo_hover {
            COL_INK_PRIMARY
        } else {
            COL_ICON_IDLE
        },
        scale,
    );
    st.buttons.push(UiButton {
        rect: rc_undo,
        action: HitAction::Undo,
        tooltip: "Desfazer|Ctrl+Z",
    });
    cx += btn_s + gap;

    let rc_redo = RECT {
        left: cx,
        top: y0,
        right: cx + btn_s,
        bottom: y0 + btn_s,
    };
    let can_redo = st.doc.can_redo();
    let redo_hover = st.hover_action == Some(HitAction::Redo) && can_redo;
    if redo_hover {
        hud.fill_rounded_rect(rc_redo, btn_r, COL_HOVER_BG, None);
    }
    hud.draw_icon(
        rc_redo,
        HudIcon::Redo,
        if !can_redo {
            COL_INK_DISABLED
        } else if redo_hover {
            COL_INK_PRIMARY
        } else {
            COL_ICON_IDLE
        },
        scale,
    );
    st.buttons.push(UiButton {
        rect: rc_redo,
        action: HitAction::Redo,
        tooltip: "Refazer|Ctrl+Y",
    });
    cx += btn_s;

    hud.draw_vsep(
        cx + sep_w / 2,
        y0 + scale_px(7, dpi),
        y0 + btn_s - scale_px(7, dpi),
    );
    cx += sep_w;

    // 5. Discard (Trash) — muted neutral idle, crimson reveal on hover
    let rc_trash = RECT {
        left: cx,
        top: y0,
        right: cx + btn_s,
        bottom: y0 + btn_s,
    };
    let trash_hover = st.hover_action == Some(HitAction::Discard);
    if trash_hover {
        hud.fill_rounded_rect(rc_trash, btn_r, COL_DANGER_HOVER_BG, None);
    }
    hud.draw_icon(
        rc_trash,
        HudIcon::Trash,
        if trash_hover {
            COL_DANGER
        } else {
            COL_INK_SECONDARY
        },
        scale,
    );
    st.buttons.push(UiButton {
        rect: rc_trash,
        action: HitAction::Discard,
        tooltip: "Descartar|Esc",
    });

    hud.composite_onto_hdc(back_dc, back_slice, vw, vh);

    // Row 2 Inline Style Dock (centered cleanly below Row 1)
    if show_row2 {
        let r2_y = bar1_rc.bottom + row_gap;
        paint_inline_style_subbar(
            back_dc, back_slice, vw, vh, st, bar1_rc, r2_y, row2_btn_s, row2_pad,
        );
    }

    // Active Popups (rendered last so they float above Row 1 & Row 2)
    match st.open_popup {
        OpenPopup::CaptureAction => {
            paint_capture_action_popup(back_dc, back_slice, vw, vh, st, rc_cap)
        }
        OpenPopup::FillColor => paint_color_popup(back_dc, back_slice, vw, vh, st, true),
        OpenPopup::StrokeColor => paint_color_popup(back_dc, back_slice, vw, vh, st, false),
        _ => {}
    }
}

unsafe fn paint_inline_style_subbar(
    back_dc: HDC,
    back_slice: &mut [u8],
    vw: i32,
    vh: i32,
    st: &mut SnipSession,
    bar1_rc: RECT,
    by: i32,
    btn_s: i32,
    pad: i32,
) {
    let dpi = st.dpi;
    let scale = (dpi as f32 / 96.0).clamp(1.0, 2.5);
    let sw_s = scale_px(22, dpi);
    let sw_gap = scale_px(5, dpi);
    let size_btn = scale_px(24, dpi);
    let size_gap = scale_px(3, dpi);
    let sep_w = scale_px(13, dpi);
    let show_fill = matches!(st.tool, MarkupTool::Rect | MarkupTool::Ellipse);
    let fill_pill_w = scale_px(108, dpi);
    let text_pill_w = scale_px(64, dpi);

    let swatches_w =
        sw_s * (PALETTE_SWATCHES.len() as i32) + sw_gap * (PALETTE_SWATCHES.len() as i32 - 1);
    let sizes_w = size_btn * 4 + size_gap * 3;
    let extra_w = if show_fill {
        sep_w + fill_pill_w
    } else if st.tool == MarkupTool::Text {
        sep_w + text_pill_w
    } else {
        0
    };
    let total_w = pad * 2 + swatches_w + sep_w + sizes_w + extra_w;
    let total_h = btn_s + pad * 2;
    let center_x = (bar1_rc.left + bar1_rc.right - total_w) / 2;
    let (bx, by_clamped) = st.active_work.clamp_rect(center_x, by, total_w, total_h);

    let bar_rc = RECT {
        left: bx,
        top: by_clamped,
        right: bx + total_w,
        bottom: by_clamped + total_h,
    };
    let margin = scale_px(18, dpi);
    let Some(mut hud) = HudCanvas::for_rect(bar_rc, margin) else {
        return;
    };
    hud.draw_floating_panel(bar_rc, 10.0 * scale, COL_GLASS_BG);

    let mut cx = bx + pad;
    let y0 = by_clamped + pad;
    let sw_top = y0 + (btn_s - sw_s) / 2;

    for (idx, (name, col)) in PALETTE_SWATCHES.iter().enumerate() {
        let rc = RECT {
            left: cx,
            top: sw_top,
            right: cx + sw_s,
            bottom: sw_top + sw_s,
        };
        let active = st.stroke_color == *col;
        let hovered = st.hover_action == Some(HitAction::PickInlineColor(idx));
        hud.draw_color_swatch(rc, (col.r, col.g, col.b), active, hovered, scale);
        st.buttons.push(UiButton {
            rect: rc,
            action: HitAction::PickInlineColor(idx),
            tooltip: name,
        });
        cx += sw_s;
        if idx + 1 < PALETTE_SWATCHES.len() {
            cx += sw_gap;
        }
    }

    hud.draw_vsep(
        cx + sep_w / 2,
        y0 + scale_px(5, dpi),
        y0 + btn_s - scale_px(5, dpi),
    );
    cx += sep_w;

    // 4 smooth thickness dots
    let size_top = y0 + (btn_s - size_btn) / 2;
    let dot_radii = [2.2f32, 3.3, 4.6, 6.0];
    for (idx, rad) in dot_radii.iter().enumerate() {
        let rc = RECT {
            left: cx,
            top: size_top,
            right: cx + size_btn,
            bottom: size_top + size_btn,
        };
        let active = st.stroke_size_idx == idx;
        let hovered = st.hover_action == Some(HitAction::PickStrokeSize(idx));
        if active {
            hud.fill_rounded_rect(rc, 6.0 * scale, COL_ACTIVE_BG, None);
        } else if hovered {
            hud.fill_rounded_rect(rc, 6.0 * scale, COL_HOVER_BG, None);
        }
        let dot_col = if active {
            COL_GOLD
        } else if hovered {
            COL_INK_PRIMARY
        } else {
            COL_ICON_IDLE
        };
        hud.draw_circle_dot(
            (rc.left + rc.right) / 2,
            (rc.top + rc.bottom) / 2,
            rad * scale,
            dot_col,
        );
        st.buttons.push(UiButton {
            rect: rc,
            action: HitAction::PickStrokeSize(idx),
            tooltip: "Espessura|Scroll",
        });
        cx += size_btn;
        if idx + 1 < dot_radii.len() {
            cx += size_gap;
        }
    }

    if show_fill {
        hud.draw_vsep(
            cx + sep_w / 2,
            y0 + scale_px(5, dpi),
            y0 + btn_s - scale_px(5, dpi),
        );
        cx += sep_w;
        let rc_fill = RECT {
            left: cx,
            top: y0,
            right: cx + fill_pill_w,
            bottom: y0 + btn_s,
        };
        let open = st.open_popup == OpenPopup::FillColor;
        let hovered = st.hover_action == Some(HitAction::OpenFillMenu);
        if open {
            hud.fill_rounded_rect(rc_fill, 7.0 * scale, COL_ACTIVE_BG, Some(COL_BORDER));
        } else if hovered {
            hud.fill_rounded_rect(rc_fill, 7.0 * scale, COL_HOVER_BG, None);
        }
        let icon_cx = rc_fill.left + scale_px(14, dpi);
        let icon_cy = (rc_fill.top + rc_fill.bottom) / 2;
        match st.fill_color {
            Some(c) => {
                hud.draw_circle_dot(icon_cx, icon_cy, 5.5 * scale, (c.r, c.g, c.b, 255));
            }
            None => {
                hud.draw_slash_circle(icon_cx, icon_cy, 5.5 * scale, COL_INK_SECONDARY, scale);
            }
        }
        hud.draw_text(
            RECT {
                left: rc_fill.left + scale_px(26, dpi),
                top: rc_fill.top,
                right: rc_fill.right - scale_px(18, dpi),
                bottom: rc_fill.bottom,
            },
            "Preencher",
            scale_px(13, dpi),
            false,
            false,
            COL_INK_PRIMARY,
        );
        hud.draw_icon(
            RECT {
                left: rc_fill.right - scale_px(18, dpi),
                top: rc_fill.top,
                right: rc_fill.right - scale_px(4, dpi),
                bottom: rc_fill.bottom,
            },
            HudIcon::CaretDown,
            COL_INK_MUTED,
            scale * 0.85,
        );
        st.buttons.push(UiButton {
            rect: rc_fill,
            action: HitAction::OpenFillMenu,
            tooltip: "Cor de preenchimento",
        });
    }

    if st.tool == MarkupTool::Text {
        hud.draw_vsep(
            cx + sep_w / 2,
            y0 + scale_px(5, dpi),
            y0 + btn_s - scale_px(5, dpi),
        );
        cx += sep_w;
        let rc_pill = RECT {
            left: cx,
            top: y0,
            right: cx + text_pill_w,
            bottom: y0 + btn_s,
        };
        let hovered = st.hover_action == Some(HitAction::ToggleTextPill);
        if st.text_pill_bg {
            hud.fill_rounded_rect(rc_pill, 7.0 * scale, COL_ACTIVE_BG, Some(COL_BORDER));
        } else if hovered {
            hud.fill_rounded_rect(rc_pill, 7.0 * scale, COL_HOVER_BG, None);
        }
        hud.draw_text(
            rc_pill,
            "Fundo",
            scale_px(13, dpi),
            false,
            true,
            if st.text_pill_bg {
                COL_GOLD
            } else {
                COL_ICON_IDLE
            },
        );
        st.buttons.push(UiButton {
            rect: rc_pill,
            action: HitAction::ToggleTextPill,
            tooltip: "Fundo escuro no texto",
        });
    }

    hud.composite_onto_hdc(back_dc, back_slice, vw, vh);
}

unsafe fn paint_capture_action_popup(
    back_dc: HDC,
    back_slice: &mut [u8],
    vw: i32,
    vh: i32,
    st: &mut SnipSession,
    anchor: RECT,
) {
    let dpi = st.dpi;
    let scale = (dpi as f32 / 96.0).clamp(1.0, 2.5);
    let item_h = scale_px(32, dpi);
    let w = scale_px(252, dpi);
    let pad = scale_px(6, dpi);
    let items = [
        (HitAction::ActionCopy, HudIcon::Copy, "Copiar", "Ctrl+C"),
        (
            HitAction::ActionSaveQuick,
            HudIcon::Save,
            "Salvar em Capturas",
            "Ctrl+S",
        ),
        (
            HitAction::ActionSaveAs,
            HudIcon::Save,
            "Salvar como...",
            "Ctrl+Shift+S",
        ),
        (
            HitAction::ActionPin,
            HudIcon::Pin,
            "Fixar na tela",
            "Ctrl+P",
        ),
    ];
    let h = pad * 2 + item_h * (items.len() as i32);
    let top = if anchor.bottom + scale_px(8, dpi) + h <= st.active_work.bottom() {
        anchor.bottom + scale_px(8, dpi)
    } else {
        (anchor.top - h - scale_px(8, dpi)).max(st.active_work.y + 4)
    };
    let (px, py) = st.active_work.clamp_rect(anchor.left, top, w, h);
    let box_rc = RECT {
        left: px,
        top: py,
        right: px + w,
        bottom: py + h,
    };

    let margin = scale_px(20, dpi);
    let Some(mut hud) = HudCanvas::for_rect(box_rc, margin) else {
        return;
    };
    hud.draw_floating_panel(box_rc, 10.0 * scale, COL_POPUP_BG);

    let font_px = scale_px(13, dpi);
    let hint_px = scale_px(11, dpi);
    for (i, (act, icon, label, shortcut)) in items.iter().enumerate() {
        let ry = py + pad + (i as i32) * item_h;
        let rc = RECT {
            left: px + pad,
            top: ry,
            right: px + w - pad,
            bottom: ry + item_h - scale_px(2, dpi),
        };
        let hovered = st.hover_action == Some(*act);
        if hovered {
            hud.fill_rounded_rect(rc, 7.0 * scale, COL_HOVER_BG, None);
        }
        hud.draw_icon(
            RECT {
                left: rc.left + scale_px(7, dpi),
                top: rc.top,
                right: rc.left + scale_px(25, dpi),
                bottom: rc.bottom,
            },
            *icon,
            if hovered {
                COL_GOLD
            } else {
                COL_ICON_IDLE
            },
            scale * 0.9,
        );
        hud.draw_text(
            RECT {
                left: rc.left + scale_px(30, dpi),
                top: rc.top,
                right: rc.right - scale_px(78, dpi),
                bottom: rc.bottom,
            },
            label,
            font_px,
            false,
            false,
            COL_INK_PRIMARY,
        );
        hud.draw_mono_right(
            RECT {
                left: rc.left,
                top: rc.top,
                right: rc.right - scale_px(10, dpi),
                bottom: rc.bottom,
            },
            shortcut,
            hint_px,
            COL_INK_MUTED,
        );
        st.buttons.push(UiButton {
            rect: rc,
            action: *act,
            tooltip: "",
        });
    }

    hud.composite_onto_hdc(back_dc, back_slice, vw, vh);
}

unsafe fn paint_color_popup(
    back_dc: HDC,
    back_slice: &mut [u8],
    vw: i32,
    vh: i32,
    st: &mut SnipSession,
    is_fill: bool,
) {
    let dpi = st.dpi;
    let scale = (dpi as f32 / 96.0).clamp(1.0, 2.5);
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
            bottom: st.active_work.y + 150,
        });

    let sw = scale_px(26, dpi);
    let gap = scale_px(8, dpi);
    let pad = scale_px(10, dpi);
    let none_h = if is_fill { scale_px(30, dpi) + gap } else { 0 };
    let cols = 4i32;
    let grid_rows = 2i32;
    let w = (pad * 2 + cols * sw + (cols - 1) * gap).max(if is_fill {
        scale_px(176, dpi)
    } else {
        0
    });
    let h = pad * 2 + none_h + grid_rows * sw + (grid_rows - 1) * gap;
    let top = if anchor.bottom + scale_px(8, dpi) + h <= st.active_work.bottom() {
        anchor.bottom + scale_px(8, dpi)
    } else {
        (anchor.top - h - scale_px(8, dpi)).max(st.active_work.y + 4)
    };
    let (px, py) = st.active_work.clamp_rect(anchor.left, top, w, h);
    let box_rc = RECT {
        left: px,
        top: py,
        right: px + w,
        bottom: py + h,
    };

    let margin = scale_px(20, dpi);
    let Some(mut hud) = HudCanvas::for_rect(box_rc, margin) else {
        return;
    };
    hud.draw_floating_panel(box_rc, 10.0 * scale, COL_POPUP_BG);

    let grid_top = py + pad + none_h;
    if is_fill {
        let none_rc = RECT {
            left: px + pad,
            top: py + pad,
            right: px + w - pad,
            bottom: py + pad + scale_px(30, dpi),
        };
        let active = st.fill_color.is_none();
        let hovered = st.hover_action == Some(HitAction::PickFillNone);
        if hovered {
            hud.fill_rounded_rect(none_rc, 7.0 * scale, COL_HOVER_BG, None);
        } else if active {
            hud.fill_rounded_rect(none_rc, 7.0 * scale, COL_ACTIVE_BG, None);
        }
        hud.draw_slash_circle(
            none_rc.left + scale_px(14, dpi),
            (none_rc.top + none_rc.bottom) / 2,
            5.5 * scale,
            if active { COL_GOLD } else { COL_INK_SECONDARY },
            scale,
        );
        hud.draw_text(
            RECT {
                left: none_rc.left + scale_px(26, dpi),
                top: none_rc.top,
                right: none_rc.right - scale_px(22, dpi),
                bottom: none_rc.bottom,
            },
            "Sem fundo",
            scale_px(13, dpi),
            false,
            false,
            COL_INK_PRIMARY,
        );
        if active {
            hud.draw_icon(
                RECT {
                    left: none_rc.right - scale_px(22, dpi),
                    top: none_rc.top,
                    right: none_rc.right - scale_px(6, dpi),
                    bottom: none_rc.bottom,
                },
                HudIcon::Check,
                COL_GOLD,
                scale * 0.8,
            );
        }
        st.buttons.push(UiButton {
            rect: none_rc,
            action: HitAction::PickFillNone,
            tooltip: "",
        });
    }

    let grid_w = cols * sw + (cols - 1) * gap;
    let grid_left = px + (w - grid_w) / 2;
    for (idx, (_, col)) in PALETTE_SWATCHES.iter().enumerate() {
        let r = (idx as i32) / cols;
        let c = (idx as i32) % cols;
        let sx = grid_left + c * (sw + gap);
        let sy = grid_top + r * (sw + gap);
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
            st.fill_color
                .map(|fc| fc.r == col.r && fc.g == col.g && fc.b == col.b)
                .unwrap_or(false)
        } else {
            st.stroke_color == *col
        };
        let hovered = st.hover_action == Some(act);
        hud.draw_color_swatch(rc, (col.r, col.g, col.b), selected, hovered, scale);
        st.buttons.push(UiButton {
            rect: rc,
            action: act,
            tooltip: "",
        });
    }

    hud.composite_onto_hdc(back_dc, back_slice, vw, vh);
}

unsafe fn paint_tooltip(
    back_dc: HDC,
    back_slice: &mut [u8],
    vw: i32,
    vh: i32,
    anchor: RECT,
    raw_text: &str,
    work: VirtualRect,
    dpi: u32,
    prefer_above: bool,
) {
    let scale = (dpi as f32 / 96.0).clamp(1.0, 2.5);
    let (label, kbd) = match raw_text.split_once('|') {
        Some((l, k)) => (l, Some(k)),
        None => (raw_text, None),
    };
    let font_px = scale_px(13, dpi);
    let kbd_px = scale_px(11, dpi);
    let pad_x = scale_px(10, dpi);
    let label_w = measure_hud_text_on_dc(back_dc, label, font_px, false);
    let (kbd_w, kbd_gap) = match kbd {
        Some(k) => (
            measure_mono_text_on_dc(back_dc, k, kbd_px, true) + scale_px(12, dpi),
            scale_px(7, dpi),
        ),
        None => (0, 0),
    };
    let w = (pad_x * 2 + label_w + kbd_gap + kbd_w).clamp(scale_px(56, dpi), scale_px(320, dpi));
    let h = scale_px(28, dpi);
    let gap = scale_px(10, dpi);
    let desired_x = (anchor.left + anchor.right - w) / 2;
    let desired_y = if prefer_above {
        if anchor.top - gap - h >= work.y + 4 {
            anchor.top - gap - h
        } else {
            anchor.bottom + gap
        }
    } else if anchor.bottom + gap + h <= work.bottom() - 4 {
        anchor.bottom + gap
    } else {
        anchor.top - gap - h
    };
    let (tx, ty) = work.clamp_rect(desired_x, desired_y, w, h);
    let rc = RECT {
        left: tx,
        top: ty,
        right: tx + w,
        bottom: ty + h,
    };

    let margin = scale_px(16, dpi);
    let Some(mut hud) = HudCanvas::for_rect(rc, margin) else {
        return;
    };
    hud.draw_floating_panel(rc, 8.0 * scale, COL_POPUP_BG);

    let lbl_rc = RECT {
        left: rc.left + pad_x,
        top: rc.top,
        right: rc.left + pad_x + label_w,
        bottom: rc.bottom,
    };
    hud.draw_text(lbl_rc, label, font_px, false, false, COL_INK_PRIMARY);

    if let Some(k) = kbd {
        let k_rc = RECT {
            left: lbl_rc.right + kbd_gap,
            top: rc.top + scale_px(5, dpi),
            right: rc.right - scale_px(7, dpi),
            bottom: rc.bottom - scale_px(5, dpi),
        };
        hud.fill_rounded_rect(k_rc, 5.0 * scale, COL_KBD_BG, Some(COL_BORDER));
        hud.draw_mono_text(k_rc, k, kbd_px, true, true, COL_GOLD);
    }

    hud.composite_onto_hdc(back_dc, back_slice, vw, vh);
}

#[cfg(test)]
mod hud_preview_tests {
    use super::*;

    /// Renders a realistic 2-state visual QA preview PNG with native ClearType text when
    /// RUNA_HUD_PREVIEW_OUT is set.
    #[test]
    fn hud_renders_antialiased_bars_without_panic() {
        let vw = 1280i32;
        let vh = 780i32;
        unsafe {
            let screen_dc = GetDC(HWND::default());
            let mem_dc = CreateCompatibleDC(screen_dc);
            let (hbm, bits) = create_top_down_dib(screen_dc, vw, vh).expect("create preview dib");
            let old_b = SelectObject(mem_dc, hbm);
            let bgra = std::slice::from_raw_parts_mut(bits, (vw as usize) * (vh as usize) * 4);

            for y in 0..vh {
                for x in 0..vw {
                    let idx = ((y * vw + x) * 4) as usize;
                    let r = (14 + (x * 8) / vw) as u8;
                    let g = (17 + (y * 10) / vh) as u8;
                    let b = (26 + (x * 12) / vw) as u8;
                    bgra[idx] = b;
                    bgra[idx + 1] = g;
                    bgra[idx + 2] = r;
                    bgra[idx + 3] = 255;
                }
            }
            let crop = VirtualRect::new(220, 230, 840, 340);
            for y in crop.y..crop.bottom() {
                for x in crop.x..crop.right() {
                    let idx = ((y * vw + x) * 4) as usize;
                    bgra[idx] = 44;
                    bgra[idx + 1] = 36;
                    bgra[idx + 2] = 30;
                    bgra[idx + 3] = 255;
                }
            }

            let mut st_top = SnipSession::default();
            st_top.phase = OverlayPhase::Selecting;
            st_top.quick_markup = true;
            st_top.open_popup = OpenPopup::CaptureShape;
            st_top.active_work = VirtualRect::new(0, 0, vw, vh);
            st_top.dpi = 96;
            render_hud_layer(&mut st_top, mem_dc, bgra, vw, vh);
            assert!(st_top.buttons.len() >= 9);

            let mut st_edit = SnipSession::default();
            st_edit.phase = OverlayPhase::Editing;
            st_edit.crop = Some(crop);
            st_edit.tool = MarkupTool::Arrow;
            st_edit.hover_action = Some(HitAction::Tool(MarkupTool::Ellipse));
            st_edit.active_work = VirtualRect::new(0, 0, vw, vh);
            st_edit.dpi = 96;
            render_hud_layer(&mut st_edit, mem_dc, bgra, vw, vh);
            if let Some(ellipse_btn) = st_edit
                .buttons
                .iter()
                .find(|b| b.action == HitAction::Tool(MarkupTool::Ellipse))
            {
                st_edit.hover_tooltip = Some((ellipse_btn.rect, ellipse_btn.tooltip));
                render_hud_layer(&mut st_edit, mem_dc, bgra, vw, vh);
            }
            assert!(st_edit.buttons.len() >= 25);

            if let Ok(out_path) = std::env::var("RUNA_HUD_PREVIEW_OUT") {
                let mut rgba = vec![0u8; bgra.len()];
                for (d, s) in rgba.chunks_exact_mut(4).zip(bgra.chunks_exact(4)) {
                    d[0] = s[2];
                    d[1] = s[1];
                    d[2] = s[0];
                    d[3] = 255;
                }
                let png = clipboard::encode_png_bytes(&rgba, vw as u32, vh as u32)
                    .expect("encode preview png");
                std::fs::write(&out_path, &png).expect("write preview png");
            }

            SelectObject(mem_dc, old_b);
            let _ = DeleteObject(hbm);
            let _ = DeleteDC(mem_dc);
            ReleaseDC(HWND::default(), screen_dc);
        }
    }
}
