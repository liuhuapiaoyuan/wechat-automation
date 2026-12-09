//! 把一条 `StoredMessage` 渲染成 MCP 的 message 对象。
//!
//! 字段与文档 `docs/MCP_INTEGRATION.md` 对齐；媒体落盘（图片/文件本地路径）
//! 属于后续 `wechat_get_attachment` 的范围，这里只给类型与文本。

use crate::json::Json;
use crate::util::format_timestamp;
use crate::wcdb::decode::{self, xml_attr_in, xml_block, xml_child_text};
use crate::wcdb::model::StoredMessage;
use std::collections::HashMap;

/// 渲染一条消息需要的上下文（群成员名、自己是谁）。
pub struct Context<'a> {
    pub chat_id: &'a str,
    pub is_group: bool,
    pub names: &'a HashMap<String, String>,
    pub self_username: &'a str,
}

pub fn to_json(message: &StoredMessage, context: &Context) -> Json {
    let content = decode::decompress_text(&message.content, message.ct);
    let mut body = content.as_str();
    let mut sender_from_body = "";
    if context.is_group {
        if let Some((head, rest)) = content.split_once(":\n") {
            sender_from_body = head;
            body = rest;
        }
    }

    let sender_uid = message.sender_username.as_str();
    let sender_name = if context.is_group {
        if !sender_uid.is_empty() && sender_uid != context.chat_id {
            display_sender(sender_uid, context)
        } else if !sender_from_body.is_empty() {
            display_sender(sender_from_body, context)
        } else {
            String::new()
        }
    } else if !sender_uid.is_empty() {
        display_sender(sender_uid, context)
    } else {
        String::new()
    };

    let (base, sub) = decode::split_type(message.local_type);
    let mut msg_type = decode::type_label(base);
    let text: String;
    let mut quoted: Option<Json> = None;
    let mut url = String::new();
    let mut description = String::new();

    match base {
        1 => text = body.to_string(),
        3 => text = "[图片]".to_string(),
        34 | 47 | 43 => {
            text = match base {
                34 => "[语音]".to_string(),
                47 => "[表情]".to_string(),
                _ => "[视频]".to_string(),
            }
        }
        48 => {
            let poiname = xml_attr_in(body, "location", "poiname").unwrap_or_default();
            let label = xml_attr_in(body, "location", "label").unwrap_or_default();
            text = format!("[位置] {} {}", poiname, label).trim().to_string();
        }
        50 => {
            let voip = xml_child_text(body, "msg")
                .map(|value| decode::collapse(&value))
                .unwrap_or_default();
            text = if voip.is_empty() {
                "[通话]".to_string()
            } else {
                format!("[通话] {}", voip)
            };
        }
        10000 => {
            let clean = decode::strip_tags(body);
            text = if clean.is_empty() {
                "[系统消息]".to_string()
            } else {
                format!("[系统] {}", clean)
            };
        }
        10002 => {
            let clean = decode::strip_tags(body);
            text = format!("[撤回/系统] {}", super::truncate(&clean, 200));
        }
        49 => {
            let appmsg = xml_block(body, "appmsg").map(|inner| inner.to_string());
            let Some(appmsg) = appmsg else {
                text = super::truncate(body, 500);
                return render(message, sender_name, msg_type, text, url, quoted, description);
            };
            let title = xml_child_text(&appmsg, "title")
                .map(|value| decode::collapse(&value))
                .unwrap_or_default();
            let desc = xml_child_text(&appmsg, "des")
                .map(|value| decode::collapse(&value))
                .unwrap_or_default();
            url = xml_child_text(&appmsg, "url").unwrap_or_default().trim().to_string();
            let app_type = xml_child_text(&appmsg, "type")
                .and_then(|value| value.trim().parse::<i64>().ok())
                .unwrap_or(sub);
            match app_type {
                57 => {
                    msg_type = "quote".to_string();
                    let refer = xml_block(&appmsg, "refermsg").map(|inner| inner.to_string());
                    let ref_name = refer
                        .as_deref()
                        .and_then(|xml| xml_child_text(xml, "displayname"))
                        .map(|value| decode::collapse(&value))
                        .unwrap_or_default();
                    let ref_body = refer
                        .as_deref()
                        .and_then(|xml| xml_child_text(xml, "content"))
                        .map(|value| decode::collapse(&value))
                        .unwrap_or_default();
                    text = title;
                    if !ref_body.is_empty() {
                        quoted = Some(Json::obj(vec![
                            ("sender", Json::str_of(ref_name)),
                            ("text", Json::str_of(super::truncate(&ref_body, 300))),
                        ]));
                    }
                }
                6 => {
                    msg_type = "file".to_string();
                    text = format!("[文件] {}", title);
                }
                19 => {
                    msg_type = "merged_forward".to_string();
                    text = format!("[合并转发] {}", title);
                    description = desc;
                }
                5 => {
                    msg_type = "link".to_string();
                    text = format!("[链接] {}", title);
                    description = desc;
                }
                33 | 36 | 44 => {
                    msg_type = "miniprogram".to_string();
                    text = format!("[小程序] {}", title);
                    description = desc;
                }
                other => {
                    msg_type = format!("appmsg_{}", other);
                    text = if !title.is_empty() {
                        title
                    } else if !desc.is_empty() {
                        desc
                    } else {
                        format!("[应用消息 type={}]", other)
                    };
                }
            }
        }
        _ => text = super::truncate(body, 500),
    }
    render(message, sender_name, msg_type, text, url, quoted, description)
}

/// 组装最终对象：只在有值时附带 url / quoted / description。
fn render(
    message: &StoredMessage,
    sender: String,
    msg_type: String,
    text: String,
    url: String,
    quoted: Option<Json>,
    description: String,
) -> Json {
    let mut fields: Vec<(&str, Json)> = vec![
        ("local_id", Json::Int(message.local_id)),
        ("time", Json::str_of(format_timestamp(message.create_time))),
        ("timestamp", Json::Int(message.create_time)),
        ("sender", Json::str_of(sender)),
        ("type", Json::str_of(msg_type)),
        ("text", Json::str_of(text)),
    ];
    if !url.is_empty() {
        fields.push(("url", Json::str_of(url)));
    }
    if let Some(quoted) = quoted {
        fields.push(("quoted", quoted));
    } else if !description.is_empty() {
        fields.push(("description", Json::str_of(description)));
    }
    Json::obj(fields)
}

fn display_sender(username: &str, context: &Context) -> String {
    if username == context.self_username {
        return "我".to_string();
    }
    context
        .names
        .get(username)
        .cloned()
        .unwrap_or_else(|| username.to_string())
}

