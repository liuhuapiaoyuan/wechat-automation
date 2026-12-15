//! 通过 xclip 设置 CLIPBOARD 文本（微信 Qt 对 XTest 直接输入中文不可靠）。
//! stdout/stderr 一律置 null，防止 xclip 继承管道造成调用方挂起；不等待长期持有 selection 的子进程退出。

use std::io::Write;
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

static PENDING: Mutex<Vec<Child>> = Mutex::new(Vec::new());

fn xclip_missing(err: std::io::Error) -> String {
    format!(
        "无法启动 xclip: {}（Ubuntu 可安装: sudo apt install xclip）",
        err
    )
}

fn reap(pending: &mut Vec<Child>) {
    pending.retain_mut(|child| match child.try_wait() {
        Ok(Some(_)) => false,
        Ok(None) => true,
        Err(_) => false,
    });
}

fn set_text_impl(text: &str) -> Result<(), String> {
    let mut pending = PENDING.lock().unwrap_or_else(|err| err.into_inner());
    reap(&mut pending);
    let mut child = Command::new("xclip")
        .args(["-selection", "clipboard", "-in"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(xclip_missing)?;
    if let Some(mut stdin) = child.stdin.take() {
        if let Err(err) = stdin.write_all(text.as_bytes()) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("向 xclip 写入剪贴板失败: {}", err));
        }
        // 此处 Drop 关闭 stdin；xclip 读到 EOF 后开始持有 selection。
    }
    let deadline = Instant::now() + Duration::from_millis(120);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if status.success() {
                    return Ok(());
                }
                return Err(format!("xclip 写入剪贴板失败（退出状态 {}）", status));
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    pending.push(child);
                    return Ok(());
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(err) => return Err(format!("等待 xclip 失败: {}", err)),
        }
    }
}

/// 设置 CLIPBOARD 文本。xclip 通常 fork 后父进程退出、子进程继续持有 selection。
pub fn set_text(text: &str) -> Result<(), String> {
    set_text_impl(text)
}

/// 读取当前 CLIPBOARD 纯文本（失败/没有选区 → None）。绝不写日志。
pub fn get_text() -> Option<String> {
    let output = Command::new("xclip")
        .args(["-selection", "clipboard", "-out"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// 恢复调用前的剪贴板文本；Drop 中只做 best-effort。
pub struct ClipboardGuard {
    old: Option<String>,
    changed: bool,
}

impl ClipboardGuard {
    pub fn new() -> ClipboardGuard {
        ClipboardGuard {
            old: None,
            changed: false,
        }
    }
    pub fn set(&mut self, text: &str) -> Result<(), String> {
        if !self.changed {
            self.old = get_text();
        }
        set_text(text)?;
        self.changed = true;
        Ok(())
    }
}

impl Drop for ClipboardGuard {
    fn drop(&mut self) {
        if self.changed {
            if let Some(old) = self.old.take() {
                let _ = set_text(&old);
            }
        }
    }
}
