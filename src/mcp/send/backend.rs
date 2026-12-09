//! 发送后端选择与执行：UI Automation 优先，`auto` 下按失败码决定是否降级视觉。
//!
//! 降级只针对「结构上拿不到控件」的失败；名字找不到/歧义属于业务结论，不降级。

use crate::mcp::send::TARGET;
use crate::uia;
use crate::wechat::{Controller, SendResult};

use super::{Kind, Mode};

/// 决定走 UIA 还是视觉：`auto` 只在“UI Automation 明显不可用”的失败上降级，
/// 会话找不到、名字有歧义这类业务失败不降级（避免用 OCR 猜错人）。
pub(super) fn should_fallback(code: &str) -> bool {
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
pub(crate) fn probe_uia() -> (bool, usize) {
    uia::ensure_com();
    match crate::doctor::find_main_window() {
        Some(element) => {
            let count = element.descendant_count_native();
            (count > 5, count)
        }
        None => (false, 0),
    }
}

pub(super) fn dispatch(
    kind: Kind,
    to: &str,
    content: &str,
    mode: Mode,
    dry_run: bool,
) -> (SendResult, &'static str) {
    if mode == Mode::Auto {
        // 微信 4.x 的 UIA 树只有壳节点：直接判定不可用，跳过 UIA 尝试
        // （省 2-3 秒，也避开 UIA 首次触碰窗口后视觉模式的异常状态）。
        let (usable, elements) = probe_uia();
        if !usable && crate::visual::available() {
            log_info!(
                TARGET,
                "UIA 树仅 {} 个节点（微信 4.x Qt 自绘），直接使用视觉模式",
                elements
            );
            return (run_visual(kind, to, content, dry_run), "visual");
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
        if !crate::visual::available() {
            return (result, "uia");
        }
        log_warn!(
            TARGET,
            "UI Automation 不可用（{}），降级到视觉模式: {}",
            result.code,
            result.message
        );
    }
    (run_visual(kind, to, content, dry_run), "visual")
}

pub(super) fn run_uia(kind: Kind, to: &str, content: &str, dry_run: bool) -> SendResult {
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

pub(super) fn run_visual(kind: Kind, to: &str, content: &str, dry_run: bool) -> SendResult {
    let visual = match crate::visual::Visual::from_config() {
        Ok(value) => value,
        Err(error) => return SendResult::fail("VISUAL_UNAVAILABLE", error),
    };
    if dry_run {
        return visual.resolve_contact(to);
    }
    match kind {
        Kind::Text => crate::visual::search_and_send_text(&visual, to, content),
        Kind::Image => crate::visual::search_and_send_picture(&visual, to, content),
        Kind::File => crate::visual::search_and_send_file(&visual, to, content),
    }
}

