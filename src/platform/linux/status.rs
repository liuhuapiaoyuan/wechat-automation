//! Linux 的 wechat_status：只读探测 X11 / AT-SPI / 微信进程 / 发送锁 / 默认模式。
//! 不打开微信窗口，不读聊天内容，也不返回 token。

use crate::json::Json;
use crate::platform::linux::{atspi, x11};
use crate::wcdb::memsniff;

fn bool_json(value: bool, true_text: &str, false_text: &str) -> Json {
    Json::str_of(if value { true_text } else { false_text })
}

pub fn status_json() -> Json {
    let pids = memsniff::linux_weixin_pids();
    let (atspi_ok, atspi_detail) = atspi::probe();
    let (x11_ok, x11_detail) = x11::probe();
    let window = if x11_ok && !pids.is_empty() {
        x11::windows_for_pids(&pids).ok().and_then(|wins| {
            let mut visible: Vec<_> = wins
                .into_iter()
                .filter(|w| w.visible && !w.override_redirect)
                .collect();
            visible.sort_by_key(|w| std::cmp::Reverse(w.area()));
            visible.first().map(|w| (w.id, w.title.clone(), w.area()))
        })
    } else {
        None
    };
    let lock_state = match crate::mcp::send::lock::SendLock::acquire(0) {
        Ok(_) => "free",
        Err(err) if err == "BUSY" => "busy",
        Err(_) => "error",
    };
    let ax_usable = x11_ok && atspi_ok && !pids.is_empty();
    let default_mode = crate::mcp::send::default_mode();
    Json::obj(vec![
        ("ok", Json::Bool(true)),
        ("platform", Json::str_of("linux")),
        ("server", Json::obj(vec![
            ("name", Json::str_of("wechat-automation")),
            ("version", Json::str_of(env!("CARGO_PKG_VERSION"))),
            ("mcp_protocol", Json::str_of(crate::mcp::protocol::latest_protocol_version())),
            ("transport", Json::str_of("stdio")),
        ])),
        ("wechat", Json::obj(vec![
            ("window_found", Json::Bool(window.is_some())),
            ("window_handle", Json::str_of(window.as_ref().map(|(id, _, _)| id.to_string()).unwrap_or_default())),
            ("window_title", Json::str_of(window.as_ref().map(|(_, title, _)| title.clone()).unwrap_or_default())),
            ("window_visible", Json::Bool(window.is_some())),
            ("logged_in_hint", Json::Bool(window.is_some())),
            ("uia_usable", Json::Bool(false)),
            ("uia_elements", Json::Int(0)),
            ("ax_usable", Json::Bool(ax_usable)),
            ("wechat_pids", Json::Arr(pids.iter().map(|pid| Json::Int(*pid as i64)).collect())),
            ("atspi", Json::obj(vec![("available", Json::Bool(atspi_ok)), ("detail", Json::str_of(atspi_detail))])),
            ("x11", Json::obj(vec![("available", Json::Bool(x11_ok)), ("detail", Json::str_of(x11_detail))])),
            ("wayland_session", Json::Bool(x11::is_wayland_session())),
        ])),
        ("send", Json::obj(vec![
            ("lock", Json::str_of(lock_state)),
            ("default_mode", Json::str_of(default_mode.as_str())),
            ("require_confirm", Json::Bool(crate::mcp::config::send_require_confirm())),
        ])),
        ("visual_fallback", Json::obj(vec![
            ("available", Json::Bool(false)),
            ("detail", Json::str_of("Linux v1 不提供截图+OCR 视觉兜底；文本发送仅使用 AT-SPI + X11/XTest 的 ax 模式。")),
        ])),
        ("config", Json::obj(vec![("path", Json::str_of(crate::mcp::config::config_path()))])),
    ])
}
