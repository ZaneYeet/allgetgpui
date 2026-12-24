//! Lightweight, bounded rotating file logger at `%LOCALAPPDATA%\Parcel\parcel.log`.
//!
//! Keeps zero in-memory buffer and rotates at 512 KiB so diagnostic logs never eat RAM or disk.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_LOG_BYTES: u64 = 512 * 1024;
static LOG_LOCK: Mutex<()> = Mutex::new(());

/// Return `%LOCALAPPDATA%\allgetgpui\allgetgpui.log`.
#[must_use]
pub fn log_path() -> Option<PathBuf> {
    dirs::data_local_dir().map(|dir| dir.join("allgetgpui").join("allgetgpui.log"))
}

/// Append a single timestamped line to `parcel.log`, rotating automatically when full.
pub fn log(level: &str, message: &str) {
    let Some(path) = log_path() else { return };
    let Ok(_guard) = LOG_LOCK.lock() else { return };

    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }

    if let Ok(meta) = fs::metadata(&path)
        && meta.len() >= MAX_LOG_BYTES
    {
        let backup = path.with_extension("log.1");
        let _ = fs::remove_file(&backup);
        let _ = fs::rename(&path, &backup);
    }

    let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&path) else {
        return;
    };

    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let pid = std::process::id();
    let _ = writeln!(file, "[{secs}] [pid={pid}] [{level}] {message}");
}

pub fn info(message: &str) {
    log("INFO", message);
}

pub fn warn(message: &str) {
    log("WARN", message);
}

pub fn error(message: &str) {
    log("ERROR", message);
}
