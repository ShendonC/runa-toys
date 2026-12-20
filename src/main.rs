#![windows_subsystem = "windows"]

mod always_on_top;
mod color_picker;
mod config;
mod log;
mod peek;
mod screen;
mod settings;
mod snip;
mod text_extractor;
mod theme;
mod tray;

use config::Config;
use screen::{
    get_process_working_set_bytes, get_virtual_screen_rect, hinstance, pump_pending_messages,
    shell_open_path, suppress_win_key_start_menu, VirtualRect,
};
use serde::Serialize;
use std::cell::RefCell;
use std::io::Write;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};
use tray::{
    TrayIcon, ID_EXIT, ID_LAUNCH_COLOR, ID_LAUNCH_OCR, ID_LAUNCH_SNIP_EDIT, ID_LAUNCH_SNIP_QUICK,
    ID_OPEN_CONFIG, ID_OPEN_LOG, ID_OPEN_SETTINGS, ID_TOGGLE_AOT, ID_TOGGLE_COLOR, ID_TOGGLE_OCR,
    ID_TOGGLE_PEEK, ID_TOGGLE_SNIP, ID_TOGGLE_SNIP_AUTOSAVE, ID_TOGGLE_SNIP_REPLACE, WM_TRAYICON,
};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, BOOL, ERROR_ALREADY_EXISTS, HANDLE, HWND, LPARAM, LRESULT, RECT,
    WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO,
};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::System::Console::{
    AttachConsole, GetStdHandle, ATTACH_PARENT_PROCESS, STD_OUTPUT_HANDLE,
};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::System::WinRT::{RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED};
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT,
    MOD_SHIFT, MOD_WIN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, FindWindowW, GetMessageW,
    PostMessageW, PostQuitMessage, RegisterClassExW, RegisterWindowMessageW, TranslateMessage, MSG,
    WM_COMMAND, WM_DESTROY, WM_HOTKEY, WM_LBUTTONUP, WM_RBUTTONUP, WNDCLASSEXW, WINDOW_EX_STYLE,
    WINDOW_STYLE,
};

const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
const HUB_CLASS: PCWSTR = w!("RunaToysHubWindow");
const MUTEX_NAME: PCWSTR = w!("Local\\RunaToysSingleInstance");

const HK_ALWAYS_ON_TOP: i32 = 1;
const HK_COLOR_PICKER: i32 = 2;
const HK_TEXT_EXTRACTOR: i32 = 3;
const HK_SNIP_QUICK: i32 = 4;
const HK_SNIP_EDIT: i32 = 5;

static TASKBAR_CREATED_MSG: OnceLock<u32> = OnceLock::new();

#[derive(Default)]
struct AppState {
    hwnd: HWND,
    config: Config,
    tray: Option<TrayIcon>,
    hotkey_warnings: Vec<String>,
}

thread_local! {
    static APP: RefCell<AppState> = RefCell::new(AppState::default());
}

#[derive(Serialize)]
struct MonitorInfoJson {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    work_x: i32,
    work_y: i32,
    work_width: i32,
    work_height: i32,
    is_primary: bool,
}

#[derive(Serialize)]
struct SelfTestReport {
    ok: bool,
    version: &'static str,
    dpi_awareness_v2: bool,
    single_instance_mutex_available: bool,
    another_instance_running: bool,
    virtual_screen: VirtualScreenJson,
    monitors: Vec<MonitorInfoJson>,
    has_negative_coordinates: bool,
    ocr_available: bool,
    ocr_language_tag: String,
    ocr_display_name: String,
    ocr_max_image_dimension: u32,
    working_set_bytes: u64,
    working_set_mb: f64,
    config_path: String,
    log_path: String,
    warnings: Vec<String>,
}

#[derive(Serialize)]
struct GuiStepResult {
    name: &'static str,
    ok: bool,
    detail: String,
}

#[derive(Serialize)]
struct GuiSelfTestReport {
    ok: bool,
    version: &'static str,
    steps: Vec<GuiStepResult>,
    baseline_ram_mb: f64,
    peak_ram_mb: f64,
    final_ram_mb: f64,
}

#[derive(Serialize)]
struct VirtualScreenJson {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

fn attach_console_if_unredirected() {
    unsafe {
        let stdout_handle = GetStdHandle(STD_OUTPUT_HANDLE).unwrap_or_default();
        if stdout_handle.is_invalid() {
            let _ = AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has_cli_flags = !args.is_empty();
    if has_cli_flags {
        attach_console_if_unredirected();
    }

    let dpi_ok = unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2).is_ok()
    };

    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("runa-toys {APP_VERSION}");
        let _ = std::io::stdout().flush();
        return;
    }

    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("runa-toys {APP_VERSION}");
        println!("Native Windows 11 replacement for PowerToys AlwaysOnTop, ColorPicker, TextExtractor, and Peek.");
        println!();
        println!("Usage:");
        println!("  runa-toys.exe                        Start tray utility");
        println!("  runa-toys.exe --snip                 Trigger quick screen capture on running instance");
        println!("  runa-toys.exe --snip-edit            Trigger capture with Quick Markup enabled");
        println!("  runa-toys.exe --self-test --json     Run non-interactive environment checks");
        println!("  runa-toys.exe --self-test-gui --json Run live Win32 GUI paint/destroy smoke test");
        println!("  runa-toys.exe --version              Print version");
        println!("  runa-toys.exe --help                 Print this help");
        let _ = std::io::stdout().flush();
        return;
    }

    if args.iter().any(|a| a == "--snip" || a == "--snip-edit") {
        let edit_mode = args.iter().any(|a| a == "--snip-edit");
        if let Ok(existing) = unsafe { FindWindowW(HUB_CLASS, None) } {
            if !existing.0.is_null() {
                let msg = if edit_mode {
                    peek::WM_APP_HOTKEY_SNIP_EDIT
                } else {
                    peek::WM_APP_HOTKEY_SNIP_QUICK
                };
                unsafe {
                    let _ = PostMessageW(existing, msg, WPARAM(0), LPARAM(0));
                }
                return;
            }
        }
        // Not running yet -> start daemon and immediately launch snip
    }

    if args.iter().any(|a| a == "--self-test-gui") {
        let as_json = args.iter().any(|a| a == "--json");
        let code = run_self_test_gui(as_json);
        let _ = std::io::stdout().flush();
        let _ = std::io::stderr().flush();
        std::process::exit(code);
    }

    if args.iter().any(|a| a == "--self-test") {
        let as_json = args.iter().any(|a| a == "--json");
        let code = run_self_test(dpi_ok, as_json);
        let _ = std::io::stdout().flush();
        let _ = std::io::stderr().flush();
        std::process::exit(code);
    }

    run_gui_app();
}

fn bytes_to_mb(bytes: u64) -> f64 {
    let mb = (bytes as f64) / (1024.0 * 1024.0);
    (mb * 100.0).round() / 100.0
}

fn run_self_test(dpi_ok: bool, as_json: bool) -> i32 {
    let mut warnings = Vec::new();

    let (mutex_ok, already_running) = unsafe {
        match CreateMutexW(None, false, MUTEX_NAME) {
            Ok(h) => {
                let exists = GetLastError() == ERROR_ALREADY_EXISTS;
                let _ = CloseHandle(h);
                (true, exists)
            }
            Err(e) => {
                warnings.push(format!("mutex check failed: {e}"));
                (false, false)
            }
        }
    };

    let vscreen = get_virtual_screen_rect();
    let monitors = enumerate_monitors();
    let has_negative = vscreen.x < 0
        || vscreen.y < 0
        || monitors.iter().any(|m| m.x < 0 || m.y < 0);

    unsafe {
        let _ = RoInitialize(RO_INIT_MULTITHREADED);
    }
    let (ocr_available, ocr_language_tag, ocr_display_name, ocr_max_dim) =
        match text_extractor::check_ocr_available() {
            Ok(info) => (
                info.available,
                info.language_tag,
                info.display_name,
                info.max_image_dimension,
            ),
            Err(e) => {
                warnings.push(e);
                (false, String::new(), String::new(), 0)
            }
        };
    unsafe {
        RoUninitialize();
    }

    let ws_bytes = get_process_working_set_bytes();
    let ok = dpi_ok && mutex_ok && !vscreen.is_empty() && ocr_available;

    let report = SelfTestReport {
        ok,
        version: APP_VERSION,
        dpi_awareness_v2: dpi_ok,
        single_instance_mutex_available: mutex_ok,
        another_instance_running: already_running,
        virtual_screen: VirtualScreenJson {
            x: vscreen.x,
            y: vscreen.y,
            width: vscreen.width,
            height: vscreen.height,
        },
        monitors,
        has_negative_coordinates: has_negative,
        ocr_available,
        ocr_language_tag,
        ocr_display_name,
        ocr_max_image_dimension: ocr_max_dim,
        working_set_bytes: ws_bytes,
        working_set_mb: bytes_to_mb(ws_bytes),
        config_path: Config::config_path().to_string_lossy().into_owned(),
        log_path: log::log_path().to_string_lossy().into_owned(),
        warnings,
    };

    if as_json {
        if let Ok(text) = serde_json::to_string_pretty(&report) {
            println!("{text}");
        }
    } else {
        println!(
            "runa-toys {} self-test: ok={} dpi_v2={} vscreen=({}, {}, {}x{}) ocr={} ({}) ram={:.2} MB",
            report.version,
            report.ok,
            report.dpi_awareness_v2,
            report.virtual_screen.x,
            report.virtual_screen.y,
            report.virtual_screen.width,
            report.virtual_screen.height,
            report.ocr_available,
            report.ocr_language_tag,
            report.working_set_mb
        );
    }

    if ok { 0 } else { 1 }
}

fn run_self_test_gui(as_json: bool) -> i32 {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }

    let baseline_ram = bytes_to_mb(get_process_working_set_bytes());
    let mut peak_ram = baseline_ram;
    let mut record_peak = || {
        let cur = bytes_to_mb(get_process_working_set_bytes());
        if cur > peak_ram {
            peak_ram = cur;
        }
    };

    // Register & create hidden hub window so WM_APP_PEEK_LOADED messages dispatch natively.
    unsafe {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(hub_wnd_proc),
            hInstance: hinstance(),
            lpszClassName: HUB_CLASS,
            ..Default::default()
        };
        let _ = RegisterClassExW(&wc);
    }
    let hub_hwnd = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            HUB_CLASS,
            w!("Runa Toys GUI SelfTest Hub"),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            HWND::default(),
            None,
            hinstance(),
            None,
        )
        .unwrap_or_default()
    };

    let mut steps = Vec::new();
    let push_step = |steps: &mut Vec<GuiStepResult>, name: &'static str, res: Result<String, String>| {
        match res {
            Ok(detail) => steps.push(GuiStepResult {
                name,
                ok: true,
                detail,
            }),
            Err(err) => steps.push(GuiStepResult {
                name,
                ok: false,
                detail: err,
            }),
        }
    };

    // 1. Regression test: DrawTextW on empty string + DT_END_ELLIPSIS
    push_step(
        &mut steps,
        "draw_text_empty_safe",
        screen::self_test_draw_text_empty_safe().map(|_| "DrawTextW empty+ellipsis safe".to_string()),
    );
    record_peak();

    // 2. AlwaysOnTop layered border create + paint + destroy
    push_step(
        &mut steps,
        "always_on_top_border",
        always_on_top::self_test_border_lifecycle()
            .map(|_| "Border overlay created, painted, destroyed".to_string()),
    );
    record_peak();

    // 3. ColorPicker loupe + inspector card create + paint + close_card (non-reentrant)
    push_step(
        &mut steps,
        "color_picker_loupe_and_card",
        color_picker::self_test_gui_lifecycle()
            .map(|_| "Loupe UpdateLayeredWindow + Inspector Card paint/destroy OK".to_string()),
    );
    record_peak();

    // 3b. Control Panel Settings HUD lifecycle
    push_step(
        &mut steps,
        "settings_control_panel_hud",
        settings::self_test_gui_lifecycle()
            .map(|_| "Control Panel HUD paint/destroy OK".to_string()),
    );
    record_peak();

    // Create temporary real PNG, TXT, and valid 1-page PDF assets for live Peek tests.
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp_dir = std::env::temp_dir().join(format!("runa_toys_gui_test_{nanos}"));
    let _ = std::fs::create_dir_all(&tmp_dir);

    let png_path = tmp_dir.join("sample.png");
    let txt_path = tmp_dir.join("sample.txt");
    let pdf_path = tmp_dir.join("sample.pdf");

    // 4. Peek PNG
    let png_res = (|| -> Result<String, String> {
        let mut img = image::RgbaImage::new(480, 270);
        for (x, y, px) in img.enumerate_pixels_mut() {
            *px = image::Rgba([(x % 256) as u8, (y % 256) as u8, 220, 255]);
        }
        img.save(&png_path)
            .map_err(|e| format!("failed to write temp PNG: {e}"))?;
        peek::self_test_preview_path(hub_hwnd, &png_path)
    })();
    push_step(&mut steps, "peek_png", png_res);
    record_peak();

    // 5. Peek TXT (with intentional empty lines to test DrawTextW safety!)
    let txt_res = (|| -> Result<String, String> {
        let sample_txt = "Runa Toys v0.2.0 Peek Text Test\n\nLine 3 after empty line\n\tIndented line\n";
        std::fs::write(&txt_path, sample_txt)
            .map_err(|e| format!("failed to write temp TXT: {e}"))?;
        peek::self_test_preview_path(hub_hwnd, &txt_path)
    })();
    push_step(&mut steps, "peek_txt", txt_res);
    record_peak();

    // 6. Peek PDF (valid minimal 1-page PDF rendered via native WinRT Windows::Data::Pdf::PdfDocument)
    let pdf_res = (|| -> Result<String, String> {
        let minimal_pdf = build_minimal_valid_pdf();
        std::fs::write(&pdf_path, &minimal_pdf)
            .map_err(|e| format!("failed to write temp PDF: {e}"))?;
        let summary = peek::self_test_preview_path(hub_hwnd, &pdf_path)?;
        if !summary.starts_with("Pdf(") {
            return Err(format!("Expected WinRT Pdf preview, got: {summary}"));
        }
        Ok(summary)
    })();
    push_step(&mut steps, "peek_pdf", pdf_res);
    record_peak();

    // 7. Peek real Folder
    let folder_target = if tmp_dir.is_dir() {
        tmp_dir.clone()
    } else {
        std::env::temp_dir()
    };
    let folder_res = peek::self_test_preview_path(hub_hwnd, &folder_target);
    push_step(&mut steps, "peek_folder", folder_res);
    record_peak();

    // 8. Snip tiny-skia vector markup + PNG/DIB encode + Pin window lifecycle
    push_step(&mut steps, "snip_markup_and_pin", snip::self_test_gui_lifecycle());
    record_peak();

    // Teardown
    let _ = std::fs::remove_dir_all(&tmp_dir);
    if !hub_hwnd.0.is_null() {
        unsafe {
            let _ = DestroyWindow(hub_hwnd);
        }
        pump_pending_messages();
    }
    unsafe {
        CoUninitialize();
    }

    let final_ram = bytes_to_mb(get_process_working_set_bytes());
    let ok = steps.iter().all(|s| s.ok);

    let report = GuiSelfTestReport {
        ok,
        version: APP_VERSION,
        steps,
        baseline_ram_mb: baseline_ram,
        peak_ram_mb: peak_ram,
        final_ram_mb: final_ram,
    };

    if as_json {
        if let Ok(text) = serde_json::to_string_pretty(&report) {
            println!("{text}");
        }
    } else {
        println!(
            "runa-toys {} self-test-gui: ok={} ram={:.2} MB (peak {:.2} MB)",
            report.version, report.ok, report.final_ram_mb, report.peak_ram_mb
        );
        for s in &report.steps {
            println!("  [{}] {}: {}", if s.ok { "OK" } else { "FAIL" }, s.name, s.detail);
        }
    }

    if ok { 0 } else { 1 }
}

fn build_minimal_valid_pdf() -> Vec<u8> {
    let mut pdf = Vec::new();
    pdf.extend_from_slice(b"%PDF-1.4\n");
    let mut offsets = Vec::new();

    let objs: [&[u8]; 4] = [
        b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n",
        b"2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n",
        b"3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Contents 4 0 R >>\nendobj\n",
        b"4 0 obj\n<< /Length 28 >>\nstream\n0.2 0.6 0.9 rg 20 20 260 160 re f\nendstream\nendobj\n",
    ];

    for obj in objs {
        offsets.push(pdf.len());
        pdf.extend_from_slice(obj);
    }

    let xref_pos = pdf.len();
    pdf.extend_from_slice(b"xref\n0 5\n0000000000 65535 f \n");
    for off in offsets {
        pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!("trailer\n<< /Size 5 /Root 1 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n").as_bytes(),
    );
    pdf
}

fn enumerate_monitors() -> Vec<MonitorInfoJson> {
    let mut list: Vec<MonitorInfoJson> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(
            HDC::default(),
            None,
            Some(monitor_enum_proc),
            LPARAM(&mut list as *mut Vec<MonitorInfoJson> as isize),
        );
    }
    list
}

unsafe extern "system" fn monitor_enum_proc(
    hmon: HMONITOR,
    _hdc: HDC,
    _rect: *mut RECT,
    data: LPARAM,
) -> BOOL {
    match catch_unwind(AssertUnwindSafe(|| {
        if data.0 == 0 {
            return BOOL(1);
        }
        let list = &mut *(data.0 as *mut Vec<MonitorInfoJson>);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(hmon, &mut mi).as_bool() {
            let m = VirtualRect::from_rect(mi.rcMonitor);
            let w = VirtualRect::from_rect(mi.rcWork);
            list.push(MonitorInfoJson {
                x: m.x,
                y: m.y,
                width: m.width,
                height: m.height,
                work_x: w.x,
                work_y: w.y,
                work_width: w.width,
                work_height: w.height,
                is_primary: (mi.dwFlags & 1) != 0,
            });
        }
        BOOL(1)
    })) {
        Ok(b) => b,
        Err(p) => {
            log::log_caught_panic("main::monitor_enum_proc", p.as_ref());
            BOOL(1)
        }
    }
}

fn run_gui_app() {
    let mutex_handle: HANDLE = unsafe {
        match CreateMutexW(None, false, MUTEX_NAME) {
            Ok(h) => {
                if GetLastError() == ERROR_ALREADY_EXISTS {
                    let _ = CloseHandle(h);
                    return;
                }
                h
            }
            Err(_) => return,
        }
    };

    log::init_fresh(APP_VERSION);

    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }

    let tb_msg = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
    let _ = TASKBAR_CREATED_MSG.set(tb_msg);

    unsafe {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(hub_wnd_proc),
            hInstance: hinstance(),
            lpszClassName: HUB_CLASS,
            ..Default::default()
        };
        let _ = RegisterClassExW(&wc);
    }

    let hwnd = unsafe {
        match CreateWindowExW(
            WINDOW_EX_STYLE(0),
            HUB_CLASS,
            w!("Runa Toys Hub"),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            HWND::default(),
            None,
            hinstance(),
            None,
        ) {
            Ok(h) => h,
            Err(e) => {
                log::error(&format!("Hub CreateWindowExW failed: {e}"));
                CoUninitialize();
                let _ = CloseHandle(mutex_handle);
                return;
            }
        }
    };

    let cfg = Config::load();
    if let Err(e) = cfg.save() {
        log::warn(&format!("Config save failed: {e}"));
    }
    log::info(&format!(
        "Config loaded (v{}): aot={} color={} ocr={} peek={} snip={} snip_replace={}",
        cfg.config_version,
        cfg.always_on_top_enabled,
        cfg.color_picker_enabled,
        cfg.text_extractor_enabled,
        cfg.peek_enabled,
        cfg.snip_enabled,
        cfg.snip_replace_printscreen
    ));

    let tray = match TrayIcon::new(hwnd) {
        Ok(t) => Some(t),
        Err(e) => {
            log::error(&format!("TrayIcon::new failed: {e}"));
            None
        }
    };

    APP.with(|a| {
        let mut st = a.borrow_mut();
        st.hwnd = hwnd;
        st.config = cfg;
        st.tray = tray;
    });

    sync_registrations(hwnd);

    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    always_on_top::cleanup_all();
    color_picker::cleanup_all();
    text_extractor::cancel();
    peek::cleanup_all();
    snip::cleanup_all();
    settings::close_if_open();

    let (hub, tray_drop) = APP.with(|a| {
        let mut st = a.borrow_mut();
        (st.hwnd, st.tray.take())
    });
    unregister_all_hotkeys(hub);
    drop(tray_drop);

    log::info("runa-toys exiting cleanly");
    unsafe {
        CoUninitialize();
        let _ = CloseHandle(mutex_handle);
    }
}

fn unregister_all_hotkeys(hwnd: HWND) {
    if hwnd.0.is_null() {
        return;
    }
    unsafe {
        let _ = UnregisterHotKey(hwnd, HK_ALWAYS_ON_TOP);
        let _ = UnregisterHotKey(hwnd, HK_COLOR_PICKER);
        let _ = UnregisterHotKey(hwnd, HK_TEXT_EXTRACTOR);
        let _ = UnregisterHotKey(hwnd, HK_SNIP_QUICK);
        let _ = UnregisterHotKey(hwnd, HK_SNIP_EDIT);
    }
}

fn sync_registrations(hwnd: HWND) {
    unregister_all_hotkeys(hwnd);

    let cfg = APP.with(|a| a.borrow().config.clone());
    let mut warnings = Vec::new();
    let mut ll_aot = false;
    let mut ll_color = false;
    let mut ll_ocr = false;

    if cfg.always_on_top_enabled {
        match try_register_hotkey(
            hwnd,
            HK_ALWAYS_ON_TOP,
            MOD_WIN | MOD_CONTROL | MOD_NOREPEAT,
            b'T' as u32,
        ) {
            Ok(()) => log::info("RegisterHotKey AlwaysOnTop (Win+Ctrl+T): OK"),
            Err(code) => {
                ll_aot = true;
                log::warn(&format!(
                    "RegisterHotKey AlwaysOnTop (Win+Ctrl+T): ERR={code} -> WH_KEYBOARD_LL fallback requested"
                ));
            }
        }
    } else {
        log::info("RegisterHotKey AlwaysOnTop (Win+Ctrl+T): disabled");
        always_on_top::cleanup_all();
    }

    if cfg.color_picker_enabled {
        match try_register_hotkey(
            hwnd,
            HK_COLOR_PICKER,
            MOD_WIN | MOD_SHIFT | MOD_NOREPEAT,
            b'C' as u32,
        ) {
            Ok(()) => log::info("RegisterHotKey ColorPicker (Win+Shift+C): OK"),
            Err(code) => {
                ll_color = true;
                log::warn(&format!(
                    "RegisterHotKey ColorPicker (Win+Shift+C): ERR={code} -> WH_KEYBOARD_LL fallback requested"
                ));
            }
        }
    } else {
        log::info("RegisterHotKey ColorPicker (Win+Shift+C): disabled");
        color_picker::cleanup_all();
    }

    if cfg.text_extractor_enabled {
        match try_register_hotkey(
            hwnd,
            HK_TEXT_EXTRACTOR,
            MOD_WIN | MOD_SHIFT | MOD_NOREPEAT,
            b'T' as u32,
        ) {
            Ok(()) => log::info("RegisterHotKey TextExtractor (Win+Shift+T): OK"),
            Err(code) => {
                ll_ocr = true;
                log::warn(&format!(
                    "RegisterHotKey TextExtractor (Win+Shift+T): ERR={code} -> WH_KEYBOARD_LL fallback requested"
                ));
            }
        }
    } else {
        log::info("RegisterHotKey TextExtractor (Win+Shift+T): disabled (Windows native preserved)");
        text_extractor::cancel();
    }

    if !cfg.peek_enabled {
        peek::close_preview();
    }

    if cfg.snip_enabled {
        match try_register_hotkey(
            hwnd,
            HK_SNIP_QUICK,
            MOD_CONTROL | MOD_ALT | MOD_NOREPEAT,
            b'S' as u32,
        ) {
            Ok(()) => log::info("RegisterHotKey Snip Quick (Ctrl+Alt+S): OK"),
            Err(code) => {
                log::warn(&format!("RegisterHotKey Snip Quick (Ctrl+Alt+S): ERR={code}"));
                warnings.push("Snip Quick (Ctrl+Alt+S) unavailable".to_string());
            }
        }
        match try_register_hotkey(
            hwnd,
            HK_SNIP_EDIT,
            MOD_CONTROL | MOD_ALT | MOD_SHIFT | MOD_NOREPEAT,
            b'S' as u32,
        ) {
            Ok(()) => log::info("RegisterHotKey Snip Markup (Ctrl+Alt+Shift+S): OK"),
            Err(code) => {
                log::warn(&format!("RegisterHotKey Snip Markup (Ctrl+Alt+Shift+S): ERR={code}"));
                warnings.push("Snip Markup (Ctrl+Alt+Shift+S) unavailable".to_string());
            }
        }
    } else {
        log::info("RegisterHotKey Snip: disabled");
        snip::cancel();
    }

    let ll_snip_replace = cfg.snip_enabled && cfg.snip_replace_printscreen;
    let hook_active = peek::configure_global_hook(
        hwnd,
        cfg.peek_enabled,
        ll_aot,
        ll_color,
        ll_ocr,
        ll_snip_replace,
    );
    if cfg.peek_enabled || ll_aot || ll_color || ll_ocr || ll_snip_replace {
        if hook_active {
            log::info(&format!(
                "WH_KEYBOARD_LL hook ACTIVE (peek={} ll_aot={} ll_color={} ll_ocr={} ll_snip_replace={})",
                cfg.peek_enabled, ll_aot, ll_color, ll_ocr, ll_snip_replace
            ));
        } else {
            if ll_aot {
                warnings.push("AlwaysOnTop (Win+Ctrl+T) unavailable".to_string());
            }
            if ll_color {
                warnings.push("ColorPicker (Win+Shift+C) unavailable".to_string());
            }
            if ll_ocr {
                warnings.push("TextExtractor (Win+Shift+T) unavailable".to_string());
            }
            if cfg.peek_enabled {
                warnings.push("Peek keyboard hook failed".to_string());
            }
        }
    } else {
        log::info("WH_KEYBOARD_LL hook inactive (no listeners needed)");
    }

    APP.with(|a| {
        a.borrow_mut().hotkey_warnings = warnings;
    });
}

fn try_register_hotkey(hwnd: HWND, id: i32, mods: HOT_KEY_MODIFIERS, vk: u32) -> Result<(), u32> {
    let res = unsafe { RegisterHotKey(hwnd, id, mods, vk) };
    match res {
        Ok(()) => Ok(()),
        Err(e) => {
            let win32 = unsafe { GetLastError().0 };
            let code = if win32 != 0 {
                win32
            } else {
                (e.code().0 as u32) & 0xFFFF
            };
            Err(code)
        }
    }
}

unsafe extern "system" fn hub_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match catch_unwind(AssertUnwindSafe(|| {
        hub_wnd_proc_inner(hwnd, msg, wparam, lparam)
    })) {
        Ok(r) => r,
        Err(p) => {
            log::log_caught_panic("main::hub_wnd_proc", p.as_ref());
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
    }
}

unsafe fn hub_wnd_proc_inner(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if let Some(&tb_msg) = TASKBAR_CREATED_MSG.get() {
        if tb_msg != 0 && msg == tb_msg {
            APP.with(|a| {
                if let Some(tray) = a.borrow().tray.as_ref() {
                    let _ = tray.add();
                }
            });
            return LRESULT(0);
        }
    }

    match msg {
        WM_HOTKEY => {
            let id = wparam.0 as i32;
            match id {
                HK_ALWAYS_ON_TOP => {
                    let cfg = APP.with(|a| a.borrow().config.clone());
                    if cfg.always_on_top_enabled {
                        always_on_top::toggle_foreground(&cfg);
                    }
                }
                HK_COLOR_PICKER => {
                    let enabled = APP.with(|a| a.borrow().config.color_picker_enabled);
                    if enabled {
                        color_picker::start(hwnd);
                    }
                }
                HK_TEXT_EXTRACTOR => {
                    let enabled = APP.with(|a| a.borrow().config.text_extractor_enabled);
                    if enabled {
                        text_extractor::start(hwnd);
                    }
                }
                HK_SNIP_QUICK => {
                    launch_snip_from_hub(hwnd, None);
                }
                HK_SNIP_EDIT => {
                    launch_snip_from_hub(hwnd, Some(true));
                }
                _ => {}
            }
            LRESULT(0)
        }
        peek::WM_APP_HOTKEY_AOT => {
            suppress_win_key_start_menu();
            let cfg = APP.with(|a| a.borrow().config.clone());
            if cfg.always_on_top_enabled {
                always_on_top::toggle_foreground(&cfg);
            }
            LRESULT(0)
        }
        peek::WM_APP_HOTKEY_COLOR => {
            suppress_win_key_start_menu();
            let enabled = APP.with(|a| a.borrow().config.color_picker_enabled);
            if enabled {
                color_picker::start(hwnd);
            }
            LRESULT(0)
        }
        peek::WM_APP_HOTKEY_OCR => {
            suppress_win_key_start_menu();
            let enabled = APP.with(|a| a.borrow().config.text_extractor_enabled);
            if enabled {
                text_extractor::start(hwnd);
            }
            LRESULT(0)
        }
        peek::WM_APP_HOTKEY_SNIP_QUICK => {
            launch_snip_from_hub(hwnd, Some(false));
            LRESULT(0)
        }
        peek::WM_APP_HOTKEY_SNIP_EDIT => {
            suppress_win_key_start_menu();
            launch_snip_from_hub(hwnd, Some(true));
            LRESULT(0)
        }
        snip::WM_APP_SNIP_TO_COLOR => {
            color_picker::start(hwnd);
            LRESULT(0)
        }
        snip::WM_APP_SNIP_TO_OCR => {
            text_extractor::start(hwnd);
            LRESULT(0)
        }
        snip::WM_APP_SNIP_MARKUP_CHANGED => {
            let enabled = wparam.0 != 0;
            APP.with(|a| {
                let mut st = a.borrow_mut();
                st.config.snip_quick_markup_default = enabled;
                let _ = st.config.save();
            });
            LRESULT(0)
        }
        color_picker::WM_APP_COLOR_MOVE => {
            color_picker::handle_move();
            LRESULT(0)
        }
        color_picker::WM_APP_COLOR_PICK => {
            if let Some((rgb, hex, cx, cy)) = color_picker::complete_pick() {
                let recent = APP.with(|a| {
                    let mut st = a.borrow_mut();
                    st.config.add_recent_color(&hex);
                    let _ = st.config.save();
                    st.config.recent_colors.clone()
                });
                color_picker::open_inspector_card(rgb, recent, cx, cy);
            }
            LRESULT(0)
        }
        color_picker::WM_APP_COLOR_CANCEL => {
            color_picker::cancel();
            LRESULT(0)
        }
        color_picker::WM_APP_COLOR_ZOOM => {
            let delta = if wparam.0 != 0 { 1 } else { -1 };
            color_picker::handle_zoom(delta);
            LRESULT(0)
        }
        color_picker::WM_APP_COLOR_REPICK => {
            color_picker::start(hwnd);
            LRESULT(0)
        }
        settings::WM_APP_OPEN_SETTINGS => {
            let (cfg, warnings) = APP.with(|a| {
                let st = a.borrow();
                (st.config.clone(), st.hotkey_warnings.clone())
            });
            settings::open_or_focus(hwnd, &cfg, &warnings, always_on_top::pinned_count());
            LRESULT(0)
        }
        settings::WM_APP_SETTINGS_CHANGED => {
            let updated = settings::take_updated_config();
            APP.with(|a| {
                a.borrow_mut().config = updated.clone();
            });
            sync_registrations(hwnd);
            always_on_top::refresh_all_overlays(&updated);
            LRESULT(0)
        }
        settings::WM_APP_LAUNCH_COLOR => {
            color_picker::start(hwnd);
            LRESULT(0)
        }
        settings::WM_APP_LAUNCH_OCR => {
            text_extractor::start(hwnd);
            LRESULT(0)
        }
        text_extractor::WM_APP_OCR_DONE => {
            text_extractor::handle_ocr_done();
            LRESULT(0)
        }
        peek::WM_APP_PEEK_TRIGGER => {
            let enabled = APP.with(|a| a.borrow().config.peek_enabled);
            if enabled {
                let fg = HWND(wparam.0 as *mut _);
                peek::trigger_for_explorer(fg);
            }
            LRESULT(0)
        }
        peek::WM_APP_PEEK_CLOSE => {
            peek::close_preview();
            LRESULT(0)
        }
        peek::WM_APP_PEEK_LOADED => {
            peek::handle_loaded(wparam.0 as u64);
            LRESULT(0)
        }
        WM_TRAYICON => {
            let mouse_msg = lparam.0 as u32;
            if mouse_msg == WM_RBUTTONUP {
                let (cfg, warnings) = APP.with(|a| {
                    let st = a.borrow();
                    (st.config.clone(), st.hotkey_warnings.clone())
                });
                let pinned = always_on_top::pinned_count();
                // Show context menu WITHOUT holding any APP RefCell borrow!
                tray::show_context_menu(hwnd, &cfg, &warnings, pinned);
            } else if mouse_msg == WM_LBUTTONUP {
                let (cfg, warnings) = APP.with(|a| {
                    let st = a.borrow();
                    (st.config.clone(), st.hotkey_warnings.clone())
                });
                let pinned = always_on_top::pinned_count();
                settings::open_or_focus(hwnd, &cfg, &warnings, pinned);
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let cmd = wparam.0 & 0xFFFF;
            match cmd {
                ID_OPEN_SETTINGS => {
                    let (cfg, warnings) = APP.with(|a| {
                        let st = a.borrow();
                        (st.config.clone(), st.hotkey_warnings.clone())
                    });
                    settings::open_or_focus(hwnd, &cfg, &warnings, always_on_top::pinned_count());
                }
                ID_LAUNCH_COLOR => {
                    color_picker::start(hwnd);
                }
                ID_LAUNCH_OCR => {
                    text_extractor::start(hwnd);
                }
                ID_LAUNCH_SNIP_QUICK => {
                    launch_snip_from_hub(hwnd, Some(false));
                }
                ID_LAUNCH_SNIP_EDIT => {
                    launch_snip_from_hub(hwnd, Some(true));
                }
                ID_TOGGLE_SNIP => {
                    let cfg = APP.with(|a| {
                        let mut st = a.borrow_mut();
                        st.config.snip_enabled = !st.config.snip_enabled;
                        let _ = st.config.save();
                        st.config.clone()
                    });
                    sync_registrations(hwnd);
                    let warnings = APP.with(|a| a.borrow().hotkey_warnings.clone());
                    settings::sync_external_state(&cfg, &warnings, always_on_top::pinned_count());
                }
                ID_TOGGLE_SNIP_REPLACE => {
                    let cfg = APP.with(|a| {
                        let mut st = a.borrow_mut();
                        st.config.snip_replace_printscreen = !st.config.snip_replace_printscreen;
                        let _ = st.config.save();
                        st.config.clone()
                    });
                    sync_registrations(hwnd);
                    let warnings = APP.with(|a| a.borrow().hotkey_warnings.clone());
                    settings::sync_external_state(&cfg, &warnings, always_on_top::pinned_count());
                }
                ID_TOGGLE_SNIP_AUTOSAVE => {
                    let cfg = APP.with(|a| {
                        let mut st = a.borrow_mut();
                        st.config.snip_auto_save = !st.config.snip_auto_save;
                        let _ = st.config.save();
                        st.config.clone()
                    });
                    let warnings = APP.with(|a| a.borrow().hotkey_warnings.clone());
                    settings::sync_external_state(&cfg, &warnings, always_on_top::pinned_count());
                }
                ID_TOGGLE_AOT => {
                    let cfg = APP.with(|a| {
                        let mut st = a.borrow_mut();
                        st.config.always_on_top_enabled = !st.config.always_on_top_enabled;
                        let _ = st.config.save();
                        st.config.clone()
                    });
                    sync_registrations(hwnd);
                    let warnings = APP.with(|a| a.borrow().hotkey_warnings.clone());
                    settings::sync_external_state(&cfg, &warnings, always_on_top::pinned_count());
                }
                ID_TOGGLE_COLOR => {
                    let cfg = APP.with(|a| {
                        let mut st = a.borrow_mut();
                        st.config.color_picker_enabled = !st.config.color_picker_enabled;
                        let _ = st.config.save();
                        st.config.clone()
                    });
                    sync_registrations(hwnd);
                    let warnings = APP.with(|a| a.borrow().hotkey_warnings.clone());
                    settings::sync_external_state(&cfg, &warnings, always_on_top::pinned_count());
                }
                ID_TOGGLE_OCR => {
                    let cfg = APP.with(|a| {
                        let mut st = a.borrow_mut();
                        st.config.text_extractor_enabled = !st.config.text_extractor_enabled;
                        let _ = st.config.save();
                        st.config.clone()
                    });
                    sync_registrations(hwnd);
                    let warnings = APP.with(|a| a.borrow().hotkey_warnings.clone());
                    settings::sync_external_state(&cfg, &warnings, always_on_top::pinned_count());
                }
                ID_TOGGLE_PEEK => {
                    let cfg = APP.with(|a| {
                        let mut st = a.borrow_mut();
                        st.config.peek_enabled = !st.config.peek_enabled;
                        let _ = st.config.save();
                        st.config.clone()
                    });
                    sync_registrations(hwnd);
                    let warnings = APP.with(|a| a.borrow().hotkey_warnings.clone());
                    settings::sync_external_state(&cfg, &warnings, always_on_top::pinned_count());
                }
                ID_OPEN_CONFIG => {
                    let cfg = APP.with(|a| a.borrow().config.clone());
                    cfg.open_in_editor();
                }
                ID_OPEN_LOG => {
                    let lp = log::log_path();
                    if lp.exists() {
                        shell_open_path(&lp);
                    }
                }
                ID_EXIT => {
                    let _ = DestroyWindow(hwnd);
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn launch_snip_from_hub(hwnd: HWND, quick_markup_override: Option<bool>) {
    let cfg = APP.with(|a| a.borrow().config.clone());
    if !cfg.snip_enabled {
        return;
    }
    let save_dir = if cfg.snip_save_dir.trim().is_empty() {
        None
    } else {
        Some(PathBuf::from(cfg.snip_save_dir.trim()))
    };
    snip::start(
        hwnd,
        snip::SnipLaunchOptions {
            quick_markup: quick_markup_override.unwrap_or(cfg.snip_quick_markup_default),
            auto_save: cfg.snip_auto_save,
            save_dir,
        },
    );
}
