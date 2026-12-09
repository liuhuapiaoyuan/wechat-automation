//! 本地文件路径解析：展开 `~` / 环境变量，规范化并校验“可发送的文件”。
//!
//! 从 `wechat::Controller` 里提出来，因为这是纯路径逻辑：视觉后端只需要
//! “拿到绝对路径或一个结构化失败”，不应该为此构造一个 UIA 控制器。

use std::path::PathBuf;

use crate::send::result::SendResult;
use crate::util;

/// 把用户输入（可能是相对路径、带引号、带 `~` 或环境变量）解析成可直接发送的
/// 绝对文件路径。失败时返回带业务错误码的 `SendResult`，码表与历史实现一致：
/// `LOCAL_FILE_NOT_FOUND` / `LOCAL_FILE_INVALID`。
pub fn resolve_local_file(file_path: &str) -> Result<PathBuf, SendResult> {
    let expanded = util::expand_user(&util::expand_vars(util::strip_quotes(file_path)));
    let raw = PathBuf::from(&expanded);
    let absolute = if raw.is_absolute() {
        raw
    } else {
        util::current_dir().join(&raw)
    };
    let resolved = match std::fs::canonicalize(&absolute) {
        Ok(value) => value,
        Err(_) => absolute.clone(),
    };
    if !resolved.exists() {
        return Err(SendResult::fail(
            "LOCAL_FILE_NOT_FOUND",
            format!("本地文件不存在: {}", resolved.display()),
        ));
    }
    if !resolved.is_file() {
        return Err(SendResult::fail(
            "LOCAL_FILE_INVALID",
            format!("路径不是文件，暂不支持发送目录: {}", resolved.display()),
        ));
    }
    Ok(resolved)
}
