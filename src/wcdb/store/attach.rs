//! 附件定位：把一条消息映射到微信目录里的本地文件。
//!
//! 图片/视频的文件名来自消息的 packed_info_data（protobuf 里一段 32 位 ASCII
//! hex），目录是 msg/attach/<md5(chat_id)>/<YYYY-MM>/Img/；文件消息的文件名就是
//! appmsg 的 <title>，落在 msg/file/<YYYY-MM>/。

use crate::wcdb::decode;
use crate::wcdb::model::{Attachment, AttachmentMessage};
use crate::wcdb::sqlite::{Db, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use super::error::StoreError;
use super::messages::load_name2id;
use super::Store;

/// 不带 local_id 时，往回找多少条消息。
const LOOKBACK: i64 = 80;

const COLUMNS_PACKED: &str = "local_id, local_type, create_time, real_sender_id, \
                              message_content, WCDB_CT_message_content, packed_info_data";
const COLUMNS_PLAIN: &str = "local_id, local_type, create_time, real_sender_id, \
                             message_content, WCDB_CT_message_content";

struct RawMessage {
    local_id: i64,
    local_type: i64,
    create_time: i64,
    real_sender_id: i64,
    content: Value,
    ct: i64,
    packed: Vec<u8>,
}

impl Store {
    /// 取会话里某条消息的附件：给了 local_id 就只看这一条，否则从最新往回找。
    pub fn attachment(&self, chat: &str, local_id: Option<i64>) -> Result<Attachment, StoreError> {
        let (chat_id, chat_name) = self.resolve_chat(chat)?;
        // 指定 local_id 时要在所有分片里找：历史消息可能只留在旧分片里。
        let tables = if local_id.is_some() {
            self.all_chat_tables(&chat_id)?
        } else {
            self.find_chat_tables(&chat_id)?
        };
        let mut fallback: Option<Attachment> = None;
        for (db, table) in &tables {
            let rows = query_messages(db, table, local_id)?;
            let names = load_name2id(db);
            for raw in &rows {
                let (base, _) = decode::split_type(raw.local_type);
                if !matches!(base, 3 | 34 | 43 | 49) {
                    continue;
                }
                let item = self.build_attachment(&chat_id, &chat_name, raw, &names);
                if item.has_local_file() {
                    return Ok(item);
                }
                if fallback.is_none() {
                    fallback = Some(item);
                }
            }

        }
        fallback.ok_or_else(|| {
            StoreError::Argument(format!(
                "会话 {} 里没有找到带附件的消息（可指定 local_id 精确取某条）",
                chat_id
            ))
        })
    }

    fn build_attachment(
        &self,
        chat_id: &str,
        chat_name: &str,
        raw: &RawMessage,
        names: &HashMap<i64, String>,
    ) -> Attachment {
        let (base, _) = decode::split_type(raw.local_type);
        let body = decode::decompress_text(&raw.content, raw.ct);
        let packed = find_packed_hex(&raw.packed).unwrap_or_default();
        let mut kind = decode::type_label(base);
        let mut title = String::new();
        let mut dat = None;
        let mut thumb = None;
        let mut asset = None;
        let mut thumb_image = None;
        let mut note = String::new();
        let msg_dir = self.account_dir().join("msg");
        let stamp = crate::util::format_timestamp(raw.create_time);
        let month = stamp.get(..7).unwrap_or("").to_string();
        match base {
            3 => {
                if packed.is_empty() {
                    note = "消息里没有附件文件名（packed_info_data 为空）".to_string();
                } else {
                    let found = locate_image(&msg_dir, chat_id, &month, &packed);
                    dat = found.0;
                    thumb = found.1;
                    if dat.is_none() {
                        if thumb.is_some() {
                            note = "原图还没下载到本机，先用缩略图顶着（尺寸小很多）".to_string();
                        } else {
                            note = "msg/attach 下找不到这个文件（可能没下载或已被清理）".to_string();
                        }
                    }
                }
            }
            43 => {
                if packed.is_empty() {
                    note = "消息里没有附件文件名（packed_info_data 为空）".to_string();
                } else {
                    let found = locate_video(&msg_dir, &month, &packed);
                    asset = found.0;
                    thumb_image = found.1;
                    if asset.is_none() {
                        note = "msg/video 下找不到这个视频（可能没下载或已被清理）".to_string();
                    }
                }
            }
            49 => {
                let app_type = decode::xml_child_text(&body, "type").unwrap_or_default();
                title = decode::xml_child_text(&body, "title").unwrap_or_default();
                kind = appmsg_kind(&app_type);
                if kind == "file" && !title.is_empty() {
                    asset = locate_file(&msg_dir, &month, title.trim());
                    if asset.is_none() {
                        note = "msg/file 下找不到该文件（可能已过期或未下载成功）".to_string();
                    }
                } else if kind == "file" {
                    note = "appmsg 里没有文件名".to_string();
                } else {
                    note = format!("这种 appmsg（type={}）暂不支持取附件", app_type);
                }
            }
            34 => {
                note = "语音消息暂不支持导出".to_string();
            }
            _ => {}
        }
        Attachment {
            message: AttachmentMessage {
                chat_id: chat_id.to_string(),
                chat_name: chat_name.to_string(),
                local_id: raw.local_id,
                local_type: raw.local_type,
                create_time: raw.create_time,
                sender_username: names.get(&raw.real_sender_id).cloned().unwrap_or_default(),
                body,
            },
            kind,
            title,
            packed,
            dat,
            thumb,
            asset,
            thumb_image,
            note,
        }
    }
}

fn query_messages(db: &Db, table: &str, local_id: Option<i64>) -> Result<Vec<RawMessage>, StoreError> {
    let order = match local_id {
        Some(_) => "WHERE local_id = ?",
        None => "ORDER BY create_time DESC, local_id DESC LIMIT ?",
    };
    let params = [Value::Int(local_id.unwrap_or(LOOKBACK))];
    let sql = format!("SELECT {} FROM [{}] {}", COLUMNS_PACKED, table, order);
    let rows = match db.query(&sql, &params) {
        Ok(rows) => rows,
        Err(_) => {
            let sql = format!("SELECT {} FROM [{}] {}", COLUMNS_PLAIN, table, order);
            let rows = db.query(&sql, &params).map_err(StoreError::Sqlite)?;
            return Ok(rows
                .rows
                .iter()
                .filter_map(|row| raw_from(row, false))
                .collect());
        }
    };
    Ok(rows
        .rows
        .iter()
        .filter_map(|row| raw_from(row, true))
        .collect())
}

fn raw_from(row: &[Value], has_packed: bool) -> Option<RawMessage> {
    Some(RawMessage {
        local_id: row.first()?.as_i64()?,
        local_type: row.get(1).and_then(|value| value.as_i64()).unwrap_or(0),
        create_time: row.get(2).and_then(|value| value.as_i64()).unwrap_or(0),
        real_sender_id: row.get(3).and_then(|value| value.as_i64()).unwrap_or(0),
        content: row.get(4).cloned().unwrap_or(Value::Null),
        ct: row.get(5).and_then(|value| value.as_i64()).unwrap_or(0),
        packed: if has_packed {
            row.get(6)
                .and_then(|value| value.as_bytes())
                .map(|bytes| bytes.to_vec())
                .unwrap_or_default()
        } else {
            Vec::new()
        },
    })
}

/// packed_info_data 是 protobuf，附件文件名是里面连续 32 个 ASCII 十六进制字符。
fn find_packed_hex(blob: &[u8]) -> Option<String> {
    let mut start: Option<usize> = None;
    for (index, byte) in blob.iter().enumerate() {
        if byte.is_ascii_hexdigit() {
            if start.is_none() {
                start = Some(index);
            }
        } else if let Some(begin) = start.take() {
            let len = index - begin;
            if len >= 32 {
                let text = String::from_utf8_lossy(&blob[begin..begin + len]).to_string();
                return Some(text[..32].to_string());
            }
        }
    }
    if let Some(begin) = start {
        let len = blob.len() - begin;
        if len >= 32 {
            let text = String::from_utf8_lossy(&blob[begin..begin + len]).to_string();
            return Some(text[..32].to_string());
        }
    }
    None
}

fn appmsg_kind(app_type: &str) -> String {
    match app_type {
        "6" => "file".to_string(),
        "5" => "link".to_string(),
        "19" => "merged_forward".to_string(),
        "33" | "36" | "44" => "miniprogram".to_string(),
        "57" => "quote".to_string(),
        _ => "appmsg".to_string(),
    }
}

fn locate_image(
    msg: &Path,
    chat_id: &str,
    month: &str,
    stem: &str,
) -> (Option<PathBuf>, Option<PathBuf>) {
    let root = msg
        .join("attach")
        .join(crate::md5::md5_hex(chat_id.as_bytes()));
    let mut full = None;
    let mut small = None;
    let variants = [
        (format!("{}.dat", stem), true),
        (format!("{}_W.dat", stem), true),
        (format!("{}_h.dat", stem), true),
        (format!("{}_t.dat", stem), false),
        (format!("{}_t_W.dat", stem), false),
    ];
    for dir in image_dirs(&root, month) {
        for (name, is_full) in &variants {
            let path = dir.join(name);
            if !path.is_file() {
                continue;
            }
            if *is_full {
                if full.is_none() {
                    full = Some(path);
                }
            } else if small.is_none() {
                small = Some(path);
            }
        }
    }
    (full, small)
}

fn image_dirs(root: &Path, month: &str) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let first = root.join(month).join("Img");
    if first.is_dir() {
        dirs.push(first);
    }
    for path in recency_dirs(root) {
        let dir = path.join("Img");
        if dir.is_dir() && !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    dirs
}

fn locate_video(
    msg: &Path,
    month: &str,
    stem: &str,
) -> (Option<PathBuf>, Option<PathBuf>) {
    let mut video = None;
    let mut poster = None;
    let variants = [
        (format!("{}.mp4", stem), true),
        (format!("{}_raw.mp4", stem), true),
        (format!("{}.jpg", stem), false),
        (format!("{}_thumb.jpg", stem), false),
    ];
    for dir in month_dirs(&msg.join("video"), month) {
        for (name, is_video) in &variants {
            let path = dir.join(name);
            if !path.is_file() {
                continue;
            }
            if *is_video {
                if video.is_none() {
                    video = Some(path);
                }
            } else if poster.is_none() {
                poster = Some(path);
            }
        }
    }
    (video, poster)
}

fn locate_file(msg: &Path, month: &str, title: &str) -> Option<PathBuf> {
    if title.is_empty() || title.contains(['/', '\\', ':']) {
        return None;
    }
    for dir in month_dirs(&msg.join("file"), month) {
        let path = dir.join(title);
        if path.is_file() {
            return Some(path);
        }
    }
    None
}

fn month_dirs(root: &Path, month: &str) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let first = root.join(month);
    if first.is_dir() {
        dirs.push(first);
    }
    for path in recency_dirs(root) {
        if !dirs.contains(&path) {
            dirs.push(path);
        }
    }
    dirs
}

/// 列出目录下的子目录，按名字倒序（YYYY-MM 越大越新）。
fn recency_dirs(root: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut dirs: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    dirs.sort_by(|left, right| right.cmp(left));
    dirs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_packed_hex() {
        let mut blob = vec![0x08, 0x02, 0x10, 0x03, 0x1a, 0x22, 0x22, 0x20];
        blob.extend_from_slice(b"990fbc68cf81b7023c2482d673106026");
        blob.extend_from_slice(&[0x58, 0x00]);
        assert_eq!(
            find_packed_hex(&blob).as_deref(),
            Some("990fbc68cf81b7023c2482d673106026")
        );
    }

    #[test]
    fn ignores_blob_without_hex() {
        assert_eq!(find_packed_hex(&[0x08, 0x02, 0x58, 0x00]), None);
    }
}