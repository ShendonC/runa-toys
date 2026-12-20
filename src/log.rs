use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use windows::Win32::System::SystemInformation::GetLocalTime;

const MAX_LOG_BYTES: usize = 60 * 1024;

struct LogState {
    enabled: bool,
    bytes_written: usize,
    capped_notified: bool,
}

static LOG_STATE: OnceLock<Mutex<LogState>> = OnceLock::new();

fn state() -> &'static Mutex<LogState> {
    LOG_STATE.get_or_init(|| {
        Mutex::new(LogState {
            enabled: false,
            bytes_written: 0,
            capped_notified: false,
        })
    })
}

pub fn log_path() -> PathBuf {
    if let Ok(appdata) = std::env::var("APPDATA") {
        PathBuf::from(appdata).join("runa-toys").join("runa-toys.log")
    } else {
        PathBuf::from("runa-toys.log")
    }
}

pub fn init_fresh(version: &str) {
    let path = log_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }

    let pid = std::process::id();
    let header = format!(
        "[{}] INFO  runa-toys v{} starting (pid={})\n",
        timestamp_str(),
        version,
        pid
    );

    if let Ok(mut guard) = state().lock() {
        guard.enabled = true;
        guard.bytes_written = 0;
        guard.capped_notified = false;
        if let Ok(mut file) = fs::File::create(&path) {
            let _ = file.write_all(header.as_bytes());
            guard.bytes_written = header.len();
        }
    }
}

pub fn info(msg: &str) {
    write_line("INFO ", msg);
}

pub fn warn(msg: &str) {
    write_line("WARN ", msg);
}

pub fn error(msg: &str) {
    write_line("ERROR", msg);
}

pub fn log_caught_panic(location: &str, payload: &(dyn std::any::Any + Send)) {
    let detail = if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "non-string panic payload".to_string()
    };
    error(&format!("Caught panic in {location}: {detail}"));
}

fn write_line(level: &str, msg: &str) {
    let Ok(mut guard) = state().lock() else {
        return;
    };
    if !guard.enabled {
        return;
    }
    if guard.bytes_written >= MAX_LOG_BYTES {
        if !guard.capped_notified {
            guard.capped_notified = true;
            let notice = format!(
                "[{}] WARN  log size cap ({} KB) reached; suppressing further entries\n",
                timestamp_str(),
                MAX_LOG_BYTES / 1024
            );
            if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(log_path()) {
                let _ = file.write_all(notice.as_bytes());
            }
        }
        return;
    }

    let line = format!("[{}] {} {}\n", timestamp_str(), level, msg);
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(log_path()) {
        if file.write_all(line.as_bytes()).is_ok() {
            guard.bytes_written += line.len();
        }
    }
}

fn timestamp_str() -> String {
    let st = unsafe { GetLocalTime() };
    format!("{:02}:{:02}:{:02}", st.wHour, st.wMinute, st.wSecond)
}
