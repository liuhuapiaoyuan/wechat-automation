//! 消息内容解码：zstd 解压、local_type 分类、appmsg/引用/位置等 XML 摘要。
//!
//! 规则来自参考实现 `wechat-readonly-mcp/server/wechat_store.py` 的
//! `_decompress` / `_split_type` / `_parse_single_message`，字段名保持一致，
//! 方便两套实现互相对照。

use crate::wcdb::sqlite::Value;
use std::io::Read;

/// `local_type = (subtype << 32) | base_type`。
pub fn split_type(value: i64) -> (i64, i64) {
    if value > 0xFFFF_FFFF {
        let base = value & 0xFFFF_FFFF;
        let sub = ((value as u64) >> 32) as i64;
        (base, sub)
    } else {
        (value, 0)
    }
}

pub fn type_label(base: i64) -> String {
    match base {
        1 => "text".to_string(),
        3 => "image".to_string(),
        34 => "voice".to_string(),
        42 => "contact_card".to_string(),
        43 => "video".to_string(),
        47 => "emoji".to_string(),
        48 => "location".to_string(),
        49 => "appmsg".to_string(),
        50 => "call".to_string(),
        10000 => "system".to_string(),
        10002 => "revoke".to_string(),
        other => format!("type_{}", other),
    }
}

/// WCDB_CT_message_content == 4 表示内容经过 zstd 压缩。
pub fn decompress_text(content: &Value, ct: i64) -> String {
    match content {
        Value::Null => String::new(),
        Value::Blob(bytes) => {
            if ct == 4 {
                zstd_text(bytes).unwrap_or_else(|| "(zstd_decompress_failed)".to_string())
            } else {
                String::from_utf8_lossy(bytes).to_string()
            }
        }
        Value::Text(text) => {
            if ct == 4 {
                zstd_text(text.as_bytes()).unwrap_or_else(|| "(zstd_decompress_failed)".to_string())
            } else {
                text.clone()
            }
        }
        Value::Int(value) => value.to_string(),
        Value::Float(value) => value.to_string(),
    }
}

/// 用 vendored 的 ruzstd 解一个 zstd 帧。
pub fn zstd_text(bytes: &[u8]) -> Option<String> {
    if bytes.is_empty() {
        return Some(String::new());
    }
    let mut decoder = ruzstd::decoding::StreamingDecoder::new(bytes).ok()?;
    let mut out = Vec::new();
    decoder.read_to_end(&mut out).ok()?;
    Some(String::from_utf8_lossy(&out).to_string())
}

/// 一条消息在库里的原始字段。
/// 折叠空白（等价参考实现的 `_collapse`）。
pub fn collapse(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last_space = false;
    for ch in text.chars() {
        if ch.is_whitespace() {
            if !last_space {
                out.push(' ');
                last_space = true;
            }
        } else {
            out.push(ch);
            last_space = false;
        }
    }
    out.trim().to_string()
}

/// 取 `<tag ...>...</tag>` 的内部文本；找不到返回 None。
pub fn xml_block<'a>(xml: &'a str, tag: &str) -> Option<&'a str> {
    let open = format!("<{}", tag);
    let start = xml.find(&open)?;
    let after_open = xml[start..].find('>')? + start + 1;
    let close = format!("</{}>", tag);
    let end = xml[after_open..].find(&close)? + after_open;
    Some(&xml[after_open..end])
}

/// 取 `<tag>文本</tag>` 的文本，去掉 CDATA 包装并反转义。
pub fn xml_child_text(xml: &str, tag: &str) -> Option<String> {
    let inner = xml_block(xml, tag)?;
    Some(unescape(&strip_cdata(inner)).trim().to_string())
}

/// 在 `<tag ... attr="v">` 的开标签里取属性值。
pub fn xml_attr_in(xml: &str, tag: &str, attr: &str) -> Option<String> {
    let open = format!("<{}", tag);
    let start = xml.find(&open)?;
    let end = xml[start..].find('>')? + start;
    let head = &xml[start..end];
    let needle = format!("{}=\"", attr);
    let at = head.find(&needle)? + needle.len();
    let rest = &head[at..];
    let close = rest.find('"')?;
    Some(unescape(&rest[..close]))
}

fn strip_cdata(text: &str) -> String {
    let mut out = text.to_string();
    while let Some(start) = out.find("<![CDATA[") {
        let Some(rel_end) = out[start..].find("]]>") else {
            break;
        };
        let end = start + rel_end;
        let inner = out[start + 9..end].to_string();
        out.replace_range(start..end + 3, &inner);
    }
    out
}

/// 反转义常见 XML 实体（含数字引用）。
fn unescape(text: &str) -> String {
    if !text.contains('&') {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let chars: Vec<char> = text.chars().collect();
    let mut index = 0;
    while index < chars.len() {
        if chars[index] == '&' {
            if let Some(end) = chars[index..].iter().position(|ch| *ch == ';') {
                let entity: String = chars[index + 1..index + end].iter().collect();
                let decoded = match entity.as_str() {
                    "lt" => Some('<'),
                    "gt" => Some('>'),
                    "amp" => Some('&'),
                    "quot" => Some('"'),
                    "apos" => Some('\''),
                    "nbsp" => Some(' '),
                    other => {
                        if let Some(hex) = other.strip_prefix("#x").or_else(|| other.strip_prefix("#X"))
                        {
                            u32::from_str_radix(hex, 16).ok().and_then(char::from_u32)
                        } else if let Some(dec) = other.strip_prefix('#') {
                            dec.parse::<u32>().ok().and_then(char::from_u32)
                        } else {
                            None
                        }
                    }
                };
                if let Some(ch) = decoded {
                    out.push(ch);
                    index += end + 1;
                    continue;
                }
            }
        }
        out.push(chars[index]);
        index += 1;
    }
    out
}

/// 去掉所有 `<...>` 标签。
pub fn strip_tags(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut inside = false;
    for ch in text.chars() {
        match ch {
            '<' => inside = true,
            '>' => inside = false,
            _ if !inside => out.push(ch),
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_local_type() {
        assert_eq!(split_type(1), (1, 0));
        assert_eq!(split_type(244_813_135_921), (49, 57));
    }

    #[test]
    fn parses_appmsg_title_and_quote() {
        let xml = r#"<msg><appmsg appid="" sdkver="0"><title>他说</title><des>你好</des><type>57</type><url></url><refermsg><displayname>张三</displayname><content>原文</content></refermsg></appmsg></msg>"#;
        assert_eq!(xml_child_text(xml, "title").unwrap(), "他说");
        assert_eq!(xml_child_text(xml, "type").unwrap(), "57");
        let refer = xml_block(xml, "refermsg").unwrap();
        assert_eq!(xml_child_text(refer, "displayname").unwrap(), "张三");
    }

    #[test]
    fn unescapes_entities_and_cdata() {
        assert_eq!(unescape("a &amp; b &lt;c&gt;"), "a & b <c>");
        assert_eq!(strip_cdata("<![CDATA[hi &amp; bye]]>"), "hi &amp; bye");
    }

    #[test]
    fn strips_tags_for_system_messages() {
        assert_eq!(strip_tags("<a>1</a><b>2</b>"), "12");
    }

    #[test]
    fn decodes_plain_and_missing_content() {
        assert_eq!(decompress_text(&Value::Null, 0), "");
        assert_eq!(
            decompress_text(&Value::Blob("hello".as_bytes().to_vec()), 0),
            "hello"
        );
    }
}
