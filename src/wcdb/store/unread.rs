//! 未读：全库计数 + 每个会话的未读正文。
//!
//! 正文以 `SessionUnreadListTable_1` 的 `local_id` 为准；清单缺失时退化成
//! 「最近 N 条」，并在结果里标记 `messages_truncated`。

use crate::wcdb::model::{StoredMessage, UnreadChat, UnreadSummary};
use crate::wcdb::sqlite::{Db, Value};
use std::collections::HashMap;

use super::messages::{load_name2id, row_to_stored};
use super::error::StoreError;
use super::Store;

const DEFAULT_CHATS: usize = 10;
const DEFAULT_PER_CHAT: usize = 20;
const MAX_CHATS: usize = 100;
const MAX_PER_CHAT: usize = 100;

impl Store {
    pub fn unread(&self, limit: usize, per_chat: usize) -> Result<UnreadSummary, StoreError> {
        let limit = if limit == 0 {
            DEFAULT_CHATS
        } else {
            limit.clamp(1, MAX_CHATS)
        };
        let per_chat = if per_chat == 0 {
            DEFAULT_PER_CHAT
        } else {
            per_chat.clamp(0, MAX_PER_CHAT)
        };
        let names = self.contact_names();
        let session_db = self.open_db("session/session.db")?;
        let sessions = session_db.query(
            "SELECT username, unread_count, last_timestamp \
             FROM SessionTable WHERE unread_count > 0 AND username NOT LIKE '@placeholder%' \
             AND username NOT LIKE 'brand%session%' \
             ORDER BY last_timestamp DESC LIMIT ?",
            &[Value::Int(limit as i64)],
        )?;
        let unread_ids = self.unread_ids(&session_db);
        let (total, chat_count) = self.unread_totals(&session_db);

        let mut chats = Vec::new();
        let mut listed_total = 0i64;
        for row in &sessions.rows {
            let chat_id = row.first().and_then(|value| value.as_str()).unwrap_or("");
            if chat_id.is_empty() {
                continue;
            }
            let unread = row.get(1).and_then(|value| value.as_i64()).unwrap_or(0);
            let last_timestamp = row.get(2).and_then(|value| value.as_i64()).unwrap_or(0);
            listed_total += unread;
            let mut messages = Vec::new();
            let mut messages_truncated = false;
            if per_chat > 0 {
                let ids = unread_ids.get(chat_id).cloned().unwrap_or_default();
                let (found, truncated) =
                    self.unread_messages_for(chat_id, &ids, unread, per_chat)?;
                messages = found;
                messages_truncated = truncated;
            }
            chats.push(UnreadChat {
                name: names
                    .get(chat_id)
                    .cloned()
                    .unwrap_or_else(|| chat_id.to_string()),
                chat_id: chat_id.to_string(),
                is_group: chat_id.contains("@chatroom"),
                unread,
                last_timestamp,
                messages_truncated,
                messages,
            });
        }
        Ok(UnreadSummary {
            total,
            chat_count,
            listed_total,
            chats,
        })
    }

    /// username -> 该会话的未读 local_id 列表（一次性读全表，约几千行）。
    fn unread_ids(&self, session_db: &Db) -> HashMap<String, Vec<i64>> {
        let mut rowid_to_user: HashMap<i64, String> = HashMap::new();
        if let Ok(rows) = session_db.query("SELECT rowid, user_name FROM Name2Id", &[]) {
            for row in &rows.rows {
                let rowid = row.first().and_then(|value| value.as_i64()).unwrap_or(0);
                let user = row.get(1).and_then(|value| value.as_str()).unwrap_or("");
                if rowid != 0 && !user.is_empty() {
                    rowid_to_user.insert(rowid, user.to_string());
                }
            }
        }
        let mut out: HashMap<String, Vec<i64>> = HashMap::new();
        if let Ok(rows) = session_db.query(
            "SELECT username_id, local_id FROM SessionUnreadListTable_1",
            &[],
        ) {
            for row in &rows.rows {
                let username_id = row.first().and_then(|value| value.as_i64()).unwrap_or(0);
                let local_id = row.get(1).and_then(|value| value.as_i64()).unwrap_or(0);
                if username_id == 0 || local_id == 0 {
                    continue;
                }
                if let Some(user) = rowid_to_user.get(&username_id) {
                    out.entry(user.clone()).or_default().push(local_id);
                }
            }
        }
        out
    }

    /// `(全库未读总数, 有未读的会话数)`，不受 `limit` 截断。
    fn unread_totals(&self, session_db: &Db) -> (i64, i64) {
        let total = session_db
            .query(
                "SELECT COALESCE(SUM(unread_count), 0) FROM SessionTable \
                 WHERE unread_count > 0 AND username NOT LIKE '@placeholder%' \
                 AND username NOT LIKE 'brand%session%'",
                &[],
            )
            .ok()
            .and_then(|rows| {
                rows.rows
                    .first()
                    .and_then(|row| row.first())
                    .and_then(|value| value.as_i64())
            })
            .unwrap_or(0);
        let count = session_db
            .query(
                "SELECT COUNT(*) FROM SessionTable \
                 WHERE unread_count > 0 AND username NOT LIKE '@placeholder%' \
                 AND username NOT LIKE 'brand%session%'",
                &[],
            )
            .ok()
            .and_then(|rows| {
                rows.rows
                    .first()
                    .and_then(|row| row.first())
                    .and_then(|value| value.as_i64())
            })
            .unwrap_or(0);
        (total, count)
    }

    /// 取某个会话的未读正文；返回 `(消息, 是否截断)`。
    fn unread_messages_for(
        &self,
        chat_id: &str,
        ids: &[i64],
        unread: i64,
        per_chat: usize,
    ) -> Result<(Vec<StoredMessage>, bool), StoreError> {
        let tables = self.find_chat_tables(chat_id)?;
        if tables.is_empty() {
            return Ok((Vec::new(), false));
        }
        let mut collected: Vec<StoredMessage> = Vec::new();
        if !ids.is_empty() {
            let mut sorted = ids.to_vec();
            sorted.sort_unstable();
            sorted.dedup();
            let take = per_chat.min(sorted.len());
            let picked = &sorted[sorted.len() - take..];
            for (db, table) in &tables {
                let placeholders = vec!["?"; picked.len()].join(",");
                let sql = format!(
                    "SELECT local_id, local_type, create_time, real_sender_id, \
                     message_content, WCDB_CT_message_content FROM [{}] \
                     WHERE local_id IN ({}) ORDER BY create_time DESC, local_id DESC",
                    table, placeholders
                );
                let params: Vec<Value> = picked.iter().map(|id| Value::Int(*id)).collect();
                let id_to_user = load_name2id(db);
                let rows = match db.query(&sql, &params) {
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
        let truncated = (ids.len() as i64).saturating_sub(collected.len() as i64) > 0;
        if collected.is_empty() && unread > 0 {
            // 清单缺失（折叠群 / 旧数据）：退化成「最近 unread 条」。
            let take = per_chat.min(unread as usize).min(50);
            collected = self.latest_messages(&tables, take)?;
        }
        collected.sort_by(|left, right| {
            (left.create_time, left.local_id).cmp(&(right.create_time, right.local_id))
        });
        Ok((collected, truncated))
    }

    fn latest_messages(
        &self,
        tables: &[(Db, String)],
        take: usize,
    ) -> Result<Vec<StoredMessage>, StoreError> {
        let mut out = Vec::new();
        for (db, table) in tables {
            let sql = format!(
                "SELECT local_id, local_type, create_time, real_sender_id, \
                 message_content, WCDB_CT_message_content FROM [{}] \
                 ORDER BY create_time DESC, local_id DESC LIMIT ?",
                table
            );
            let id_to_user = load_name2id(db);
            let rows = match db.query(&sql, &[Value::Int(take as i64)]) {
                Ok(rows) => rows,
                Err(_) => continue,
            };
            for row in &rows.rows {
                if let Some(message) = row_to_stored(row, &id_to_user) {
                    out.push(message);
                }
            }
        }
        out.sort_by(|left, right| {
            (right.create_time, right.local_id).cmp(&(left.create_time, left.local_id))
        });
        out.truncate(take);
        Ok(out)
    }
}

