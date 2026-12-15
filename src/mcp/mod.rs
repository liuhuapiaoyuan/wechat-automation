//! MCP（Model Context Protocol）服务器：stdio + 换行分隔 JSON-RPC 2.0。
//!
//! 子命令 `wechat-automation mcp` 启动后只读 stdin / 写 stdout，stdout 上
//! **只能**出现协议报文（日志走 stderr，见 `log.rs`），否则客户端会解析失败。
//!
//! 工具面分三类：
//! - 写：`wechat_send_text` / `wechat_send_image` / `wechat_send_file`，复用
//!   `wechat::Controller`（UI Automation），失败可降级 `visual`（截图 + OCR）；
//! - 看：`wechat_screenshot` 只把微信窗口截图交给宿主的多模态模型，工具本身不做识别，
//!   宿主看图后用 `point:{x,y}` 把窗口内坐标传回发送工具；
//! - 读：`wechat_status` / `wechat_list_sessions` / `wechat_get_unread` /
//!   `wechat_get_messages` / `wechat_search_contacts`，走本地库解密副本
//!   （`wcdb` 模块），不驱动微信窗口。

pub mod config;
pub mod outcome;
pub mod protocol;
pub mod read;
pub mod send;
pub mod shot;
pub mod view;
pub mod tools;

#[cfg(windows)] use crate::win;

pub const TARGET: &str = "mcp";

fn usage() {
    println!("用法: wechat-automation mcp");
    println!();
    println!("以 MCP（Model Context Protocol）服务器的形式运行，走 stdio 传输：");
    println!("stdin 读 JSON-RPC 请求，stdout 写响应，日志走 stderr。");
    println!();
    println!("客户端接入示例（Claude Desktop / Codex）:");
    println!("  command: <本目录>\\target\\release\\wechat-automation.exe");
    println!("  args:    [\"mcp\"]");
    println!();
    println!("发送类工具需要本机已登录的微信 PC 客户端；读取类工具需要本地库密钥（见文档 db_keys.json）。");
}

/// 子命令入口，返回进程退出码。
pub fn run(args: &[String]) -> i32 {
    for arg in args {
        match arg.as_str() {
            "-h" | "--help" => {
                usage();
                return 0;
            }
            other if other.starts_with('-') => {
                eprintln!("未知参数: {}", other);
                eprintln!();
                usage();
                return 2;
            }
            _ => {}
        }
    }
    // stdio 下 stdout 是协议通道：确保写出的 UTF-8 字节不会被控制台代码页改写。
    #[cfg(windows)]
    win::set_console_utf8();
    protocol::serve()
}
