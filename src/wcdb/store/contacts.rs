//! 联系人：一次读全表，供解析会话名与搜索复用。

use crate::wcdb::model::Contact;
use std::collections::HashMap;

use super::error::StoreError;
use super::Store;

impl Store {
    /// username -> 展示名 + 联系人列表；没有联系人库时返回空。
    pub fn contacts(&self) -> Result<(HashMap<String, String>, Vec<Contact>), StoreError> {
        let mut names = HashMap::new();
        if !self.has_db("contact/contact.db") {
            return Ok((names, Vec::new()));
        }
        let db = self.open_db("contact/contact.db")?;
        let rows = db.query(
            "SELECT username, nick_name, remark, alias FROM contact",
            &[],
        )?;
        let mut list = Vec::with_capacity(rows.rows.len());
        for row in &rows.rows {
            let username = row
                .first()
                .and_then(|value| value.as_str())
                .unwrap_or("")
                .to_string();
            if username.is_empty() {
                continue;
            }
            let nick = row.get(1).and_then(|value| value.as_str()).unwrap_or("").to_string();
            let remark = row.get(2).and_then(|value| value.as_str()).unwrap_or("").to_string();
            let alias = row.get(3).and_then(|value| value.as_str()).unwrap_or("").to_string();
            let display = if !remark.is_empty() {
                remark.clone()
            } else if !nick.is_empty() {
                nick.clone()
            } else {
                username.clone()
            };
            names.insert(username.clone(), display.clone());
            list.push(Contact {
                is_group: username.contains("@chatroom"),
                chat_id: username,
                display_name: display,
                nick_name: nick,
                remark,
                alias,
            });
        }
        Ok((names, list))
    }

    /// 按关键字过滤联系人（空关键字返回全部，最多 `limit` 条）。
    pub fn search_contacts(&self, query: &str, limit: usize) -> Result<Vec<Contact>, StoreError> {
        let (_, list) = self.contacts()?;
        let lowered = query.trim().to_lowercase();
        let limit = limit.clamp(1, 200);
        let mut out = Vec::new();
        for contact in list {
            if !lowered.is_empty() {
                let fields = [
                    contact.display_name.as_str(),
                    contact.remark.as_str(),
                    contact.nick_name.as_str(),
                    contact.alias.as_str(),
                    contact.chat_id.as_str(),
                ];
                if !fields
                    .iter()
                    .any(|field| field.to_lowercase().contains(&lowered))
                {
                    continue;
                }
            }
            out.push(contact);
            if out.len() >= limit {
                break;
            }
        }
        Ok(out)
    }
}
