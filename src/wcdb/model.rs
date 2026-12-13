//! 本地库查询的返回值类型：只描述数据，不含任何 JSON / 文案。
//!
//! MCP 工具层的字段名与中文文案在 `mcp::view` 里组装；这样 wcdb 可以被
//! 其它入口（CLI、HTTP）复用，也方便单测直接断言结构化结果。

use crate::wcdb::sqlite::Value;
use std::path::PathBuf;

/// 联系人一行（`contact.db`）。
pub struct Contact {
    pub chat_id: String,
    pub display_name: String,
    pub nick_name: String,
    pub remark: String,
    pub alias: String,
    pub is_group: bool,
}

/// 会话列表一行（`SessionTable`）。
pub struct SessionRow {
    pub chat_id: String,
    pub name: String,
    pub is_group: bool,
    pub unread: i64,
    pub summary: String,
    pub last_timestamp: i64,
    /// 已映射成可读标签（文本/图片/链接…）。
    pub last_type: String,
    pub last_sender: String,
}

/// 一条消息的原始列，解码与渲染交给 `mcp::view::message`。
pub struct StoredMessage {
    pub local_id: i64,
    pub create_time: i64,
    pub local_type: i64,
    /// `real_sender_id` 在该分片 `Name2Id` 里解析出的 username（可能为空）。
    pub sender_username: String,
    pub content: Value,
    pub ct: i64,
}

/// 一个未读会话，`messages` 是该会话的未读正文（可能被截断）。
pub struct UnreadChat {
    pub chat_id: String,
    pub name: String,
    pub is_group: bool,
    pub unread: i64,
    pub last_timestamp: i64,
    pub messages_truncated: bool,
    pub messages: Vec<StoredMessage>,
}

/// 未读汇总：全库口径 + 本次返回的会话。
pub struct UnreadSummary {
    pub total: i64,
    pub chat_count: i64,
    pub listed_total: i64,
    pub chats: Vec<UnreadChat>,
}

/// 历史消息一页。
pub struct MessagesPage {
    pub chat_id: String,
    pub name: String,
    pub is_group: bool,
    pub total_matched: i64,
    pub offset: usize,
    pub has_more: bool,
    pub messages: Vec<StoredMessage>,
}

/// 本地库诊断信息（不含密钥字节）。
pub struct StatusInfo {
    pub account_dir: String,
    pub db_storage: String,
    pub self_username: String,
    pub keys_file: String,
    pub key_count: usize,
    pub cache_dir: String,
    pub shards: Vec<ShardStatus>,
    pub keys: Vec<String>,
}

pub struct ShardStatus {
    pub path: String,
    pub cached: bool,
}

/// 附件消息的元信息（工具输出的头部）。
pub struct AttachmentMessage {
    pub chat_id: String,
    pub chat_name: String,
    pub local_id: i64,
    pub local_type: i64,
    pub create_time: i64,
    pub sender_username: String,
    /// 解压后的消息正文（图片/视频为空，文件/链接是 appmsg XML）。
    pub body: String,
}

/// 一条消息在本机能找到的附件文件与解码材料。
pub struct Attachment {
    pub message: AttachmentMessage,
    /// image / video / file / voice / link / miniprogram / other
    pub kind: String,
    /// 文件消息的文件名、链接/小程序标题。
    pub title: String,
    /// packed_info_data 里取出的 32 位十六进制文件名主干（图片/视频）。
    pub packed: String,
    /// 图片原图 .dat 路径（优先于 thumb）。
    pub dat: Option<PathBuf>,
    /// 图片缩略图 .dat 路径（原图没下载时只有它）。
    pub thumb: Option<PathBuf>,
    /// 视频 mp4 或文件消息的原文件路径（明文）。
    pub asset: Option<PathBuf>,
    /// 视频封面 jpg（明文）。
    pub thumb_image: Option<PathBuf>,
    /// 说明/故障提示，例如“原图未下载”“这种 appmsg 暂不支持”。
    pub note: String,
}

impl Attachment {
    /// 本地是否有可直接给的明文文件（视频/文件），或可解码的 .dat。
    pub fn has_local_file(&self) -> bool {
        self.dat.is_some() || self.asset.is_some()
    }
}
