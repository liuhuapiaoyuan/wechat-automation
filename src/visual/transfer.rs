//! 图片与文件路径：下载图片到临时 DIB、粘贴文件、发送并校验。

use super::*;
use crate::send::resolve_local_file;
use crate::{clipboard, http_client, image, input};
use std::path::Path;

impl Visual {
    pub fn send_picture(&self, image_url: &str) -> SendResult {
        let value = image_url.trim();
        if !(value.starts_with("http://") || value.starts_with("https://")) {
            return self.send_file(value);
        }
        let _guard = InputGuard::new(self.lock_mouse);
        match self.send_picture_step(value) {
            Ok(()) => SendResult::ok("图片消息发送成功"),
            Err(error) => error.fail(),
        }
    }

    fn send_picture_step(&self, url: &str) -> Result<(), StepError> {
        let dib = download_image_dib(url)?;
        if !clipboard::set_dib(&dib) {
            return Err(StepError::new(
                "IMAGE_CLIPBOARD_FAILED",
                "把图片写入剪贴板失败",
            ));
        }
        self.require_foreground()?;
        self.focus_input()?;
        util::sleep(0.3);
        input::send_keys_default("{Ctrl}v")
            .map_err(|error| StepError::new("SEND_IMAGE_ERROR", error))?;
        util::sleep(0.8);
        input::send_keys_default("{Enter}")
            .map_err(|error| StepError::new("SEND_IMAGE_ERROR", error))?;
        util::sleep(0.6);
        Ok(())
    }

    pub fn send_file(&self, file_path: &str) -> SendResult {
        let path = match resolve_local_file(file_path) {
            Ok(path) => path,
            Err(failure) => return failure,
        };
        let _guard = InputGuard::new(self.lock_mouse);
        match self.send_file_step(&path) {
            Ok(()) => SendResult::ok(format!("发送成功: 已发送本地文件「{}」。", path.display())),
            Err(error) => error.fail(),
        }
    }

    fn send_file_step(&self, path: &Path) -> Result<(), StepError> {
        if !clipboard::set_file_list(&[path.to_string_lossy().to_string()]) {
            return Err(StepError::new(
                "FILE_CLIPBOARD_FAILED",
                format!("把文件写入剪贴板失败: {}", path.display()),
            ));
        }
        self.require_foreground()?;
        self.focus_input()?;
        util::sleep(0.3);
        input::send_keys_default("{Ctrl}v")
            .map_err(|error| StepError::new("SEND_FILE_ERROR", error))?;
        util::sleep(1.0);
        input::send_keys_default("{Enter}")
            .map_err(|error| StepError::new("SEND_FILE_ERROR", error))?;
        util::sleep(0.6);
        Ok(())
    }
}

/// 搜索 + 发送图片 URL / 本地图片路径。
pub fn search_and_send_picture(
    visual: &Visual,
    contact: &str,
    content: &str,
    point: Option<(i32, i32)>,
) -> SendResult {
    let value = content.trim();
    if !(value.starts_with("http://") || value.starts_with("https://")) {
        return search_and_send_file(visual, contact, value, point);
    }
    let search = visual.search_contact_at(contact, point);
    if !search.success {
        return search;
    }
    let send = visual.send_picture(value);
    if !send.success {
        return send;
    }
    SendResult::ok(format!("发送成功: 已向「{}」发送图片消息。", contact))
}

/// 搜索 + 发送本地文件。
pub fn search_and_send_file(
    visual: &Visual,
    contact: &str,
    content: &str,
    point: Option<(i32, i32)>,
) -> SendResult {
    let path = match resolve_local_file(content) {
        Ok(path) => path,
        Err(failure) => return failure,
    };
    let resolved_text = path.display().to_string();
    let search = visual.search_contact_at(contact, point);
    if !search.success {
        return search;
    }
    let send = visual.send_file(&resolved_text);
    if !send.success {
        return send;
    }
    SendResult::ok(format!(
        "发送成功: 已向「{}」发送本地文件「{}」。",
        contact, resolved_text
    ))
}

fn temp_image_path() -> std::path::PathBuf {
    let tick = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|value| value.as_millis())
        .unwrap_or(0);
    let count = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    win::temp_dir().join(format!("wechat_visual_{}_{}.img", tick, count))
}

/// 下载图片 -> 临时文件 -> GDI+ 解码 -> CF_DIB 字节；最多重试 3 次。
fn download_image_dib(url: &str) -> Result<Vec<u8>, StepError> {
    log_info!(TARGET, "开始下载图片: {}", url);
    let mut last_error = String::new();
    for attempt in 0..3 {
        let response = match http_client::get(url, 30, Some(IMAGE_USER_AGENT)) {
            Ok(value) => value,
            Err(error) => {
                last_error = format!("图片下载失败: {}", error);
                if attempt + 1 < 3 {
                    util::sleep(1.0);
                }
                continue;
            }
        };
        if !response.is_success() {
            last_error = format!("图片下载失败: HTTP {}", response.status);
            if attempt + 1 < 3 {
                util::sleep(1.0);
            }
            continue;
        }
        if let Some(content_type) = response.header("content-type") {
            let lower = content_type.to_ascii_lowercase();
            if !lower.starts_with("image/")
                && (lower.contains("text/") || lower.contains("application/json"))
            {
                return Err(StepError::new(
                    "IMAGE_URL_NOT_IMAGE",
                    format!("URL 返回的不是图片类型: {}", content_type),
                ));
            }
        }
        if response.body.is_empty() {
            last_error = "图片下载失败: 响应内容为空".to_string();
            if attempt + 1 < 3 {
                util::sleep(1.0);
            }
            continue;
        }
        let path = temp_image_path();
        if let Err(error) = std::fs::write(&path, &response.body) {
            let _ = std::fs::remove_file(&path);
            last_error = format!("图片下载失败: 无法写入临时文件: {}", error);
            if attempt + 1 < 3 {
                util::sleep(1.0);
            }
            continue;
        }
        let result = image::image_to_dib(&path.to_string_lossy());
        let _ = std::fs::remove_file(&path);
        match result {
            Ok(dib) => {
                log_info!(TARGET, "图片下载并转换为 DIB 成功: {} 字节", dib.len());
                return Ok(dib);
            }
            Err(error) => {
                last_error = format!("图片下载失败: 图片解码失败: {}", error);
                if attempt + 1 < 3 {
                    util::sleep(1.0);
                }
            }
        }
    }
    Err(StepError::new("IMAGE_DOWNLOAD_FAILED", last_error))
}
