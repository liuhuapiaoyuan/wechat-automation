//! Linux CLI：`send` 与 `screenshot` 子命令。
//!
//! send 直接调用 Linux AX 发送链（同一把 flock 锁、同一份双信号核验）；不提供
//! Windows 的 --api/--visual/--llm 开关。截图仅 X11 整窗或 region。

use std::time::Instant;

use crate::json::Json;
use crate::platform::linux::send::dispatch;
use crate::send::{Kind, Mode, SendResult};
use crate::shot::Region;

fn send_usage() -> &'static str {
    "用法: wechat-automation send --to <联系人> --content <内容> [选项]\n\n\
选项:\n\
  --to <名称>          接收者显示名或 chat_id（必填；必须能精确匹配）\n\
  --content <内容>     要发送的文本（必填）\n\
  --action <类型>      sendtext（默认）；sendpic/sendfile 在 Linux v1 明确不支持\n\
  --mode <模式>        auto（默认）或 ax；uia/visual 在 Linux 不支持\n\
  --dry-run            只搜索、打开并双信号核验目标会话和输入框；不写内容、不按回车\n\
  --json               以 JSON 输出结果，便于 Agent 稳定解析\n\
  -h, --help           显示帮助\n\n\
Linux 发送依赖 X11/Xorg（XWayland 可用）、AT-SPI、XTest 与 xclip；\
请在已登录的图形桌面终端中运行，不要用 sudo。详见 docs/guide/linux.md。"
}

fn shot_usage() -> &'static str {
    "用法: wechat-automation screenshot [选项]\n\n\
把微信主窗口截成 PNG 并返回路径。Linux v1 只支持 X11 截图，不支持 --search。\n\n\
选项:\n\
  --region x,y,w,h         可选：只截窗口内这一块（默认整窗）\n\
  --search <名称>          尚未实现（会明确报错）\n\
  --json                   以 JSON 输出（含图片尺寸、窗口矩形、region）\n\
  -h, --help               显示帮助"
}

#[derive(Debug)]
struct SendOptions {
    to: String,
    content: String,
    action: Kind,
    mode: Option<Mode>,
    json_output: bool,
    dry_run: bool,
}

fn parse_bool_flag(raw: Option<&str>, name: &str) -> Result<bool, String> {
    match raw {
        None => Ok(true),
        Some(value) => match value.trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" | "on" => Ok(true),
            "false" | "0" | "no" | "off" => Ok(false),
            other => Err(format!(
                "参数 {} 取值无效: {} (可选: true, false, 1, 0, yes, no, on, off)",
                name, other
            )),
        },
    }
}

fn take_value(args: &[String], index: &mut usize, name: &str) -> Result<String, String> {
    *index += 1;
    args.get(*index)
        .cloned()
        .ok_or_else(|| format!("参数 {} 缺少取值", name))
}

fn is_inline_flag(name: &str) -> bool {
    matches!(
        name,
        "--to" | "--content" | "--action" | "--mode" | "--json" | "--dry-run"
    )
}

fn split_arg(arg: &str) -> (&str, Option<&str>) {
    match arg.split_once('=') {
        Some((name, value)) if is_inline_flag(name) => (name, Some(value)),
        _ => (arg, None),
    }
}

fn parse_send_args(args: &[String]) -> Result<Option<SendOptions>, String> {
    let mut to: Option<String> = None;
    let mut content: Option<String> = None;
    let mut action = Kind::Text;
    let mut mode: Option<Mode> = None;
    let mut json_output = false;
    let mut dry_run = false;
    let mut index = 0usize;
    while index < args.len() {
        let (name, inline) = split_arg(&args[index]);
        let value = |index: &mut usize, name: &str| -> Result<String, String> {
            match inline {
                Some(v) => Ok(v.to_string()),
                None => take_value(args, index, name),
            }
        };
        match name {
            "-h" | "--help" => {
                println!("{}", send_usage());
                return Ok(None);
            }
            "--to" => to = Some(value(&mut index, "--to")?),
            "--content" => content = Some(value(&mut index, "--content")?),
            "--action" => {
                let raw = value(&mut index, "--action")?;
                if !matches!(raw.as_str(), "sendtext" | "sendpic" | "sendfile") {
                    return Err(format!(
                        "参数 --action 取值无效: {} (可选: sendtext, sendpic, sendfile)",
                        raw
                    ));
                }
                action = Kind::parse_action(&raw);
            }
            "--mode" => {
                let raw = value(&mut index, "--mode")?;
                mode = Some(Mode::parse(Some(raw.as_str()))?);
            }
            "--json" => json_output = parse_bool_flag(inline, "--json")?,
            "--dry-run" => dry_run = parse_bool_flag(inline, "--dry-run")?,
            other => return Err(format!("无法识别的参数: {}", other)),
        }
        index += 1;
    }
    let mut missing = Vec::new();
    if to.is_none() {
        missing.push("--to");
    }
    if content.is_none() {
        missing.push("--content");
    }
    if !missing.is_empty() {
        return Err(format!("缺少必需参数: {}", missing.join(", ")));
    }
    Ok(Some(SendOptions {
        to: to.unwrap_or_default(),
        content: content.unwrap_or_default(),
        action,
        mode,
        json_output,
        dry_run,
    }))
}

fn result_json(
    result: &SendResult,
    options: &SendOptions,
    mode: Mode,
    backend: &str,
    elapsed_ms: u128,
) -> Json {
    let mut items = vec![
        ("success", Json::Bool(result.success)),
        ("code", Json::str_of(result.code.clone())),
        ("message", Json::str_of(result.message.clone())),
        ("to", Json::str_of(options.to.clone())),
        ("action", Json::str_of(options.action.action())),
        ("mode", Json::str_of(mode.as_str())),
        ("dry_run", Json::Bool(options.dry_run)),
        ("backend", Json::str_of(backend)),
        (
            "elapsed_ms",
            Json::Int(elapsed_ms.min(i64::MAX as u128) as i64),
        ),
    ];
    if let Some(resolved) = result.resolved_by.as_deref() {
        items.push(("resolved_by", Json::str_of(resolved)));
    }
    if let Some(shot) = result.shot.as_deref() {
        items.push(("screenshot", Json::str_of(shot)));
    }
    if !result.candidates.is_empty() {
        let candidates = result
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
    Json::obj(items)
}

fn emit_result(
    result: &SendResult,
    options: &SendOptions,
    mode: Mode,
    backend: &str,
    elapsed_ms: u128,
) {
    if options.json_output {
        println!(
            "{}",
            result_json(result, options, mode, backend, elapsed_ms).dumps_utf8()
        );
        return;
    }
    if result.success {
        println!("{}", result.message);
        return;
    }
    println!("发送失败: {}", result.message);
    println!("错误代码: {}", result.code);
}

pub fn run(args: &[String]) -> i32 {
    let options = match parse_send_args(args) {
        Ok(Some(options)) => options,
        Ok(None) => return 0,
        Err(message) => {
            eprintln!("{}\n\n错误: {}", send_usage(), message);
            return 2;
        }
    };
    let mode = options.mode.unwrap_or_else(crate::mcp::send::default_mode);
    let started = Instant::now();
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        dispatch(
            options.action,
            &options.to,
            &options.content,
            mode,
            options.dry_run,
            None,
        )
    }));
    let (result, backend) = match outcome {
        Ok(value) => value,
        Err(payload) => {
            let message = format!(
                "Skill CLI 执行异常: {}",
                crate::util::panic_message(payload.as_ref())
            );
            (SendResult::fail("CLI_EXCEPTION", message), "ax")
        }
    };
    let elapsed_ms = started.elapsed().as_millis();
    emit_result(&result, &options, mode, backend, elapsed_ms);
    if result.success {
        0
    } else {
        1
    }
}

#[derive(Default)]
struct ShotOptions {
    search: Option<String>,
    region: Option<Region>,
    json: bool,
}

fn parse_screenshot_args(args: &[String]) -> Result<Option<ShotOptions>, String> {
    let mut options = ShotOptions::default();
    let mut index = 0usize;
    while index < args.len() {
        let arg = &args[index];
        let (name, inline) = match arg.split_once('=') {
            Some((name, value)) if matches!(name, "--search" | "--region") => {
                (name, Some(value.to_string()))
            }
            _ => (arg.as_str(), None),
        };
        match name {
            "-h" | "--help" => {
                println!("{}", shot_usage());
                return Ok(None);
            }
            "--json" => options.json = true,
            "--search" | "--region" => {
                let value = match inline {
                    Some(v) => v,
                    None => take_value(args, &mut index, name)?,
                };
                if name == "--search" {
                    options.search = Some(value);
                } else {
                    options.region = Some(Region::parse(&value)?);
                }
            }
            other => return Err(format!("无法识别的参数: {}", other)),
        }
        index += 1;
    }
    Ok(Some(options))
}

fn print_shot_error(message: &str, json: bool) {
    if json {
        println!(
            "{}",
            Json::obj(vec![
                ("ok", Json::Bool(false)),
                ("code", Json::str_of(crate::shot::SCREENSHOT_FAILED)),
                ("message", Json::str_of(message)),
            ])
            .dumps_utf8()
        );
    } else {
        eprintln!("截图失败: {}", message);
    }
}

pub fn run_screenshot(args: &[String]) -> i32 {
    let options = match parse_screenshot_args(args) {
        Ok(Some(options)) => options,
        Ok(None) => return 0,
        Err(message) => {
            eprintln!("{}: {}", shot_usage(), message);
            eprintln!("错误: {}", message);
            return 2;
        }
    };
    match crate::shot::capture(options.search.as_deref(), options.region) {
        Ok(shot) => {
            if options.json {
                println!("{}", shot.to_json().dumps_utf8());
            } else {
                println!("窗口截图已保存: {}", shot.path);
                println!(
                    "图片 {}x{}，窗口内坐标原点 = 窗口左上角；对应窗口矩形 ({},{}) {}x{}",
                    shot.width,
                    shot.height,
                    shot.frame.left,
                    shot.frame.top,
                    shot.frame.width,
                    shot.frame.height
                );
            }
            0
        }
        Err(message) => {
            print_shot_error(&message, options.json);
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
    fn parses_required_and_optional_send_arguments() {
        let parsed = parse_send_args(&args(&["--to", "小明", "--content", "hi"]))
            .unwrap()
            .unwrap();
        assert_eq!(parsed.to, "小明");
        assert_eq!(parsed.content, "hi");
        assert!(parsed.action == Kind::Text);
        assert!(parsed.mode.is_none());
        assert!(!parsed.json_output);
        let parsed = parse_send_args(&args(&[
            "--to=群聊",
            "--content=hello",
            "--action",
            "sendfile",
            "--mode=ax",
            "--json",
            "--dry-run",
        ]))
        .unwrap()
        .unwrap();
        assert_eq!(parsed.to, "群聊");
        assert!(parsed.action == Kind::File);
        assert!(parsed.mode == Some(Mode::Ax));
        assert!(parsed.json_output);
        assert!(parsed.dry_run);
        let parsed = parse_send_args(&args(&["--to", "a=b", "--content", "x=y"]))
            .unwrap()
            .unwrap();
        assert_eq!(parsed.to, "a=b");
        assert_eq!(parsed.content, "x=y");
    }

    #[test]
    fn send_argument_errors_are_reported() {
        assert_eq!(
            parse_send_args(&args(&[])).unwrap_err(),
            "缺少必需参数: --to, --content"
        );
        assert!(
            parse_send_args(&args(&["--to", "a", "--content", "b", "--action", "bad"]))
                .unwrap_err()
                .contains("取值无效: bad")
        );
        assert!(
            parse_send_args(&args(&["--to", "a", "--content", "b", "--mode", "uia"]))
                .unwrap()
                .unwrap()
                .mode
                == Some(Mode::Uia)
        );
        assert!(
            parse_send_args(&args(&["--to", "a", "--content", "b", "--mode", "bad"]))
                .unwrap_err()
                .contains("mode 取值无效")
        );
        assert!(
            parse_send_args(&args(&["--to", "a", "--content", "b", "--nope"]))
                .unwrap_err()
                .contains("--nope")
        );
        assert!(parse_send_args(&args(&["--help"])).unwrap().is_none());
    }

    #[test]
    fn result_json_contains_stable_backend_fields() {
        let options = SendOptions {
            to: "小明".to_string(),
            content: "hi".to_string(),
            action: Kind::Text,
            mode: None,
            json_output: true,
            dry_run: true,
        };
        let result = SendResult::ok("ok").with_resolved_by("ax");
        let text = result_json(&result, &options, Mode::Ax, "ax", 42).dumps_utf8();
        assert!(text.contains(r#""backend": "ax""#), "{}", text);
        assert!(text.contains(r#""elapsed_ms": 42"#), "{}", text);
        assert!(text.contains(r#""dry_run": true"#), "{}", text);
        assert!(text.contains(r#""action": "sendtext""#), "{}", text);
    }

    #[test]
    fn screenshot_parser_keeps_region_and_search() {
        let parsed = parse_screenshot_args(&args(&["--json", "--region", "1,2,3,4"]))
            .unwrap()
            .unwrap();
        assert!(parsed.json);
        assert_eq!(parsed.region, Some(Region::new(1, 2, 3, 4)));
        assert!(parsed.search.is_none());
        let parsed = parse_screenshot_args(&args(&["--search=小李"]))
            .unwrap()
            .unwrap();
        assert_eq!(parsed.search.as_deref(), Some("小李"));
        assert!(parse_screenshot_args(&args(&["--region", "bad"])).is_err());
        assert!(parse_screenshot_args(&args(&["--help"])).unwrap().is_none());
    }
}
