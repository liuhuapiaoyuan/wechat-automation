//! 微信 PC 自动化服务 —— 零依赖 Rust 实现。
//!
//! 等价于原 Python 项目 https://github.com/LAVARONG/wechat-automation-api 的
//! scripts/app.py + skill_cli.py + monitor.py + message_queue.py + wechat_controller.py，
//! 不使用任何第三方 crate：只有 std，以及对 Windows 系统 DLL 的手写 FFI。

#![allow(dead_code)] // 保留与 Python 原版一一对应的辅助函数/字段，部分仅在测试或未来路径中使用。

#[macro_use]
mod log;

#[cfg(windows)] mod app;
mod bootstrap;
#[cfg(windows)] mod bundle;
#[cfg(windows)] mod capture;
#[cfg(windows)] mod cli;
#[cfg(windows)] mod clipboard;
mod config;
#[cfg(windows)] mod doctor;
#[cfg(windows)] mod http_client;
#[cfg(windows)] mod http_server;
#[cfg(windows)] mod image;
mod json;
#[cfg(windows)] mod input;
#[cfg(windows)] mod llm;
mod md5;
mod mcp;
#[cfg(windows)] mod monitor;
#[cfg(windows)] mod ocr;
mod pb;
mod platform;
#[cfg(windows)] mod queue;
mod send;
mod shot;
#[cfg(windows)] mod uia;
#[cfg(windows)] mod uia_gen;
mod util;
mod wcdb;
#[cfg(windows)] mod visual;
#[cfg(windows)] mod wechat;
#[cfg(windows)] mod win;
#[cfg(windows)] mod winrt;
#[cfg(windows)] mod wxocr;

#[cfg(windows)]
fn usage() {
    println!("微信自动化服务 (Rust 零依赖版)");
    println!();
    println!("用法: wechat-automation [子命令]");
    println!();
    println!("子命令:");
    println!("  serve     启动 HTTP API 服务（默认）");
    println!("  send      命令行发送消息（等价于 skill_cli.py），加 --visual 走视觉兜底");
    println!("  monitor   微信掉线监控（等价于 monitor.py）");
    println!("  mcp       以 MCP 服务器运行（stdio JSON-RPC）：发送文本/图片/文件 + 只读拉取未读");
    println!("  screenshot 截取微信窗口存成 PNG，交给宿主的多模态模型定位会话（工具本身不识别）");
    println!("  doctor    只读诊断：打印 UI Automation 树，排查找不到微信控件的问题");
    println!("  ocr       视觉兜底：用微信内置 / Windows 系统 OCR 识别微信窗口/图片文字（调参与排障）");
    println!("  bundle    生成微信内置 OCR 离线包（内置所需微信文件，不再依赖本机微信）");
    println!("  keys      从运行中的微信进程只读提取本地库密钥（写 db_keys.json，可加 --out / --json）");
    println!("  init      生成 config.json（随机 token），可加 --force / --port / --path");
    println!("  version   打印版本号（升级后确认是否装到新版）");
    println!();
    println!("示例:");
    println!("  wechat-automation serve");
    println!("  wechat-automation send --to 文件传输助手 --content 你好 --json");
    println!("  wechat-automation mcp");
    println!("  wechat-automation doctor windows");
    println!("  wechat-automation ocr --window --lines");
    println!("  wechat-automation bundle");
    println!("  wechat-automation keys --json");
    println!("  wechat-automation init --port 8808");
}

#[cfg(target_os = "linux")]
fn usage() {
    println!("微信自动化服务 (Ubuntu 版，Rust 零依赖)");
    println!();
    println!("用法: wechat-automation [子命令]");
    println!();
    println!("子命令:");
    println!("  serve     启动 HTTP API 服务（默认）");
    println!("  send      命令行发送文本（--to / --content，另有 --mode ax --dry-run --json）");
    println!("  mcp       以 MCP 服务器运行（stdio JSON-RPC）：读消息/未读/联系人、发文本、截图");
    println!("  screenshot 截取微信窗口存成 PNG（仅 X11；支持 --region/--json，不支持 --search）");
    println!("  doctor    只读诊断：X11/XTest、AT-SPI、依赖库、微信窗口与本地库状态（可加 --json）");
    println!("  keys      从运行中的微信进程只读提取本地库密钥（写 db_keys.json，可加 --out / --json）");
    println!("  init      生成 config.json（随机 token），可加 --force / --port / --path");
    println!("  version   打印版本号（升级后确认是否装到新版）");
    println!();
    println!("Ubuntu v1: 读库与文本发送；图片/文件发送、monitor、ocr、bundle、视觉发送暂不支持。");
    println!("发送依赖已登录的 Xorg 桌面（XWayland 尽力而为）、AT-SPI、XTest 与 xclip；勿用 sudo 运行。");
    println!();
    println!("示例:");
    println!("  wechat-automation serve");
    println!("  wechat-automation send --to 文件传输助手 --content 你好 --json");
    println!("  wechat-automation send --to 文件传输助手 --content 你好 --dry-run");
    println!("  wechat-automation mcp");
    println!("  wechat-automation doctor --json");
    println!("  wechat-automation screenshot --json");
    println!("  wechat-automation keys --json");
    println!("  wechat-automation init --port 8808");
}

#[cfg(target_os = "linux")]
fn run_windows_only(name: &str) -> i32 {
    eprintln!("子命令 {} 仅支持 Windows 版微信；Ubuntu 版请使用 mcp / send / keys / doctor / screenshot / serve。", name);
    2
}

fn main() {
    // Windows 控制台默认是 GBK 代码页，统一成 UTF-8，保证中文输出不乱码。
    #[cfg(windows)]
    {
        win::set_console_utf8();
        // 与 Python 版 uiautomation 模块导入时的行为对齐：进程必须是 Per-Monitor
        // DPI Aware，否则高 DPI 下 UIA 返回的物理像素矩形与 SetCursorPos 坐标系
        // 不一致，点击会偏移。必须在任何 UIA / 窗口坐标调用之前完成。
        win::enable_dpi_awareness();
    }

    let args: Vec<String> = std::env::args().skip(1).collect();
    let command = args.first().cloned().unwrap_or_else(|| "serve".to_string());
    let rest: Vec<String> = if args.is_empty() {
        Vec::new()
    } else {
        args[1..].to_vec()
    };

    let code = match command.as_str() {
        #[cfg(windows)]
        "serve" => app::run(),
        #[cfg(target_os = "linux")]
        "serve" => platform::linux::app::run(),
        "init" => bootstrap::run_init(&rest),
        #[cfg(windows)]
        "monitor" => monitor::run(),
        #[cfg(windows)]
        "doctor" => doctor::run(&rest),
        #[cfg(target_os = "linux")]
        "doctor" => platform::linux::doctor::run(&rest),
        #[cfg(windows)]
        "send" => cli::run(&rest),
        #[cfg(target_os = "linux")]
        "send" => platform::linux::cli::run(&rest),
        #[cfg(windows)]
        "ocr" => visual::run_ocr_cli(&rest),
        #[cfg(windows)]
        "bundle" => bundle::run(&rest),
        "screenshot" => shot::run_cli(&rest),
        "keys" => wcdb::memsniff::run_cli(&rest),
        #[cfg(target_os = "linux")]
        "monitor" | "ocr" | "bundle" => run_windows_only(command.as_str()),
        "mcp" => mcp::run(&rest),
        "version" | "-V" | "--version" => {
            // 版本号来自 Cargo.toml：升级后先跑这条确认客户装的是不是新版。
            println!("wechat-automation {}", env!("CARGO_PKG_VERSION"));
            0
        }
        "-h" | "--help" | "help" => {
            usage();
            0
        }
        #[cfg(windows)]
        other if other.starts_with('-') => cli::run(&args),
        #[cfg(target_os = "linux")]
        other if other.starts_with('-') => platform::linux::cli::run(&args),
        other => {
            eprintln!("未知子命令: {}", other);
            eprintln!("可用子命令: serve | send | doctor | screenshot | init | mcp | keys | version");
            2
        }
    };
    // 停掉微信 OCR 子进程（若本次运行启动过），避免留下孤儿进程。
    #[cfg(windows)]
    wxocr::shutdown();
    std::process::exit(code);
}
