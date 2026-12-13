//! 附件工具的输出渲染：消息元信息 + 落盘文件清单。

use crate::json::Json;
use crate::util::format_timestamp;
use crate::wcdb::model::Attachment;
use std::path::PathBuf;

/// 落盘文件的用途；`label()` 就是返回给调用方的 `role`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// 可直接打开/发送的成品（明文 JPEG、视频、文件）。
    File,
    /// 图片缩略图。
    Thumbnail,
    /// 微信自己在聊天窗口渲染过的完整预览图（原图残缺时兜底）。
    Preview,
    /// wxgf 只解出一部分时的那一截原图。
    Partial,
    /// 解密后的原始载荷（wxgf 容器等）。
    Original,
}

impl Role {
    pub fn label(self) -> &'static str {
        match self {
            Role::File => "file",
            Role::Thumbnail => "thumbnail",
            Role::Preview => "preview",
            Role::Partial => "partial",
            Role::Original => "original",
        }
    }
}

/// 一个已经落盘的附件文件。
pub struct Saved {
    pub role: Role,
    pub path: PathBuf,
    pub format: String,
    pub bytes: usize,
}

impl Saved {
    pub fn new(role: Role, path: PathBuf, format: &str, bytes: usize) -> Saved {
        Saved {
            role,
            path,
            format: format.to_string(),
            bytes,
        }
    }
}

pub fn attachment(item: &Attachment, scheme: &str, files: &[Saved], note: &str) -> Json {
    let items: Vec<Json> = files
        .iter()
        .map(|file| {
            Json::obj(vec![
                ("role", Json::str_of(file.role.label())),
                ("path", Json::str_of(file.path.display().to_string())),
                ("format", Json::str_of(file.format.clone())),
                ("bytes", Json::Int(file.bytes as i64)),
            ])
        })
        .collect();
    let first = |roles: &[Role]| -> Json {
        roles
            .iter()
            .find_map(|role| files.iter().find(|file| file.role == *role))
            .map(|file| Json::str_of(file.path.display().to_string()))
            .unwrap_or_else(|| Json::str_of(""))
    };
    let source = item
        .asset
        .as_ref()
        .or(item.dat.as_ref())
        .or(item.thumb.as_ref())
        .map(|path| Json::str_of(path.display().to_string()))
        .unwrap_or_else(|| Json::str_of(""));
    Json::obj(vec![
        ("chat_id", Json::str_of(item.message.chat_id.clone())),
        ("chat", Json::str_of(item.message.chat_name.clone())),
        ("local_id", Json::Int(item.message.local_id)),
        ("type", Json::str_of(item.kind.clone())),
        ("title", Json::str_of(item.title.clone())),
        ("sender", Json::str_of(item.message.sender_username.clone())),
        ("create_time", Json::str_of(format_timestamp(item.message.create_time))),
        ("timestamp", Json::Int(item.message.create_time)),
        ("scheme", Json::str_of(scheme.to_string())),
        ("file", first(&[Role::File, Role::Preview, Role::Thumbnail])),
        ("thumbnail", first(&[Role::Thumbnail])),
        ("files", Json::Arr(items)),
        ("source", source),
        ("note", Json::str_of(note)),
    ])
}