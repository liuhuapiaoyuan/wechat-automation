//! `screenshot` 子命令：把窗口拍成 PNG，输出路径与坐标说明。

use super::target::Region;
use super::{capture, Shot};
use crate::json::Json;

fn usage() {
    println!("用法: wechat-automation screenshot [选项]");
    println!();
    println!("把微信主窗口截图存成 PNG 并返回路径，交给宿主的多模态模型定位会话。");
    println!("工具本身不做识别；看图后把目标会话的窗口内坐标用 point 传给 send。");
    println!();
    println!("选项:");
    println!("  --search <名称>          可选：先在搜索框输入这个名字并等结果出现，再截图");
    println!("  --region x,y,w,h         可选：只截窗口内这一块（默认整窗）");
    println!("  --json                   以 JSON 输出（含图片尺寸、窗口矩形、region）");
    println!("  -h, --help               显示帮助");
}

/// 解析结果。
#[derive(Default)]
struct Options {
    search: Option<String>,
    region: Option<Region>,
    json: bool,
}

/// `screenshot` 子命令入口，返回退出码。
pub fn run_cli(args: &[String]) -> i32 {
    if args.iter().any(|arg| arg == "-h" || arg == "--help") {
        usage();
        return 0;
    }
    let options = match parse_options(args) {
        Ok(options) => options,
        Err(message) => {
            eprintln!("{}", message);
            return 2;
        }
    };
    match capture(options.search.as_deref(), options.region) {
        Ok(shot) => {
            print_shot(&shot, options.json);
            0
        }
        Err(message) => {
            print_error(&message, options.json);
            1
        }
    }
}

fn parse_options(args: &[String]) -> Result<Options, String> {
    let mut options = Options::default();
    let mut index = 0usize;
    while index < args.len() {
        let (name, inline) = split_inline(&args[index]);
        match name {
            "--json" => options.json = true,
            "--search" => {
                let value = take_value(args, &mut index, inline, "--search")?;
                options.search = Some(value);
            }
            "--region" => {
                let value = take_value(args, &mut index, inline, "--region")?;
                options.region = Some(Region::parse(&value)?);
            }
            other => {
                usage();
                return Err(format!("无法识别的参数: {}", other));
            }
        }
        index += 1;
    }
    Ok(options)
}

/// `--name=value` 拆成名字与内联值。
fn split_inline(arg: &str) -> (&str, Option<String>) {
    match arg.split_once('=') {
        Some((name, value)) if matches!(name, "--search" | "--region") => {
            (name, Some(value.to_string()))
        }
        _ => (arg, None),
    }
}

fn take_value(
    args: &[String],
    index: &mut usize,
    inline: Option<String>,
    name: &str,
) -> Result<String, String> {
    if let Some(value) = inline {
        return Ok(value);
    }
    *index += 1;
    args.get(*index)
        .cloned()
        .ok_or_else(|| format!("参数 {} 缺少取值", name))
}

fn print_shot(shot: &Shot, json: bool) {
    if json {
        println!("{}", shot.to_json().dumps());
        return;
    }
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
    println!("下一步: 用多模态模型看图 -> 取目标会话窗口内坐标 -> send 时带 point:x,y");
}

fn print_error(message: &str, json: bool) {
    if json {
        println!(
            "{}",
            Json::obj(vec![
                ("ok", Json::Bool(false)),
                ("code", Json::str_of(super::SCREENSHOT_FAILED)),
                ("message", Json::str_of(message.to_string())),
            ])
            .dumps()
        );
        return;
    }
    eprintln!("截图失败: {}", message);
}
