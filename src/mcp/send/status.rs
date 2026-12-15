//! `wechat_status` 的数据组装：窗口、发送锁、视觉可用性、UIA 探测、配置路径。

use crate::json::Json;
#[cfg(windows)]
use crate::mcp::config::config_path;
#[cfg(windows)]
use crate::mcp::protocol;
#[cfg(windows)]
use crate::win;

#[cfg(windows)]
use super::lock::SendLock;
#[cfg(windows)]
use super::{default_mode, require_confirm};
#[cfg(windows)]
use crate::send::probe_uia;

#[cfg(windows)]
pub(crate) fn status_json() -> Json {
    let cfg_path = config_path();
    let window = win::find_wechat_window();
    let window_visible = window.map(win::is_window_visible).unwrap_or(false);
    let visual_available = crate::visual::available();
    let (uia_usable, uia_elements) = probe_uia();
    let lock_free = match SendLock::acquire(0) {
        Ok(_lock) => true,
        Err(err) => err != "BUSY",
    };
    let lock_state = if lock_free { "free" } else { "busy" };

    Json::obj(vec![
        ("ok", Json::Bool(true)),
        (
            "server",
            Json::obj(vec![
                ("name", Json::str_of("wechat-automation")),
                ("version", Json::str_of(env!("CARGO_PKG_VERSION"))),
                (
                    "mcp_protocol",
                    Json::str_of(protocol::latest_protocol_version()),
                ),
                ("transport", Json::str_of("stdio")),
            ]),
        ),
        (
            "wechat",
            Json::obj(vec![
                (
                    "window_found",
                    Json::Bool(window.is_some()),
                ),
                (
                    "window_handle",
                    // HWND 在 x64 上是 8 字节指针，展示成十进制字符串更稳。
                    Json::str_of(match window {
                        Some(hwnd) => format!("{}", hwnd as usize),
                        None => String::new(),
                    }),
                ),
                ("window_visible", Json::Bool(window_visible)),
                ("logged_in_hint", Json::Bool(window.is_some())),
                ("uia_usable", Json::Bool(uia_usable)),
                ("uia_elements", Json::Int(uia_elements as i64)),
            ]),
        ),
        (
            "send",
            Json::obj(vec![
                ("lock", Json::str_of(lock_state)),
                ("default_mode", Json::str_of(default_mode().as_str())),
                ("require_confirm", Json::Bool(require_confirm())),
            ]),
        ),
        (
            "visual_fallback",
            Json::obj(vec![
                ("available", Json::Bool(visual_available)),
                ("detail", Json::str_of(crate::visual::describe_status())),
            ]),
        ),
        (
            "config",
            Json::obj(vec![("path", Json::str_of(cfg_path))]),
        ),
    ])
}

#[cfg(target_os = "linux")]
pub(crate) fn status_json() -> Json {
    crate::platform::linux::status::status_json()
}
