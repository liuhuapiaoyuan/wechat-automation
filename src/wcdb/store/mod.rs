//! 微信 4.x 本地库的只读查询模型。
//!
//! 全部通过「解密副本 + 只读 SQLite」完成，不写微信原库、不碰微信进程。
//! 未读清单以 `SessionUnreadListTable_1` 为准（实测每个会话的行数等于
//! `unread_count`），再按 `local_id` 到 `Msg_<md5(chat_id)>` 取正文。
//!
//! 本模块只返回 `model` 里的结构化数据，JSON 与文案由 `mcp::view` 组装。

mod attach;
pub mod error;
mod contacts;
mod messages;
mod sessions;
mod status;
mod unread;

use crate::wcdb::cache::DbCache;
use crate::wcdb::crypto::Ctx;
use crate::wcdb::keys::{self, KeyEntry};

use crate::wcdb::model::Contact;
use crate::wcdb::sqlite::Db;
use error::StoreError;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub struct Store {
    account_dir: PathBuf,
    db_dir: PathBuf,
    keys: Vec<KeyEntry>,
    ctx: Ctx,
    cache: DbCache,
    self_username: String,
}

impl Store {
    /// 定位账号目录 + 载入密钥。失败时给出可操作的提示。
    pub fn open() -> Result<Store, StoreError> {
        let account_dir = keys::discover_account_dir().map_err(StoreError::NoAccount)?;
        let keys = keys::load_keys_file().map_err(StoreError::KeysMissing)?;
        if keys.is_empty() {
            return Err(StoreError::KeysMissing(format!(
                "密钥文件为空或不存在：{}\n读库功能需要每个库的 enc_key：\n\
                 1) 打开并登录微信；\n\
                 2) 调 MCP 工具 wechat_extract_keys，或运行 `wechat-automation keys`；\n\
                 3) 也可手动把 all_keys.json 放到该路径，或设置环境变量 WECHAT_DB_KEYS",
                keys::keys_file_path().display()
            )));
        }
        let ctx = Ctx::new()?;
        let db_dir = keys::db_storage_dir(&account_dir);
        let self_username = infer_self_username(&account_dir);
        Ok(Store {
            account_dir,
            db_dir,
            keys,
            ctx,
            cache: DbCache::new(),
            self_username,
        })
    }

    pub fn account_dir(&self) -> &Path {
        &self.account_dir
    }

    pub fn self_username(&self) -> &str {
        &self.self_username
    }

    fn entry_for(&self, rel_path: &str) -> Result<&KeyEntry, StoreError> {
        self.keys
            .iter()
            .find(|entry| entry.rel_path == rel_path)
            .ok_or_else(|| {
                StoreError::KeysMissing(format!(
                    "密钥文件里没有 {}（可用密钥：{} 个，检查是否漏了该库）",
                    rel_path,
                    self.keys.len()
                ))
            })
    }

    /// 解密（或复用缓存）后只读打开一个库。
    fn open_db(&self, rel_path: &str) -> Result<Db, StoreError> {
        let entry = self.entry_for(rel_path)?;
        #[cfg(windows)]
        let src = self.db_dir.join(rel_path.replace('/', "\\"));
        #[cfg(not(windows))]
        let src = self.db_dir.join(rel_path);
        if !src.is_file() {
            return Err(StoreError::DbNotFound(src.display().to_string()));
        }
        let decrypted = self.cache.ensure(&self.ctx, entry, &src)?;
        Db::open_readonly(&decrypted).map_err(StoreError::Sqlite)
    }

    fn has_db(&self, rel_path: &str) -> bool {
        self.keys.iter().any(|entry| entry.rel_path == rel_path)
    }

    fn msg_shards(&self) -> Vec<&KeyEntry> {
        let mut shards: Vec<&KeyEntry> = self
            .keys
            .iter()
            .filter(|entry| {
                entry
                    .rel_path
                    .strip_prefix("message/message_")
                    .and_then(|rest| rest.strip_suffix(".db"))
                    .map(|serial| {
                        !serial.is_empty() && serial.chars().all(|ch| ch.is_ascii_digit())
                    })
                    .unwrap_or(false)
            })
            .collect();
        // 编号大的分片更新，优先查询。
        shards.sort_by(|left, right| right.rel_path.cmp(&left.rel_path));
        shards
    }

    /// username -> 展示名（备注优先）。尽力而为：库打不开时返回空表，由调用方回退到 chat_id。
    pub fn contact_names(&self) -> HashMap<String, String> {
        self.contacts().map(|(names, _)| names).unwrap_or_default()
    }

    /// 把用户输入（wxid / 群 id / 备注 / 昵称）解析成 `(chat_id, 显示名)`。
    ///
    /// 匹配顺序：精确 id → 精确名字 → 唯一子串 → 形如 id 的原文；
    /// 子串命中多个时返回 `StoreError::Argument`（附候选，不出错配）。
    pub fn resolve_chat(&self, query: &str) -> Result<(String, String), StoreError> {
        let raw = query.trim();
        if raw.is_empty() {
            return Err(StoreError::Argument("chat 不能为空".to_string()));
        }
        let (names, list) = self.contacts()?;
        if names.contains_key(raw) {
            return Ok((raw.to_string(), names[raw].clone()));
        }
        let lowered = raw.to_lowercase();
        let mut exact: Option<&Contact> = None;
        let mut partial: Vec<&Contact> = Vec::new();
        for contact in &list {
            let fields = [
                contact.display_name.as_str(),
                contact.remark.as_str(),
                contact.nick_name.as_str(),
                contact.alias.as_str(),
            ];
            if fields
                .iter()
                .any(|field| !field.is_empty() && field.to_lowercase() == lowered)
            {
                if exact.is_none() {
                    exact = Some(contact);
                }
            } else if fields
                .iter()
                .any(|field| !field.is_empty() && field.to_lowercase().contains(&lowered))
            {
                partial.push(contact);
            }
        }
        if let Some(contact) = exact {
            return Ok((contact.chat_id.clone(), contact.display_name.clone()));
        }
        if partial.len() == 1 {
            let contact = partial[0];
            return Ok((contact.chat_id.clone(), contact.display_name.clone()));
        }
        if !partial.is_empty() {
            let names: Vec<String> = partial
                .iter()
                .take(8)
                .map(|contact| format!("{} ({})", contact.display_name, contact.chat_id))
                .collect();
            return Err(StoreError::Argument(format!(
                "「{}」匹配到多个会话：{}；请用括号里的 chat_id 或更完整的名字",
                raw,
                names.join("、")
            )));
        }
        // 直接给 id 的情况：wxid_ / gh_ / @chatroom / 纯数字群号。
        if raw.starts_with("wxid_") || raw.starts_with("gh_") || raw.contains("@chatroom") {
            return Ok((raw.to_string(), raw.to_string()));
        }
        Err(StoreError::Argument(format!(
            "找不到会话「{}」，可先用 wechat_list_sessions 搜索",
            raw
        )))
    }
}

fn infer_self_username(account_dir: &Path) -> String {
    let name = account_dir
        .file_name()
        .map(|value| value.to_string_lossy().to_string())
        .unwrap_or_default();
    match name.rfind('_') {
        Some(index) if index + 1 < name.len() && name[index + 1..].chars().count() >= 4 => {
            name[..index].to_string()
        }
        _ => name,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn infers_self_username_from_account_dir() {
        let account_dir = Path::new("xwechat_files").join("liuhuapiaoyuan_da25");
        let name = infer_self_username(&account_dir);
        assert_eq!(name, "liuhuapiaoyuan");
    }
}
