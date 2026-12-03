//! 微信发信命令行工具（Skill 入口），移植自 scripts/skill_cli.py。
//!
//! 两种模式：
//! - API 模式：把消息 POST 给已启动的 serve 服务，由后台队列串行发送；
//! - CLI 模式：直接通过 UI Automation 操作微信发送。

use crate::config;
use crate::http_client;
use crate::json::Json;
use crate::uia;
use crate::wechat::Controller;

pub const TARGET: &str = "skill_cli";

const DEFAULT_HOST: &str = "127.0.0.1";
const DEFAULT_PORT: u16 = 8808;

#[derive(Debug)]
struct Options {
    to: String,
    content: String,
    action: String,
    json_output: bool,
    visual: bool,
    dry_run: bool,
    force_api: bool,
    no_api: bool,
    lock_mouse: bool,
    no_lock_mouse: bool,
}

fn usage() -> &'static str {
    "用法: wechat-automation send --to <联系人> --content <内容> [选项]\n\
\n\
选项:\n\
  --to <名称>          接收者联系人名称（必填）\n\
  --content <内容>     消息内容、图片URL或本地文件路径（必填）\n\
  --action <类型>      sendtext(默认)、sendpic 或 sendfile\n\
  --json               以 JSON 格式输出结果，便于 Agent 稳定解析\n\
  --visual             跳过 UI Automation，用截图 + OCR（微信内置优先）的视觉模式发送\n\
  --dry-run            只搜索并核验会话标题，不发送任何内容（需配合 --visual）\n\
  --api                强制使用 API 模式（需先启动 serve 服务）\n\
  --no-api             强制使用 CLI 模式（跳过 API 自动检测）\n\
  --lock-mouse         发送时临时锁定鼠标，防止误触\n\
  --no-lock-mouse      发送时不锁定鼠标（默认使用 config.json 配置）\n\
  -h, --help           显示帮助"
}

fn take_value(args: &[String], index: &mut usize, name: &str) -> Result<String, String> {
    let value = args
        .get(*index + 1)
        .ok_or_else(|| format!("参数 {} 缺少取值", name))?;
    *index += 1;
    Ok(value.clone())
}

/// 允许 `--name=value` 形式的参数名。只有这些已知参数才拆分 '='，
/// 其它参数里的 '=' 属于值本身（例如 --to "a=b"），必须原样保留。
fn is_known_flag(name: &str) -> bool {
    matches!(
        name,
        "--to"
            | "--content"
            | "--action"
            | "--json"
            | "--visual"
            | "--dry-run"
            | "--api"
            | "--no-api"
            | "--lock-mouse"
            | "--no-lock-mouse"
    )
}

fn parse_bool_value(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => Some(true),
        "false" | "0" | "no" | "off" => Some(false),
        _ => None,
    }
}

/// 解析布尔开关：不带取值时为 true；带取值（如 --json=false）时按取值解析。
fn bool_flag_value(name: &str, inline: Option<&str>) -> Result<bool, String> {
    match inline {
        None => Ok(true),
        Some(raw) => parse_bool_value(raw).ok_or_else(|| {
            format!(
                "参数 {} 取值无效: {} (可选: true, false, 1, 0, yes, no, on, off)",
                name,
                raw.trim()
            )
        }),
    }
}

fn parse_args(args: &[String]) -> Result<Option<Options>, String> {
    let mut to: Option<String> = None;
    let mut content: Option<String> = None;
    let mut action = "sendtext".to_string();
    let mut json_output = false;
    let mut visual = false;
    let mut dry_run = false;
    let mut force_api = false;
    let mut no_api = false;
    let mut lock_mouse = false;
    let mut no_lock_mouse = false;

    let mut index = 0usize;
    while index < args.len() {
        let arg = args[index].clone();
        let (name, inline) = match arg.split_once('=') {
            Some((name, value)) if is_known_flag(name) => {
                (name.to_string(), Some(value.to_string()))
            }
            _ => (arg.clone(), None),
        };
        match name.as_str() {
            "-h" | "--help" => {
                println!("{}", usage());
                return Ok(None);
            }
            "--to" => {
                to = Some(match inline {
                    Some(value) => value,
                    None => take_value(args, &mut index, "--to")?,
                })
            }
            "--content" => {
                content = Some(match inline {
                    Some(value) => value,
                    None => take_value(args, &mut index, "--content")?,
                })
            }
            "--action" => {
                let value = match inline {
                    Some(value) => value,
                    None => take_value(args, &mut index, "--action")?,
                };
                match value.as_str() {
                    "sendtext" | "sendpic" | "sendfile" => action = value,
                    other => {
                        return Err(format!(
                            "参数 --action 取值无效: {} (可选: sendtext, sendpic, sendfile)",
                            other
                        ))
                    }
                }
            }
            "--json" => json_output = bool_flag_value("--json", inline.as_deref())?,
            "--visual" => visual = bool_flag_value("--visual", inline.as_deref())?,
            "--dry-run" => dry_run = bool_flag_value("--dry-run", inline.as_deref())?,
            "--api" => force_api = bool_flag_value("--api", inline.as_deref())?,
            "--no-api" => no_api = bool_flag_value("--no-api", inline.as_deref())?,
            "--lock-mouse" => lock_mouse = bool_flag_value("--lock-mouse", inline.as_deref())?,
            "--no-lock-mouse" => {
                no_lock_mouse = bool_flag_value("--no-lock-mouse", inline.as_deref())?
            }
            other => return Err(format!("无法识别的参数: {}", other)),
        }
        index += 1;
    }

    let mut missing: Vec<&str> = Vec::new();
    if to.is_none() {
        missing.push("--to");
    }
    if content.is_none() {
        missing.push("--content");
    }
    if !missing.is_empty() {
        return Err(format!("缺少必需参数: {}", missing.join(", ")));
    }

    Ok(Some(Options {
        to: to.unwrap_or_default(),
        content: content.unwrap_or_default(),
        action,
        json_output,
        visual,
        dry_run,
        force_api,
        no_api,
        lock_mouse,
        no_lock_mouse,
    }))
}

fn output(options: &Options, success: bool, code: &str, message: &str) {
    output_full(options, success, code, message, &[], None);
}

/// 带候选信息的输出：JSON 模式附加 candidates / resolved_by；
/// 人类可读模式在失败时额外打印最接近的候选，方便人或 Agent 改名重试。
fn output_full(
    options: &Options,
    success: bool,
    code: &str,
    message: &str,
    candidates: &[crate::wechat::MatchInfo],
    resolved_by: Option<&str>,
) {
    if options.json_output {
        println!(
            "{}",
            dumps_result_object(
                success,
                code,
                message,
                &options.to,
                &options.action,
                candidates,
                resolved_by
            )
        );
    } else if success {
        println!("{}", message);
    } else {
        println!("发送失败: {}", message);
        println!("错误代码: {}", code);
        for candidate in candidates.iter().take(3) {
            println!(
                "最接近的候选: 「{}」（{}，相似度 {:.0}%）",
                candidate.text,
                candidate.section,
                candidate.score * 100.0
            );
        }
    }
}

fn output_result(options: &Options, result: &crate::wechat::SendResult) {
    output_full(
        options,
        result.success,
        &result.code,
        &result.message,
        &result.candidates,
        result.resolved_by.as_deref(),
    );
}

/// 按 Python dict 的插入顺序 success / code / message / to / action 输出，
/// 中文直出 UTF-8（等价 json.dumps(..., ensure_ascii=False)）。
/// 视觉模式额外输出 candidates / resolved_by（有值时），方便 Agent 判断如何重试。
fn dumps_result_object(
    success: bool,
    code: &str,
    message: &str,
    to: &str,
    action: &str,
    candidates: &[crate::wechat::MatchInfo],
    resolved_by: Option<&str>,
) -> String {
    let mut out = String::new();
    out.push('{');
    out.push_str("\"success\": ");
    out.push_str(if success { "true" } else { "false" });
    out.push_str(", \"code\": ");
    crate::json::write_json_string_mode(code, &mut out, false);
    out.push_str(", \"message\": ");
    crate::json::write_json_string_mode(message, &mut out, false);
    out.push_str(", \"to\": ");
    crate::json::write_json_string_mode(to, &mut out, false);
    out.push_str(", \"action\": ");
    crate::json::write_json_string_mode(action, &mut out, false);
    if !candidates.is_empty() {
        out.push_str(", \"candidates\": [");
        for (index, candidate) in candidates.iter().enumerate() {
            if index > 0 {
                out.push_str(", ");
            }
            out.push_str("{\"text\": ");
            crate::json::write_json_string_mode(&candidate.text, &mut out, false);
            out.push_str(", \"section\": ");
            crate::json::write_json_string_mode(&candidate.section, &mut out, false);
            out.push_str(", \"score\": ");
            out.push_str(&format!("{}", (candidate.score * 1000.0).round() / 1000.0));
            out.push('}');
        }
        out.push(']');
    }
    if let Some(mode) = resolved_by {
        out.push_str(", \"resolved_by\": ");
        crate::json::write_json_string_mode(mode, &mut out, false);
    }
    out.push('}');
    out
}

/// 把 catch_unwind 捕获的 panic 载荷转成可读文本（panic! 的字面量或 String）。
fn panic_payload_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(text) = payload.downcast_ref::<&str>() {
        (*text).to_string()
    } else if let Some(text) = payload.downcast_ref::<String>() {
        text.clone()
    } else {
        "未知错误".to_string()
    }
}

/// 检测 API 服务是否可访问（自动检测用），超时 1 秒。
///
/// 用 get_raw 保留原始响应：401 等非 2xx 也能读到 body，只有 200 + status=healthy
/// 才视为可用；任何失败都返回 false（自动模式回退 CLI 模式）。
fn check_api_available(host: &str, port: u16) -> bool {
    let url = format!("http://{}:{}/health", host, port);
    let response = match http_client::get_raw(&url, 1, None) {
        Ok(response) => response,
        Err(_) => return false,
    };
    if response.status != 200 {
        return false;
    }
    match Json::parse(&response.text()) {
        Ok(value) => value
            .get("status")
            .and_then(|item| item.as_str())
            .map(|status| status == "healthy")
            .unwrap_or(false),
        Err(_) => false,
    }
}

/// 通过 HTTP API 发送消息，返回解析后的 JSON 响应。
fn send_via_api(host: &str, port: u16, token: &str, options: &Options) -> Result<Json, String> {
    let url = format!("http://{}:{}/", host, port);
    let payload = Json::obj(vec![
        ("token", Json::str_of(token)),
        ("action", Json::str_of(options.action.as_str())),
        ("to", Json::Arr(vec![Json::str_of(options.to.as_str())])),
        ("content", Json::str_of(options.content.as_str())),
    ]);
    let response = http_client::post_json_raw(&url, &payload.dumps(), 10)?;
    let text = response.text();
    let value = Json::parse(&text).map_err(|e| format!("返回内容不是合法 JSON: {}", e))?;
    if !matches!(value, Json::Obj(_)) {
        return Err("返回内容不是 JSON 对象".to_string());
    }
    Ok(value)
}

/// 视觉兜底模式：不用 UI Automation，改用截图 + 中文 OCR（微信内置优先）定位会话与核验内容。
fn run_visual(options: &Options) -> i32 {
    // 两个开关都没给时保留 config.json 里的 lock_mouse_during_send 取值。
    let lock_mouse = if options.lock_mouse {
        Some(true)
    } else if options.no_lock_mouse {
        Some(false)
    } else {
        None
    };

    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let base = match crate::visual::Visual::from_config() {
            Ok(value) => value,
            Err(error) => {
                return crate::wechat::SendResult::fail("VISUAL_UNAVAILABLE", error);
            }
        };
        let visual = match lock_mouse {
            Some(value) => base.with_lock_mouse(value),
            None => base,
        };
        if options.dry_run {
            // --dry-run：只搜索 + 点击 + 标题核验，不碰输入框、不按回车。
            return visual.resolve_contact(&options.to);
        }
        match options.action.as_str() {
            "sendfile" => {
                crate::visual::search_and_send_file(&visual, &options.to, &options.content)
            }
            "sendpic" => {
                crate::visual::search_and_send_picture(&visual, &options.to, &options.content)
            }
            _ => crate::visual::search_and_send_text(&visual, &options.to, &options.content),
        }
    }));

    match outcome {
        Ok(result) => {
            output_result(options, &result);
            if result.success {
                0
            } else {
                1
            }
        }
        Err(payload) => {
            let message = format!(
                "Skill CLI 执行异常: {}",
                panic_payload_message(payload.as_ref())
            );
            output(options, false, "CLI_EXCEPTION", &message);
            1
        }
    }
}

pub fn run(args: &[String]) -> i32 {
    crate::win::set_console_utf8();

    let options = match parse_args(args) {
        Ok(Some(options)) => options,
        Ok(None) => return 0,
        Err(message) => {
            eprintln!("{}", usage());
            eprintln!();
            eprintln!("错误: {}", message);
            return 2;
        }
    };

    if options.dry_run && !options.visual {
        output(
            &options,
            false,
            "INVALID_ARGUMENT",
            "--dry-run 只支持配合 --visual 使用（只搜索并核验会话，不发送内容）",
        );
        return 1;
    }

    if options.visual {
        if options.force_api {
            output(
                &options,
                false,
                "INVALID_ARGUMENT",
                "--api 与 --visual 不能同时使用",
            );
            return 1;
        }
        return run_visual(&options);
    }

    let config = config::load().ok();
    let mut api_host = DEFAULT_HOST.to_string();
    let mut api_port = DEFAULT_PORT;
    let mut use_api = false;

    if options.force_api {
        // 强制 API 模式：缺少 config/token 时直接报错，不回退 CLI。
        use_api = true;
        if let Some(cfg) = config.as_ref() {
            api_host = cfg.host();
            api_port = cfg.port();
        }
    } else if !options.no_api {
        if let Some(cfg) = config.as_ref() {
            // 自动模式：仅当 token 已配置且 API 在线才走队列，否则静默回退 CLI。
            api_host = cfg.host();
            api_port = cfg.port();
            let has_token = cfg.token().map(|token| !token.is_empty()).unwrap_or(false);
            if has_token && check_api_available(&api_host, api_port) {
                use_api = true;
            }
        }
    }

    if use_api {
        let cfg = match config.as_ref() {
            Some(cfg) => cfg,
            None => {
                output(
                    &options,
                    false,
                    "NO_CONFIG",
                    "API 模式需要 config.json 配置文件（无法读取配置）",
                );
                return 1;
            }
        };
        let token = cfg.token().unwrap_or_default();
        if token.is_empty() {
            output(
                &options,
                false,
                "NO_TOKEN",
                "API 模式需要在 config.json 中配置 token 字段",
            );
            return 1;
        }

        match send_via_api(&api_host, api_port, &token, &options) {
            Ok(result) => {
                let success = result
                    .get("success")
                    .and_then(|item| item.as_bool())
                    .unwrap_or(false);
                if success {
                    let queue_size = result
                        .get("queue_size")
                        .and_then(|item| item.as_i64())
                        .unwrap_or(0);
                    let message = format!(
                        "消息已提交发送队列受理（当前排队 {} 条），由后台异步发送",
                        queue_size
                    );
                    output(&options, true, "OK", &message);
                    return 0;
                }
                let error = result
                    .get("error")
                    .and_then(|item| item.as_str())
                    .unwrap_or("API 返回未知错误")
                    .to_string();
                output(&options, false, "API_ERROR", &error);
                return 1;
            }
            Err(err) => {
                let message = format!("API 请求失败: {}", err);
                output(&options, false, "API_REQUEST_FAILED", &message);
                return 1;
            }
        }
    }

    // CLI 模式：直接调用 Controller。
    let lock_mouse = if options.lock_mouse {
        Some(true)
    } else if options.no_lock_mouse {
        Some(false)
    } else {
        None
    };

    uia::ensure_com();
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut controller = Controller::new(lock_mouse);
        match options.action.as_str() {
            "sendfile" => controller.search_and_send_file_result(&options.to, &options.content),
            "sendpic" => controller.search_and_send_picture_result(&options.to, &options.content),
            _ => controller.search_and_send_result(&options.to, &options.content),
        }
    }));

    match outcome {
        Ok(result) => {
            output(&options, result.success, &result.code, &result.message);
            if result.success {
                0
            } else {
                1
            }
        }
        Err(payload) => {
            let message = format!(
                "Skill CLI 执行异常: {}",
                panic_payload_message(payload.as_ref())
            );
            output(&options, false, "CLI_EXCEPTION", &message);
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    #[test]
    fn parses_required_and_optional_arguments() {
        let parsed = parse_args(&args(&["--to", "小明", "--content", "hi"]))
            .expect("parse ok")
            .expect("not help");
        assert_eq!(parsed.to, "小明");
        assert_eq!(parsed.content, "hi");
        assert_eq!(parsed.action, "sendtext");
        assert!(!parsed.json_output);
        assert!(!parsed.force_api);

        let parsed = parse_args(&args(&[
            "--to=群聊",
            "--content=hello",
            "--action",
            "sendfile",
            "--json",
            "--api",
            "--lock-mouse",
        ]))
        .expect("parse ok")
        .expect("not help");
        assert_eq!(parsed.to, "群聊");
        assert_eq!(parsed.content, "hello");
        assert_eq!(parsed.action, "sendfile");
        assert!(parsed.json_output);
        assert!(parsed.force_api);
        assert!(parsed.lock_mouse);
    }

    #[test]
    fn reports_missing_required_arguments() {
        let error = parse_args(&args(&[])).expect_err("missing args");
        assert_eq!(error, "缺少必需参数: --to, --content");
        let error = parse_args(&args(&["--to", "a"])).expect_err("missing content");
        assert_eq!(error, "缺少必需参数: --content");
    }

    #[test]
    fn rejects_unknown_arguments_and_actions() {
        let error =
            parse_args(&args(&["--to", "a", "--content", "b", "--nope"])).expect_err("unknown arg");
        assert!(error.contains("无法识别的参数: --nope"), "{}", error);
        let error = parse_args(&args(&["--to", "a", "--content", "b", "--action", "bad"]))
            .expect_err("bad action");
        assert!(error.contains("取值无效: bad"), "{}", error);
    }

    #[test]
    fn help_returns_none() {
        assert!(parse_args(&args(&["-h"])).expect("help").is_none());
        assert!(parse_args(&args(&["--help"])).expect("help").is_none());
    }

    #[test]
    fn keeps_equals_signs_inside_argument_values() {
        // --to "a=b" 的值属于参数值，不能被当成 --name=value 拆分。
        let parsed = parse_args(&args(&["--to", "a=b", "--content", "x=y=z"]))
            .expect("parse ok")
            .expect("not help");
        assert_eq!(parsed.to, "a=b");
        assert_eq!(parsed.content, "x=y=z");

        // --to=a=b 只按第一个 '=' 拆分，剩余部分整体作为取值（Python 的 split('=', 1)）。
        let parsed = parse_args(&args(&["--to=name=1", "--content=q=2"]))
            .expect("parse ok")
            .expect("not help");
        assert_eq!(parsed.to, "name=1");
        assert_eq!(parsed.content, "q=2");
    }

    #[test]
    fn parses_inline_boolean_values() {
        let parsed = parse_args(&args(&[
            "--to",
            "a",
            "--content",
            "b",
            "--json=false",
            "--api=0",
            "--no-api=off",
            "--lock-mouse=NO",
            "--no-lock-mouse=yes",
        ]))
        .expect("parse ok")
        .expect("not help");
        assert!(!parsed.json_output);
        assert!(!parsed.force_api);
        assert!(!parsed.no_api);
        assert!(!parsed.lock_mouse);
        assert!(parsed.no_lock_mouse);

        let parsed = parse_args(&args(&[
            "--to",
            "a",
            "--content",
            "b",
            "--json=TRUE",
            "--api=1",
            "--no-api=on",
            "--lock-mouse=True",
        ]))
        .expect("parse ok")
        .expect("not help");
        assert!(parsed.json_output);
        assert!(parsed.force_api);
        assert!(parsed.no_api);
        assert!(parsed.lock_mouse);
    }

    #[test]
    fn rejects_invalid_inline_boolean_values() {
        let error = parse_args(&args(&["--to", "a", "--content", "b", "--json=maybe"]))
            .expect_err("bad json value");
        assert!(error.contains("参数 --json 取值无效: maybe"), "{}", error);
        let error = parse_args(&args(&["--to", "a", "--content", "b", "--lock-mouse=2"]))
            .expect_err("bad lock value");
        assert!(error.contains("--lock-mouse"), "{}", error);
    }

    #[test]
    fn serializes_result_object_in_python_key_order() {
        assert_eq!(
            dumps_result_object(true, "OK", "发送成功", "小明", "sendtext", &[], None),
            r#"{"success": true, "code": "OK", "message": "发送成功", "to": "小明", "action": "sendtext"}"#
        );
        // 引号与换行仍按 JSON 规则转义，中文保持原样。
        assert_eq!(
            dumps_result_object(
                false,
                "API_ERROR",
                "带\"引号\"",
                "群\n聊",
                "sendfile",
                &[],
                None
            ),
            "{\"success\": false, \"code\": \"API_ERROR\", \"message\": \"带\\\"引号\\\"\", \"to\": \"群\\n聊\", \"action\": \"sendfile\"}"
        );
    }

    #[test]
    fn serializes_ambiguity_fields_after_action() {
        let candidates = vec![
            crate::wechat::MatchInfo {
                text: "双源-ERP/WMS开发".to_string(),
                section: "群聊".to_string(),
                score: 0.93456,
            },
            crate::wechat::MatchInfo {
                text: "双源-ERP".to_string(),
                section: "最近会话".to_string(),
                score: 0.5,
            },
        ];
        let text = dumps_result_object(
            false,
            "AMBIGUOUS_CONTACT",
            "候选有歧义",
            "双源-ERP",
            "sendtext",
            &candidates,
            Some("llm"),
        );
        assert!(text.starts_with("{\"success\": false, \"code\": \"AMBIGUOUS_CONTACT\""));
        assert!(text.contains("\"candidates\": ["));
        // 分数保留三位小数，避免浮点噪声污染 JSON。
        assert!(text.contains("\"score\": 0.935"), "{}", text);
        assert!(text.contains("\"resolved_by\": \"llm\""), "{}", text);
        // 没候选、没决策来源时不应出现这两个键（保持与原版输出兼容）。
        let plain = dumps_result_object(true, "OK", "ok", "a", "sendtext", &[], None);
        assert!(!plain.contains("candidates"));
        assert!(!plain.contains("resolved_by"));
    }

    #[test]
    fn panic_payload_message_reads_supported_payloads() {
        let payload: Box<dyn std::any::Any + Send> = Box::new("boom");
        assert_eq!(panic_payload_message(payload.as_ref()), "boom");
        let payload: Box<dyn std::any::Any + Send> = Box::new(String::from("坏了"));
        assert_eq!(panic_payload_message(payload.as_ref()), "坏了");
        let payload: Box<dyn std::any::Any + Send> = Box::new(42u8);
        assert_eq!(panic_payload_message(payload.as_ref()), "未知错误");
    }
}
