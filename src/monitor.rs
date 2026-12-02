//! 微信掉线监控，逐行移植自 scripts/monitor.py。
//!
//! Python 版本由 app.py 拉起一个独立进程；Rust 版本是同名二进制的 monitor
//! 子命令，serve 会用当前可执行文件spawn 出这个子进程，行为保持一致。

use crate::config::{self, Config};
use crate::http_client;
use crate::json::Json;
use crate::log;
use crate::util;
use crate::wechat::Controller;

pub const TARGET: &str = "monitor";

const WPUSH_URL: &str = "https://api.wpush.cn/api/v1/send";
const WPUSH_TIMEOUT_SECS: u32 = 10;

/// Python f-string 风格的数字输出（整数值不带小数点）。
fn fmt_number(value: f64) -> String {
    if value.fract() == 0.0 && value.abs() < 1e15 {
        format!("{}", value as i64)
    } else {
        format!("{}", value)
    }
}

/// 监控进程入口，返回值作为进程退出码。
pub fn run() -> i32 {
    let config = match config::load() {
        Ok(config) => config,
        Err(err) => {
            println!("Monitor 加载配置失败: {}", err);
            return 1;
        }
    };

    setup_logging(&config);

    let monitor_interval = config.monitor_interval();
    if monitor_interval <= 0.0 {
        log_info!(TARGET, "monitor_interval 为 0，监控进程退出。");
        return 0;
    }

    let monitor_max_retries = config.monitor_max_retries();
    log_info!(
        TARGET,
        "监控进程已启动 (检查间隔: {}s, 最大通知次数: {})",
        fmt_number(monitor_interval),
        monitor_max_retries
    );

    // 与 Python 一致：在线程内初始化 COM 后再使用 UI Automation。
    crate::uia::ensure_com();
    let mut controller = Controller::new(None);
    let mut fail_count: i64 = 0;

    loop {
        // Python 用 try/except 包住整个循环体：单次检查异常只记日志，监控
        // 进程不退出，随后照常 sleep。
        let iteration = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            log_debug!(TARGET, "开始检查微信窗口状态...");
            match controller.get_wechat_window() {
                Some(_) => {
                    log_debug!(TARGET, "微信窗口状态: 正常在线");
                    if fail_count > 0 {
                        log_info!(TARGET, "微信窗口已恢复，重置失败计数。");
                    }
                    fail_count = 0;
                }
                None => {
                    fail_count += 1;
                    log_warn!(
                        TARGET,
                        "无法获取微信窗口，当前失败次数: {}/{}",
                        fail_count,
                        monitor_max_retries
                    );

                    if fail_count <= monitor_max_retries {
                        log_info!(TARGET, "正在发送第 {} 次掉线通知...", fail_count);
                        send_wpush_notification(&config);
                    } else {
                        log_info!(
                            TARGET,
                            "连续失败次数({}) 已超过最大通知次数({})，静默等待恢复...",
                            fail_count,
                            monitor_max_retries
                        );
                    }
                }
            }
        }));
        if let Err(payload) = iteration {
            log_error!(
                TARGET,
                "监控循环发生异常: {}",
                panic_message(payload.as_ref())
            );
        }

        util::sleep(monitor_interval);
    }
}

/// 把 catch_unwind 捕获的 panic 载荷转成可读文本。
fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(text) = payload.downcast_ref::<&str>() {
        (*text).to_string()
    } else if let Some(text) = payload.downcast_ref::<String>() {
        text.clone()
    } else {
        "未知异常".to_string()
    }
}

/// 配置日志：monitor 在日志行里插入 [Monitor] 标记，与 Python 版本一致。
fn setup_logging(config: &Config) {
    log::set_level(log::level_from_name(&config.log_level_name()));
    log::set_format_prefix("[Monitor] ");
    let path = config.log_file_path();
    if let Err(err) = log::install_file_handler(&path) {
        log_error!(TARGET, "无法打开日志文件: {}", err);
    }
}

/// 发送 WPush 通知；未配置有效 apikey 时跳过。
fn send_wpush_notification(config: &Config) -> bool {
    let apikey = config.opt_str_at(&["wpush", "apikey"]).unwrap_or_default();
    if apikey.is_empty() || apikey == "你的apikey" {
        log_warn!(TARGET, "未配置有效的 WPush apikey，跳过通知发送。");
        return false;
    }

    let title = config
        .opt_str_at(&["wpush", "title"])
        .unwrap_or_else(|| "微信监控通知".to_string());
    let content = config
        .opt_str_at(&["wpush", "content"])
        .unwrap_or_else(|| "微信可能已掉线。".to_string());

    let payload = Json::obj(vec![
        ("apikey", Json::str_of(apikey)),
        ("title", Json::str_of(title)),
        ("content", Json::str_of(content)),
    ]);

    match http_client::post_json(WPUSH_URL, &payload.dumps(), WPUSH_TIMEOUT_SECS) {
        Ok(response) => {
            log_info!(TARGET, "WPush 通知发送成功: {}", response.text());
            true
        }
        Err(err) => {
            log_error!(TARGET, "WPush 通知发送失败: {}", err);
            false
        }
    }
}
