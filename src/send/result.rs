//! 发送操作的领域结果类型。
//!
//! 刻意不依赖任何后端（UIA / 视觉 / HTTP）：`wechat`、`visual`、`mcp`、`cli`
//! 都只共享这两个结构与它们的构造函数，避免后端类型互相泄漏。

/// 视觉模式搜索到的候选会话。失败时随结果一起返回，方便调用方
/// （人或大模型）判断是否该换一个名字重试。
#[derive(Clone, Debug)]
pub struct MatchInfo {
    pub text: String,
    pub section: String,
    pub score: f64,
}

/// 单次发送操作的结果（对应 Python 原版的 SendResult）。
#[derive(Clone, Debug)]
pub struct SendResult {
    pub success: bool,
    pub code: String,
    pub message: String,
    /// 视觉模式：候选会话（搜索失败或存在歧义时才有值）。
    pub candidates: Vec<MatchInfo>,
    /// 视觉模式：最终用哪种方式选定了会话（exact / prefix / llm / similarity / point）。
    pub resolved_by: Option<String>,
    /// 失败瞬间的窗口截图（PNG 路径）。视觉链路看不清/有歧义时附上，
    /// 交给调用方（宿主的多模态模型）自己看图判断，而不是由工具猜。
    pub shot: Option<String>,
}

impl SendResult {
    pub fn ok(message: impl Into<String>) -> SendResult {
        SendResult {
            success: true,
            code: "OK".to_string(),
            message: message.into(),
            candidates: Vec::new(),
            resolved_by: None,
            shot: None,
        }
    }

    pub fn fail(code: &str, message: impl Into<String>) -> SendResult {
        SendResult {
            success: false,
            code: code.to_string(),
            message: message.into(),
            candidates: Vec::new(),
            resolved_by: None,
            shot: None,
        }
    }

    pub fn with_candidates(mut self, candidates: Vec<MatchInfo>) -> SendResult {
        self.candidates = candidates;
        self
    }

    pub fn with_resolved_by(mut self, resolved_by: impl Into<String>) -> SendResult {
        self.resolved_by = Some(resolved_by.into());
        self
    }

    pub fn with_shot(mut self, shot: impl Into<String>) -> SendResult {
        self.shot = Some(shot.into());
        self
    }
}
