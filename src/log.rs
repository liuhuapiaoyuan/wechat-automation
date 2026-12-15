//! Logging subsystem: mimics Python logging with a file + stderr handler.

use crate::json::Json;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Mutex, OnceLock};

pub const DEBUG: u8 = 10;
pub const INFO: u8 = 20;
pub const WARNING: u8 = 30;
pub const ERROR: u8 = 40;
pub const CRITICAL: u8 = 50;

static LEVEL: AtomicU8 = AtomicU8::new(INFO);
static TO_STDERR: AtomicBool = AtomicBool::new(true);

fn file_slot() -> &'static Mutex<Option<std::fs::File>> {
    static SLOT: OnceLock<Mutex<Option<std::fs::File>>> = OnceLock::new();
    SLOT.get_or_init(|| Mutex::new(None))
}

fn prefix_slot() -> &'static Mutex<String> {
    static SLOT: OnceLock<Mutex<String>> = OnceLock::new();
    SLOT.get_or_init(|| Mutex::new(String::new()))
}

fn lock_poison_free<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    match m.lock() {
        Ok(g) => g,
        Err(e) => e.into_inner(),
    }
}

pub fn level_from_name(name: &str) -> u8 {
    match name.trim().to_ascii_uppercase().as_str() {
        "DEBUG" => DEBUG,
        "INFO" => INFO,
        "WARNING" | "WARN" => WARNING,
        "ERROR" => ERROR,
        "CRITICAL" | "FATAL" => CRITICAL,
        _ => INFO,
    }
}

pub fn level_name(level: u8) -> &'static str {
    match level {
        DEBUG => "DEBUG",
        INFO => "INFO",
        WARNING => "WARNING",
        ERROR => "ERROR",
        CRITICAL => "CRITICAL",
        _ => "INFO",
    }
}

pub fn set_level(level: u8) {
    LEVEL.store(level, Ordering::Relaxed);
}

pub fn current_level() -> u8 {
    LEVEL.load(Ordering::Relaxed)
}

pub fn enabled(level: u8) -> bool {
    level >= current_level()
}

/// Injects an extra tag between the logger name and the level, e.g. " - [Monitor] - ".
pub fn set_format_prefix(prefix: &str) {
    *lock_poison_free(prefix_slot()) = prefix.to_string();
}

/// Installs the file handler. The directory of the path must already exist.
pub fn install_file_handler(path: &Path) -> Result<(), String> {
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|e| format!("{}: {}", path.display(), e))?;
    *lock_poison_free(file_slot()) = Some(file);
    Ok(())
}

pub fn set_console_enabled(enabled: bool) {
    TO_STDERR.store(enabled, Ordering::Relaxed);
}

pub fn timestamp() -> String {
    #[cfg(target_os = "linux")]
    let st = crate::platform::linux::time::local_time();
    #[cfg(not(target_os = "linux"))]
    let st = crate::win::local_time();
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02},{:03}",
        st.year, st.month, st.day, st.hour, st.minute, st.second, st.milliseconds
    )
}

pub fn format_line(level: u8, target: &str, message: &str) -> String {
    let prefix = lock_poison_free(prefix_slot()).clone();
    format!(
        "{} - {} - {}{} - {}",
        timestamp(),
        target,
        prefix,
        level_name(level),
        message
    )
}

pub fn log(level: u8, target: &str, message: &str) {
    if !enabled(level) {
        return;
    }
    let line = format_line(level, target, message);
    {
        let mut slot = lock_poison_free(file_slot());
        if let Some(file) = slot.as_mut() {
            let _ = file.write_all(line.as_bytes());
            let _ = file.write_all(b"\n");
            let _ = file.flush();
        }
    }
    if TO_STDERR.load(Ordering::Relaxed) {
        eprintln!("{}", line);
    }
}

pub fn log_json(level: u8, target: &str, message: &str, extra: &Json) {
    if !enabled(level) {
        return;
    }
    let mut text = message.to_string();
    if let Json::Obj(items) = extra {
        for (key, value) in items {
            text.push_str(" ");
            text.push_str(key);
            text.push('=');
            text.push_str(&value.dumps());
        }
    }
    log(level, target, &text);
}

pub fn debug(target: &str, message: &str) {
    log(DEBUG, target, message);
}

pub fn info(target: &str, message: &str) {
    log(INFO, target, message);
}

pub fn warning(target: &str, message: &str) {
    log(WARNING, target, message);
}

pub fn error(target: &str, message: &str) {
    log(ERROR, target, message);
}

#[macro_export]
macro_rules! log_debug {
    ($target:expr, $($arg:tt)*) => {
        $crate::log::log($crate::log::DEBUG, $target, &format!($($arg)*))
    };
}

#[macro_export]
macro_rules! log_info {
    ($target:expr, $($arg:tt)*) => {
        $crate::log::log($crate::log::INFO, $target, &format!($($arg)*))
    };
}

#[macro_export]
macro_rules! log_warn {
    ($target:expr, $($arg:tt)*) => {
        $crate::log::log($crate::log::WARNING, $target, &format!($($arg)*))
    };
}

#[macro_export]
macro_rules! log_error {
    ($target:expr, $($arg:tt)*) => {
        $crate::log::log($crate::log::ERROR, $target, &format!($($arg)*))
    };
}
