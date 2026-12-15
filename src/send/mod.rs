//! 发送领域层：结果类型、文件路径校验与后端调度。
//!
//! 依赖方向（自下而上）：
//!
//! ```text
//! result / paths          ← 纯数据与纯逻辑，谁都可以用
//! dispatch                ← 依赖 result、两个后端（uia / visual）与 wechat::Controller
//! mcp::send / cli         ← 参数解析、确认、锁、输出，不再复制发送策略
//! ```

pub mod dispatch;
pub mod paths;
pub mod result;

pub use dispatch::{dispatch, Kind, Mode};
#[cfg(windows)]
pub use dispatch::{probe_uia, run_visual};
#[cfg(windows)]
pub use paths::resolve_local_file;
pub use result::SendResult;
#[cfg(windows)]
pub use result::MatchInfo;
