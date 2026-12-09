//! 发送类工具的实现：复用 `wechat::Controller`（UI Automation），失败可降级
//! `visual`（截图 + OCR）。所有发送都串行化在一把跨进程命名互斥量后面，
//! 避免 MCP 与 `serve` 同时操作微信窗口。

use crate::json::Json;
use crate::mcp::outcome::{code, ToolOutcome};
use crate::util;
use crate::wechat::SendResult;
use std::path::Path;
use std::time::Instant;

mod backend;
mod lock;
mod status;

use lock::SendLock;

pub const TARGET: &str = "mcp";

pub(crate) use status::status_json;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Text,
    Image,
    File,
}

impl Kind {
    pub fn action(self) -> &'static str {
        match self {
            Kind::Text => "sendtext",
            Kind::Image => "sendpic",
            Kind::File => "sendfile",
        }
    }

    fn error_code(self) -> &'static str {
        match self {
            Kind::Text => "SEND_TEXT_ERROR",
            Kind::Image => "SEND_IMAGE_ERROR",
            Kind::File => "SEND_FILE_ERROR",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Kind::Text => "文本",
            Kind::Image => "图片",
            Kind::File => "文件",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    Auto,
    Uia,
    Visual,
}

impl Mode {
    pub(crate) fn parse(value: Option<&str>) -> Result<Mode, String> {
        match value.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
            None | Some("") | Some("auto") => Ok(Mode::Auto),
            Some("uia") => Ok(Mode::Uia),
            Some("visual") => Ok(Mode::Visual),
            Some(other) => Err(format!(
                "mode 取值无效: {}（可选 auto / uia / visual）",
                other
            )),
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Mode::Auto => "auto",
            Mode::Uia => "uia",
            Mode::Visual => "visual",
        }
    }
}

use crate::mcp::config;

fn lock_timeout_ms() -> u32 {
    config::send_lock_timeout_ms()
}

fn require_confirm() -> bool {
    config::send_require_confirm()
}

pub(crate) fn default_mode() -> Mode {
    config::send_mode()
        .and_then(|text| Mode::parse(Some(text.as_str())).ok())
        .unwrap_or(Mode::Auto)
}

/// `wechat_status`
pub fn tool_status() -> ToolOutcome {
    ToolOutcome::ok(status_json())
}

/// `wechat_send_text` / `wechat_send_image` / `wechat_send_file`
pub fn tool_send(kind: Kind, args: &Json) -> ToolOutcome {
    let to = match args.get("to").and_then(|value| value.as_str()) {
        Some(text) if !text.trim().is_empty() => text.trim().to_string(),
        _ => {
            return ToolOutcome::fail(code::INVALID_ARGUMENT, "缺少参数 to（联系人或群名称）");
        }
    };
    let content_key = match kind {
        Kind::Text => "content",
        Kind::Image => "image",
        Kind::File => "path",
    };
    let content = match args.get(content_key).and_then(|value| value.as_str()) {
        Some(text) if !text.trim().is_empty() => text.trim().to_string(),
        _ => {
            return ToolOutcome::fail(
                code::INVALID_ARGUMENT,
                format!("缺少参数 {}（{}内容）", content_key, kind.label()),
            );
        }
    };
    let mode = match Mode::parse(args.get("mode").and_then(|value| value.as_str())) {
        Ok(value) => value,
        Err(err) => return ToolOutcome::fail(code::INVALID_ARGUMENT, &err),
    };
    let dry_run = args
        .get("dry_run")
        .and_then(|value| value.as_bool())
        .unwrap_or(false);
    let confirmed = args
        .get("confirm")
        .map(|value| match value {
            Json::Bool(flag) => *flag,
            Json::Str(text) => {
                let text = text.trim().to_ascii_lowercase();
                text == "confirm" || text == "yes" || text == "true"
            }
            _ => false,
        })
        .unwrap_or(false);

    // 本地路径类内容先做存在性检查，避免走到微信里才失败。
    if kind != Kind::Text {
        let expanded = util::expand_user(&util::expand_vars(&content));
        let is_url = util::is_url(&expanded);
        if !(kind == Kind::Image && is_url) && !Path::new(&expanded).is_file() {
            return ToolOutcome::fail(
                "FILE_NOT_FOUND",
                format!("{}路径不存在或不是文件: {}", kind.label(), expanded),
            );
        }
    }

    if require_confirm() && !confirmed && !dry_run {
        return ToolOutcome::ok(Json::obj(vec![
            ("ok", Json::Bool(true)),
            ("need_confirm", Json::Bool(true)),
            ("to", Json::str_of(to.clone())),
            (
                "preview",
                Json::obj(vec![
                    ("action", Json::str_of(kind.action())),
                    ("content", Json::str_of(content.clone())),
                ]),
            ),
            (
                "message",
                Json::str_of("config.json 开启了 mcp.send.require_confirm：确认后带 confirm=true 再调用一次才会真正发送。"),
            ),
        ]));
    }

    let lock = match SendLock::acquire(lock_timeout_ms()) {
        Ok(lock) => lock,
        Err(err) if err == "BUSY" => {
            return ToolOutcome::fail(
                "BUSY",
                "另一个发送任务正在进行（MCP / serve / send 共用同一把发送锁），请稍后重试。",
            );
        }
        Err(err) => return ToolOutcome::fail("SEND_LOCK_ERROR", &err),
    };

    let started = Instant::now();
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        backend::dispatch(kind, &to, &content, mode, dry_run)
    }));
    drop(lock);

    match outcome {
        Ok((result, backend)) => {
            let elapsed = started.elapsed().as_millis() as i64;
            ToolOutcome {
                is_error: !result.success,
                structured: result_to_json(&result, backend, elapsed, &to, kind, dry_run),
            }
        }
        Err(payload) => {
            let message = panic_message(payload.as_ref());
            ToolOutcome::fail(
                "MCP_SEND_EXCEPTION",
                format!("发送过程中发生异常: {}", message),
            )
        }
    }
}

fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(text) = payload.downcast_ref::<&str>() {
        (*text).to_string()
    } else if let Some(text) = payload.downcast_ref::<String>() {
        text.clone()
    } else {
        "未知错误".to_string()
    }
}

fn result_to_json(
    result: &SendResult,
    backend: &'static str,
    elapsed_ms: i64,
    to: &str,
    kind: Kind,
    dry_run: bool,
) -> Json {
    let mut items: Vec<(&str, Json)> = vec![
        ("ok", Json::Bool(result.success)),
        ("code", Json::str_of(result.code.clone())),
        ("message", Json::str_of(result.message.clone())),
        ("to", Json::str_of(to.to_string())),
        ("action", Json::str_of(kind.action())),
        ("backend", Json::str_of(backend)),
        ("dry_run", Json::Bool(dry_run)),
        ("elapsed_ms", Json::Int(elapsed_ms)),
    ];
    if let Some(resolved_by) = result.resolved_by.as_ref() {
        items.push(("resolved_by", Json::str_of(resolved_by.clone())));
    }
    if !result.candidates.is_empty() {
        let candidates: Vec<Json> = result
            .candidates
            .iter()
            .map(|candidate| {
                Json::obj(vec![
                    ("text", Json::str_of(candidate.text.clone())),
                    ("section", Json::str_of(candidate.section.clone())),
                    ("score", Json::Float(candidate.score)),
                ])
            })
            .collect();
        items.push(("candidates", Json::Arr(candidates)));
    }
    if kind == Kind::Text && !result.success {
        items.push((
            "hint",
            Json::str_of(format!(
                "发送失败可按 code 判断：CONTACT_NOT_FOUND=名字没匹配到，AMBIGUOUS_CONTACT=重名需要更精确的名字（见 candidates），{}={}。",
                kind.error_code(),
                "输入或粘贴环节出错"
            )),
        ));
    }
    Json::obj(items)
}
