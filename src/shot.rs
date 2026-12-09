//! 截图交接：把微信窗口拍成 PNG 交给**宿主**的多模态模型去定位。
//!
//! 这里刻意不做识别、也不调用任何大模型：
//!
//! 1. 可选地先把某个联系人搜索出来，让搜索结果停留在屏幕上；
//! 2. 把窗口（或其中一块区域）原样存成 PNG 并返回路径；
//! 3. 调用方（Codex / Claude / DSH 等宿主里的多模态模型）看图后，把目标会话
//!    的**窗口内坐标**通过 `point: {x, y}` 传给发送工具，发送工具再点这个位置、
//!    核验标题、粘贴并回车。
//!
//! 这样多模态能力来自宿主本身，工具不需要配置 API Key，也不会把聊天内容
//! 发到任何第三方服务；坐标在窗口内，窗口被拖动也不受影响（点击前会重新
//! 取一次窗口矩形）。

use std::path::PathBuf;

use crate::image;
use crate::json::Json;
use crate::visual::Visual;
use crate::win;

pub const TARGET: &str = "shot";

/// 截图保留数量上限：超过后删掉最旧的，避免无限占盘。
const MAX_SHOTS: usize = 20;

/// 一次截图的结果。
#[derive(Clone, Debug)]
pub struct Shot {
    pub path: String,
    pub width: u32,
    pub height: u32,
    /// 窗口在屏幕上的矩形 (left, top, width, height)。
    pub window: (i32, i32, i32, i32),
    /// 截图在窗口内的相对矩形 (x, y, width, height)。
    pub region: (i32, i32, i32, i32),
}

impl Shot {
    /// 窗口内坐标 -> 屏幕坐标。
    pub fn screen_point(&self, x: i32, y: i32) -> (i32, i32) {
        (self.window.0 + x, self.window.1 + y)
    }

    /// MCP / CLI 共用的结构化结果。
    pub fn to_json(&self) -> Json {
        Json::obj(vec![
            ("ok", Json::Bool(true)),
            ("path", Json::str_of(self.path.clone())),
            ("width", Json::Int(self.width as i64)),
            ("height", Json::Int(self.height as i64)),
            (
                "window",
                Json::obj(vec![
                    ("left", Json::Int(self.window.0 as i64)),
                    ("top", Json::Int(self.window.1 as i64)),
                    ("width", Json::Int(self.window.2 as i64)),
                    ("height", Json::Int(self.window.3 as i64)),
                ]),
            ),
            (
                "region",
                Json::obj(vec![
                    ("x", Json::Int(self.region.0 as i64)),
                    ("y", Json::Int(self.region.1 as i64)),
                    ("width", Json::Int(self.region.2 as i64)),
                    ("height", Json::Int(self.region.3 as i64)),
                ]),
            ),
            ("message", Json::str_of(HANDOFF_HINT)),
            (
                "next",
                Json::str_of(
                    "用多模态看图 -> 取目标会话行的窗口内坐标 -> 调用 wechat_send_text / \
                     wechat_send_image / wechat_send_file，带上 point:{x,y}（发送工具会重新搜索，结果布局与本图一致）。",
                ),
            ),
        ])
    }
}

/// 截图结果里附带给宿主模型的说明（工具不识别，只交接）。
const HANDOFF_HINT: &str = "截图已保存。本工具不做识别：请用你所在宿主的多模态能力查看上面的图片，\
确定目标会话在窗口内的像素坐标（窗口左上角为 0,0），再把坐标作为 point:{x,y} 传给发送工具。";

/// 截取微信窗口；`search` 有值时先在搜索框里输入并等结果出现。
pub fn capture(
    search: Option<&str>,
    region: Option<(i32, i32, i32, i32)>,
) -> Result<Shot, String> {
    let visual = Visual::from_config()?;
    if let Some(name) = search {
        if name.trim().is_empty() {
            return Err("search 不能为空字符串".to_string());
        }
        visual
            .prepare_search(name)
            .map_err(|error| format!("搜索「{}」失败: {}", name, error))?;
    }
    capture_window(&visual, region)
}

/// 用已经绑定好的窗口截图（调用方已经在对话里，不再重复激活）。
pub fn capture_window(
    visual: &Visual,
    region: Option<(i32, i32, i32, i32)>,
) -> Result<Shot, String> {
    let rect = win::window_rect(visual.hwnd).ok_or_else(|| {
        "无法获取微信窗口矩形（窗口可能已关闭或最小化）".to_string()
    })?;
    let window = (rect.left, rect.top, rect.width(), rect.height());
    if window.2 < 10 || window.3 < 10 {
        return Err(format!(
            "微信窗口尺寸异常（{}x{}），无法截图",
            window.2, window.3
        ));
    }
    let region = match region {
        Some(value) => {
            check_region(window, value)?;
            value
        }
        None => (0, 0, window.2, window.3),
    };
    let image = crate::capture::capture_rect(
        window.0 + region.0,
        window.1 + region.1,
        region.2,
        region.3,
    )?;
    save(image, window, region)
}

/// 校验「窗口内区域」：必须非空且完整落在窗口里。
pub fn check_region(
    window: (i32, i32, i32, i32),
    region: (i32, i32, i32, i32),
) -> Result<(), String> {
    if region.2 <= 0 || region.3 <= 0 {
        return Err(format!(
            "region 宽高必须大于 0（收到 {}x{}）",
            region.2, region.3
        ));
    }
    if region.0 < 0
        || region.1 < 0
        || region.0.saturating_add(region.2) > window.2
        || region.1.saturating_add(region.3) > window.3
    {
        return Err(format!(
            "region ({}, {}, {}x{}) 超出窗口范围 {}x{}（窗口内坐标从左上角 0,0 开始）",
            region.0, region.1, region.2, region.3, window.2, window.3
        ));
    }
    Ok(())
}

fn save(
    image: crate::capture::Image,
    window: (i32, i32, i32, i32),
    region: (i32, i32, i32, i32),
) -> Result<Shot, String> {
    let dir = shots_dir().ok_or_else(|| "无法确定截图目录（LOCALAPPDATA 未设置）".to_string())?;
    std::fs::create_dir_all(&dir).map_err(|error| format!("创建截图目录失败: {}", error))?;
    let time = win::local_time();
    let name = format!(
        "wechat-{:04}{:02}{:02}-{:02}{:02}{:02}-{:03}.png",
        time.year, time.month, time.day, time.hour, time.minute, time.second, time.milliseconds
    );
    let path = dir.join(name);
    let path_text = path.to_string_lossy().to_string();
    image::save_png_bgra(image.width, image.height, &image.pixels, &path_text)?;
    prune(&dir);
    log_info!(
        TARGET,
        "已保存窗口截图: {} ({}x{}, 窗口 {}x{})",
        path_text,
        image.width,
        image.height,
        window.2,
        window.3
    );
    Ok(Shot {
        path: path_text,
        width: image.width,
        height: image.height,
        window,
        region,
    })
}

/// `%LOCALAPPDATA%\wechat-automation\shots`。
pub fn shots_dir() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .map(|base| PathBuf::from(base).join("wechat-automation").join("shots"))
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

/// 解析 "x,y"（CLI `--point`，MCP 也接受字符串形式）。
pub fn parse_point(text: &str) -> Result<(i32, i32), String> {
    let parts: Vec<&str> = text.split(',').map(|part| part.trim()).collect();
    if parts.len() != 2 {
        return Err(format!("point 需要 \"x,y\" 两个整数，收到: {}", text));
    }
    let x = parts[0]
        .parse::<i32>()
        .map_err(|_| format!("point 的 x 不是整数: {}", parts[0]))?;
    let y = parts[1]
        .parse::<i32>()
        .map_err(|_| format!("point 的 y 不是整数: {}", parts[1]))?;
    Ok((x, y))
}

/// 解析 "x,y,width,height"（CLI `--region`）。
pub fn parse_region(text: &str) -> Result<(i32, i32, i32, i32), String> {
    let parts: Vec<&str> = text.split(',').map(|part| part.trim()).collect();
    if parts.len() != 4 {
        return Err(format!(
            "region 需要 \"x,y,width,height\" 四个整数，收到: {}",
            text
        ));
    }
    let mut values = [0i32; 4];
    for (index, part) in parts.iter().enumerate() {
        values[index] = part
            .parse::<i32>()
            .map_err(|_| format!("region 第 {} 个值不是整数: {}", index + 1, part))?;
    }
    let region = (values[0], values[1], values[2], values[3]);
    if region.2 <= 0 || region.3 <= 0 {
        return Err(format!(
            "region 宽高必须大于 0（收到 {}x{}）",
            region.2, region.3
        ));
    }
    Ok(region)
}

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

/// `screenshot` 子命令入口，返回退出码。
pub fn run_cli(args: &[String]) -> i32 {
    let mut search: Option<String> = None;
    let mut region: Option<(i32, i32, i32, i32)> = None;
    let mut json_output = false;

    let mut index = 0usize;
    while index < args.len() {
        let arg = args[index].clone();
        let (name, inline) = match arg.split_once('=') {
            Some((name, value)) if matches!(name, "--search" | "--region") => {
                (name.to_string(), Some(value.to_string()))
            }
            _ => (arg.clone(), None),
        };
        match name.as_str() {
            "-h" | "--help" => {
                usage();
                return 0;
            }
            "--json" => json_output = true,
            "--search" => {
                let value = match inline {
                    Some(value) => value,
                    None => {
                        index += 1;
                        match args.get(index) {
                            Some(value) => value.clone(),
                            None => {
                                eprintln!("参数 --search 缺少取值");
                                return 2;
                            }
                        }
                    }
                };
                search = Some(value);
            }
            "--region" => {
                let value = match inline {
                    Some(value) => value,
                    None => {
                        index += 1;
                        match args.get(index) {
                            Some(value) => value.clone(),
                            None => {
                                eprintln!("参数 --region 缺少取值");
                                return 2;
                            }
                        }
                    }
                };
                match parse_region(&value) {
                    Ok(parsed) => region = Some(parsed),
                    Err(message) => {
                        eprintln!("{}", message);
                        return 2;
                    }
                }
            }
            other => {
                eprintln!("无法识别的参数: {}", other);
                usage();
                return 2;
            }
        }
        index += 1;
    }

    match capture(search.as_deref(), region) {
        Ok(shot) => {
            if json_output {
                println!("{}", shot.to_json().dumps());
            } else {
                println!("窗口截图已保存: {}", shot.path);
                println!(
                    "图片 {}x{}，窗口内坐标原点 = 窗口左上角；对应窗口矩形 ({},{}) {}x{}",
                    shot.width, shot.height, shot.window.0, shot.window.1, shot.window.2, shot.window.3
                );
                println!("下一步: 用多模态模型看图 -> 取目标会话窗口内坐标 -> send 时带 point:x,y");
            }
            0
        }
        Err(message) => {
            if json_output {
                println!(
                    "{}",
                    Json::obj(vec![
                        ("ok", Json::Bool(false)),
                        ("code", Json::str_of("SCREENSHOT_FAILED")),
                        ("message", Json::str_of(message)),
                    ])
                    .dumps()
                );
            } else {
                eprintln!("截图失败: {}", message);
            }
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_point_pairs() {
        assert_eq!(parse_point("12,34").expect("ok"), (12, 34));
        assert_eq!(parse_point(" 0 , 0 ").expect("ok"), (0, 0));
        assert_eq!(parse_point("-5,10").expect("ok"), (-5, 10));
        assert!(parse_point("12").is_err());
        assert!(parse_point("a,b").is_err());
        assert!(parse_point("1,2,3").is_err());
    }

    #[test]
    fn parses_region_quads() {
        assert_eq!(parse_region("0,0,726,1083").expect("ok"), (0, 0, 726, 1083));
        assert!(parse_region("0,0,0,10").is_err());
        assert!(parse_region("0,0,10").is_err());
        assert!(parse_region("x,0,10,10").is_err());
    }

    #[test]
    fn region_must_fit_inside_window() {
        let window = (400, 148, 726, 1083);
        assert!(check_region(window, (0, 0, 726, 1083)).is_ok());
        assert!(check_region(window, (700, 1000, 26, 83)).is_ok());
        assert!(check_region(window, (-1, 0, 10, 10)).is_err());
        assert!(check_region(window, (700, 0, 100, 10)).is_err());
        assert!(check_region(window, (0, 1080, 10, 10)).is_err());
    }

    #[test]
    fn screen_point_offsets_by_window_origin() {
        let shot = Shot {
            path: "x.png".to_string(),
            width: 726,
            height: 1083,
            window: (400, 148, 726, 1083),
            region: (0, 0, 726, 1083),
        };
        assert_eq!(shot.screen_point(0, 0), (400, 148));
        assert_eq!(shot.screen_point(100, 60), (500, 208));
        let value = shot.to_json();
        assert_eq!(
            value.get("path").and_then(|item| item.as_str()),
            Some("x.png")
        );
        assert_eq!(
            value
                .get("window")
                .and_then(|item| item.get("left"))
                .and_then(|item| item.as_i64()),
            Some(400)
        );
    }
}
