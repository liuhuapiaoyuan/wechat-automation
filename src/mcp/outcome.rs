//! 工具调用结果：MCP 的 `result` 载荷 + 是否业务失败。
//!
//! 约定：业务失败不是协议错误，统一返回 `isError:true` 的正常 result，
//! 结构化内容里带 `ok:false` + 稳定的 `code`（客户端可据此分支）。

use crate::json::Json;

pub struct ToolOutcome {
    pub structured: Json,
    pub is_error: bool,
}

impl ToolOutcome {
    pub fn ok(structured: Json) -> ToolOutcome {
        ToolOutcome {
            structured,
            is_error: false,
        }
    }

    pub fn fail(code: &str, message: impl Into<String>) -> ToolOutcome {
        ToolOutcome {
            is_error: true,
            structured: Json::obj(vec![
                ("ok", Json::Bool(false)),
                ("code", Json::str_of(code)),
                ("message", Json::str_of(message.into())),
            ]),
        }
    }

    /// 同 `fail`，再附一条「下一步做什么」的建议，便于模型自我恢复。
    pub fn fail_with_hint(code: &str, message: impl Into<String>, hint: &str) -> ToolOutcome {
        ToolOutcome {
            is_error: true,
            structured: Json::obj(vec![
                ("ok", Json::Bool(false)),
                ("code", Json::str_of(code)),
                ("message", Json::str_of(message.into())),
                ("hint", Json::str_of(hint)),
            ]),
        }
    }
}

/// 稳定错误码：客户端可依赖，不要随意改名。
pub mod code {
    pub const INVALID_ARGUMENT: &str = "INVALID_ARGUMENT";
    pub const UNKNOWN_TOOL: &str = "UNKNOWN_TOOL";
    pub const BUSY: &str = "BUSY";
    pub const SEND_FAILED: &str = "SEND_FAILED";
    pub const SEND_PANIC: &str = "SEND_PANIC";
    pub use crate::shot::SCREENSHOT_FAILED;
}
