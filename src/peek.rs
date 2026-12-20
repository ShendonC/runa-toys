use crate::log;
use crate::screen::{
    apply_dark_rounded_dwm, copy_text_to_clipboard, create_top_down_dib, draw_text_str,
    format_system_time_local, from_wide_slice, get_cursor_pos, get_monitor_bounds_at_hwnd,
    get_monitor_bounds_at_point, hinstance, pump_pending_messages, shell_open_path,
    suppress_win_key_start_menu, to_wide, track_mouse_leave, trim_working_set, VirtualRect,
    MASK_EXTRA_INFO,
};
use crate::theme::{self, WEIGHT_BOLD, WEIGHT_NORMAL, WEIGHT_SEMIBOLD};
use std::cell::RefCell;
use std::cmp::Ordering as CmpOrdering;
use std::fs::File;
use std::io::Read;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows::core::{w, GUID, HSTRING, Interface, PCWSTR, VARIANT};
use windows::Data::Pdf::{PdfDocument, PdfPageRenderOptions};
use windows::Storage::StorageFile;
use windows::Storage::Streams::{DataReader, InMemoryRandomAccessStream};
use windows::UI::Color as UiColor;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreatePen, CreateSolidBrush,
    DeleteDC, DeleteObject, EndPaint, FillRect, GetDIBits, GetObjectW, GetStockObject,
    GetTextExtentPoint32W, InvalidateRect, LineTo, MoveToEx, Rectangle, SelectObject,
    SetBkMode, SetBrushOrgEx, SetStretchBltMode, SetTextColor, StretchBlt, UpdateWindow, BITMAP,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, DT_CENTER, DT_END_ELLIPSIS, DT_LEFT,
    DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, HALFTONE, HBITMAP, NULL_BRUSH, PAINTSTRUCT,
    PS_SOLID, SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::Com::StructuredStorage::{PropVariantToUInt32, PropVariantToUInt64};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IServiceProvider, CLSCTX_ALL,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::WinRT::{RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED};
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, ReleaseCapture, SetCapture, VK_CONTROL, VK_DOWN, VK_END, VK_ESCAPE, VK_HOME,
    VK_LEFT, VK_LWIN, VK_MENU, VK_NEXT, VK_OEM_MINUS, VK_OEM_PLUS, VK_PRIOR, VK_RETURN, VK_RIGHT,
    VK_RWIN, VK_SHIFT, VK_SNAPSHOT, VK_SPACE, VK_UP,
};
use windows::Win32::UI::Shell::PropertiesSystem::{
    IPropertyStore, SHGetPropertyStoreFromParsingName, GPS_DEFAULT, PROPERTYKEY,
};
use windows::Win32::UI::Shell::{
    IFolderView, IShellBrowser, IShellItemArray, IShellItemImageFactory, IShellWindows,
    IWebBrowserApp, SHCreateItemFromParsingName, SHGetFileInfoW, SID_STopLevelBrowser,
    ShellWindows, SHFILEINFOW, SHGFI_TYPENAME, SIGDN_FILESYSPATH, SIIGBF_BIGGERSIZEOK,
    SVGIO_SELECTION, SWC_DESKTOP, SWFO_NEEDDISPATCH,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, CreateWindowExW, DefWindowProcW, DestroyWindow, FindWindowExW, GetClassNameW,
    GetClientRect, GetForegroundWindow, GetGUIThreadInfo, GetWindowRect, GetWindowThreadProcessId,
    IsWindow, IsWindowVisible, KillTimer, LoadCursorW, PostMessageW, RegisterClassExW,
    SendMessageW, SetCursor, SetForegroundWindow, SetTimer, SetWindowPos, SetWindowsHookExW,
    ShowWindow, UnhookWindowsHookEx, CS_DBLCLKS, CS_HREDRAW, CS_VREDRAW, GUITHREADINFO, HHOOK,
    HTCAPTION, HWND_NOTOPMOST, HWND_TOPMOST, IDC_ARROW, IDC_HAND, IDC_SIZEALL, KBDLLHOOKSTRUCT,
    LLKHF_INJECTED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SW_SHOW, WH_KEYBOARD_LL,
    WM_APP, WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCLBUTTONDOWN, WM_PAINT,
    WM_SETCURSOR, WM_SYSKEYDOWN, WM_SYSKEYUP, WM_TIMER, WNDCLASSEXW, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};

pub const WM_APP_PEEK_TRIGGER: u32 = WM_APP + 40;
pub const WM_APP_PEEK_CLOSE: u32 = WM_APP + 41;
pub const WM_APP_PEEK_LOADED: u32 = WM_APP + 42;
pub const WM_APP_HOTKEY_AOT: u32 = WM_APP + 43;
pub const WM_APP_HOTKEY_COLOR: u32 = WM_APP + 44;
pub const WM_APP_HOTKEY_OCR: u32 = WM_APP + 45;
pub const WM_APP_HOTKEY_SNIP_QUICK: u32 = WM_APP + 46;
pub const WM_APP_HOTKEY_SNIP_EDIT: u32 = WM_APP + 47;
pub const WM_APP_HOTKEY_SNIP_CANCEL: u32 = WM_APP + 48;

const PEEK_CLASS: PCWSTR = w!("RunaToysPeekWindow");
const MAX_TEXT_PREVIEW_BYTES: usize = 256 * 1024;
const MAX_FOLDER_SCAN: usize = 10_000;
const MAX_SIBLINGS_SCAN: usize = 5_000;
const FOLDER_SCAN_BUDGET_MS: u64 = 450;
const HEADER_H: i32 = 48;
const FOOTER_H: i32 = 36;
const COPY_FLASH_TIMER_ID: usize = 8101;

// Windows Shell PropertyKeys for Media metadata (duration, dimensions, bitrate)
const PKEY_MEDIA_DURATION: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x64440490_4C8B_11D1_8B70_080036B11A03),
    pid: 3,
};
const PKEY_AUDIO_BITRATE: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x64440490_4C8B_11D1_8B70_080036B11A03),
    pid: 4,
};
const PKEY_VIDEO_FRAME_WIDTH: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x64440491_4C8B_11D1_8B70_080036B11A03),
    pid: 3,
};
const PKEY_VIDEO_FRAME_HEIGHT: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x64440491_4C8B_11D1_8B70_080036B11A03),
    pid: 4,
};
const PKEY_VIDEO_TOTAL_BITRATE: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x64440491_4C8B_11D1_8B70_080036B11A03),
    pid: 43,
};

static HUB_HWND: AtomicIsize = AtomicIsize::new(0);
static PEEK_HWND: AtomicIsize = AtomicIsize::new(0);
static PEEK_OPEN: AtomicBool = AtomicBool::new(false);
static PEEK_GEN: AtomicU64 = AtomicU64::new(0);
static PEEK_HOOK_ENABLED: AtomicBool = AtomicBool::new(false);
static LL_FALLBACK_AOT: AtomicBool = AtomicBool::new(false);
static LL_FALLBACK_COLOR: AtomicBool = AtomicBool::new(false);
static LL_FALLBACK_OCR: AtomicBool = AtomicBool::new(false);
static LL_SNIP_REPLACE: AtomicBool = AtomicBool::new(false);
static AOT_KEY_DOWN: AtomicBool = AtomicBool::new(false);
static COLOR_KEY_DOWN: AtomicBool = AtomicBool::new(false);
static OCR_KEY_DOWN: AtomicBool = AtomicBool::new(false);
static SNIP_PRTSCR_DOWN: AtomicBool = AtomicBool::new(false);
static SNIP_WIN_S_DOWN: AtomicBool = AtomicBool::new(false);

static LOADED_SLOT: OnceLock<Mutex<Option<(u64, LoadedPreview)>>> = OnceLock::new();

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviewKind {
    Image,
    Pdf,
    Text,
    Media,
    Folder,
    ShellThumbnail,
}

#[derive(Debug, Clone)]
pub struct TextPreview {
    pub lines: Vec<String>,
    pub raw_text: String,
    pub total_bytes: u64,
    pub truncated: bool,
    pub encoding: &'static str,
}

#[derive(Debug, Clone)]
pub struct FolderEntryItem {
    pub name: String,
    pub is_dir: bool,
    pub size_label: String,
}

struct ImageBitmap {
    width: i32,
    height: i32,
    orig_width: u32,
    orig_height: u32,
    bgra: Vec<u8>,
}

struct MetadataInfo {
    name: String,
    type_name: String,
    size_label: String,
    modified_label: String,
    path_str: String,
    extra_fields: Vec<(String, String)>,
    media_badge: Option<&'static str>,
    folder_entries: Vec<FolderEntryItem>,
}

enum PreviewPayload {
    Loading,
    Image {
        bitmap: ImageBitmap,
        size_label: String,
        format_label: String,
    },
    Pdf {
        bitmap: ImageBitmap,
        page_index: u32,
        page_count: u32,
        size_label: String,
    },
    Text(TextPreview),
    ShellCard {
        thumbnail: Option<ImageBitmap>,
        meta: MetadataInfo,
    },
    Error(String),
}

struct LoadedPreview {
    path: PathBuf,
    payload: PreviewPayload,
    siblings: Option<(PathBuf, Vec<PathBuf>, usize)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PeekHit {
    Close,
    Pin,
    Open,
    Copy,
    PrevSibling,
    NextSibling,
    PrevPage,
    NextPage,
    HeaderDrag,
    ContentArea,
}

struct PeekState {
    class_registered: bool,
    hook: HHOOK,
    hwnd: HWND,
    dpi: u32,
    mouse_tracked: bool,
    path: PathBuf,
    payload: Option<PreviewPayload>,
    cached_hbm: HBITMAP,
    cached_w: i32,
    cached_h: i32,
    scroll_line: usize,
    hover_hit: Option<PeekHit>,
    win_w: i32,
    win_h: i32,
    work_area: VirtualRect,
    pinned: bool,
    user_moved: bool,
    siblings_dir: Option<PathBuf>,
    siblings: Vec<PathBuf>,
    sibling_index: usize,
    zoom_scale: Option<f32>,
    pan_x: i32,
    pan_y: i32,
    panning: bool,
    pan_start_x: i32,
    pan_start_y: i32,
    pan_orig_x: i32,
    pan_orig_y: i32,
    copy_flash: bool,
}

impl Default for PeekState {
    fn default() -> Self {
        Self {
            class_registered: false,
            hook: HHOOK::default(),
            hwnd: HWND::default(),
            dpi: 96,
            mouse_tracked: false,
            path: PathBuf::new(),
            payload: None,
            cached_hbm: HBITMAP::default(),
            cached_w: 0,
            cached_h: 0,
            scroll_line: 0,
            hover_hit: None,
            win_w: 720,
            win_h: 480,
            work_area: VirtualRect::new(0, 0, 1920, 1080),
            pinned: false,
            user_moved: false,
            siblings_dir: None,
            siblings: Vec::new(),
            sibling_index: 0,
            zoom_scale: None,
            pan_x: 0,
            pan_y: 0,
            panning: false,
            pan_start_x: 0,
            pan_start_y: 0,
            pan_orig_x: 0,
            pan_orig_y: 0,
            copy_flash: false,
        }
    }
}

thread_local! {
    static STATE: RefCell<PeekState> = RefCell::new(PeekState::default());
}

fn loaded_slot() -> &'static Mutex<Option<(u64, LoadedPreview)>> {
    LOADED_SLOT.get_or_init(|| Mutex::new(None))
}

pub fn configure_global_hook(
    hub_hwnd: HWND,
    peek_enabled: bool,
    ll_aot: bool,
    ll_color: bool,
    ll_ocr: bool,
    ll_snip_replace: bool,
) -> bool {
    HUB_HWND.store(hub_hwnd.0 as isize, Ordering::SeqCst);
    PEEK_HOOK_ENABLED.store(peek_enabled, Ordering::SeqCst);
    LL_FALLBACK_AOT.store(ll_aot, Ordering::SeqCst);
    LL_FALLBACK_COLOR.store(ll_color, Ordering::SeqCst);
    LL_FALLBACK_OCR.store(ll_ocr, Ordering::SeqCst);
    LL_SNIP_REPLACE.store(ll_snip_replace, Ordering::SeqCst);

    let need_hook = peek_enabled || ll_aot || ll_color || ll_ocr || ll_snip_replace;
    if !need_hook {
        uninstall_hook();
        return false;
    }

    let already_installed = STATE.with(|s| !s.borrow().hook.is_invalid());
    if already_installed {
        return true;
    }

    match unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(global_kbd_ll_proc), hinstance(), 0) } {
        Ok(h) => {
            STATE.with(|s| {
                s.borrow_mut().hook = h;
            });
            true
        }
        Err(e) => {
            log::error(&format!("SetWindowsHookExW(WH_KEYBOARD_LL) failed: {e}"));
            false
        }
    }
}

pub fn uninstall_hook() {
    PEEK_HOOK_ENABLED.store(false, Ordering::SeqCst);
    LL_FALLBACK_AOT.store(false, Ordering::SeqCst);
    LL_FALLBACK_COLOR.store(false, Ordering::SeqCst);
    LL_FALLBACK_OCR.store(false, Ordering::SeqCst);
    LL_SNIP_REPLACE.store(false, Ordering::SeqCst);
    AOT_KEY_DOWN.store(false, Ordering::SeqCst);
    COLOR_KEY_DOWN.store(false, Ordering::SeqCst);
    OCR_KEY_DOWN.store(false, Ordering::SeqCst);
    SNIP_PRTSCR_DOWN.store(false, Ordering::SeqCst);
    SNIP_WIN_S_DOWN.store(false, Ordering::SeqCst);

    let hook = STATE.with(|s| {
        let mut st = s.borrow_mut();
        let h = st.hook;
        st.hook = HHOOK::default();
        h
    });
    if !hook.is_invalid() {
        unsafe {
            let _ = UnhookWindowsHookEx(hook);
        }
    }
}

pub fn cleanup_all() {
    uninstall_hook();
    close_preview();
}

pub fn close_preview() {
    PEEK_GEN.fetch_add(1, Ordering::SeqCst);
    if let Ok(mut guard) = loaded_slot().lock() {
        *guard = None;
    }

    let hwnd = STATE.with(|s| {
        let mut st = s.borrow_mut();
        let h = st.hwnd;
        st.hwnd = HWND::default();
        h
    });
    PEEK_OPEN.store(false, Ordering::SeqCst);
    PEEK_HWND.store(0, Ordering::SeqCst);

    if !hwnd.0.is_null() {
        unsafe {
            if IsWindow(hwnd).as_bool() {
                let _ = DestroyWindow(hwnd);
            }
        }
    }

    // Ensure all large buffers/bitmaps are released even if WM_DESTROY already ran.
    let hbm = STATE.with(|s| {
        let mut st = s.borrow_mut();
        st.payload = None;
        st.siblings.clear();
        st.siblings_dir = None;
        st.zoom_scale = None;
        st.panning = false;
        st.pinned = false;
        st.user_moved = false;
        st.copy_flash = false;
        let b = st.cached_hbm;
        st.cached_hbm = HBITMAP::default();
        st.cached_w = 0;
        st.cached_h = 0;
        b
    });
    if !hbm.is_invalid() {
        unsafe {
            let _ = DeleteObject(hbm);
        }
    }
    trim_working_set();
}

pub fn trigger_for_explorer(shell_hwnd: HWND) {
    if PEEK_OPEN.load(Ordering::SeqCst) {
        close_preview();
        return;
    }

    let Some(path) = query_shell_selection(shell_hwnd) else {
        log::info("Peek trigger ignored: no filesystem item selected in active Explorer/Desktop");
        return;
    };

    open_preview_for_path(path, shell_hwnd);
}

pub fn handle_loaded(gen: u64) {
    if gen != PEEK_GEN.load(Ordering::SeqCst) {
        return;
    }
    let item = loaded_slot().lock().ok().and_then(|mut g| g.take());
    let Some((item_gen, loaded)) = item else {
        return;
    };
    if item_gen != gen {
        return;
    }

    let mut old_hbm = HBITMAP::default();
    let new_hbm = match &loaded.payload {
        PreviewPayload::Image { bitmap, .. } => {
            create_hbm_from_bgra(&bitmap.bgra, bitmap.width, bitmap.height)
                .map(|h| (h, bitmap.width, bitmap.height))
        }
        PreviewPayload::Pdf { bitmap, .. } => {
            create_hbm_from_bgra(&bitmap.bgra, bitmap.width, bitmap.height)
                .map(|h| (h, bitmap.width, bitmap.height))
        }
        PreviewPayload::ShellCard {
            thumbnail: Some(bitmap),
            ..
        } => create_hbm_from_bgra(&bitmap.bgra, bitmap.width, bitmap.height)
            .map(|h| (h, bitmap.width, bitmap.height)),
        _ => None,
    };

    let resize_plan = STATE.with(|s| {
        let mut st = s.borrow_mut();
        if st.hwnd.0.is_null() {
            return None;
        }
        old_hbm = st.cached_hbm;
        if let Some((h, cw, ch)) = new_hbm {
            st.cached_hbm = h;
            st.cached_w = cw;
            st.cached_h = ch;
        } else {
            st.cached_hbm = HBITMAP::default();
            st.cached_w = 0;
            st.cached_h = 0;
        }

        if let Some((dir, list, idx)) = loaded.siblings {
            st.siblings_dir = Some(dir);
            st.siblings = list;
            st.sibling_index = idx;
        }

        let (new_w, new_h) = compute_dynamic_window_size(&loaded.payload, st.work_area);
        st.path = loaded.path;
        st.payload = Some(loaded.payload);
        st.scroll_line = 0;
        st.zoom_scale = None;
        st.pan_x = 0;
        st.pan_y = 0;
        st.panning = false;
        st.copy_flash = false;
        st.win_w = new_w;
        st.win_h = new_h;

        Some((st.hwnd, st.work_area, new_w, new_h, st.user_moved, st.pinned))
    });

    if !old_hbm.is_invalid() {
        unsafe {
            let _ = DeleteObject(old_hbm);
        }
    }

    if let Some((hwnd, work, new_w, new_h, user_moved, pinned)) = resize_plan {
        unsafe {
            if !IsWindow(hwnd).as_bool() {
                return;
            }
            let (wx, wy) = if user_moved {
                let mut cur = RECT::default();
                if GetWindowRect(hwnd, &mut cur).is_ok() {
                    let cx = (cur.left + cur.right) / 2;
                    let cy = (cur.top + cur.bottom) / 2;
                    work.clamp_rect(cx - new_w / 2, cy - new_h / 2, new_w, new_h)
                } else {
                    work.clamp_rect(
                        work.x + (work.width - new_w) / 2,
                        work.y + (work.height - new_h) / 2,
                        new_w,
                        new_h,
                    )
                }
            } else {
                work.clamp_rect(
                    work.x + (work.width - new_w) / 2,
                    work.y + (work.height - new_h) / 2,
                    new_w,
                    new_h,
                )
            };

            let (z_order, swp_flags) = if pinned {
                (HWND_TOPMOST, SWP_NOACTIVATE)
            } else {
                (HWND::default(), SWP_NOACTIVATE | SWP_NOZORDER)
            };
            let _ = SetWindowPos(hwnd, z_order, wx, wy, new_w, new_h, swp_flags);
            let _ = InvalidateRect(hwnd, None, false);
        }
    } else if let Some((h, _, _)) = new_hbm {
        unsafe {
            let _ = DeleteObject(h);
        }
    }
}

fn ensure_peek_class() {
    STATE.with(|s| {
        let mut st = s.borrow_mut();
        if st.class_registered {
            return;
        }
        unsafe {
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS,
                lpfnWndProc: Some(peek_wnd_proc),
                hInstance: hinstance(),
                lpszClassName: PEEK_CLASS,
                ..Default::default()
            };
            let _ = RegisterClassExW(&wc);
        }
        st.class_registered = true;
    });
}

fn target_work_area_for_hwnd(reference_hwnd: HWND) -> VirtualRect {
    if !reference_hwnd.0.is_null() {
        let mut cls_buf = [0u16; 64];
        let n = unsafe { GetClassNameW(reference_hwnd, &mut cls_buf) };
        if n > 0 {
            let cls = from_wide_slice(&cls_buf[..n as usize]);
            if is_desktop_window_class(&cls) {
                let (cx, cy) = get_cursor_pos();
                return get_monitor_bounds_at_point(cx, cy).1;
            }
        }
        return get_monitor_bounds_at_hwnd(reference_hwnd).1;
    }
    let (cx, cy) = get_cursor_pos();
    get_monitor_bounds_at_point(cx, cy).1
}

fn open_preview_for_path(path: PathBuf, reference_hwnd: HWND) {
    ensure_peek_class();
    close_preview();

    let work = target_work_area_for_hwnd(reference_hwnd);
    let dpi = theme::point_dpi(work.x + work.width / 2, work.y + work.height / 2);
    let init_w = ((work.width as f32 * 0.56) as i32)
        .clamp(480, 820)
        .min((work.width - 40).max(320));
    let init_h = ((work.height as f32 * 0.56) as i32)
        .clamp(360, 560)
        .min((work.height - 40).max(260));
    let (wx, wy) = work.clamp_rect(
        work.x + (work.width - init_w) / 2,
        work.y + (work.height - init_h) / 2,
        init_w,
        init_h,
    );

    STATE.with(|s| {
        let mut st = s.borrow_mut();
        st.dpi = dpi;
        st.mouse_tracked = false;
        st.path = path.clone();
        st.payload = Some(PreviewPayload::Loading);
        st.scroll_line = 0;
        st.hover_hit = None;
        st.win_w = init_w;
        st.win_h = init_h;
        st.work_area = work;
        st.pinned = false;
        st.user_moved = false;
        st.siblings_dir = None;
        st.siblings.clear();
        st.sibling_index = 0;
        st.zoom_scale = None;
        st.pan_x = 0;
        st.pan_y = 0;
        st.panning = false;
        st.copy_flash = false;
    });

    let hwnd = unsafe {
        match CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            PEEK_CLASS,
            w!("Runa Peek"),
            WS_POPUP,
            wx,
            wy,
            init_w,
            init_h,
            HWND::default(),
            None,
            hinstance(),
            None,
        ) {
            Ok(h) => h,
            Err(e) => {
                log::error(&format!("Peek CreateWindowExW failed: {e}"));
                return;
            }
        }
    };

    apply_dark_rounded_dwm(hwnd);
    STATE.with(|s| {
        s.borrow_mut().hwnd = hwnd;
    });
    PEEK_HWND.store(hwnd.0 as isize, Ordering::SeqCst);
    PEEK_OPEN.store(true, Ordering::SeqCst);

    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
    }

    spawn_preview_load(path, 0, true);
}

fn spawn_preview_load(path: PathBuf, pdf_page: u32, load_siblings: bool) {
    let gen = PEEK_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    let hub_raw = HUB_HWND.load(Ordering::Relaxed);

    std::thread::spawn(move || {
        let siblings = if load_siblings {
            enumerate_siblings_for(&path)
        } else {
            None
        };
        let payload = load_preview_asset(&path, pdf_page);
        if gen == PEEK_GEN.load(Ordering::SeqCst) {
            if let Ok(mut guard) = loaded_slot().lock() {
                *guard = Some((
                    gen,
                    LoadedPreview {
                        path,
                        payload,
                        siblings,
                    },
                ));
            }
            if hub_raw != 0 {
                let hub = HWND(hub_raw as *mut _);
                unsafe {
                    let _ = PostMessageW(hub, WM_APP_PEEK_LOADED, WPARAM(gen as usize), LPARAM(0));
                }
            }
        }
    });
}

fn switch_to_sibling(hwnd: HWND, step: isize) {
    let next_path = STATE.with(|s| {
        let mut st = s.borrow_mut();
        let len = st.siblings.len();
        if len <= 1 {
            return None;
        }
        let next_idx = ((st.sibling_index as isize + step).rem_euclid(len as isize)) as usize;
        st.sibling_index = next_idx;
        let path = st.siblings[next_idx].clone();
        st.path = path.clone();
        st.payload = Some(PreviewPayload::Loading);
        st.scroll_line = 0;
        st.zoom_scale = None;
        st.pan_x = 0;
        st.pan_y = 0;
        st.copy_flash = false;
        Some(path)
    });

    if let Some(path) = next_path {
        unsafe {
            let _ = InvalidateRect(hwnd, None, false);
        }
        spawn_preview_load(path, 0, false);
    }
}

fn switch_pdf_page(hwnd: HWND, delta: i32) {
    let req = STATE.with(|s| {
        let st = s.borrow();
        let Some(PreviewPayload::Pdf {
            page_index,
            page_count,
            ..
        }) = st.payload.as_ref()
        else {
            return None;
        };
        if *page_count <= 1 {
            return None;
        }
        let target = (*page_index as i32 + delta).clamp(0, (*page_count as i32) - 1) as u32;
        if target == *page_index {
            return None;
        }
        Some((st.path.clone(), target))
    });

    if let Some((path, target_page)) = req {
        spawn_preview_load(path, target_page, false);
        unsafe {
            let _ = InvalidateRect(hwnd, None, false);
        }
    }
}

fn compute_dynamic_window_size(payload: &PreviewPayload, work: VirtualRect) -> (i32, i32) {
    let max_w = ((work.width as f32 * 0.75) as i32).min(work.width - 32).max(480);
    let max_h = ((work.height as f32 * 0.75) as i32).min(work.height - 32).max(360);
    let chrome_w = 32;
    let chrome_h = HEADER_H + FOOTER_H + 24;

    match payload {
        PreviewPayload::Image { bitmap, .. } | PreviewPayload::Pdf { bitmap, .. } => {
            let avail_w = (max_w - chrome_w).max(240);
            let avail_h = (max_h - chrome_h).max(200);
            let (fit_w, fit_h) = fit_aspect_for_window(
                bitmap.orig_width as i32,
                bitmap.orig_height as i32,
                avail_w,
                avail_h,
            );
            let w = (fit_w + chrome_w).clamp(480, max_w);
            let h = (fit_h + chrome_h).clamp(360, max_h);
            (w, h)
        }
        PreviewPayload::Text(_) => {
            let w = ((work.width as f32 * 0.68) as i32).clamp(660, 1080).min(max_w);
            let h = ((work.height as f32 * 0.74) as i32).clamp(500, 880).min(max_h);
            (w, h)
        }
        PreviewPayload::ShellCard { meta, .. } => {
            let has_entries = !meta.folder_entries.is_empty();
            let target_w = if has_entries { 780 } else { 740 };
            let target_h = if has_entries { 540 } else { 440 };
            (target_w.clamp(480, max_w), target_h.clamp(360, max_h))
        }
        PreviewPayload::Loading | PreviewPayload::Error(_) => {
            (640.min(max_w), 400.min(max_h))
        }
    }
}

fn fit_aspect_for_window(src_w: i32, src_h: i32, max_w: i32, max_h: i32) -> (i32, i32) {
    if src_w <= 0 || src_h <= 0 || max_w <= 0 || max_h <= 0 {
        return (480, 360);
    }
    let sx = max_w as f64 / src_w as f64;
    let sy = max_h as f64 / src_h as f64;
    // Allow modest upscaling for tiny icons/PDF thumbnails up to 1.0x native or comfortable min.
    let scale = sx.min(sy).min(1.0);
    let dw = ((src_w as f64 * scale).round() as i32).max(280).min(max_w);
    let dh = ((src_h as f64 * scale).round() as i32).max(200).min(max_h);
    (dw, dh)
}

fn create_hbm_from_bgra(bgra: &[u8], w: i32, h: i32) -> Option<HBITMAP> {
    if w <= 0 || h <= 0 || bgra.len() < (w as usize) * (h as usize) * 4 {
        return None;
    }
    unsafe {
        let screen_dc = windows::Win32::Graphics::Gdi::GetDC(HWND::default());
        if screen_dc.is_invalid() {
            return None;
        }
        let res = create_top_down_dib(screen_dc, w, h);
        windows::Win32::Graphics::Gdi::ReleaseDC(HWND::default(), screen_dc);
        let (hbm, bits) = res.ok()?;
        std::ptr::copy_nonoverlapping(bgra.as_ptr(), bits, (w as usize) * (h as usize) * 4);
        Some(hbm)
    }
}

pub fn classify_preview_kind(path: &Path) -> PreviewKind {
    if path.is_dir() {
        return PreviewKind::Folder;
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    if ext.is_empty() {
        if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
            let upper = name.to_ascii_uppercase();
            if matches!(
                upper.as_str(),
                "README" | "LICENSE" | "MAKEFILE" | "DOCKERFILE" | "CHANGELOG" | ".GITIGNORE" | ".ENV"
            ) {
                return PreviewKind::Text;
            }
        }
    }

    match ext.as_str() {
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "ico" | "tif" | "tiff" => {
            PreviewKind::Image
        }
        "pdf" => PreviewKind::Pdf,
        "txt" | "md" | "markdown" | "rs" | "py" | "js" | "mjs" | "cjs" | "ts" | "tsx" | "jsx"
        | "json" | "jsonl" | "toml" | "yaml" | "yml" | "ps1" | "psm1" | "cpp" | "cc" | "c"
        | "h" | "hpp" | "cs" | "go" | "java" | "kt" | "swift" | "rb" | "php" | "lua" | "css"
        | "scss" | "less" | "html" | "htm" | "xml" | "svg" | "csv" | "tsv" | "ini" | "cfg"
        | "conf" | "log" | "bat" | "cmd" | "sh" | "bash" | "zsh" | "sql" | "env" | "gitignore"
        | "lock" | "dockerfile" => PreviewKind::Text,
        "mp4" | "mkv" | "mov" | "webm" | "avi" | "wmv" | "flv" | "m4v" | "mp3" | "wav" | "flac"
        | "m4a" | "ogg" | "aac" | "wma" | "opus" => PreviewKind::Media,
        _ => PreviewKind::ShellThumbnail,
    }
}

fn is_audio_extension(path: &Path) -> bool {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    matches!(
        ext.as_str(),
        "mp3" | "wav" | "flac" | "m4a" | "ogg" | "aac" | "wma" | "opus"
    )
}

pub fn natural_cmp(a: &str, b: &str) -> CmpOrdering {
    let mut ai = a.chars().peekable();
    let mut bi = b.chars().peekable();

    loop {
        match (ai.peek().copied(), bi.peek().copied()) {
            (None, None) => return CmpOrdering::Equal,
            (None, Some(_)) => return CmpOrdering::Less,
            (Some(_), None) => return CmpOrdering::Greater,
            (Some(ac), Some(bc)) if ac.is_ascii_digit() && bc.is_ascii_digit() => {
                let mut an = String::new();
                while let Some(&c) = ai.peek() {
                    if c.is_ascii_digit() {
                        an.push(c);
                        ai.next();
                    } else {
                        break;
                    }
                }
                let mut bn = String::new();
                while let Some(&c) = bi.peek() {
                    if c.is_ascii_digit() {
                        bn.push(c);
                        bi.next();
                    } else {
                        break;
                    }
                }
                let a_trim = an.trim_start_matches('0');
                let b_trim = bn.trim_start_matches('0');
                let cmp = a_trim
                    .len()
                    .cmp(&b_trim.len())
                    .then_with(|| a_trim.cmp(b_trim))
                    .then_with(|| an.len().cmp(&bn.len()));
                if cmp != CmpOrdering::Equal {
                    return cmp;
                }
            }
            (Some(ac), Some(bc)) => {
                ai.next();
                bi.next();
                let cmp = ac
                    .to_lowercase()
                    .cmp(bc.to_lowercase());
                if cmp != CmpOrdering::Equal {
                    return cmp;
                }
            }
        }
    }
}

fn enumerate_siblings_for(path: &Path) -> Option<(PathBuf, Vec<PathBuf>, usize)> {
    let parent = path.parent()?.to_path_buf();
    let rd = std::fs::read_dir(&parent).ok()?;
    let deadline = Instant::now() + Duration::from_millis(FOLDER_SCAN_BUDGET_MS);

    let mut entries: Vec<(bool, String, PathBuf)> = Vec::new();
    for entry in rd.flatten() {
        if entries.len() >= MAX_SIBLINGS_SCAN || Instant::now() > deadline {
            break;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == "." || name == ".." {
            continue;
        }
        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
        entries.push((is_dir, name, entry.path()));
    }

    // Match Windows Explorer natural ordering: folders first, then files, natural sort within each.
    entries.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| natural_cmp(&a.1, &b.1))
    });

    let list: Vec<PathBuf> = entries.into_iter().map(|(_, _, p)| p).collect();
    let target_lower = path.to_string_lossy().to_ascii_lowercase();
    let idx = list
        .iter()
        .position(|p| p.to_string_lossy().to_ascii_lowercase() == target_lower)
        .unwrap_or(0);

    Some((parent, list, idx))
}

pub fn read_text_preview(path: &Path, max_bytes: usize) -> Result<TextPreview, String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("Falha ao ler metadados: {e}"))?;
    let total_bytes = meta.len();

    let mut file = File::open(path).map_err(|e| format!("Falha ao abrir arquivo: {e}"))?;
    let read_cap = max_bytes.min(total_bytes as usize);
    let mut buf = vec![0u8; read_cap];
    let n = file
        .read(&mut buf)
        .map_err(|e| format!("Falha ao ler arquivo: {e}"))?;
    buf.truncate(n);

    let truncated = total_bytes > max_bytes as u64;
    let (decoded, encoding) = decode_text_bytes(&buf);

    let mut lines: Vec<String> = decoded
        .lines()
        .map(|line| line.replace('\t', "    "))
        .collect();
    if lines.is_empty() {
        lines.push("(empty file)".to_string());
    }

    Ok(TextPreview {
        lines,
        raw_text: decoded,
        total_bytes,
        truncated,
        encoding,
    })
}

pub fn decode_text_bytes(buf: &[u8]) -> (String, &'static str) {
    if buf.starts_with(&[0xFF, 0xFE]) {
        let u16s: Vec<u16> = buf[2..]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        (String::from_utf16_lossy(&u16s), "UTF-16 LE")
    } else if buf.starts_with(&[0xFE, 0xFF]) {
        let u16s: Vec<u16> = buf[2..]
            .chunks_exact(2)
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        (String::from_utf16_lossy(&u16s), "UTF-16 BE")
    } else if buf.starts_with(&[0xEF, 0xBB, 0xBF]) {
        (String::from_utf8_lossy(&buf[3..]).into_owned(), "UTF-8 BOM")
    } else {
        (String::from_utf8_lossy(buf).into_owned(), "UTF-8")
    }
}

pub fn format_file_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if (bytes as f64) < MB {
        format!("{:.1} KB", bytes as f64 / KB)
    } else if (bytes as f64) < GB {
        format!("{:.2} MB", bytes as f64 / MB)
    } else {
        format!("{:.2} GB", bytes as f64 / GB)
    }
}

pub fn format_duration_100ns(ticks: u64) -> String {
    let total_secs = ticks / 10_000_000;
    let h = total_secs / 3600;
    let m = (total_secs % 3600) / 60;
    let s = total_secs % 60;
    if h > 0 {
        format!("{h:02}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

pub fn format_bitrate(bps: u32) -> String {
    if bps >= 1_000_000 {
        format!("{:.1} Mbps", bps as f64 / 1_000_000.0)
    } else if bps >= 1_000 {
        format!("{} kbps", bps / 1_000)
    } else {
        format!("{bps} bps")
    }
}

fn load_preview_asset(path: &Path, pdf_page: u32) -> PreviewPayload {
    match classify_preview_kind(path) {
        PreviewKind::Image => load_image_preview(path),
        PreviewKind::Pdf => match load_pdf_preview(path, pdf_page) {
            Ok(payload) => payload,
            Err(e) => {
                log::warn(&format!("WinRT PDF preview fallback for {:?}: {e}", path));
                load_shell_card_preview(path, false)
            }
        },
        PreviewKind::Text => match read_text_preview(path, MAX_TEXT_PREVIEW_BYTES) {
            Ok(tp) => PreviewPayload::Text(tp),
            Err(e) => PreviewPayload::Error(e),
        },
        PreviewKind::Media => load_shell_card_preview(path, true),
        PreviewKind::Folder | PreviewKind::ShellThumbnail => load_shell_card_preview(path, false),
    }
}

fn load_image_preview(path: &Path) -> PreviewPayload {
    let file_size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let fmt = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_uppercase())
        .unwrap_or_else(|| "IMG".to_string());

    let img = match image::open(path) {
        Ok(i) => i,
        Err(_) => return load_shell_card_preview(path, false),
    };
    let orig_w = img.width();
    let orig_h = img.height();

    let display_img = if orig_w > 2048 || orig_h > 2048 {
        img.thumbnail(2048, 2048)
    } else {
        img
    };

    let rgba = display_img.to_rgba8();
    let (w, h) = rgba.dimensions();
    let mut bgra = Vec::with_capacity((w as usize) * (h as usize) * 4);
    for (idx, px) in rgba.chunks_exact(4).enumerate() {
        let a = px[3] as u16;
        if a == 255 {
            bgra.extend_from_slice(&[px[2], px[1], px[0], 255]);
        } else {
            // Subtle Obsidian OLED 10px checkerboard so transparent PNGs/ICOs stay legible
            let x = (idx as u32) % w;
            let y = (idx as u32) / w;
            let light_cell = ((x / 10) + (y / 10)) % 2 == 0;
            let (br, bg, bb) = if light_cell {
                (22u16, 26u16, 44u16)
            } else {
                (12u16, 14u16, 24u16)
            };
            let inv = 255 - a;
            let r = ((px[0] as u16 * a + br * inv) / 255) as u8;
            let g = ((px[1] as u16 * a + bg * inv) / 255) as u8;
            let b = ((px[2] as u16 * a + bb * inv) / 255) as u8;
            bgra.extend_from_slice(&[b, g, r, 255]);
        }
    }

    PreviewPayload::Image {
        bitmap: ImageBitmap {
            width: w as i32,
            height: h as i32,
            orig_width: orig_w,
            orig_height: orig_h,
            bgra,
        },
        size_label: format_file_size(file_size),
        format_label: fmt,
    }
}

fn load_pdf_preview(path: &Path, page_index: u32) -> Result<PreviewPayload, String> {
    let file_size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let abs_path = std::fs::canonicalize(path)
        .unwrap_or_else(|_| path.to_path_buf());
    let path_str = abs_path
        .to_string_lossy()
        .trim_start_matches(r"\\?\")
        .to_string();

    unsafe {
        let _ = RoInitialize(RO_INIT_MULTITHREADED);
    }

    let result = (|| -> Result<PreviewPayload, String> {
        let hpath = HSTRING::from(&path_str);
        let file = StorageFile::GetFileFromPathAsync(&hpath)
            .map_err(|e| format!("StorageFile::GetFileFromPathAsync: {e}"))?
            .get()
            .map_err(|e| format!("StorageFile.get: {e}"))?;

        let doc = PdfDocument::LoadFromFileAsync(&file)
            .map_err(|e| format!("PdfDocument::LoadFromFileAsync: {e}"))?
            .get()
            .map_err(|e| format!("PdfDocument.get: {e}"))?;

        let page_count = doc.PageCount().map_err(|e| format!("PageCount: {e}"))?;
        if page_count == 0 {
            return Err("PDF has 0 pages".to_string());
        }
        let clamped_page = page_index.min(page_count - 1);
        let page = doc
            .GetPage(clamped_page)
            .map_err(|e| format!("GetPage({clamped_page}): {e}"))?;

        let pg_size = page.Size().map_err(|e| format!("Page.Size: {e}"))?;
        let pw = pg_size.Width.max(1.0) as f64;
        let ph = pg_size.Height.max(1.0) as f64;
        let max_edge = 1500.0;
        let scale = (max_edge / pw.max(ph)).min(2.2).max(0.5);
        let dst_w = (pw * scale).round().clamp(320.0, 1600.0) as u32;
        let dst_h = (ph * scale).round().clamp(320.0, 1600.0) as u32;

        let options = PdfPageRenderOptions::new()
            .map_err(|e| format!("PdfPageRenderOptions::new: {e}"))?;
        let _ = options.SetDestinationWidth(dst_w);
        let _ = options.SetDestinationHeight(dst_h);
        let _ = options.SetBackgroundColor(UiColor {
            A: 255,
            R: 255,
            G: 255,
            B: 255,
        });
        let _ = options.SetIsIgnoringHighContrast(true);

        let stream = InMemoryRandomAccessStream::new()
            .map_err(|e| format!("InMemoryRandomAccessStream::new: {e}"))?;
        page.RenderWithOptionsToStreamAsync(&stream, &options)
            .map_err(|e| format!("RenderWithOptionsToStreamAsync: {e}"))?
            .get()
            .map_err(|e| format!("RenderWithOptionsToStreamAsync.get: {e}"))?;

        let size = stream.Size().map_err(|e| format!("stream.Size: {e}"))? as usize;
        if size == 0 {
            return Err("rendered PDF stream is empty".to_string());
        }
        let input = stream
            .GetInputStreamAt(0)
            .map_err(|e| format!("GetInputStreamAt: {e}"))?;
        let reader = DataReader::CreateDataReader(&input)
            .map_err(|e| format!("CreateDataReader: {e}"))?;
        reader
            .LoadAsync(size as u32)
            .map_err(|e| format!("DataReader::LoadAsync: {e}"))?
            .get()
            .map_err(|e| format!("DataReader::LoadAsync.get: {e}"))?;
        let mut bytes = vec![0u8; size];
        reader
            .ReadBytes(&mut bytes)
            .map_err(|e| format!("DataReader::ReadBytes: {e}"))?;

        let img = image::load_from_memory(&bytes)
            .map_err(|e| format!("decode rendered PDF image: {e}"))?;
        let rgba = img.to_rgba8();
        let (w, h) = rgba.dimensions();
        let mut bgra = Vec::with_capacity((w as usize) * (h as usize) * 4);
        for px in rgba.chunks_exact(4) {
            bgra.extend_from_slice(&[px[2], px[1], px[0], 255]);
        }

        Ok(PreviewPayload::Pdf {
            bitmap: ImageBitmap {
                width: w as i32,
                height: h as i32,
                orig_width: w,
                orig_height: h,
                bgra,
            },
            page_index: clamped_page,
            page_count,
            size_label: format_file_size(file_size),
        })
    })();

    unsafe {
        RoUninitialize();
    }

    result
}

fn load_shell_card_preview(path: &Path, is_media: bool) -> PreviewPayload {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }

    let thumb_size = if is_media { 512 } else { 384 };
    let thumbnail = extract_shell_thumbnail(path, thumb_size);
    let meta = collect_metadata(path, is_media);

    unsafe {
        CoUninitialize();
    }

    PreviewPayload::ShellCard { thumbnail, meta }
}

fn extract_shell_thumbnail(path: &Path, size: i32) -> Option<ImageBitmap> {
    let wide = to_wide(&path.to_string_lossy());
    unsafe {
        let factory: IShellItemImageFactory =
            SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None).ok()?;
        let hbm = factory
            .GetImage(SIZE { cx: size, cy: size }, SIIGBF_BIGGERSIZEOK)
            .ok()?;

        let mut bm = BITMAP::default();
        let ok = GetObjectW(
            hbm,
            std::mem::size_of::<BITMAP>() as i32,
            Some(&mut bm as *mut BITMAP as *mut _),
        );
        if ok == 0 || bm.bmWidth <= 0 || bm.bmHeight <= 0 {
            let _ = DeleteObject(hbm);
            return None;
        }

        let w = bm.bmWidth;
        let h = bm.bmHeight;
        let mut bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut bgra = vec![0u8; (w as usize) * (h as usize) * 4];
        let screen_dc = windows::Win32::Graphics::Gdi::GetDC(HWND::default());
        let rows = GetDIBits(
            screen_dc,
            hbm,
            0,
            h as u32,
            Some(bgra.as_mut_ptr() as *mut _),
            &mut bmi,
            DIB_RGB_COLORS,
        );
        windows::Win32::Graphics::Gdi::ReleaseDC(HWND::default(), screen_dc);
        let _ = DeleteObject(hbm);

        if rows == 0 {
            return None;
        }

        let has_alpha = bgra.chunks_exact(4).any(|p| p[3] != 0 && p[3] != 255);
        for px in bgra.chunks_exact_mut(4) {
            if has_alpha {
                let a = px[3] as u16;
                let inv = 255 - a;
                px[0] = ((px[0] as u16 * a + 38 * inv) / 255) as u8;
                px[1] = ((px[1] as u16 * a + 22 * inv) / 255) as u8;
                px[2] = ((px[2] as u16 * a + 19 * inv) / 255) as u8;
            }
            px[3] = 255;
        }

        Some(ImageBitmap {
            width: w,
            height: h,
            orig_width: w as u32,
            orig_height: h as u32,
            bgra,
        })
    }
}

fn read_media_properties(path: &Path) -> Vec<(String, String)> {
    let mut fields = Vec::new();
    let wide = to_wide(&path.to_string_lossy());
    unsafe {
        let Ok(store) = SHGetPropertyStoreFromParsingName::<_, _, IPropertyStore>(
            PCWSTR(wide.as_ptr()),
            None,
            GPS_DEFAULT,
        ) else {
            return fields;
        };

        if let Ok(pv) = store.GetValue(&PKEY_MEDIA_DURATION) {
            if let Ok(ticks) = PropVariantToUInt64(&pv) {
                if ticks > 0 {
                    fields.push(("Duration".to_string(), format_duration_100ns(ticks)));
                }
            }
        }

        let vw = store
            .GetValue(&PKEY_VIDEO_FRAME_WIDTH)
            .ok()
            .and_then(|pv| PropVariantToUInt32(&pv).ok())
            .unwrap_or(0);
        let vh = store
            .GetValue(&PKEY_VIDEO_FRAME_HEIGHT)
            .ok()
            .and_then(|pv| PropVariantToUInt32(&pv).ok())
            .unwrap_or(0);
        if vw > 0 && vh > 0 {
            fields.push(("Resolution".to_string(), format!("{vw} x {vh} px")));
        }

        let bitrate = store
            .GetValue(&PKEY_VIDEO_TOTAL_BITRATE)
            .ok()
            .and_then(|pv| PropVariantToUInt32(&pv).ok())
            .filter(|&b| b > 0)
            .or_else(|| {
                store
                    .GetValue(&PKEY_AUDIO_BITRATE)
                    .ok()
                    .and_then(|pv| PropVariantToUInt32(&pv).ok())
                    .filter(|&b| b > 0)
            });
        if let Some(bps) = bitrate {
            fields.push(("Bitrate".to_string(), format_bitrate(bps)));
        }
    }
    fields
}

fn collect_metadata(path: &Path, is_media: bool) -> MetadataInfo {
    let name = path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned());

    let mut shfi = SHFILEINFOW::default();
    let wide = to_wide(&path.to_string_lossy());
    let type_name = unsafe {
        if SHGetFileInfoW(
            PCWSTR(wide.as_ptr()),
            windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES(0),
            Some(&mut shfi),
            std::mem::size_of::<SHFILEINFOW>() as u32,
            SHGFI_TYPENAME,
        ) != 0
        {
            let s = from_wide_slice(&shfi.szTypeName);
            if s.is_empty() {
                "Arquivo".to_string()
            } else {
                s
            }
        } else if path.is_dir() {
            "Pasta de arquivos".to_string()
        } else {
            "Arquivo".to_string()
        }
    };

    let md = std::fs::metadata(path).ok();
    let modified_label = format_system_time_local(md.as_ref().and_then(|m| m.modified().ok()));
    let mut extra_fields = Vec::new();
    let mut folder_entries = Vec::new();
    let mut media_badge = None;

    let size_label = if path.is_dir() {
        let deadline = Instant::now() + Duration::from_millis(FOLDER_SCAN_BUDGET_MS);
        let mut dir_count = 0usize;
        let mut file_count = 0usize;
        let mut capped = false;
        let mut raw_entries: Vec<(bool, String, u64)> = Vec::new();

        if let Ok(rd) = std::fs::read_dir(path) {
            for entry in rd.flatten() {
                if dir_count + file_count >= MAX_FOLDER_SCAN || Instant::now() > deadline {
                    capped = true;
                    break;
                }
                let is_d = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
                if is_d {
                    dir_count += 1;
                } else {
                    file_count += 1;
                }
                if raw_entries.len() < 120 {
                    let ename = entry.file_name().to_string_lossy().into_owned();
                    let esize = if is_d {
                        0
                    } else {
                        entry.metadata().map(|m| m.len()).unwrap_or(0)
                    };
                    raw_entries.push((is_d, ename, esize));
                }
            }
        }

        raw_entries.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| natural_cmp(&a.1, &b.1)));
        folder_entries = raw_entries
            .into_iter()
            .take(12)
            .map(|(is_d, ename, esize)| FolderEntryItem {
                name: ename,
                is_dir: is_d,
                size_label: if is_d {
                    "[Folder]".to_string()
                } else {
                    format_file_size(esize)
                },
            })
            .collect();

        let total = dir_count + file_count;
        let summary = if capped {
            format!("{total}+ items ({dir_count} folders, {file_count} files)")
        } else {
            format!("{total} items ({dir_count} folders, {file_count} files)")
        };
        extra_fields.push(("Contents".to_string(), summary));
        "Folder".to_string()
    } else {
        let sz = md.as_ref().map(|m| m.len()).unwrap_or(0);
        if is_media {
            media_badge = Some(if is_audio_extension(path) { "AUDIO" } else { "VIDEO" });
            extra_fields.extend(read_media_properties(path));
        }
        format_file_size(sz)
    };

    MetadataInfo {
        name,
        type_name,
        size_label,
        modified_label,
        path_str: path.to_string_lossy().into_owned(),
        extra_fields,
        media_badge,
        folder_entries,
    }
}

fn query_shell_selection(fg_hwnd: HWND) -> Option<PathBuf> {
    let mut cls_buf = [0u16; 64];
    let n = unsafe { GetClassNameW(fg_hwnd, &mut cls_buf) };
    if n > 0 {
        let cls = from_wide_slice(&cls_buf[..n as usize]);
        if is_desktop_window_class(&cls) {
            return query_desktop_selection();
        }
    }
    query_explorer_selection(fg_hwnd)
}

fn query_desktop_selection() -> Option<PathBuf> {
    unsafe {
        let shell_windows: IShellWindows =
            CoCreateInstance(&ShellWindows, None, CLSCTX_ALL).ok()?;
        let empty_loc = VARIANT::default();
        let empty_root = VARIANT::default();
        let mut hwnd_out: i32 = 0;
        let disp = shell_windows
            .FindWindowSW(
                &empty_loc,
                &empty_root,
                SWC_DESKTOP,
                &mut hwnd_out,
                SWFO_NEEDDISPATCH,
            )
            .ok()?;
        let sp: IServiceProvider = disp.cast().ok()?;
        let shell_browser: IShellBrowser = sp.QueryService(&SID_STopLevelBrowser).ok()?;
        let shell_view = shell_browser.QueryActiveShellView().ok()?;
        let folder_view: IFolderView = shell_view.cast().ok()?;
        let items: IShellItemArray = folder_view.Items(SVGIO_SELECTION).ok()?;
        if items.GetCount().unwrap_or(0) == 0 {
            return None;
        }
        let item = items.GetItemAt(0).ok()?;
        let pwstr = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path_str = pwstr.to_string().ok();
        CoTaskMemFree(Some(pwstr.0 as *const _));
        path_str.map(PathBuf::from)
    }
}

fn query_explorer_selection(fg_hwnd: HWND) -> Option<PathBuf> {
    unsafe {
        let active_tab = find_active_explorer_tab(fg_hwnd);

        let shell_windows: IShellWindows =
            CoCreateInstance(&ShellWindows, None, CLSCTX_ALL).ok()?;
        let count = shell_windows.Count().ok()?;

        let mut fallback_path: Option<PathBuf> = None;

        for i in 0..count {
            let var = VARIANT::from(i);
            let Ok(disp) = shell_windows.Item(&var) else {
                continue;
            };
            let Ok(browser) = disp.cast::<IWebBrowserApp>() else {
                continue;
            };
            let Ok(browser_hwnd) = browser.HWND() else {
                continue;
            };
            if browser_hwnd.0 != fg_hwnd.0 as isize {
                continue;
            }

            let Ok(sp) = browser.cast::<IServiceProvider>() else {
                continue;
            };
            let Ok(shell_browser) = sp.QueryService::<IShellBrowser>(&SID_STopLevelBrowser) else {
                continue;
            };

            let tab_matches = if !active_tab.0.is_null() {
                shell_browser
                    .GetWindow()
                    .map(|h| h == active_tab)
                    .unwrap_or(false)
            } else {
                true
            };

            let Ok(shell_view) = shell_browser.QueryActiveShellView() else {
                continue;
            };
            let Ok(folder_view) = shell_view.cast::<IFolderView>() else {
                continue;
            };
            let Ok(items) = folder_view.Items::<IShellItemArray>(SVGIO_SELECTION) else {
                continue;
            };
            if items.GetCount().unwrap_or(0) == 0 {
                continue;
            }
            let Ok(item) = items.GetItemAt(0) else {
                continue;
            };
            let Ok(pwstr) = item.GetDisplayName(SIGDN_FILESYSPATH) else {
                continue;
            };
            let path_str = pwstr.to_string().ok();
            CoTaskMemFree(Some(pwstr.0 as *const _));

            if let Some(p) = path_str {
                let pb = PathBuf::from(p);
                if tab_matches {
                    return Some(pb);
                }
                if fallback_path.is_none() {
                    fallback_path = Some(pb);
                }
            }
        }

        fallback_path
    }
}

unsafe fn find_active_explorer_tab(fg_hwnd: HWND) -> HWND {
    let mut child = HWND::default();
    loop {
        let next = FindWindowExW(fg_hwnd, child, w!("ShellTabWindowClass"), PCWSTR::null());
        match next {
            Ok(h) if !h.0.is_null() => {
                if IsWindowVisible(h).as_bool() {
                    return h;
                }
                child = h;
            }
            _ => break,
        }
    }
    HWND::default()
}

pub fn is_explorer_window_class(class_name: &str) -> bool {
    matches!(class_name, "CabinetWClass" | "ExploreWClass")
}

pub fn is_desktop_window_class(class_name: &str) -> bool {
    matches!(class_name, "Progman" | "WorkerW")
}

pub fn is_peek_host_window_class(class_name: &str) -> bool {
    is_explorer_window_class(class_name) || is_desktop_window_class(class_name)
}

pub fn is_editable_control_class(class_name: &str) -> bool {
    let lower = class_name.to_ascii_lowercase();
    lower == "edit"
        || lower.starts_with("richedit")
        || lower.contains("combobox")
        || lower.contains("searchedit")
        || lower.contains("textbox")
        || lower.contains("autosuggest")
        || lower.contains("inputsite")
        || lower.contains("desktopchildsitebridge")
}

pub fn is_explorer_file_list_class(class_name: &str) -> bool {
    matches!(class_name, "DirectUIHWND" | "SysListView32")
}

unsafe extern "system" fn global_kbd_ll_proc(
    code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match catch_unwind(AssertUnwindSafe(|| {
        global_kbd_ll_proc_inner(code, wparam, lparam)
    })) {
        Ok(r) => r,
        Err(p) => {
            log::log_caught_panic("peek::global_kbd_ll_proc", p.as_ref());
            CallNextHookEx(None, code, wparam, lparam)
        }
    }
}

unsafe fn global_kbd_ll_proc_inner(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 && lparam.0 != 0 {
        let kb = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
        let msg = wparam.0 as u32;
        if kb.dwExtraInfo == MASK_EXTRA_INFO {
            return CallNextHookEx(None, code, wparam, lparam);
        }
        let injected = (kb.flags.0 & LLKHF_INJECTED.0) != 0;
        let vk = kb.vkCode as u16;

        if msg == WM_KEYUP || msg == WM_SYSKEYUP {
            if vk == b'C' as u16 {
                COLOR_KEY_DOWN.store(false, Ordering::SeqCst);
            } else if vk == b'T' as u16 {
                AOT_KEY_DOWN.store(false, Ordering::SeqCst);
                OCR_KEY_DOWN.store(false, Ordering::SeqCst);
            } else if vk == VK_SNAPSHOT.0 {
                // Swallow PrintScreen key-up too so Windows 11 Snipping Tool never double-triggers on release!
                if SNIP_PRTSCR_DOWN.swap(false, Ordering::SeqCst) {
                    return LRESULT(1);
                }
            } else if vk == b'S' as u16 {
                let win_still_down = ((GetAsyncKeyState(VK_LWIN.0 as i32)
                    | GetAsyncKeyState(VK_RWIN.0 as i32)) as u16
                    & 0x8000)
                    != 0;
                if SNIP_WIN_S_DOWN.swap(false, Ordering::SeqCst) && win_still_down {
                    return LRESULT(1);
                }
            }
            return CallNextHookEx(None, code, wparam, lparam);
        }

        if msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN {
            let hub = HWND(HUB_HWND.load(Ordering::Relaxed) as *mut _);
            let ctrl_down = (GetAsyncKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0;
            let alt_down = (GetAsyncKeyState(VK_MENU.0 as i32) as u16 & 0x8000) != 0;
            let shift_down = (GetAsyncKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0;
            let win_down = ((GetAsyncKeyState(VK_LWIN.0 as i32)
                | GetAsyncKeyState(VK_RWIN.0 as i32)) as u16
                & 0x8000)
                != 0;

            // 0. Guarantee Esc cancels active Snip overlay even if foreground lock resisted focus
            if vk == VK_ESCAPE.0 && crate::snip::is_active() && !hub.0.is_null() {
                let _ = PostMessageW(hub, WM_APP_HOTKEY_SNIP_CANCEL, WPARAM(0), LPARAM(0));
                return LRESULT(1);
            }

            // 1. WH_KEYBOARD_LL hotkey fallbacks (allow macro pads / remappers by only ignoring MASK_EXTRA_INFO)
            if win_down && shift_down && !ctrl_down && !alt_down && vk == b'C' as u16 {
                if LL_FALLBACK_COLOR.load(Ordering::Relaxed) && !hub.0.is_null() {
                    if !COLOR_KEY_DOWN.swap(true, Ordering::AcqRel) {
                        suppress_win_key_start_menu();
                        let _ = PostMessageW(hub, WM_APP_HOTKEY_COLOR, WPARAM(0), LPARAM(0));
                    }
                    return LRESULT(1);
                }
            }
            if win_down && shift_down && !ctrl_down && !alt_down && vk == b'T' as u16 {
                if LL_FALLBACK_OCR.load(Ordering::Relaxed) && !hub.0.is_null() {
                    if !OCR_KEY_DOWN.swap(true, Ordering::AcqRel) {
                        suppress_win_key_start_menu();
                        let _ = PostMessageW(hub, WM_APP_HOTKEY_OCR, WPARAM(0), LPARAM(0));
                    }
                    return LRESULT(1);
                }
            }
            if win_down && ctrl_down && !shift_down && !alt_down && vk == b'T' as u16 {
                if LL_FALLBACK_AOT.load(Ordering::Relaxed) && !hub.0.is_null() {
                    if !AOT_KEY_DOWN.swap(true, Ordering::AcqRel) {
                        suppress_win_key_start_menu();
                        let _ = PostMessageW(hub, WM_APP_HOTKEY_AOT, WPARAM(0), LPARAM(0));
                    }
                    return LRESULT(1);
                }
            }
            if LL_SNIP_REPLACE.load(Ordering::Relaxed) && !hub.0.is_null() {
                if vk == VK_SNAPSHOT.0 && !win_down && !ctrl_down && !alt_down && !shift_down {
                    if !SNIP_PRTSCR_DOWN.swap(true, Ordering::AcqRel) {
                        let _ = PostMessageW(hub, WM_APP_HOTKEY_SNIP_QUICK, WPARAM(0), LPARAM(0));
                    }
                    return LRESULT(1);
                }
                if win_down && shift_down && !ctrl_down && !alt_down && vk == b'S' as u16 {
                    if !SNIP_WIN_S_DOWN.swap(true, Ordering::AcqRel) {
                        suppress_win_key_start_menu();
                        let _ = PostMessageW(hub, WM_APP_HOTKEY_SNIP_EDIT, WPARAM(0), LPARAM(0));
                    }
                    return LRESULT(1);
                }
            }

            // 2. Peek / Espiada trigger (Space / Ctrl+Space in File Explorer & Desktop — ignore injected)
            if !injected && vk == VK_SPACE.0 && PEEK_HOOK_ENABLED.load(Ordering::Relaxed) {
                let fg = GetForegroundWindow();
                if PEEK_OPEN.load(Ordering::Relaxed) {
                    let peek_raw = PEEK_HWND.load(Ordering::Relaxed);
                    let fg_is_peek = peek_raw != 0 && fg.0 as isize == peek_raw;
                    let fg_is_host = if !fg.0.is_null() && !fg_is_peek {
                        let mut cbuf = [0u16; 64];
                        let n = GetClassNameW(fg, &mut cbuf);
                        n > 0 && is_peek_host_window_class(&from_wide_slice(&cbuf[..n as usize]))
                    } else {
                        false
                    };
                    if fg_is_peek || fg_is_host {
                        if !hub.0.is_null() {
                            let _ = PostMessageW(hub, WM_APP_PEEK_CLOSE, WPARAM(0), LPARAM(0));
                        }
                        return LRESULT(1);
                    }
                }

                if !fg.0.is_null() && !alt_down && !shift_down && !win_down {
                    let mut cls_buf = [0u16; 96];
                    let n = GetClassNameW(fg, &mut cls_buf);
                    if n > 0 {
                        let fg_class = from_wide_slice(&cls_buf[..n as usize]);
                        if is_peek_host_window_class(&fg_class) {
                            let tid = GetWindowThreadProcessId(fg, None);
                            let mut gti = GUITHREADINFO {
                                cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
                                ..Default::default()
                            };
                            let focus_class = if GetGUIThreadInfo(tid, &mut gti).is_ok()
                                && !gti.hwndFocus.0.is_null()
                            {
                                let mut fbuf = [0u16; 96];
                                let fn_len = GetClassNameW(gti.hwndFocus, &mut fbuf);
                                if fn_len > 0 {
                                    from_wide_slice(&fbuf[..fn_len as usize])
                                } else {
                                    String::new()
                                }
                            } else {
                                String::new()
                            };

                            let should_trigger = if ctrl_down {
                                !is_editable_control_class(&focus_class)
                            } else {
                                is_explorer_file_list_class(&focus_class)
                                    && !is_editable_control_class(&focus_class)
                            };

                            if should_trigger && !hub.0.is_null() {
                                let _ = PostMessageW(
                                    hub,
                                    WM_APP_PEEK_TRIGGER,
                                    WPARAM(fg.0 as usize),
                                    LPARAM(0),
                                );
                                return LRESULT(1);
                            }
                        }
                    }
                }
            }
        }
    }
    CallNextHookEx(None, code, wparam, lparam)
}

fn close_btn_rect(win_w: i32) -> RECT {
    RECT {
        left: win_w - 40,
        top: 10,
        right: win_w - 12,
        bottom: 38,
    }
}

fn pin_btn_rect(win_w: i32) -> RECT {
    RECT {
        left: win_w - 108,
        top: 10,
        right: win_w - 46,
        bottom: 38,
    }
}

fn open_btn_rect(win_w: i32) -> RECT {
    RECT {
        left: win_w - 208,
        top: 10,
        right: win_w - 114,
        bottom: 38,
    }
}

fn copy_btn_rect(win_w: i32) -> RECT {
    RECT {
        left: win_w - 278,
        top: 10,
        right: win_w - 214,
        bottom: 38,
    }
}

fn next_sib_rect(win_w: i32) -> RECT {
    RECT {
        left: win_w - 314,
        top: 10,
        right: win_w - 286,
        bottom: 38,
    }
}

fn prev_sib_rect(win_w: i32) -> RECT {
    RECT {
        left: win_w - 346,
        top: 10,
        right: win_w - 318,
        bottom: 38,
    }
}

fn pdf_prev_rect(win_w: i32, win_h: i32) -> RECT {
    let cx = win_w / 2;
    RECT {
        left: cx - 72,
        top: win_h - FOOTER_H + 5,
        right: cx - 44,
        bottom: win_h - 5,
    }
}

fn pdf_next_rect(win_w: i32, win_h: i32) -> RECT {
    let cx = win_w / 2;
    RECT {
        left: cx + 44,
        top: win_h - FOOTER_H + 5,
        right: cx + 72,
        bottom: win_h - 5,
    }
}

fn rect_contains(r: RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

fn hit_test_peek(st: &PeekState, x: i32, y: i32) -> Option<PeekHit> {
    if rect_contains(close_btn_rect(st.win_w), x, y) {
        return Some(PeekHit::Close);
    }
    if rect_contains(pin_btn_rect(st.win_w), x, y) {
        return Some(PeekHit::Pin);
    }
    if rect_contains(open_btn_rect(st.win_w), x, y) {
        return Some(PeekHit::Open);
    }
    if rect_contains(copy_btn_rect(st.win_w), x, y) {
        return Some(PeekHit::Copy);
    }
    if st.siblings.len() > 1 {
        if rect_contains(prev_sib_rect(st.win_w), x, y) {
            return Some(PeekHit::PrevSibling);
        }
        if rect_contains(next_sib_rect(st.win_w), x, y) {
            return Some(PeekHit::NextSibling);
        }
    }
    if let Some(PreviewPayload::Pdf { page_count, .. }) = st.payload.as_ref() {
        if *page_count > 1 {
            if rect_contains(pdf_prev_rect(st.win_w, st.win_h), x, y) {
                return Some(PeekHit::PrevPage);
            }
            if rect_contains(pdf_next_rect(st.win_w, st.win_h), x, y) {
                return Some(PeekHit::NextPage);
            }
        }
    }
    if y >= 0 && y < HEADER_H {
        return Some(PeekHit::HeaderDrag);
    }
    if y >= HEADER_H && y < st.win_h - FOOTER_H {
        return Some(PeekHit::ContentArea);
    }
    None
}

fn copy_current_preview(hwnd: HWND) {
    let text_to_copy = STATE.with(|s| {
        let st = s.borrow();
        match st.payload.as_ref() {
            Some(PreviewPayload::Text(tp)) => Some(tp.raw_text.clone()),
            _ => Some(st.path.to_string_lossy().into_owned()),
        }
    });
    if let Some(txt) = text_to_copy {
        if copy_text_to_clipboard(&txt).is_ok() {
            STATE.with(|s| {
                s.borrow_mut().copy_flash = true;
            });
            unsafe {
                let _ = SetTimer(hwnd, COPY_FLASH_TIMER_ID, 1400, None);
                let _ = InvalidateRect(hwnd, None, false);
            }
        }
    }
}

fn adjust_zoom(hwnd: HWND, factor: f32) {
    let changed = STATE.with(|s| {
        let mut st = s.borrow_mut();
        if !matches!(
            st.payload.as_ref(),
            Some(PreviewPayload::Image { .. } | PreviewPayload::Pdf { .. })
        ) {
            return false;
        }
        let cur = st.zoom_scale.unwrap_or(1.0);
        let next = (cur * factor).clamp(0.5, 4.0);
        if (next - 1.0).abs() < 0.06 {
            st.zoom_scale = None;
            st.pan_x = 0;
            st.pan_y = 0;
        } else {
            st.zoom_scale = Some(next);
            let max_pan_x = (st.win_w as f32 * next * 0.5) as i32;
            let max_pan_y = (st.win_h as f32 * next * 0.5) as i32;
            st.pan_x = st.pan_x.clamp(-max_pan_x, max_pan_x);
            st.pan_y = st.pan_y.clamp(-max_pan_y, max_pan_y);
        }
        true
    });
    if changed {
        unsafe {
            let _ = InvalidateRect(hwnd, None, false);
        }
    }
}

fn reset_zoom(hwnd: HWND) {
    let changed = STATE.with(|s| {
        let mut st = s.borrow_mut();
        if st.zoom_scale.is_some() || st.pan_x != 0 || st.pan_y != 0 {
            st.zoom_scale = None;
            st.pan_x = 0;
            st.pan_y = 0;
            true
        } else {
            false
        }
    });
    if changed {
        unsafe {
            let _ = InvalidateRect(hwnd, None, false);
        }
    }
}

unsafe extern "system" fn peek_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match catch_unwind(AssertUnwindSafe(|| {
        peek_wnd_proc_inner(hwnd, msg, wparam, lparam)
    })) {
        Ok(r) => r,
        Err(p) => {
            log::log_caught_panic("peek::peek_wnd_proc", p.as_ref());
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
    }
}

unsafe fn peek_wnd_proc_inner(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            let vk = wparam.0 as u16;
            let ctrl_down = (GetAsyncKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0;
            let alt_down = (GetAsyncKeyState(VK_MENU.0 as i32) as u16 & 0x8000) != 0;

            if vk == VK_ESCAPE.0 || vk == VK_SPACE.0 {
                close_preview();
                return LRESULT(0);
            }
            if vk == VK_RETURN.0 {
                let (path, pinned) = STATE.with(|s| {
                    let st = s.borrow();
                    (st.path.clone(), st.pinned)
                });
                if !pinned {
                    close_preview();
                }
                shell_open_path(&path);
                return LRESULT(0);
            }

            // Ctrl+C copies previewed text in Text view or full file path in other views.
            if ctrl_down && vk == b'C' as u16 {
                copy_current_preview(hwnd);
                return LRESULT(0);
            }
            if vk == VK_OEM_PLUS.0 {
                adjust_zoom(hwnd, 1.2);
                return LRESULT(0);
            }
            if vk == VK_OEM_MINUS.0 {
                adjust_zoom(hwnd, 1.0 / 1.2);
                return LRESULT(0);
            }
            if vk == b'0' as u16 {
                reset_zoom(hwnd);
                return LRESULT(0);
            }

            // Alt+Left / Alt+Right ALWAYS cycles sibling files in every view!
            if alt_down && (vk == VK_LEFT.0 || vk == VK_RIGHT.0) {
                let step = if vk == VK_LEFT.0 { -1 } else { 1 };
                switch_to_sibling(hwnd, step);
                return LRESULT(0);
            }

            // Determine view scrollability for context-aware arrow navigation.
            let view_mode = STATE.with(|s| match s.borrow().payload.as_ref() {
                Some(PreviewPayload::Text(_)) => 1u8,
                Some(PreviewPayload::Pdf { page_count, .. }) if *page_count > 1 => 2u8,
                _ => 0u8,
            });

            match view_mode {
                1 => {
                    // Scrollable Text/Code view
                    let delta: isize = if vk == VK_DOWN.0 {
                        3
                    } else if vk == VK_UP.0 {
                        -3
                    } else if vk == VK_NEXT.0 {
                        20
                    } else if vk == VK_PRIOR.0 {
                        -20
                    } else if vk == VK_HOME.0 {
                        isize::MIN / 2
                    } else if vk == VK_END.0 {
                        isize::MAX / 2
                    } else {
                        0
                    };
                    if delta != 0 {
                        scroll_text_by(hwnd, delta);
                        return LRESULT(0);
                    }
                }
                2 => {
                    // Multi-page PDF view
                    if vk == VK_DOWN.0 || vk == VK_NEXT.0 || vk == VK_RIGHT.0 {
                        switch_pdf_page(hwnd, 1);
                        return LRESULT(0);
                    } else if vk == VK_UP.0 || vk == VK_PRIOR.0 || vk == VK_LEFT.0 {
                        switch_pdf_page(hwnd, -1);
                        return LRESULT(0);
                    }
                }
                _ => {
                    // Non-scrollable view (Image, Folder, Media, ShellCard, single-page PDF)
                    if vk == VK_LEFT.0 || vk == VK_UP.0 {
                        switch_to_sibling(hwnd, -1);
                        return LRESULT(0);
                    } else if vk == VK_RIGHT.0 || vk == VK_DOWN.0 {
                        switch_to_sibling(hwnd, 1);
                        return LRESULT(0);
                    }
                }
            }

            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_MOUSEWHEEL => {
            let wheel_delta = ((wparam.0 >> 16) as u16 as i16) as isize;
            let ctrl_down = (GetAsyncKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0;

            let view_mode = STATE.with(|s| match s.borrow().payload.as_ref() {
                Some(PreviewPayload::Image { .. }) => 3u8,
                Some(PreviewPayload::Text(_)) => 1u8,
                Some(PreviewPayload::Pdf { page_count, .. }) if *page_count > 1 => 2u8,
                _ => 0u8,
            });

            if (view_mode == 3 || view_mode == 2) && ctrl_down {
                let step = if wheel_delta > 0 { 1.2f32 } else { 1.0 / 1.2f32 };
                adjust_zoom(hwnd, step);
            } else if view_mode == 1 {
                let lines = -(wheel_delta / 120) * 4;
                if lines != 0 {
                    scroll_text_by(hwnd, lines);
                }
            } else if view_mode == 2 {
                if wheel_delta < 0 {
                    switch_pdf_page(hwnd, 1);
                } else if wheel_delta > 0 {
                    switch_pdf_page(hwnd, -1);
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK => {
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let toggled = STATE.with(|s| {
                let mut st = s.borrow_mut();
                if y >= HEADER_H && y < st.win_h - FOOTER_H {
                    if matches!(
                        st.payload.as_ref(),
                        Some(PreviewPayload::Image { .. } | PreviewPayload::Pdf { .. })
                    ) {
                        if st.zoom_scale.is_some() {
                            st.zoom_scale = None;
                            st.pan_x = 0;
                            st.pan_y = 0;
                        } else {
                            st.zoom_scale = Some(2.0);
                            st.pan_x = 0;
                            st.pan_y = 0;
                        }
                        return true;
                    }
                }
                false
            });
            if toggled {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let (changed, need_track) = STATE.with(|s| {
                let mut st = s.borrow_mut();
                let nt = !st.mouse_tracked;
                st.mouse_tracked = true;
                if st.panning {
                    let zoom = st.zoom_scale.unwrap_or(1.0);
                    let max_pan_x = (st.win_w as f32 * zoom * 0.5) as i32;
                    let max_pan_y = (st.win_h as f32 * zoom * 0.5) as i32;
                    st.pan_x = (st.pan_orig_x + (x - st.pan_start_x)).clamp(-max_pan_x, max_pan_x);
                    st.pan_y = (st.pan_orig_y + (y - st.pan_start_y)).clamp(-max_pan_y, max_pan_y);
                    return (true, nt);
                }
                let hit = hit_test_peek(&st, x, y);
                if hit != st.hover_hit {
                    st.hover_hit = hit;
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
                if st.hover_hit.is_some() {
                    st.hover_hit = None;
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
            let (hit, zoomed) = STATE.with(|s| {
                let st = s.borrow();
                (st.hover_hit, st.zoom_scale.is_some())
            });
            let cur_id = match hit {
                Some(
                    PeekHit::Close
                    | PeekHit::Pin
                    | PeekHit::Open
                    | PeekHit::Copy
                    | PeekHit::PrevSibling
                    | PeekHit::NextSibling
                    | PeekHit::PrevPage
                    | PeekHit::NextPage,
                ) => IDC_HAND,
                Some(PeekHit::ContentArea) if zoomed => IDC_SIZEALL,
                _ => IDC_ARROW,
            };
            let cur = LoadCursorW(None, cur_id).unwrap_or_default();
            SetCursor(cur);
            LRESULT(1)
        }
        WM_LBUTTONDOWN => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let (hit, zoomed) = STATE.with(|s| {
                let st = s.borrow();
                (hit_test_peek(&st, x, y), st.zoom_scale.is_some())
            });
            match hit {
                Some(PeekHit::Close) => {
                    close_preview();
                }
                Some(PeekHit::Copy) => {
                    copy_current_preview(hwnd);
                }
                Some(PeekHit::Open) => {
                    let (path, pinned) = STATE.with(|s| {
                        let st = s.borrow();
                        (st.path.clone(), st.pinned)
                    });
                    if !pinned {
                        close_preview();
                    }
                    shell_open_path(&path);
                }
                Some(PeekHit::Pin) => {
                    let pinned = STATE.with(|s| {
                        let mut st = s.borrow_mut();
                        st.pinned = !st.pinned;
                        st.pinned
                    });
                    let z = if pinned { HWND_TOPMOST } else { HWND_NOTOPMOST };
                    let _ = SetWindowPos(hwnd, z, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                    let _ = InvalidateRect(hwnd, None, false);
                }
                Some(PeekHit::PrevSibling) => {
                    switch_to_sibling(hwnd, -1);
                }
                Some(PeekHit::NextSibling) => {
                    switch_to_sibling(hwnd, 1);
                }
                Some(PeekHit::PrevPage) => {
                    switch_pdf_page(hwnd, -1);
                }
                Some(PeekHit::NextPage) => {
                    switch_pdf_page(hwnd, 1);
                }
                Some(PeekHit::HeaderDrag) => {
                    STATE.with(|s| {
                        s.borrow_mut().user_moved = true;
                    });
                    let _ = ReleaseCapture();
                    let _ = SendMessageW(
                        hwnd,
                        WM_NCLBUTTONDOWN,
                        WPARAM(HTCAPTION as usize),
                        LPARAM(0),
                    );
                }
                Some(PeekHit::ContentArea) if zoomed => {
                    STATE.with(|s| {
                        let mut st = s.borrow_mut();
                        st.panning = true;
                        st.pan_start_x = x;
                        st.pan_start_y = y;
                        st.pan_orig_x = st.pan_x;
                        st.pan_orig_y = st.pan_y;
                    });
                    SetCapture(hwnd);
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let was_panning = STATE.with(|s| {
                let mut st = s.borrow_mut();
                if st.panning {
                    st.panning = false;
                    true
                } else {
                    false
                }
            });
            if was_panning {
                let _ = ReleaseCapture();
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == COPY_FLASH_TIMER_ID {
                let _ = KillTimer(hwnd, COPY_FLASH_TIMER_ID);
                STATE.with(|s| {
                    s.borrow_mut().copy_flash = false;
                });
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_PAINT => {
            paint_peek_window(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            PEEK_OPEN.store(false, Ordering::SeqCst);
            PEEK_HWND.store(0, Ordering::SeqCst);
            let hbm = STATE.with(|s| {
                let Ok(mut st) = s.try_borrow_mut() else {
                    return HBITMAP::default();
                };
                if st.hwnd == hwnd || st.hwnd.0.is_null() {
                    st.hwnd = HWND::default();
                    st.payload = None;
                    let b = st.cached_hbm;
                    st.cached_hbm = HBITMAP::default();
                    st.cached_w = 0;
                    st.cached_h = 0;
                    b
                } else {
                    HBITMAP::default()
                }
            });
            if !hbm.is_invalid() {
                let _ = DeleteObject(hbm);
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn scroll_text_by(hwnd: HWND, delta: isize) {
    let changed = STATE.with(|s| {
        let mut st = s.borrow_mut();
        let total_lines = match &st.payload {
            Some(PreviewPayload::Text(tp)) => tp.lines.len(),
            _ => return false,
        };
        let visible_lines = ((st.win_h - HEADER_H - FOOTER_H - 24) / 20).max(1) as usize;
        let max_scroll = total_lines.saturating_sub(visible_lines);
        let next = if delta <= isize::MIN / 4 {
            0
        } else if delta >= isize::MAX / 4 {
            max_scroll
        } else if delta < 0 {
            st.scroll_line.saturating_sub((-delta) as usize)
        } else {
            (st.scroll_line + delta as usize).min(max_scroll)
        };
        if next != st.scroll_line {
            st.scroll_line = next;
            true
        } else {
            false
        }
    });
    if changed {
        unsafe {
            let _ = InvalidateRect(hwnd, None, false);
        }
    }
}

fn is_syntax_keyword(word: &str) -> bool {
    matches!(
        word,
        "fn" | "pub"
            | "use"
            | "mod"
            | "let"
            | "mut"
            | "const"
            | "static"
            | "struct"
            | "enum"
            | "impl"
            | "trait"
            | "type"
            | "where"
            | "if"
            | "else"
            | "match"
            | "for"
            | "while"
            | "loop"
            | "in"
            | "return"
            | "break"
            | "continue"
            | "async"
            | "await"
            | "unsafe"
            | "extern"
            | "crate"
            | "self"
            | "Self"
            | "true"
            | "false"
            | "None"
            | "Some"
            | "Ok"
            | "Err"
            | "def"
            | "class"
            | "import"
            | "from"
            | "as"
            | "try"
            | "except"
            | "finally"
            | "with"
            | "yield"
            | "lambda"
            | "function"
            | "var"
            | "export"
            | "default"
            | "interface"
            | "null"
            | "undefined"
            | "public"
            | "private"
            | "protected"
            | "sealed"
            | "void"
            | "using"
            | "namespace"
            | "new"
            | "override"
            | "SELECT"
            | "FROM"
            | "WHERE"
            | "INSERT"
            | "UPDATE"
            | "DELETE"
    )
}

fn tokenize_syntax_line(line: &str, ext: &str) -> Vec<(String, COLORREF)> {
    let trimmed = line.trim_start();
    // Full-line comments & Markdown headings
    if ext == "md" || ext == "markdown" {
        if trimmed.starts_with('#') {
            return vec![(line.to_string(), theme::ACCENT_GOLD)];
        }
        if trimmed.starts_with("```") {
            return vec![(line.to_string(), theme::SYNTAX_TYPE)];
        }
    }
    if trimmed.starts_with("//")
        || trimmed.starts_with("-- ")
        || ((ext == "py"
            || ext == "toml"
            || ext == "yaml"
            || ext == "yml"
            || ext == "sh"
            || ext == "ps1"
            || ext == "ini"
            || ext == "cfg"
            || ext == "gitignore")
            && trimmed.starts_with('#'))
    {
        return vec![(line.to_string(), theme::SYNTAX_COMMENT)];
    }

    // Rust attributes / C preprocessor / TOML section headers
    if trimmed.starts_with("#[") || trimmed.starts_with("#![") {
        return vec![(line.to_string(), theme::SYNTAX_TYPE)];
    }
    if (ext == "toml" || ext == "ini") && trimmed.starts_with('[') && trimmed.ends_with(']') {
        return vec![(line.to_string(), theme::ACCENT_GOLD)];
    }

    let mut spans: Vec<(String, COLORREF)> = Vec::new();
    let chars: Vec<char> = line.chars().collect();
    let len = chars.len();
    let mut i = 0usize;

    while i < len {
        let ch = chars[i];
        // Inline // comment
        if ch == '/' && i + 1 < len && chars[i + 1] == '/' {
            let rest: String = chars[i..].iter().collect();
            spans.push((rest, theme::SYNTAX_COMMENT));
            break;
        }
        // Quoted strings
        if ch == '"' || ch == '\'' {
            let quote = ch;
            let start = i;
            i += 1;
            while i < len {
                if chars[i] == '\\' && i + 1 < len {
                    i += 2;
                    continue;
                }
                if chars[i] == quote {
                    i += 1;
                    break;
                }
                i += 1;
            }
            let s: String = chars[start..i].iter().collect();
            // In JSON, a string immediately followed by ':' is a key
            let mut j = i;
            while j < len && chars[j] == ' ' {
                j += 1;
            }
            let color = if ext == "json" && j < len && chars[j] == ':' {
                theme::SYNTAX_TYPE
            } else {
                theme::SYNTAX_STRING
            };
            spans.push((s, color));
            continue;
        }
        // Numbers
        if ch.is_ascii_digit()
            && (i == 0 || !(chars[i - 1].is_ascii_alphanumeric() || chars[i - 1] == '_'))
        {
            let start = i;
            while i < len
                && (chars[i].is_ascii_alphanumeric() || chars[i] == '.' || chars[i] == '_')
            {
                i += 1;
            }
            let num: String = chars[start..i].iter().collect();
            spans.push((num, theme::SYNTAX_NUMBER));
            continue;
        }
        // Identifiers / Keywords / Types
        if ch.is_ascii_alphabetic() || ch == '_' {
            let start = i;
            while i < len && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            let word: String = chars[start..i].iter().collect();
            let color = if is_syntax_keyword(&word) {
                theme::SYNTAX_KEYWORD
            } else if word
                .chars()
                .next()
                .map(|c| c.is_ascii_uppercase())
                .unwrap_or(false)
                && word.len() > 1
            {
                theme::SYNTAX_TYPE
            } else {
                theme::SYNTAX_CODE
            };
            spans.push((word, color));
            continue;
        }
        // Punctuation / whitespace run
        let start = i;
        i += 1;
        while i < len
            && !chars[i].is_ascii_alphanumeric()
            && chars[i] != '_'
            && chars[i] != '"'
            && chars[i] != '\''
            && !(chars[i] == '/' && i + 1 < len && chars[i + 1] == '/')
        {
            i += 1;
        }
        let plain: String = chars[start..i].iter().collect();
        spans.push((plain, theme::INK_SECONDARY));
    }

    spans
}

unsafe fn paint_syntax_line(
    hdc: windows::Win32::Graphics::Gdi::HDC,
    line: &str,
    ext: &str,
    x_start: i32,
    y_top: i32,
    x_max: i32,
    line_h: i32,
) {
    let trimmed: String = line.chars().take(240).collect();
    let spans = tokenize_syntax_line(&trimmed, ext);
    let mut cur_x = x_start;
    for (seg, color) in spans {
        if cur_x >= x_max {
            break;
        }
        let wide: Vec<u16> = seg.encode_utf16().collect();
        if wide.is_empty() {
            continue;
        }
        let mut sz = SIZE::default();
        let _ = GetTextExtentPoint32W(hdc, &wide, &mut sz);
        SetTextColor(hdc, color);
        let mut r = RECT {
            left: cur_x,
            top: y_top,
            right: x_max,
            bottom: y_top + line_h,
        };
        draw_text_str(
            hdc,
            &seg,
            &mut r,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
        cur_x += sz.cx;
    }
}

unsafe fn paint_peek_window(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = BeginPaint(hwnd, &mut ps);

    let mut rc = RECT::default();
    let _ = GetClientRect(hwnd, &mut rc);
    let w = (rc.right - rc.left).max(1);
    let h = (rc.bottom - rc.top).max(1);

    let mem_dc = CreateCompatibleDC(hdc);
    let mem_bm = CreateCompatibleBitmap(hdc, w, h);
    let old_bm = SelectObject(mem_dc, mem_bm);

    // Base Obsidian OLED Void canvas (#06070D)
    let bg = CreateSolidBrush(theme::BG_VOID);
    FillRect(mem_dc, &rc, bg);
    let _ = DeleteObject(bg);

    // Header bar (#0D0F1A)
    let header_r = RECT {
        left: 0,
        top: 0,
        right: w,
        bottom: HEADER_H,
    };
    let h_brush = CreateSolidBrush(theme::BG_SURFACE);
    FillRect(mem_dc, &header_r, h_brush);
    let _ = DeleteObject(h_brush);

    // Subtle 1px OLED dividers (#1F253D)
    let div_pen = CreatePen(PS_SOLID, 1, theme::BORDER_SUBTLE);
    let op_div = SelectObject(mem_dc, div_pen);
    let _ = MoveToEx(mem_dc, 0, HEADER_H - 1, None);
    let _ = LineTo(mem_dc, w, HEADER_H - 1);
    let _ = MoveToEx(mem_dc, 0, h - FOOTER_H, None);
    let _ = LineTo(mem_dc, w, h - FOOTER_H);
    SelectObject(mem_dc, op_div);
    let _ = DeleteObject(div_pen);

    // Footer bar (#0D0F1A)
    let footer_r = RECT {
        left: 0,
        top: h - FOOTER_H + 1,
        right: w,
        bottom: h,
    };
    let f_brush = CreateSolidBrush(theme::BG_SURFACE);
    FillRect(mem_dc, &footer_r, f_brush);
    let _ = DeleteObject(f_brush);

    let f_title = theme::create_ui_font(15, WEIGHT_SEMIBOLD);
    let f_btn = theme::create_ui_font(12, WEIGHT_SEMIBOLD);
    let f_meta = theme::create_ui_font(12, WEIGHT_NORMAL);
    let f_mono = theme::create_mono_font(14, WEIGHT_NORMAL);
    let f_bold = theme::create_ui_font(18, WEIGHT_BOLD);

    let _ = SetBkMode(mem_dc, TRANSPARENT);
    let old_font = SelectObject(mem_dc, f_title);

    STATE.with(|s| {
        let Ok(st) = s.try_borrow() else {
            return;
        };
        let _dpi = st.dpi.max(96);
        let has_sibs = st.siblings.len() > 1;
        let title_right = if has_sibs { w - 356 } else { w - 288 };

        // Solar Cyber Gold subtle indicator accent dot beside filename
        let dot_r = RECT {
            left: 14,
            top: HEADER_H / 2 - 4,
            right: 22,
            bottom: HEADER_H / 2 + 4,
        };
        theme::draw_rounded_box(mem_dc, dot_r, 4, theme::ACCENT_GOLD, theme::ACCENT_GOLD);

        // Filename + optional sibling counter in header
        let filename = st
            .path
            .file_name()
            .map(|x| x.to_string_lossy().into_owned())
            .unwrap_or_else(|| st.path.to_string_lossy().into_owned());
        let header_title = if has_sibs {
            format!("{}   ({}/{})", filename, st.sibling_index + 1, st.siblings.len())
        } else {
            filename
        };
        SetTextColor(mem_dc, theme::INK_PRIMARY);
        let mut r_title = RECT {
            left: 30,
            top: 0,
            right: title_right.max(90),
            bottom: HEADER_H,
        };
        draw_text_str(
            mem_dc,
            &header_title,
            &mut r_title,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );

        // Header interactive buttons
        SelectObject(mem_dc, f_btn);
        if has_sibs {
            let pr = prev_sib_rect(w);
            let p_hov = st.hover_hit == Some(PeekHit::PrevSibling);
            theme::draw_rounded_box(
                mem_dc,
                pr,
                7,
                if p_hov { theme::BG_HOVER } else { theme::BG_ELEVATED },
                if p_hov { theme::ACCENT_GOLD } else { theme::BORDER_STRONG },
            );
            theme::draw_chevron_icon(
                mem_dc,
                pr,
                false,
                if p_hov { theme::ACCENT_GOLD } else { theme::INK_PRIMARY },
                2,
            );

            let nr = next_sib_rect(w);
            let n_hov = st.hover_hit == Some(PeekHit::NextSibling);
            theme::draw_rounded_box(
                mem_dc,
                nr,
                7,
                if n_hov { theme::BG_HOVER } else { theme::BG_ELEVATED },
                if n_hov { theme::ACCENT_GOLD } else { theme::BORDER_STRONG },
            );
            theme::draw_chevron_icon(
                mem_dc,
                nr,
                true,
                if n_hov { theme::ACCENT_GOLD } else { theme::INK_PRIMARY },
                2,
            );
        }

        // Copy button (Text content in Text view, full path otherwise)
        let copy_hov = st.hover_hit == Some(PeekHit::Copy);
        theme::draw_pill_button(
            mem_dc,
            copy_btn_rect(w),
            7,
            if st.copy_flash { "Copied" } else { "Copy" },
            if st.copy_flash {
                theme::STATUS_LIVE
            } else if copy_hov {
                theme::BG_HOVER
            } else {
                theme::BG_ELEVATED
            },
            if st.copy_flash {
                theme::STATUS_LIVE
            } else if copy_hov {
                theme::ACCENT_GOLD
            } else {
                theme::BORDER_STRONG
            },
            if st.copy_flash {
                theme::INK_ON_ACCENT
            } else {
                theme::INK_PRIMARY
            },
        );

        let open_hov = st.hover_hit == Some(PeekHit::Open);
        theme::draw_pill_button(
            mem_dc,
            open_btn_rect(w),
            7,
            "Open (Enter)",
            if open_hov {
                theme::ACCENT_GOLD
            } else {
                theme::BG_ELEVATED
            },
            if open_hov {
                theme::ACCENT_GOLD
            } else {
                theme::BORDER_STRONG
            },
            if open_hov {
                theme::INK_ON_ACCENT
            } else {
                theme::INK_PRIMARY
            },
        );

        let pin_hov = st.hover_hit == Some(PeekHit::Pin);
        theme::draw_pill_button(
            mem_dc,
            pin_btn_rect(w),
            7,
            if st.pinned { "Pinned" } else { "Pin" },
            if st.pinned {
                theme::ACCENT_GOLD
            } else if pin_hov {
                theme::BG_HOVER
            } else {
                theme::BG_ELEVATED
            },
            if st.pinned {
                theme::ACCENT_GOLD
            } else if pin_hov {
                theme::ACCENT_GOLD
            } else {
                theme::BORDER_STRONG
            },
            if st.pinned {
                theme::INK_ON_ACCENT
            } else {
                theme::INK_PRIMARY
            },
        );

        let close_r = close_btn_rect(w);
        let close_hov = st.hover_hit == Some(PeekHit::Close);
        theme::draw_rounded_box(
            mem_dc,
            close_r,
            7,
            if close_hov {
                theme::STATUS_DANGER
            } else {
                theme::BG_ELEVATED
            },
            if close_hov {
                theme::STATUS_DANGER
            } else {
                theme::BORDER_STRONG
            },
        );
        theme::draw_close_icon(mem_dc, close_r, theme::INK_PRIMARY, 2);

        // Content area
        let content_top = HEADER_H + 12;
        let content_bottom = h - FOOTER_H - 12;
        let content_h = (content_bottom - content_top).max(10);
        let content_w = (w - 32).max(10);

        let mut footer_left = String::from("Loading...");
        let mut footer_right = if has_sibs {
            "Left/Right File  ·  Enter Open  ·  Esc Close"
        } else {
            "Space / Esc Close  ·  Enter Open"
        };

        match st.payload.as_ref() {
            None | Some(PreviewPayload::Loading) => {
                SelectObject(mem_dc, f_meta);
                SetTextColor(mem_dc, theme::INK_MUTED);
                let mut rc_load = RECT {
                    left: 16,
                    top: content_top,
                    right: w - 16,
                    bottom: content_bottom,
                };
                draw_text_str(
                    mem_dc,
                    "Loading preview...",
                    &mut rc_load,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
            }
            Some(PreviewPayload::Error(err)) => {
                SelectObject(mem_dc, f_meta);
                SetTextColor(mem_dc, theme::STATUS_DANGER);
                let mut rc_err = RECT {
                    left: 24,
                    top: content_top,
                    right: w - 24,
                    bottom: content_bottom,
                };
                draw_text_str(
                    mem_dc,
                    err,
                    &mut rc_err,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                );
                footer_left = "Preview failed".to_string();
            }
            Some(PreviewPayload::Image {
                bitmap,
                size_label,
                format_label,
            }) => {
                if !st.cached_hbm.is_invalid() && st.cached_w > 0 && st.cached_h > 0 {
                    let (base_w, base_h) =
                        fit_aspect(st.cached_w, st.cached_h, content_w, content_h);
                    let zoom = st.zoom_scale.unwrap_or(1.0);
                    let dw = ((base_w as f32 * zoom).round() as i32).max(1);
                    let dh = ((base_h as f32 * zoom).round() as i32).max(1);
                    let dx = 16 + (content_w - dw) / 2 + st.pan_x;
                    let dy = content_top + (content_h - dh) / 2 + st.pan_y;

                    let src_dc = CreateCompatibleDC(mem_dc);
                    let old_src = SelectObject(src_dc, st.cached_hbm);
                    SetStretchBltMode(mem_dc, HALFTONE);
                    let _ = SetBrushOrgEx(mem_dc, 0, 0, None);
                    let _ = StretchBlt(
                        mem_dc,
                        dx,
                        dy,
                        dw,
                        dh,
                        src_dc,
                        0,
                        0,
                        st.cached_w,
                        st.cached_h,
                        SRCCOPY,
                    );
                    SelectObject(src_dc, old_src);
                    let _ = DeleteDC(src_dc);
                }
                let zoom_note = st
                    .zoom_scale
                    .map(|z| format!("  ·  {}%", (z * 100.0).round() as i32))
                    .unwrap_or_default();
                footer_left = if st.copy_flash {
                    "File path copied to clipboard".to_string()
                } else {
                    format!(
                        "{} x {} px  ·  {}  ·  {}{}",
                        bitmap.orig_width, bitmap.orig_height, size_label, format_label, zoom_note
                    )
                };
                footer_right = "Ctrl+Scroll / Double-click Zoom  ·  0 Reset  ·  Left/Right File";
            }
            Some(PreviewPayload::Pdf {
                page_index,
                page_count,
                size_label,
                ..
            }) => {
                if !st.cached_hbm.is_invalid() && st.cached_w > 0 && st.cached_h > 0 {
                    let (base_w, base_h) =
                        fit_aspect(st.cached_w, st.cached_h, content_w, content_h);
                    let zoom = st.zoom_scale.unwrap_or(1.0);
                    let dw = ((base_w as f32 * zoom).round() as i32).max(1);
                    let dh = ((base_h as f32 * zoom).round() as i32).max(1);
                    let dx = 16 + (content_w - dw) / 2 + st.pan_x;
                    let dy = content_top + (content_h - dh) / 2 + st.pan_y;

                    let src_dc = CreateCompatibleDC(mem_dc);
                    let old_src = SelectObject(src_dc, st.cached_hbm);
                    SetStretchBltMode(mem_dc, HALFTONE);
                    let _ = SetBrushOrgEx(mem_dc, 0, 0, None);
                    let _ = StretchBlt(
                        mem_dc,
                        dx,
                        dy,
                        dw,
                        dh,
                        src_dc,
                        0,
                        0,
                        st.cached_w,
                        st.cached_h,
                        SRCCOPY,
                    );
                    SelectObject(src_dc, old_src);
                    let _ = DeleteDC(src_dc);
                }
                let zoom_note = st
                    .zoom_scale
                    .map(|z| format!("  ·  {}%", (z * 100.0).round() as i32))
                    .unwrap_or_default();
                footer_left = format!(
                    "Page {} / {}  ·  {}  ·  PDF{}",
                    page_index + 1,
                    page_count,
                    size_label,
                    zoom_note
                );
                if *page_count > 1 {
                    footer_right = "Scroll/Arrows Page  ·  Ctrl+Scroll Zoom  ·  Alt+Left/Right File";
                    SelectObject(mem_dc, f_btn);
                    let pr = pdf_prev_rect(w, h);
                    let p_hov = st.hover_hit == Some(PeekHit::PrevPage);
                    theme::draw_rounded_box(
                        mem_dc,
                        pr,
                        6,
                        if p_hov { theme::BG_HOVER } else { theme::BG_ELEVATED },
                        if p_hov { theme::ACCENT_GOLD } else { theme::BORDER_STRONG },
                    );
                    theme::draw_chevron_icon(
                        mem_dc,
                        pr,
                        false,
                        if p_hov { theme::ACCENT_GOLD } else { theme::INK_PRIMARY },
                        2,
                    );

                    let mut r_pg = RECT {
                        left: w / 2 - 42,
                        top: h - FOOTER_H,
                        right: w / 2 + 42,
                        bottom: h,
                    };
                    SetTextColor(mem_dc, theme::ACCENT_GOLD);
                    draw_text_str(
                        mem_dc,
                        &format!("{}/{}", page_index + 1, page_count),
                        &mut r_pg,
                        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                    );

                    let nr = pdf_next_rect(w, h);
                    let n_hov = st.hover_hit == Some(PeekHit::NextPage);
                    theme::draw_rounded_box(
                        mem_dc,
                        nr,
                        6,
                        if n_hov { theme::BG_HOVER } else { theme::BG_ELEVATED },
                        if n_hov { theme::ACCENT_GOLD } else { theme::BORDER_STRONG },
                    );
                    theme::draw_chevron_icon(
                        mem_dc,
                        nr,
                        true,
                        if n_hov { theme::ACCENT_GOLD } else { theme::INK_PRIMARY },
                        2,
                    );
                } else {
                    footer_right = "Ctrl+Scroll Zoom  ·  Left/Right File  ·  Esc Close";
                }
            }
            Some(PreviewPayload::Text(tp)) => {
                SelectObject(mem_dc, f_mono);
                let line_h = 20;
                let max_vis = (content_h / line_h).max(1) as usize;
                let gutter_w = 56;
                let ext = st
                    .path
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|s| s.to_ascii_lowercase())
                    .unwrap_or_default();

                // Subtle gutter divider line
                let gpen = CreatePen(PS_SOLID, 1, theme::BORDER_SUBTLE);
                let ogp = SelectObject(mem_dc, gpen);
                let _ = MoveToEx(mem_dc, 12 + gutter_w - 6, content_top, None);
                let _ = LineTo(mem_dc, 12 + gutter_w - 6, content_bottom);
                SelectObject(mem_dc, ogp);
                let _ = DeleteObject(gpen);

                for (i, line) in tp
                    .lines
                    .iter()
                    .skip(st.scroll_line)
                    .take(max_vis)
                    .enumerate()
                {
                    let y = content_top + (i as i32) * line_h;
                    let line_num = st.scroll_line + i + 1;

                    SetTextColor(mem_dc, theme::INK_FAINT);
                    let mut r_num = RECT {
                        left: 10,
                        top: y,
                        right: 12 + gutter_w - 14,
                        bottom: y + line_h,
                    };
                    draw_text_str(
                        mem_dc,
                        &line_num.to_string(),
                        &mut r_num,
                        DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                    );

                    if !line.is_empty() {
                        paint_syntax_line(
                            mem_dc,
                            line,
                            &ext,
                            16 + gutter_w,
                            y,
                            w - 22,
                            line_h,
                        );
                    }
                }

                // Sleek rounded scrollbar thumb
                if tp.lines.len() > max_vis {
                    let track_x = w - 11;
                    let ratio = max_vis as f32 / tp.lines.len() as f32;
                    let thumb_h = ((content_h as f32 * ratio) as i32).clamp(26, content_h);
                    let max_scroll = tp.lines.len().saturating_sub(max_vis).max(1);
                    let frac = st.scroll_line as f32 / max_scroll as f32;
                    let thumb_y = content_top + ((content_h - thumb_h) as f32 * frac) as i32;
                    theme::draw_rounded_box(
                        mem_dc,
                        RECT {
                            left: track_x,
                            top: thumb_y,
                            right: track_x + 5,
                            bottom: thumb_y + thumb_h,
                        },
                        3,
                        theme::BORDER_STRONG,
                        theme::BORDER_STRONG,
                    );
                }

                let trunc_note = if tp.truncated { " (256 KB cap)" } else { "" };
                footer_left = if st.copy_flash {
                    "Text copied to clipboard".to_string()
                } else {
                    format!(
                        "{} lines  ·  {}  ·  {}{}",
                        tp.lines.len(),
                        format_file_size(tp.total_bytes),
                        tp.encoding,
                        trunc_note
                    )
                };
                footer_right = "Scroll Navigate  ·  Ctrl+C Copy  ·  Alt+Left/Right File";
            }
            Some(PreviewPayload::ShellCard { meta, .. }) => {
                let has_folder_list = !meta.folder_entries.is_empty();
                let thumb_box = if has_folder_list {
                    184.min(content_h - 40)
                } else {
                    240.min(content_h - 40).min(content_w / 2 - 24)
                }
                .max(120);
                let left_x = 28;
                let thumb_y = if has_folder_list {
                    content_top + 10
                } else {
                    content_top + (content_h - thumb_box) / 2
                };

                // Thumbnail backdrop card (#131626 with #1F253D hairline)
                theme::draw_rounded_box(
                    mem_dc,
                    RECT {
                        left: left_x,
                        top: thumb_y,
                        right: left_x + thumb_box,
                        bottom: thumb_y + thumb_box,
                    },
                    14,
                    theme::BG_ELEVATED,
                    theme::BORDER_SUBTLE,
                );

                if !st.cached_hbm.is_invalid() && st.cached_w > 0 && st.cached_h > 0 {
                    let inner = thumb_box - 22;
                    let (dw, dh) = fit_aspect(st.cached_w, st.cached_h, inner, inner);
                    let dx = left_x + (thumb_box - dw) / 2;
                    let dy = thumb_y + (thumb_box - dh) / 2;
                    let src_dc = CreateCompatibleDC(mem_dc);
                    let old_src = SelectObject(src_dc, st.cached_hbm);
                    SetStretchBltMode(mem_dc, HALFTONE);
                    let _ = SetBrushOrgEx(mem_dc, 0, 0, None);
                    let _ = StretchBlt(
                        mem_dc,
                        dx,
                        dy,
                        dw,
                        dh,
                        src_dc,
                        0,
                        0,
                        st.cached_w,
                        st.cached_h,
                        SRCCOPY,
                    );
                    SelectObject(src_dc, old_src);
                    let _ = DeleteDC(src_dc);
                }

                // Solar Cyber Gold VIDEO / AUDIO pill badge on thumbnail corner
                if let Some(badge) = meta.media_badge {
                    SelectObject(mem_dc, f_btn);
                    let br = RECT {
                        left: left_x + 10,
                        top: thumb_y + 10,
                        right: left_x + 68,
                        bottom: thumb_y + 32,
                    };
                    theme::draw_pill_button(
                        mem_dc,
                        br,
                        7,
                        badge,
                        theme::ACCENT_GOLD,
                        theme::ACCENT_GOLD,
                        theme::INK_ON_ACCENT,
                    );
                }

                // Right column metadata
                let mx = left_x + thumb_box + 26;
                let mut my = thumb_y + 4;

                SelectObject(mem_dc, f_bold);
                SetTextColor(mem_dc, theme::INK_PRIMARY);
                let mut r_name = RECT {
                    left: mx,
                    top: my,
                    right: w - 22,
                    bottom: my + 28,
                };
                draw_text_str(
                    mem_dc,
                    &meta.name,
                    &mut r_name,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                );
                my += 36;

                let mut fields: Vec<(String, String)> = vec![
                    ("Type".to_string(), meta.type_name.clone()),
                    ("Size".to_string(), meta.size_label.clone()),
                    ("Modified".to_string(), meta.modified_label.clone()),
                ];
                fields.extend(meta.extra_fields.clone());
                fields.push(("Path".to_string(), meta.path_str.clone()));

                for (k, v) in fields {
                    if my + 22 > content_bottom {
                        break;
                    }
                    SelectObject(mem_dc, f_meta);
                    SetTextColor(mem_dc, theme::INK_MUTED);
                    let mut rk = RECT {
                        left: mx,
                        top: my,
                        right: mx + 88,
                        bottom: my + 22,
                    };
                    draw_text_str(
                        mem_dc,
                        &k,
                        &mut rk,
                        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                    );

                    SetTextColor(mem_dc, theme::INK_PRIMARY);
                    let mut rv = RECT {
                        left: mx + 92,
                        top: my,
                        right: w - 22,
                        bottom: my + 22,
                    };
                    draw_text_str(
                        mem_dc,
                        &v,
                        &mut rv,
                        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                    );
                    my += 25;
                }

                // Folder top entries list below thumbnail+metadata
                if has_folder_list {
                    let list_top = (thumb_y + thumb_box + 16).max(my + 10);
                    if list_top + 48 < content_bottom {
                        SelectObject(mem_dc, f_btn);
                        SetTextColor(mem_dc, theme::INK_MUTED);
                        let mut r_hdr = RECT {
                            left: left_x,
                            top: list_top,
                            right: w - 24,
                            bottom: list_top + 20,
                        };
                        draw_text_str(
                            mem_dc,
                            "Top Items",
                            &mut r_hdr,
                            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                        );

                        SelectObject(mem_dc, f_mono);
                        let mut ey = list_top + 24;
                        let row_h = 20;
                        for entry in &meta.folder_entries {
                            if ey + row_h > content_bottom {
                                break;
                            }
                            SetTextColor(
                                mem_dc,
                                if entry.is_dir {
                                    theme::ACCENT_GOLD
                                } else {
                                    theme::SYNTAX_CODE
                                },
                            );
                            let mut r_en = RECT {
                                left: left_x + 4,
                                top: ey,
                                right: w - 120,
                                bottom: ey + row_h,
                            };
                            draw_text_str(
                                mem_dc,
                                &entry.name,
                                &mut r_en,
                                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                            );

                            SetTextColor(mem_dc, theme::INK_MUTED);
                            let mut r_sz = RECT {
                                left: w - 116,
                                top: ey,
                                right: w - 24,
                                bottom: ey + row_h,
                            };
                            draw_text_str(
                                mem_dc,
                                &entry.size_label,
                                &mut r_sz,
                                DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                            );
                            ey += row_h;
                        }
                    }
                }

                footer_left = if st.copy_flash {
                    "File path copied to clipboard".to_string()
                } else {
                    format!("{}  ·  {}", meta.type_name, meta.size_label)
                };
            }
        }

        // Footer text (left & right)
        SelectObject(mem_dc, f_meta);
        SetTextColor(
            mem_dc,
            if st.copy_flash {
                theme::STATUS_LIVE
            } else {
                theme::INK_SECONDARY
            },
        );
        let left_max = if matches!(st.payload.as_ref(), Some(PreviewPayload::Pdf { page_count, .. }) if *page_count > 1) {
            w / 2 - 80
        } else {
            w / 2 + 40
        };
        let mut r_fl = RECT {
            left: 16,
            top: h - FOOTER_H,
            right: left_max.max(120),
            bottom: h,
        };
        draw_text_str(
            mem_dc,
            &footer_left,
            &mut r_fl,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );

        SetTextColor(mem_dc, theme::INK_MUTED);
        let right_min = if matches!(st.payload.as_ref(), Some(PreviewPayload::Pdf { page_count, .. }) if *page_count > 1) {
            w / 2 + 80
        } else {
            w / 2
        };
        let mut r_fr = RECT {
            left: right_min.min(w - 60),
            top: h - FOOTER_H,
            right: w - 16,
            bottom: h,
        };
        draw_text_str(
            mem_dc,
            footer_right,
            &mut r_fr,
            DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    });

    // Crisp 1px Obsidian outer border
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
    let _ = DeleteObject(f_btn);
    let _ = DeleteObject(f_meta);
    let _ = DeleteObject(f_mono);
    let _ = DeleteObject(f_bold);

    let _ = BitBlt(hdc, 0, 0, w, h, mem_dc, 0, 0, SRCCOPY);
    SelectObject(mem_dc, old_bm);
    let _ = DeleteObject(mem_bm);
    let _ = DeleteDC(mem_dc);

    let _ = EndPaint(hwnd, &ps);
}

pub fn fit_aspect(src_w: i32, src_h: i32, max_w: i32, max_h: i32) -> (i32, i32) {
    if src_w <= 0 || src_h <= 0 || max_w <= 0 || max_h <= 0 {
        return (1, 1);
    }
    let sx = max_w as f64 / src_w as f64;
    let sy = max_h as f64 / src_h as f64;
    let scale = sx.min(sy).min(1.0);
    let dw = ((src_w as f64 * scale).round() as i32).max(1);
    let dh = ((src_h as f64 * scale).round() as i32).max(1);
    (dw, dh)
}

pub fn self_test_preview_path(hub_hwnd: HWND, path: &Path) -> Result<String, String> {
    HUB_HWND.store(hub_hwnd.0 as isize, Ordering::SeqCst);
    open_preview_for_path(path.to_path_buf(), HWND::default());

    let hwnd = STATE.with(|s| s.borrow().hwnd);
    if hwnd.0.is_null() {
        return Err(format!("Peek window failed to open for {}", path.display()));
    }

    // Force immediate paint in Loading state (exact code path that crashed in v0.1.0 at USER32+0x246b2).
    unsafe {
        let _ = InvalidateRect(hwnd, None, false);
        let _ = UpdateWindow(hwnd);
    }
    pump_pending_messages();

    // Wait up to 8s for worker thread to populate LOADED_SLOT and deliver WM_APP_PEEK_LOADED.
    let deadline = Instant::now() + Duration::from_secs(8);
    let mut loaded_ok = false;
    while Instant::now() < deadline {
        pump_pending_messages();
        let ready = STATE.with(|s| {
            !matches!(s.borrow().payload.as_ref(), None | Some(PreviewPayload::Loading))
        });
        if ready {
            loaded_ok = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(15));
    }

    if !loaded_ok {
        close_preview();
        pump_pending_messages();
        return Err(format!("Peek worker timed out loading {}", path.display()));
    }

    // Force full paint of loaded payload.
    unsafe {
        let _ = InvalidateRect(hwnd, None, false);
        let _ = UpdateWindow(hwnd);
    }
    pump_pending_messages();

    let summary = STATE.with(|s| {
        let st = s.borrow();
        match st.payload.as_ref() {
            Some(PreviewPayload::Image {
                bitmap,
                format_label,
                ..
            }) => format!("Image({}x{}, {})", bitmap.orig_width, bitmap.orig_height, format_label),
            Some(PreviewPayload::Pdf {
                page_index,
                page_count,
                bitmap,
                ..
            }) => format!(
                "Pdf(page {}/{}, {}x{})",
                page_index + 1,
                page_count,
                bitmap.width,
                bitmap.height
            ),
            Some(PreviewPayload::Text(tp)) => {
                format!("Text({} lines, {})", tp.lines.len(), tp.encoding)
            }
            Some(PreviewPayload::ShellCard { meta, thumbnail }) => format!(
                "ShellCard(thumb={}, entries={}, type={})",
                thumbnail.is_some(),
                meta.folder_entries.len(),
                meta.type_name
            ),
            Some(PreviewPayload::Error(e)) => format!("Error({e})"),
            _ => "Loading".to_string(),
        }
    });

    close_preview();
    pump_pending_messages();

    let leaked = STATE.with(|s| {
        let st = s.borrow();
        !st.hwnd.0.is_null() || !st.cached_hbm.is_invalid() || st.payload.is_some()
    });
    if leaked {
        return Err("Peek resources leaked after close_preview()".to_string());
    }

    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn classify_preview_kind_handles_all_v2_formats() {
        assert_eq!(classify_preview_kind(Path::new("photo.PNG")), PreviewKind::Image);
        assert_eq!(classify_preview_kind(Path::new("clip.webp")), PreviewKind::Image);
        assert_eq!(classify_preview_kind(Path::new("manual.PDF")), PreviewKind::Pdf);
        assert_eq!(classify_preview_kind(Path::new("main.rs")), PreviewKind::Text);
        assert_eq!(classify_preview_kind(Path::new("config.toml")), PreviewKind::Text);
        assert_eq!(classify_preview_kind(Path::new("notes.log")), PreviewKind::Text);
        assert_eq!(classify_preview_kind(Path::new("README")), PreviewKind::Text);
        assert_eq!(classify_preview_kind(Path::new("movie.mp4")), PreviewKind::Media);
        assert_eq!(classify_preview_kind(Path::new("track.flac")), PreviewKind::Media);
        assert_eq!(
            classify_preview_kind(Path::new("archive.zip")),
            PreviewKind::ShellThumbnail
        );
    }

    #[test]
    fn natural_sort_orders_numbers_like_explorer() {
        let mut names = vec!["img10.png", "img2.png", "img1.png", "Img20.png", "img02.png"];
        names.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(names, vec!["img1.png", "img2.png", "img02.png", "img10.png", "Img20.png"]);
    }

    #[test]
    fn text_preview_truncates_large_files_and_decodes_utf16() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("runa_toys_peek_{nanos}.txt"));
        let big = "line\n\nline2\n".repeat(1000);
        fs::write(&path, &big).unwrap();

        let preview = read_text_preview(&path, 128).expect("should read text");
        assert!(preview.truncated);
        assert_eq!(preview.total_bytes, big.len() as u64);
        assert_eq!(preview.encoding, "UTF-8");
        let _ = fs::remove_file(&path);

        let mut utf16 = vec![0xFF, 0xFE];
        for ch in "Ola".encode_utf16() {
            utf16.extend_from_slice(&ch.to_le_bytes());
        }
        let (decoded, enc) = decode_text_bytes(&utf16);
        assert_eq!(decoded, "Ola");
        assert_eq!(enc, "UTF-16 LE");
    }

    #[test]
    fn explorer_and_desktop_focus_guards_never_hijack_typing_controls() {
        assert!(is_peek_host_window_class("CabinetWClass"));
        assert!(is_peek_host_window_class("ExploreWClass"));
        assert!(is_peek_host_window_class("Progman"));
        assert!(is_peek_host_window_class("WorkerW"));
        assert!(!is_peek_host_window_class("Notepad"));

        assert!(is_explorer_file_list_class("DirectUIHWND"));
        assert!(is_explorer_file_list_class("SysListView32"));
        assert!(!is_explorer_file_list_class("Edit"));

        assert!(is_editable_control_class("Edit"));
        assert!(is_editable_control_class("RichEdit20W"));
        assert!(is_editable_control_class("Windows.UI.Input.InputSite.WindowClass"));
        assert!(is_editable_control_class("Microsoft.UI.Content.DesktopChildSiteBridge"));
        assert!(!is_editable_control_class("DirectUIHWND"));
    }

    #[test]
    fn dynamic_window_size_caps_at_75_percent_including_portrait_monitor() {
        let portrait = VirtualRect::new(-2160, -386, 1440, 2520);
        let payload = PreviewPayload::Image {
            bitmap: ImageBitmap {
                width: 2000,
                height: 1000,
                orig_width: 4000,
                orig_height: 2000,
                bgra: Vec::new(),
            },
            size_label: "1.0 MB".to_string(),
            format_label: "PNG".to_string(),
        };
        let (w, h) = compute_dynamic_window_size(&payload, portrait);
        assert!(w <= (portrait.width as f32 * 0.75) as i32);
        assert!(h <= (portrait.height as f32 * 0.75) as i32);
        assert!(w > h);
    }

    #[test]
    fn format_helpers_produce_clean_labels() {
        assert_eq!(format_file_size(512), "512 B");
        assert_eq!(format_file_size(2048), "2.0 KB");
        assert_eq!(format_file_size(5 * 1024 * 1024), "5.00 MB");
        assert_eq!(format_duration_100ns(95 * 10_000_000), "01:35");
        assert_eq!(format_duration_100ns(3661 * 10_000_000), "01:01:01");
        assert_eq!(format_bitrate(320_000), "320 kbps");
        assert_eq!(format_bitrate(8_500_000), "8.5 Mbps");
    }
}
