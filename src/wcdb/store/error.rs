//! 本地库错误：让调用方按类型判断，而不是在错误文案里找关键词。
//!
//! 文案是给人和模型看的（含下一步该做什么）；`code()` 是给协议层用的稳定标识。

use std::fmt;

/// 缺密钥的错误码：`wechat_extract_keys` 自动提取失败时也复用它。
pub const KEYS_MISSING: &str = "DB_KEYS_MISSING";

#[derive(Debug, Clone)]
pub enum StoreError {
    /// 找不到微信数据目录（未安装 / 未登录 / 需要配置 mcp.account_dir）。
    NoAccount,
    /// 缺密钥：文件不存在、内容为空，或里面没有这个库。
    KeysMissing(String),
    /// 微信的数据目录存在，但目标库文件不在（未登录过该账号等）。
    DbNotFound(String),
    /// 解密副本打不开 / SQL 执行失败。
    Sqlite(String),
    /// 调用参数无法解析（如 chat 为空、匹配到多个会话）。
    Argument(String),
}

impl StoreError {
    /// 稳定的错误码，供 MCP 响应使用。
    pub fn code(&self) -> &'static str {
        match self {
            StoreError::NoAccount => "DB_NOT_FOUND",
            StoreError::KeysMissing(_) => KEYS_MISSING,
            StoreError::DbNotFound(_) => "DB_NOT_FOUND",
            StoreError::Sqlite(_) => "DB_UNAVAILABLE",
            StoreError::Argument(_) => "INVALID_ARGUMENT",
        }
    }

    /// 失败后的下一步建议（可空）。
    pub fn hint(&self) -> Option<&'static str> {
        match self {
            StoreError::NoAccount => Some(
                "先打开并登录微信 4.x；仍找不到就运行 wechat_status 查看 local_db.searched_roots，\
                     或在 config.json 里设置 mcp.account_dir（也可用环境变量 WECHAT_ACCOUNT_DIR，\
                     可指向账号目录或其上级 xwechat_files 目录）",
            ),
            StoreError::KeysMissing(_) => Some(
                "调用 wechat_extract_keys（或运行 `wechat-automation keys`），\
                 也可把 all_keys.json 放到密钥文件路径，或设置环境变量 WECHAT_DB_KEYS",
            ),
            StoreError::DbNotFound(_) => Some("确认该账号在微信里登录过，且库文件未被清理"),
            StoreError::Sqlite(_) => Some("调用 wechat_status 查看解密副本状态；必要时删缓存重试"),
            StoreError::Argument(_) => {
                Some("先用 wechat_list_sessions 或 wechat_search_contacts 确认 chat_id")
            }
        }
    }
}

impl fmt::Display for StoreError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StoreError::NoAccount => write!(
                formatter,
                "找不到微信 4.x 数据目录（xwechat_files/<账号>/db_storage）。\
                 已自动查找 Documents、%USERPROFILE%\\xwechat_files 与各逻辑盘根；\
                 也可在 config.json 的 mcp.account_dir 或环境变量 WECHAT_ACCOUNT_DIR 里指定"
            ),
            StoreError::KeysMissing(detail) => write!(formatter, "{}", detail),
            StoreError::DbNotFound(detail) => write!(formatter, "数据库不存在: {}", detail),
            StoreError::Sqlite(detail) | StoreError::Argument(detail) => {
                write!(formatter, "{}", detail)
            }
        }
    }
}

impl std::error::Error for StoreError {}

/// SQLite / 缓存等底层错误默认归入 `Sqlite`：它们都意味着"读不出这个库"。
impl From<String> for StoreError {
    fn from(detail: String) -> Self {
        StoreError::Sqlite(detail)
    }
}
