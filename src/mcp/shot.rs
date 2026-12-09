//! `wechat_screenshot`：把微信窗口截图交给宿主的多模态模型。
//!
//! 工具不做任何识别：只负责截图、裁区域、落盘，返回 PNG 路径和窗口矩形。
//! 宿主自己看图上（或被 `wechat_send_*` 失败时附带的 screenshot）确定目标会话
//! 那一行的位置，再把窗口内坐标用 `point:{x,y}` 传给发送工具即可完成定位。

use crate::json::Json;
use crate::mcp::outcome::{code, ToolOutcome};
use crate::shot::{self, Region};

/// `wechat_screenshot`
pub fn tool_screenshot(args: &Json) -> ToolOutcome {
    let search = args
        .get("search")
        .and_then(|value| value.as_str())
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty());
    let region = match args.get("region") {
        Some(value) => match Region::from_json(value) {
            Ok(region) => Some(region),
            Err(err) => return ToolOutcome::fail(code::INVALID_ARGUMENT, &err),
        },
        None => None,
    };
    match shot::capture(search.as_deref(), region) {
        Ok(shot) => ToolOutcome::ok(shot.to_json()),
        Err(err) => ToolOutcome::fail(code::SCREENSHOT_FAILED, &err),
    }
}
