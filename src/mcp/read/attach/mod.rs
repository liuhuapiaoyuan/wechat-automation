//! wechat_get_attachment：把消息里的图片/文件/视频落到本地并返回路径。
//!
//! 图片是加密的 .dat，先推出 AES 密钥再解密（见 wcdb::attach），解出来的图片
//! 写到 %LOCALAPPDATA%\wechat-automation\attachments\<会话哈希前 8 位>\。
//! 视频与文件在 msg/video、msg/file 下是明文，直接返回真实路径。

mod image;

use crate::json::Json;
use crate::mcp::outcome::ToolOutcome;
use crate::mcp::view;
use crate::wcdb::attach::{dat, decode_file, FileError};
use crate::wcdb::model::Attachment;
use std::path::Path;

use super::args::{int_arg, str_arg};
use super::db::{db_failure, open_store};

const IMAGE_KEY_HINT: &str = "在微信里把这张图片打开一次后重试；或设置 WECHAT_IMAGE_CODE=<code>（%APPDATA%\\Tencent\\xwechat 下 key_<code>_* 文件名里的数字）";

pub fn tool_get_attachment(args: &Json) -> ToolOutcome {
    let store = match open_store() {
        Ok(store) => store,
        Err(outcome) => return outcome,
    };
    let chat = str_arg(args, "chat");
    if chat.is_empty() {
        return ToolOutcome::fail_with_hint(
            "INVALID_ARGUMENT",
            "缺少 chat 参数",
            "chat 可以是 wxid、群 id（xxx@chatroom）或联系人备注名",
        );
    }
    let local = int_arg(args, "local_id", 0, 0, i64::MAX);
    let local_id = if local > 0 { Some(local) } else { None };
    let item = match store.attachment(&chat, local_id) {
        Ok(item) => item,
        Err(err) => return db_failure(err),
    };
    if item.kind != "image" && item.kind != "video" && item.kind != "file" {
        let detail = if item.note.is_empty() {
            format!("消息类型 {} 没有可导出的附件", item.kind)
        } else {
            item.note.clone()
        };
        return ToolOutcome::fail_with_hint(
            "ATTACHMENT_UNSUPPORTED",
            detail,
            "目前支持图片（image）、视频（video）与文件（file）三类附件",
        );
    }
    let out_dir = str_arg(args, "out_dir");
    let folder = resolve_out_dir(&item, &out_dir);
    let account = store.account_dir().to_path_buf();
    let (scheme, saved, note) = match item.kind.as_str() {
        "image" => {
            let primary = match item.dat.clone().or_else(|| item.thumb.clone()) {
                Some(path) => path,
                None => return missing(&item),
            };
            let decoded = match decode_one(&primary, &account) {
                Ok(decoded) => decoded,
                Err(outcome) => return outcome,
            };
            match image::export(&item, &primary, decoded, &account, &folder) {
                Ok(exported) => (exported.scheme, exported.files, exported.note),
                Err(outcome) => return outcome,
            }
        }
        "video" => {
            let mut files = Vec::new();
            if let Some(asset) = item.asset.clone() {
                let bytes = size_of(&asset);
                files.push(view::attach::Saved::new(
                    view::attach::Role::File,
                    asset,
                    "mp4",
                    bytes,
                ));
            }
            if let Some(poster) = item.thumb_image.clone() {
                let bytes = size_of(&poster);
                files.push(view::attach::Saved::new(
                    view::attach::Role::Thumbnail,
                    poster,
                    "jpg",
                    bytes,
                ));
            }
            ("none".to_string(), files, item.note.clone())
        }
        _ => {
            let Some(asset) = item.asset.clone() else {
                return missing(&item);
            };
            let format = asset
                .extension()
                .map(|ext| ext.to_string_lossy().to_string())
                .unwrap_or_default();
            let bytes = size_of(&asset);
            (
                "none".to_string(),
                vec![view::attach::Saved::new(
                    view::attach::Role::File,
                    asset,
                    &format,
                    bytes,
                )],
                item.note.clone(),
            )
        }
    };
    if saved.is_empty() {
        return missing(&item);
    }
    ToolOutcome::ok(view::attach::attachment(&item, &scheme, &saved, &note))
}

fn resolve_out_dir(item: &Attachment, out_dir: &str) -> std::path::PathBuf {
    if out_dir.is_empty() {
        let tag = crate::md5::md5_hex(item.message.chat_id.as_bytes());
        return crate::wcdb::keys::state_dir()
            .join("attachments")
            .join(&tag[..8]);
    }
    std::path::PathBuf::from(crate::util::expand_user(&crate::util::expand_vars(out_dir)))
}

fn decode_one(path: &Path, account: &Path) -> Result<dat::Decoded, ToolOutcome> {
    decode_file(path, account).map_err(|err| match err {
        FileError::Read(detail) => ToolOutcome::fail_with_hint(
            "ATTACHMENT_UNREADABLE",
            detail,
            "检查文件权限，或在微信里重新打开一次该图片",
        ),
        FileError::Key(detail) => {
            ToolOutcome::fail_with_hint("IMAGE_KEY_UNAVAILABLE", detail, IMAGE_KEY_HINT)
        }
        FileError::Decode(err) => ToolOutcome::fail_with_hint(
            "ATTACHMENT_DECODE_FAILED",
            err.to_string(),
            "在微信里把这张图片打开一次、等它下载完整后重试；msg/attach 下只剩 *_t.dat 说明原图还没下载",
        ),
    })
}

fn size_of(path: &Path) -> usize {
    std::fs::metadata(path)
        .map(|meta| meta.len() as usize)
        .unwrap_or(0)
}

fn missing(item: &Attachment) -> ToolOutcome {
    let detail = if item.note.is_empty() {
        "本地没有找到该消息的附件文件".to_string()
    } else {
        item.note.clone()
    };
    ToolOutcome::fail_with_hint(
        "ATTACHMENT_MISSING",
        format!(
            "消息 {}（{}）没有可用的本地附件：{}",
            item.message.local_id, item.kind, detail
        ),
        "在微信里打开一次这张图片/视频（或让发送方重发）等下载完成后再调用；msg/attach 下只剩 *_t.dat 说明原图没下载",
    )
}
