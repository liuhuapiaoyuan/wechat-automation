//! 工具参数读取：统一做缺省值/裁剪，避免每个 handler 重复写取值逻辑。

use crate::json::Json;

pub(super) fn int_arg(args: &Json, key: &str, default: i64, min: i64, max: i64) -> i64 {
    args.get(key)
        .and_then(|value| value.as_i64())
        .unwrap_or(default)
        .clamp(min, max)
}

pub(super) fn str_arg(args: &Json, key: &str) -> String {
    args.get(key)
        .and_then(|value| value.as_str())
        .unwrap_or("")
        .trim()
        .to_string()
}

pub(super) fn bool_arg(args: &Json, key: &str) -> bool {
    args.get(key)
        .and_then(|value| value.as_bool())
        .unwrap_or(false)
}
