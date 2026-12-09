//! `mcp.*` 配置读取：把键名和默认值收在一处，工具实现不直接拼键路径。
//!
//! 所有读取都走 `config::load()`，文件缺失/格式错误时回落到内置默认值，
//! 不让诊断类工具因为配置问题整体失败。

use crate::config;
use crate::json::Json;

/// 发送锁默认等待上限（毫秒）。
pub const DEFAULT_LOCK_TIMEOUT_MS: u32 = 120_000;

fn at(keys: &[&str]) -> Option<Json> {
    config::load().ok().and_then(|cfg| cfg.at(keys).cloned())
}

pub fn send_lock_timeout_ms() -> u32 {
    at(&["mcp", "send", "lock_timeout_ms"])
        .and_then(|value| value.as_i64())
        .filter(|value| *value > 0)
        .unwrap_or(DEFAULT_LOCK_TIMEOUT_MS as i64) as u32
}

pub fn send_require_confirm() -> bool {
    at(&["mcp", "send", "require_confirm"])
        .and_then(|value| value.as_bool())
        .unwrap_or(false)
}

/// 发送后端偏好（`auto` / `uia` / `visual`），未配置时为 `None`。
pub fn send_mode() -> Option<String> {
    at(&["mcp", "send", "mode"]).and_then(|value| value.as_str().map(|text| text.to_string()))
}

/// 本地库密钥缺失时是否自动提取一次。
pub fn db_auto_extract() -> bool {
    at(&["mcp", "db", "auto_extract"])
        .and_then(|value| value.as_bool())
        .unwrap_or(true)
}

/// 配置文件路径（可能不存在）。
pub fn config_path() -> String {
    match config::load() {
        Ok(cfg) => cfg.path.to_string_lossy().to_string(),
        Err(_) => String::new(),
    }
}
