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
//!
//! 结构：
//! - [`target`]：`Frame` / `Region` 类型与 CLI、MCP 共用的解析与校验；
//! - [`capture`](mod@capture)：截图、落盘、历史清理；
//! - [`cli`](mod@cli)：`screenshot` 子命令。

#[cfg(windows)]
mod capture;
#[cfg(windows)]
mod cli;
pub mod target;

use crate::json::Json;
#[cfg(windows)]
use crate::visual::Visual;

#[cfg(windows)]
pub use self::target::parse_point;
pub use self::target::{point_from_json, Frame, Region};

pub const TARGET: &str = "shot";

/// 截图失败的稳定错误码（CLI 与 MCP 共用）。
pub const SCREENSHOT_FAILED: &str = "SCREENSHOT_FAILED";

/// 截图结果里附带给宿主模型的说明（工具不识别，只交接）。
pub const HANDOFF_HINT: &str =
    "截图已保存。本工具不做识别：请用你所在宿主的多模态能力查看上面的图片，\
确定目标会话在窗口内的像素坐标（窗口左上角为 0,0），再把坐标作为 point:{x,y} 传给发送工具。";

/// 建议的下一步。
pub const NEXT_HINT: &str = "用多模态看图 -> 取目标会话行的窗口内坐标 -> 调用 wechat_send_text / \
wechat_send_image / wechat_send_file，带上 point:{x,y}（发送工具会重新搜索，结果布局与本图一致）。";

/// 一次截图的结果。
#[derive(Clone, Debug)]
pub struct Shot {
    pub path: String,
    pub width: u32,
    pub height: u32,
    /// 窗口的屏幕矩形。
    pub frame: Frame,
    /// 截图在窗口内的相对矩形。
    pub region: Region,
}

impl Shot {
    /// MCP / CLI 共用的结构化结果。
    pub fn to_json(&self) -> Json {
        Json::obj(vec![
            ("ok", Json::Bool(true)),
            ("path", Json::str_of(self.path.clone())),
            ("width", Json::Int(self.width as i64)),
            ("height", Json::Int(self.height as i64)),
            ("window", self.frame.to_json()),
            ("region", self.region.to_json()),
            ("message", Json::str_of(HANDOFF_HINT)),
            ("next", Json::str_of(NEXT_HINT)),
        ])
    }
}

/// 截取微信窗口；`search` 有值时先在搜索框里输入并等结果出现。
///
/// 先搜索再截图，保证宿主看到的布局和发送工具重新搜索后的布局一致。
#[cfg(windows)]
pub fn capture(search: Option<&str>, region: Option<Region>) -> Result<Shot, String> {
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
#[cfg(windows)]
pub fn capture_window(visual: &Visual, region: Option<Region>) -> Result<Shot, String> {
    capture::capture_window(visual, region)
}

/// `screenshot` 子命令入口，返回退出码。
#[cfg(windows)]
pub fn run_cli(args: &[String]) -> i32 {
    cli::run_cli(args)
}

/// Linux 的 X11 截图入口（CLI 参数解析在 platform::linux::cli）。
#[cfg(target_os = "linux")]
pub fn run_cli(args: &[String]) -> i32 {
    crate::platform::linux::cli::run_screenshot(args)
}

#[cfg(target_os = "linux")]
pub fn capture(search: Option<&str>, region: Option<Region>) -> Result<Shot, String> {
    crate::platform::linux::screen::capture(search, region)
}
