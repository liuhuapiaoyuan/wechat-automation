//! 发送后端调度：UI Automation 优先，`auto` 下按失败码决定是否降级视觉。
//!
//! 这里是“发送策略”的唯一实现：CLI、MCP（以及以后的队列）都调用同一份
//! `dispatch` / `run_visual`，避免各自复制「先 UIA、失败再 OCR」的分支。
//!
//! 降级只针对「结构上拿不到控件」的失败；名字找不到/歧义属于业务结论，不降级。

use crate::send::result::SendResult;
#[cfg(windows)]
use crate::uia;
#[cfg(windows)]
use crate::visual::{self, Visual};
#[cfg(windows)]
use crate::wechat::Controller;

pub const TARGET: &str = "send";

/// 发送内容类型。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Text,
    Image,
    File,
}

impl Kind {
    /// 从 CLI / 队列使用的 action 字符串解析；未知值按文本处理（与历史行为一致）。
    pub fn parse_action(value: &str) -> Kind {
        match value {
            "sendfile" => Kind::File,
            "sendpic" => Kind::Image,
            _ => Kind::Text,
        }
    }

    pub fn action(self) -> &'static str {
        match self {
            Kind::Text => "sendtext",
            Kind::Image => "sendpic",
            Kind::File => "sendfile",
        }
    }

    pub fn error_code(self) -> &'static str {
        match self {
            Kind::Text => "SEND_TEXT_ERROR",
            Kind::Image => "SEND_IMAGE_ERROR",
            Kind::File => "SEND_FILE_ERROR",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Kind::Text => "文本",
            Kind::Image => "图片",
            Kind::File => "文件",
        }
    }
}

/// 后端选择：`Auto` 先探测 UIA 是否可用，`Uia` / `Visual` 为强制指定。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Auto,
    Uia,
    Visual,
    /// Ubuntu：AT-SPI 只读定位 + XTest 输入。Windows 不支持。
    Ax,
}

impl Mode {
    pub fn parse(value: Option<&str>) -> Result<Mode, String> {
        match value.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
            None | Some("") | Some("auto") => Ok(Mode::Auto),
            Some("uia") => Ok(Mode::Uia),
            Some("visual") => Ok(Mode::Visual),
            Some("ax") => Ok(Mode::Ax),
            Some(other) => Err(format!(
                "mode 取值无效: {}（可选 auto / uia / visual / ax）",
                other
            )),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Mode::Auto => "auto",
            Mode::Uia => "uia",
            Mode::Visual => "visual",
            Mode::Ax => "ax",
        }
    }
}

/// 决定是否从 UIA 降级到视觉：`auto` 只在“UI Automation 明显不可用”的失败上
/// 降级；会话找不到、名字有歧义这类业务失败不降级（避免用 OCR 猜错人）。
#[cfg(windows)]
pub fn should_fallback(code: &str) -> bool {
    // 微信 4.x 把界面画在 `MMUIRenderSubWindowHW`（Qt 自绘）里，UIA 树只有 3 个
    // 壳节点，搜索框/输入框都找不到 —— 这类「结构上拿不到控件」的失败一律降级
    // 视觉。`CONTACT_NOT_FOUND` / `AMBIGUOUS_CONTACT` / `TARGET_MISMATCH_ABORT`
    // 是业务结论，绝不降级（否则 OCR 可能把消息发给错的人）。
    matches!(
        code,
        "WECHAT_WINDOW_NOT_FOUND"
            | "WECHAT_WINDOW_ERROR"
            | "UIA_UNAVAILABLE"
            | "SEARCH_BOX_NOT_FOUND"
            | "CHAT_INPUT_NOT_FOUND"
    )
}

/// 探测 UI Automation 能否看到微信的可交互控件。
///
/// 返回 `(usable, element_count)`：微信 3.x 的 `mmui::MainWindow` 有几十上百个
/// 后代；微信 4.x 的 Qt 渲染子窗口只有 3 个空壳节点，此时返回 `false`，
/// `wechat_status` 据此提示调用方优先用 `mode:"visual"`。
#[cfg(windows)]
pub fn probe_uia() -> (bool, usize) {
    uia::ensure_com();
    match crate::wechat::main_window_element() {
        Some(element) => {
            let count = element.descendant_count_native();
            (count > 5, count)
        }
        None => (false, 0),
    }
}

/// 按 `mode` 选择后端执行一次发送，返回 `(结果, 实际后端名)`。
///
/// `point` 是调用方（宿主多模态模型看过截图后）给的窗口内坐标，只有视觉后端用得到。
#[cfg(windows)]
pub fn dispatch(
    kind: Kind,
    to: &str,
    content: &str,
    mode: Mode,
    dry_run: bool,
    point: Option<(i32, i32)>,
) -> (SendResult, &'static str) {
    if mode == Mode::Ax {
        return (
            SendResult::fail("SEND_MODE_UNSUPPORTED", "Windows 发送不支持 ax 模式，请使用 auto / uia / visual。"),
            "ax",
        );
    }
    if mode == Mode::Auto {
        // 微信 4.x 的 UIA 树只有壳节点：直接判定不可用，跳过 UIA 尝试
        // （省 2-3 秒，也避开 UIA 首次触碰窗口后视觉模式的异常状态）。
        let (usable, elements) = probe_uia();
        if !usable && visual::available() {
            log_info!(
                TARGET,
                "UIA 树仅 {} 个节点（微信 4.x Qt 自绘），直接使用视觉模式",
                elements
            );
            return (run_visual(kind, to, content, dry_run, None, point), "visual");
        }
    }
    if mode != Mode::Visual {
        let result = run_uia(kind, to, content, dry_run);
        if result.success || mode == Mode::Uia {
            return (result, "uia");
        }
        if !should_fallback(&result.code) {
            return (result, "uia");
        }
        if !visual::available() {
            return (result, "uia");
        }
        log_warn!(
            TARGET,
            "UI Automation 不可用（{}），降级到视觉模式: {}",
            result.code,
            result.message
        );
    }
    (run_visual(kind, to, content, dry_run, None, point), "visual")
}

/// UI Automation 后端。
#[cfg(windows)]
pub fn run_uia(kind: Kind, to: &str, content: &str, dry_run: bool) -> SendResult {
    uia::ensure_com();
    let mut controller = Controller::new(None);
    if dry_run {
        // 只搜索并进入会话，不输入、不回车；名字解析结果在 candidates 里。
        return controller.search_contact_result(to);
    }
    match kind {
        Kind::Text => controller.search_and_send_result(to, content),
        Kind::Image => controller.search_and_send_picture_result(to, content),
        Kind::File => controller.search_and_send_file_result(to, content),
    }
}

/// 视觉（截图 + OCR）后端。
///
/// `lock_mouse` 为 `None` 时沿用 config.json 的 `lock_mouse_during_send`；
/// CLI 的 `--lock-mouse/--no-lock-mouse` 通过 `Some(true/false)` 覆盖。
/// `point` 为窗口内坐标：调用方看了截图后指定，视觉链路直接点它，不再自己挑行。
#[cfg(windows)]
pub fn run_visual(
    kind: Kind,
    to: &str,
    content: &str,
    dry_run: bool,
    lock_mouse: Option<bool>,
    point: Option<(i32, i32)>,
) -> SendResult {
    let base = match Visual::from_config() {
        Ok(value) => value,
        Err(error) => return SendResult::fail("VISUAL_UNAVAILABLE", error),
    };
    let visual = match lock_mouse {
        Some(value) => base.with_lock_mouse(value),
        None => base,
    };
    let result = if dry_run {
        visual.resolve_contact_at(to, point)
    } else {
        match kind {
            Kind::Text => visual::search_and_send_text(&visual, to, content, point),
            Kind::Image => visual::search_and_send_picture(&visual, to, content, point),
            Kind::File => visual::search_and_send_file(&visual, to, content, point),
        }
    };
    attach_failure_shot(&visual, result)
}

/// 失败时补一张窗口截图：让调用方的多模态模型自己看（工具不做识别）。
///
/// 与 `StepError::with_shot` 用同一条规则：只对窗口状态类错误拍图。
#[cfg(windows)]
fn attach_failure_shot(visual: &Visual, mut result: SendResult) -> SendResult {
    if !result.success
        && result.shot.is_none()
        && crate::visual::should_attach_shot(&result.code)
    {
        result.shot = crate::shot::capture_window(visual, None)
            .ok()
            .map(|shot| shot.path);
    }
    result
}

// Linux 的 `auto` 只表示 AT-SPI/XTest 路径；绝不降级到视觉或盲发。
#[cfg(target_os = "linux")]
pub fn probe_uia() -> (bool, usize) {
    (false, 0)
}

#[cfg(target_os = "linux")]
pub fn dispatch(
    kind: Kind,
    to: &str,
    content: &str,
    mode: Mode,
    dry_run: bool,
    point: Option<(i32, i32)>,
) -> (SendResult, &'static str) {
    crate::platform::linux::send::dispatch(kind, to, content, mode, dry_run, point)
}
