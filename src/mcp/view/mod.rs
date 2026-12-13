//! JSON 渲染层：把 `wcdb` 的结构化结果与 `send` 的状态拼成 MCP 响应。
//!
//! 这一层只做"形状 + 文案"：不打开数据库、不做查询、不产生副作用，
//! 因此可以单独构造数据来测字段。

pub mod attach;
pub mod message;

use crate::json::Json;
use crate::util::format_timestamp;
use crate::wcdb::model::{Contact, MessagesPage, SessionRow, StatusInfo, UnreadSummary};
use std::collections::HashMap;

/// 会话摘要在列表里只保留前 200 字。
const SUMMARY_LIMIT: usize = 200;

pub fn contacts(list: &[Contact]) -> Json {
    let items: Vec<Json> = list
        .iter()
        .map(|contact| {
            Json::obj(vec![
                ("chat_id", Json::str_of(contact.chat_id.clone())),
                ("display_name", Json::str_of(contact.display_name.clone())),
                ("nick_name", Json::str_of(contact.nick_name.clone())),
                ("remark", Json::str_of(contact.remark.clone())),
                ("alias", Json::str_of(contact.alias.clone())),
                ("is_group", Json::Bool(contact.is_group)),
            ])
        })
        .collect();
    Json::obj(vec![
        ("count", Json::Int(items.len() as i64)),
        ("contacts", Json::Arr(items)),
    ])
}

pub fn sessions(rows: &[SessionRow]) -> Json {
    let items: Vec<Json> = rows
        .iter()
        .map(|row| {
            Json::obj(vec![
                ("chat_id", Json::str_of(row.chat_id.clone())),
                ("name", Json::str_of(row.name.clone())),
                ("is_group", Json::Bool(row.is_group)),
                ("unread", Json::Int(row.unread)),
                ("last_time", Json::str_of(format_timestamp(row.last_timestamp))),
                ("last_timestamp", Json::Int(row.last_timestamp)),
                ("last_type", Json::str_of(row.last_type.clone())),
                ("last_sender", Json::str_of(row.last_sender.clone())),
                ("last_message", Json::str_of(truncate(&row.summary, SUMMARY_LIMIT))),
            ])
        })
        .collect();
    Json::obj(vec![
        ("count", Json::Int(items.len() as i64)),
        ("sessions", Json::Arr(items)),
    ])
}

pub fn unread(summary: &UnreadSummary, names: &HashMap<String, String>, me: &str) -> Json {
    let chats: Vec<Json> = summary
        .chats
        .iter()
        .map(|chat| {
            let context = message::Context {
                chat_id: &chat.chat_id,
                is_group: chat.is_group,
                names,
                self_username: me,
            };
            let messages: Vec<Json> = chat
                .messages
                .iter()
                .map(|item| message::to_json(item, &context))
                .collect();
            Json::obj(vec![
                ("chat_id", Json::str_of(chat.chat_id.clone())),
                ("name", Json::str_of(chat.name.clone())),
                ("is_group", Json::Bool(chat.is_group)),
                ("unread", Json::Int(chat.unread)),
                ("last_time", Json::str_of(format_timestamp(chat.last_timestamp))),
                ("last_timestamp", Json::Int(chat.last_timestamp)),
                ("messages_truncated", Json::Bool(chat.messages_truncated)),
                ("messages", Json::Arr(messages)),
            ])
        })
        .collect();
    Json::obj(vec![
        ("unread_total", Json::Int(summary.total)),
        ("unread_chat_count", Json::Int(summary.chat_count)),
        ("unread_total_listed", Json::Int(summary.listed_total)),
        ("chat_count", Json::Int(chats.len() as i64)),
        ("chats", Json::Arr(chats)),
    ])
}

pub fn messages(page: &MessagesPage, names: &HashMap<String, String>, me: &str) -> Json {
    let context = message::Context {
        chat_id: &page.chat_id,
        is_group: page.is_group,
        names,
        self_username: me,
    };
    let items: Vec<Json> = page
        .messages
        .iter()
        .map(|item| message::to_json(item, &context))
        .collect();
    Json::obj(vec![
        ("chat_id", Json::str_of(page.chat_id.clone())),
        ("name", Json::str_of(page.name.clone())),
        ("is_group", Json::Bool(page.is_group)),
        ("total_matched", Json::Int(page.total_matched)),
        ("returned", Json::Int(items.len() as i64)),
        ("offset", Json::Int(page.offset as i64)),
        ("has_more", Json::Bool(page.has_more)),
        ("messages", Json::Arr(items)),
    ])
}

pub fn status(info: &StatusInfo) -> Json {
    let shards: Vec<Json> = info
        .shards
        .iter()
        .map(|shard| {
            Json::obj(vec![
                ("path", Json::str_of(shard.path.clone())),
                ("cached", Json::Bool(shard.cached)),
            ])
        })
        .collect();
    let keys: Vec<Json> = info.keys.iter().map(|path| Json::str_of(path.clone())).collect();
    Json::obj(vec![
        ("ok", Json::Bool(true)),
        ("account_dir", Json::str_of(info.account_dir.clone())),
        ("db_storage", Json::str_of(info.db_storage.clone())),
        ("self_username", Json::str_of(info.self_username.clone())),
        ("keys_file", Json::str_of(info.keys_file.clone())),
        ("key_count", Json::Int(info.key_count as i64)),
        ("cache_dir", Json::str_of(info.cache_dir.clone())),
        ("message_shards", Json::Arr(shards)),
        ("keys", Json::Arr(keys)),
        ("raw_db_access", Json::Bool(true)),
    ])
}

/// 按字符数截断，超长补 `…`；会话摘要与消息正文共用，避免两套行为。
pub(super) fn truncate(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let mut out: String = text.chars().take(limit).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncate_keeps_short_text() {
        assert_eq!(truncate("你好", 5), "你好");
        assert_eq!(truncate("一二三四五六", 3), "一二三…");
    }
}
