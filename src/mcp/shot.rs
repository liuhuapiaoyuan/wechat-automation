//! `wechat_screenshot`：把微信窗口截图交给宿主的多模态模型。
//!
//! 工具不做任何识别：只负责截图、裁区域、落盘，返回 PNG 路径和窗口矩形。
//! 宿主自己看图上（或被 `wechat_send_*` 失败时附带的 screenshot）确定目标会话
//! 那一行的位置，再把窗口内坐标用 `point:{x,y}` 传给发送工具即可完成定位。

use crate::json::Json;
use crate::mcp::outcome::{code, ToolOutcome};
use crate::shot;

/// `wechat_screenshot`
pub fn tool_screenshot(args: &Json) -> ToolOutcome {
    let search = args
        .get("search")
        .and_then(|value| value.as_str())
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty());
    let region = match parse_region(args) {
        Ok(region) => region,
        Err(err) => return ToolOutcome::fail(code::INVALID_ARGUMENT, &err),
    };
    match shot::capture(search.as_deref(), region) {
        Ok(shot) => ToolOutcome::ok(shot.to_json()),
        Err(err) => ToolOutcome::fail("SCREENSHOT_FAILED", &err),
    }
}

/// 解析 `region`：`{"x":..,"y":..,"width":..,"height":..}`（窗口内像素）。
fn parse_region(args: &Json) -> Result<Option<(i32, i32, i32, i32)>, String> {
    let value = match args.get("region") {
        Some(value) => value,
        None => return Ok(None),
    };
    let x = value.get("x").and_then(|item| item.as_i64());
    let y = value.get("y").and_then(|item| item.as_i64());
    let width = value.get("width").and_then(|item| item.as_i64());
    let height = value.get("height").and_then(|item| item.as_i64());
    match (x, y, width, height) {
        (Some(x), Some(y), Some(width), Some(height)) => {
            Ok(Some((x as i32, y as i32, width as i32, height as i32)))
        }
        _ => Err("region 需要整数字段 x / y / width / height（窗口内像素）".to_string()),
    }
}
