//! 微信窗口截图、落盘与历史清理。
//!
//! 只做「拍 + 存」，不识别、不发送；识别交给宿主的多模态模型。

use std::path::PathBuf;

use super::target::{Frame, Region};
use super::Shot;
use crate::capture;
use crate::image;
use crate::visual::Visual;
use crate::win;

/// 截图保留数量上限：超过后删掉最旧的，避免无限占盘。
const MAX_SHOTS: usize = 20;

/// 截取微信窗口（可只截窗口内的 `region`）。
pub fn capture_window(visual: &Visual, region: Option<Region>) -> Result<Shot, String> {
    let rect = win::window_rect(visual.hwnd)
        .ok_or_else(|| "无法获取微信窗口矩形（窗口可能已关闭或最小化）".to_string())?;
    let frame = Frame::new(rect.left, rect.top, rect.width(), rect.height());
    if frame.width < 10 || frame.height < 10 {
        return Err(format!(
            "微信窗口尺寸异常（{}x{}），无法截图",
            frame.width, frame.height
        ));
    }
    let region = region.unwrap_or_else(|| Region::full(&frame));
    region.validate(&frame)?;
    let bounds = region.to_frame(&frame);
    let picture = capture::capture_rect(bounds.left, bounds.top, bounds.width, bounds.height)?;
    let path = save(&picture)?;
    log_info!(
        super::TARGET,
        "已保存窗口截图: {} ({}x{}, 窗口 {}x{})",
        path,
        picture.width,
        picture.height,
        frame.width,
        frame.height
    );
    Ok(Shot {
        path,
        width: picture.width,
        height: picture.height,
        frame,
        region,
    })
}

/// `%LOCALAPPDATA%\wechat-automation\shots`。
pub fn shots_dir() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .map(|base| PathBuf::from(base).join("wechat-automation").join("shots"))
}

fn save(picture: &capture::Image) -> Result<String, String> {
    let dir = shots_dir().ok_or_else(|| "无法确定截图目录（LOCALAPPDATA 未设置）".to_string())?;
    std::fs::create_dir_all(&dir).map_err(|error| format!("创建截图目录失败: {}", error))?;
    let time = win::local_time();
    let name = format!(
        "wechat-{:04}{:02}{:02}-{:02}{:02}{:02}-{:03}.png",
        time.year, time.month, time.day, time.hour, time.minute, time.second, time.milliseconds
    );
    let path = dir.join(name);
    let path_text = path.to_string_lossy().to_string();
    image::save_png_bgra(picture.width, picture.height, &picture.pixels, &path_text)?;
    prune(&dir);
    Ok(path_text)
}

/// 只保留最近的 `MAX_SHOTS` 张截图。
fn prune(dir: &std::path::Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = entries
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("png") {
                return None;
            }
            let modified = entry.metadata().ok()?.modified().ok()?;
            Some((modified, path))
        })
        .collect();
    if files.len() <= MAX_SHOTS {
        return;
    }
    files.sort_by_key(|(modified, _)| *modified);
    let remove = files.len() - MAX_SHOTS;
    for (_, path) in files.into_iter().take(remove) {
        let _ = std::fs::remove_file(path);
    }
}
