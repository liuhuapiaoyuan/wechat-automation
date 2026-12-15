//! Linux 截图：X11 XGetImage + 纯 Rust PNG；Wayland 原生窗口会明确失败，不返回黑图。

use std::path::PathBuf;

use crate::platform::linux::{fs, paths, png, time, x11};
use crate::shot::{Region, Shot};

/// 从属于微信 PID 的可视窗口里挑主窗口。标题只用于打破平局/优先，PID 交叉是前提。
pub(crate) fn pick_main_window(windows: &[x11::WindowInfo]) -> Result<x11::WindowInfo, String> {
    let visible: Vec<&x11::WindowInfo> = windows
        .iter()
        .filter(|w| w.visible && !w.override_redirect && w.width >= 300 && w.height >= 200)
        .collect();
    if visible.is_empty() {
        return Err("没有找到可见的微信主窗口（窗口可能最小化、在别的虚拟桌面，或运行在不受支持的原生 Wayland 会话）".to_string());
    }
    let is_main_title = |title: &str| {
        let lower = title.to_lowercase();
        title.contains("微信") || lower.contains("wechat") || lower.contains("weixin")
    };
    let named: Vec<&x11::WindowInfo> = visible
        .iter()
        .copied()
        .filter(|w| is_main_title(&w.title))
        .collect();
    if named.len() == 1 {
        return Ok(named[0].clone());
    }
    let pool: Vec<&x11::WindowInfo> = if named.is_empty() {
        visible.clone()
    } else {
        named.clone()
    };
    let max_area = pool.iter().map(|w| w.area()).max().unwrap_or(0);
    let largest: Vec<&x11::WindowInfo> =
        pool.into_iter().filter(|w| w.area() == max_area).collect();
    if largest.len() == 1 {
        return Ok(largest[0].clone());
    }
    Err("微信进程有多个同样大小的顶层窗口，无法唯一确定主窗口；中止截图".to_string())
}

fn shots_dir() -> Result<PathBuf, String> {
    let state = paths::state_dir()
        .ok_or_else(|| "无法确定 Linux 状态目录（HOME / XDG_STATE_HOME 未设置）".to_string())?;
    let dir = state.join("shots");
    fs::ensure_private_dir(&dir)?;
    Ok(dir)
}

fn save_png(width: u32, height: u32, pixels: &[u8]) -> Result<String, String> {
    let dir = shots_dir()?;
    let now = time::local_time();
    let name = format!(
        "wechat-{:04}{:02}{:02}-{:02}{:02}{:02}-{:03}.png",
        now.year, now.month, now.day, now.hour, now.minute, now.second, now.milliseconds
    );
    let path = dir.join(&name);
    png::save_png_bgra(width, height, pixels, &path)?;
    let _ = fs::chmod_private(&path);
    Ok(path.to_string_lossy().to_string())
}

/// 截微信主窗口；M4 只支持 X11 整窗/窗口内 region，`search` 先返回明确的不支持。
pub fn capture(search: Option<&str>, region: Option<Region>) -> Result<Shot, String> {
    if search.is_some() {
        return Err("Linux v1 的 screenshot 不支持 --search：自动搜索依赖尚未在真机验证的 AT-SPI 结构；请先在微信中手动打开目标会话再截图".to_string());
    }
    let pids = crate::wcdb::memsniff::linux_weixin_pids();
    if pids.is_empty() {
        return Err(
            "没有找到运行中的官方 Linux 微信进程（wechat_status / doctor linux 可确认依赖与进程）"
                .to_string(),
        );
    }
    let windows = x11::windows_for_pids(&pids)?;
    let main = pick_main_window(&windows)?;
    let frame = main.frame();
    let region = region.unwrap_or_else(|| Region::full(&frame));
    region.validate(&frame)?;
    let display = x11::DisplayHandle::open()?;
    let (width, height, all) = display
        .capture_bgra(main.id)
        .map_err(|err| format!("SCREENSHOT_UNAVAILABLE: {}", err))?;
    if width != main.width || height != main.height {
        return Err("SCREENSHOT_UNAVAILABLE: 截图期间窗口尺寸发生变化，请重试".to_string());
    }
    let width = width as usize;
    let _height = height as usize;
    let (rx, ry) = (region.x as usize, region.y as usize);
    let (rw, rh) = (region.width as usize, region.height as usize);
    let mut cropped = Vec::with_capacity(rw * rh * 4);
    for row in ry..ry + rh {
        let start = (row * width + rx) * 4;
        cropped.extend_from_slice(&all[start..start + rw * 4]);
    }
    let path = save_png(region.width as u32, region.height as u32, &cropped)?;
    crate::log_info!(
        "shot",
        "Linux 截图已保存: {} ({}x{})",
        path,
        region.width,
        region.height
    );
    Ok(Shot {
        path,
        width: region.width as u32,
        height: region.height as u32,
        frame,
        region,
    })
}
