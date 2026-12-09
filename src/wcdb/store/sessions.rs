//! 会话列表：`SessionTable` 一行一个会话。

use crate::wcdb::decode;
use crate::wcdb::model::SessionRow;
use crate::wcdb::sqlite::Value;

use super::error::StoreError;
use super::Store;

impl Store {
    pub fn sessions(
        &self,
        limit: usize,
        unread_only: bool,
        groups_only: bool,
        query: &str,
    ) -> Result<Vec<SessionRow>, StoreError> {
        let limit = limit.clamp(1, 200);
        let names = self.contact_names();
        let db = self.open_db("session/session.db")?;
        // 过滤条件在内存里做，所以带条件时多取一些再截断。
        let fetch = if unread_only || groups_only || !query.trim().is_empty() {
            (limit * 5).max(300)
        } else {
            limit
        };
        let rows = db.query(
            "SELECT username, unread_count, summary, last_timestamp, last_msg_type, \
             last_msg_sender, last_sender_display_name FROM SessionTable \
             WHERE last_timestamp > 0 AND username NOT LIKE '@placeholder%' \
             AND username NOT LIKE 'brand%session%' \
             ORDER BY last_timestamp DESC LIMIT ?",
            &[Value::Int(fetch as i64)],
        )?;
        let lowered = query.trim().to_lowercase();
        let mut out = Vec::new();
        for row in &rows.rows {
            let chat_id = row.first().and_then(|value| value.as_str()).unwrap_or("");
            if chat_id.is_empty() {
                continue;
            }
            let unread = row.get(1).and_then(|value| value.as_i64()).unwrap_or(0);
            if unread_only && unread <= 0 {
                continue;
            }
            let is_group = chat_id.contains("@chatroom");
            if groups_only && !is_group {
                continue;
            }
            let name = names.get(chat_id).cloned().unwrap_or_else(|| chat_id.to_string());
            if !lowered.is_empty()
                && !name.to_lowercase().contains(&lowered)
                && !chat_id.to_lowercase().contains(&lowered)
            {
                continue;
            }
            let last_timestamp = row.get(3).and_then(|value| value.as_i64()).unwrap_or(0);
            let last_type = row.get(4).and_then(|value| value.as_i64()).unwrap_or(0);
            let last_sender_id = row.get(5).and_then(|value| value.as_str()).unwrap_or("");
            let last_sender_display = row.get(6).and_then(|value| value.as_str()).unwrap_or("");
            let (base, _) = decode::split_type(last_type);
            let last_sender = if is_group && !last_sender_id.is_empty() {
                names.get(last_sender_id).cloned().unwrap_or_else(|| {
                    if !last_sender_display.is_empty() {
                        last_sender_display.to_string()
                    } else {
                        last_sender_id.to_string()
                    }
                })
            } else {
                String::new()
            };
            out.push(SessionRow {
                chat_id: chat_id.to_string(),
                name,
                is_group,
                unread,
                summary: summary_text(row.get(2)),
                last_timestamp,
                last_type: decode::type_label(base),
                last_sender,
            });
            if out.len() >= limit {
                break;
            }
        }
        Ok(out)
    }
}

/// 会话摘要列是压缩 blob（zstd）或明文，去掉 `发送者:` 前缀。
fn summary_text(value: Option<&Value>) -> String {
    let Some(value) = value else {
        return String::new();
    };
    let text = match value {
        Value::Blob(bytes) => decode::zstd_text(bytes).unwrap_or_default(),
        Value::Text(text) => text.clone(),
        _ => return String::new(),
    };
    match text.split_once(":\n") {
        Some((_, rest)) => rest.to_string(),
        None => text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_drops_sender_prefix() {
        assert_eq!(
            summary_text(Some(&Value::Text("张三:\n你好".to_string()))),
            "你好"
        );
        assert_eq!(summary_text(Some(&Value::Text("你好".to_string()))), "你好");
    }
}
