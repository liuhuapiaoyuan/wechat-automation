//! 消息页：定位会话的消息表、取一页、换算成 `StoredMessage`。

use crate::wcdb::model::{MessagesPage, StoredMessage};
use crate::wcdb::sqlite::{Db, Value};
use std::collections::HashMap;

use super::error::StoreError;
use super::Store;

/// 单页上限，防止一次拉几十万条。
const MAX_PAGE: usize = 300;

const COLUMNS: &str = "local_id, local_type, create_time, real_sender_id, \
                       message_content, WCDB_CT_message_content";

impl Store {
    pub fn messages(
        &self,
        chat: &str,
        limit: usize,
        offset: usize,
    ) -> Result<MessagesPage, StoreError> {
        let limit = limit.clamp(1, MAX_PAGE);
        let (chat_id, name) = self.resolve_chat(chat)?;
        let is_group = chat_id.contains("@chatroom");
        let tables = self.find_chat_tables(&chat_id)?;
        let mut total_matched = 0i64;
        let mut collected: Vec<StoredMessage> = Vec::new();
        if !tables.is_empty() {
            let need = limit + offset + 1;
            for (db, table) in &tables {
                if let Ok(Some(value)) =
                    db.scalar(&format!("SELECT COUNT(*) FROM [{}]", table), &[])
                {
                    total_matched += value.as_i64().unwrap_or(0);
                }
                let sql = format!(
                    "SELECT {} FROM [{}] ORDER BY create_time DESC, local_id DESC LIMIT ?",
                    COLUMNS, table
                );
                let id_to_user = load_name2id(db);
                let rows = match db.query(&sql, &[Value::Int(need as i64)]) {
                    Ok(rows) => rows,
                    Err(_) => continue,
                };
                for row in &rows.rows {
                    if let Some(message) = row_to_stored(row, &id_to_user) {
                        collected.push(message);
                    }
                }
            }
        }
        collected.sort_by(|left, right| {
            (right.create_time, right.local_id).cmp(&(left.create_time, left.local_id))
        });
        let has_more =
            collected.len() > offset + limit || total_matched > (offset + limit) as i64;
        let mut page: Vec<StoredMessage> = collected
            .into_iter()
            .skip(offset)
            .take(limit)
            .collect();
        page.sort_by(|left, right| {
            (left.create_time, left.local_id).cmp(&(right.create_time, right.local_id))
        });
        Ok(MessagesPage {
            chat_id,
            name,
            is_group,
            total_matched,
            offset,
            has_more,
            messages: page,
        })
    }

    /// 找到某个会话的消息表；同一张表可能存在于多个分片（历史副本），
    /// 按 `MAX(create_time)` 只取最新的那份——旧分片里同名的表是历史副本，
    /// `local_id` 各自编号，混着查会把别的会话的旧消息当成本会话的消息。
    pub(super) fn find_chat_tables(&self, chat_id: &str) -> Result<Vec<(Db, String)>, StoreError> {
        let mut tables = self.all_chat_tables(chat_id)?;
        tables.truncate(1);
        Ok(tables)
    }

    /// 会话消息表的所有分片副本，按 `MAX(create_time)` 从新到旧；附件查找要在
    /// 全部分片里找——老消息可能只留在旧分片里。
    pub(super) fn all_chat_tables(&self, chat_id: &str) -> Result<Vec<(Db, String)>, StoreError> {
        let table = format!("Msg_{}", crate::md5::md5_hex(chat_id.as_bytes()));
        let mut hits: Vec<(i64, Db, String)> = Vec::new();
        for shard in self.msg_shards() {
            let db = match self.open_db(&shard.rel_path) {
                Ok(db) => db,
                Err(_) => continue,
            };
            let exists = db
                .query(
                    "SELECT 1 FROM sqlite_master WHERE type='table' AND name=?",
                    &[Value::Text(table.clone())],
                )
                .map(|rows| !rows.rows.is_empty())
                .unwrap_or(false);
            if !exists {
                continue;
            }
            let newest = db
                .scalar(&format!("SELECT MAX(create_time) FROM [{}]", table), &[])
                .ok()
                .flatten()
                .and_then(|value| value.as_i64())
                .unwrap_or(0);
            hits.push((newest, db, table.clone()));
        }
        hits.sort_by_key(|hit| std::cmp::Reverse(hit.0));
        Ok(hits.into_iter().map(|(_, db, table)| (db, table)).collect())
    }
}

/// 分片内的 `rowid -> username` 映射（消息表只存 `real_sender_id`）。
pub(super) fn load_name2id(db: &Db) -> HashMap<i64, String> {
    let mut map = HashMap::new();
    if let Ok(rows) = db.query("SELECT rowid, user_name FROM Name2Id", &[]) {
        for row in &rows.rows {
            let rowid = row.first().and_then(|value| value.as_i64()).unwrap_or(0);
            let user = row.get(1).and_then(|value| value.as_str()).unwrap_or("");
            if rowid != 0 && !user.is_empty() {
                map.insert(rowid, user.to_string());
            }
        }
    }
    map
}

/// 把列转成结构化消息（sender username 在这里解析，解码层不再依赖 DB）。
pub(super) fn row_to_stored(
    row: &[Value],
    id_to_user: &HashMap<i64, String>,
) -> Option<StoredMessage> {
    let local_id = row.first().and_then(|value| value.as_i64())?;
    let local_type = row.get(1).and_then(|value| value.as_i64()).unwrap_or(0);
    let create_time = row.get(2).and_then(|value| value.as_i64()).unwrap_or(0);
    let real_sender_id = row.get(3).and_then(|value| value.as_i64()).unwrap_or(0);
    let content = row.get(4).cloned().unwrap_or(Value::Null);
    let ct = row.get(5).and_then(|value| value.as_i64()).unwrap_or(0);
    Some(StoredMessage {
        local_id,
        create_time,
        local_type,
        sender_username: id_to_user.get(&real_sender_id).cloned().unwrap_or_default(),
        content,
        ct,
    })
}
