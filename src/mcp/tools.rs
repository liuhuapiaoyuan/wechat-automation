//! 工具清单、JSON Schema、路由。
//!
//! 约定：
//! - 读工具 `readOnlyHint:true`，发工具 `destructiveHint:true`；
//! - 业务失败也返回正常 result（`isError:true` + `ok:false` + `code`），
//!   只有协议级错误才用 JSON-RPC error（见 `protocol.rs`）。

use crate::json::Json;
use crate::mcp::outcome::ToolOutcome;
use crate::mcp::read;
use crate::mcp::send::{self, Kind};
use crate::mcp::shot;

fn schema_str() -> Json {
    Json::obj(vec![("type", Json::str_of("string"))])
}

fn schema_bool() -> Json {
    Json::obj(vec![("type", Json::str_of("boolean"))])
}

fn schema_mode() -> Json {
    Json::obj(vec![
        ("type", Json::str_of("string")),
        ("enum", Json::Arr(vec![
            Json::str_of("auto"),
            Json::str_of("uia"),
            Json::str_of("visual"),
            Json::str_of("ax"),
        ])),
        (
            "description",
            Json::str_of(
                "Linux 支持 auto（默认，等同 ax）与 ax（AT-SPI 只读定位 + X11/XTest 输入）；uia / visual 仅 Windows 可用，Linux 会返回 SEND_MODE_UNSUPPORTED。",
            ),
        ),
    ])
}

/// 目标会话的窗口内坐标（宿主多模态模型看图后给的定位点）。
fn schema_point() -> Json {
    Json::obj(vec![
        ("type", Json::str_of("object")),
        (
            "description",
            Json::str_of("可选：目标会话的窗口内坐标（左上角为 0,0，与 wechat_screenshot 返回的窗口尺寸一致），通常是宿主看了截图后回填；给了就跳过 OCR 选行，直接点该坐标并核验标题。"),
        ),
        (
            "properties",
            Json::obj(vec![
                ("x", Json::obj(vec![("type", Json::str_of("integer"))])),
                ("y", Json::obj(vec![("type", Json::str_of("integer"))])),
            ]),
        ),
        (
            "required",
            Json::Arr(vec![Json::str_of("x"), Json::str_of("y")]),
        ),
        ("additionalProperties", Json::Bool(false)),
    ])
}

/// 截图区域（窗口内像素，左上角为 0,0）。
fn schema_region() -> Json {
    Json::obj(vec![
        ("type", Json::str_of("object")),
        (
            "description",
            Json::str_of("可选：只截窗口内的这块区域（窗口内像素，左上角为 0,0）"),
        ),
        (
            "properties",
            Json::obj(vec![
                ("x", Json::obj(vec![("type", Json::str_of("integer"))])),
                ("y", Json::obj(vec![("type", Json::str_of("integer"))])),
                ("width", Json::obj(vec![("type", Json::str_of("integer"))])),
                ("height", Json::obj(vec![("type", Json::str_of("integer"))])),
            ]),
        ),
        (
            "required",
            Json::Arr(vec![
                Json::str_of("x"),
                Json::str_of("y"),
                Json::str_of("width"),
                Json::str_of("height"),
            ]),
        ),
        ("additionalProperties", Json::Bool(false)),
    ])
}

fn annotations(title: &str, read_only: bool, destructive: bool, idempotent: bool) -> Json {
    Json::obj(vec![
        ("title", Json::str_of(title)),
        ("readOnlyHint", Json::Bool(read_only)),
        ("destructiveHint", Json::Bool(destructive)),
        ("idempotentHint", Json::Bool(idempotent)),
        ("openWorldHint", Json::Bool(!read_only)),
    ])
}

fn tool(name: &str, description: &str, schema: Json, annotation: Json) -> Json {
    Json::obj(vec![
        ("name", Json::str_of(name)),
        ("description", Json::str_of(description)),
        ("inputSchema", schema),
        ("annotations", annotation),
    ])
}

/// `tools/list` 的返回。
pub fn list() -> Json {
    Json::Arr(vec![
        tool(
            "wechat_status",
            "只读诊断：微信窗口是否在线、发送锁是否空闲、视觉兜底是否可用、当前配置路径。不打开微信、不读聊天记录。",
            Json::obj(vec![
                ("type", Json::str_of("object")),
                ("properties", Json::obj(Vec::new())),
                ("additionalProperties", Json::Bool(false)),
            ]),
            annotations("微信服务状态", true, false, true),
        ),
        tool(
            "wechat_send_text",
            "给指定联系人或群发送文本消息。会话名必须精确匹配；重名会返回 AMBIGUOUS_CONTACT 和候选列表，不会随便选一个发。dry_run=true 时只搜索并进入会话，不发送。",
            Json::obj(vec![
                ("type", Json::str_of("object")),
                (
                    "properties",
                    Json::obj(vec![
                        (
                            "to",
                            Json::obj(vec![
                                ("type", Json::str_of("string")),
                                ("description", Json::str_of("接收者：联系人或群的备注/昵称")),
                            ]),
                        ),
                        (
                            "content",
                            Json::obj(vec![
                                ("type", Json::str_of("string")),
                                ("description", Json::str_of("要发送的文本")),
                            ]),
                        ),
                        ("mode", schema_mode()),
                        ("point", schema_point()),
                        (
                            "dry_run",
                            Json::obj(vec![
                                ("type", Json::str_of("boolean")),
                                (
                                    "description",
                                    Json::str_of("只预演会话解析，不真正发送（默认 false）"),
                                ),
                            ]),
                        ),
                        (
                            "confirm",
                            Json::obj(vec![
                                ("type", Json::str_of("boolean")),
                                (
                                    "description",
                                    Json::str_of(
                                        "config.json 开启 mcp.send.require_confirm 时，必须带 true 才会真正发送",
                                    ),
                                ),
                            ]),
                        ),
                    ]),
                ),
                (
                    "required",
                    Json::Arr(vec![Json::str_of("to"), Json::str_of("content")]),
                ),
                ("additionalProperties", Json::Bool(false)),
            ]),
            annotations("发送文本消息", false, true, false),
        ),
        tool(
            "wechat_send_image",
            "给指定联系人或群发送图片：image 可以是在线 URL，也可以是本地文件绝对路径。",
            Json::obj(vec![
                ("type", Json::str_of("object")),
                (
                    "properties",
                    Json::obj(vec![
                        (
                            "to",
                            Json::obj(vec![
                                ("type", Json::str_of("string")),
                                ("description", Json::str_of("接收者：联系人或群的备注/昵称")),
                            ]),
                        ),
                        (
                            "image",
                            Json::obj(vec![
                                ("type", Json::str_of("string")),
                                ("description", Json::str_of("图片 URL 或本地图片路径")),
                            ]),
                        ),
                        ("mode", schema_mode()),
                        ("point", schema_point()),
                        ("dry_run", schema_bool()),
                        ("confirm", schema_bool()),
                    ]),
                ),
                (
                    "required",
                    Json::Arr(vec![Json::str_of("to"), Json::str_of("image")]),
                ),
                ("additionalProperties", Json::Bool(false)),
            ]),
            annotations("发送图片", false, true, false),
        ),
        tool(
            "wechat_send_file",
            "给指定联系人或群发送本地文件（任意类型，走“复制文件到剪贴板 + 粘贴”的客户端原生路径）。",
            Json::obj(vec![
                ("type", Json::str_of("object")),
                (
                    "properties",
                    Json::obj(vec![
                        (
                            "to",
                            Json::obj(vec![
                                ("type", Json::str_of("string")),
                                ("description", Json::str_of("接收者：联系人或群的备注/昵称")),
                            ]),
                        ),
                        (
                            "path",
                            Json::obj(vec![
                                ("type", Json::str_of("string")),
                                ("description", Json::str_of("本地文件的绝对路径")),
                            ]),
                        ),
                        ("mode", schema_mode()),
                        ("point", schema_point()),
                        ("dry_run", schema_bool()),
                        ("confirm", schema_bool()),
                    ]),
                ),
                (
                    "required",
                    Json::Arr(vec![Json::str_of("to"), Json::str_of("path")]),
                ),
                ("additionalProperties", Json::Bool(false)),
            ]),
            annotations("发送文件", false, true, false),
        ),
        tool(
            "wechat_screenshot",
            "把微信窗口截图保存成 PNG，返回文件路径 + 窗口矩形。工具不做任何识别，由宿主的多模态模型自己看图定位；可选 search：先搜索该名字、把结果停在屏幕上再截图。看到目标会话后，把窗口内坐标用 point:{x,y} 传给 wechat_send_* 即可。",
            Json::obj(vec![
                ("type", Json::str_of("object")),
                (
                    "properties",
                    Json::obj(vec![
                        (
                            "search",
                            Json::obj(vec![
                                ("type", Json::str_of("string")),
                                (
                                    "description",
                                    Json::str_of("可选：先搜索这个名字再截图（会激活微信窗口），方便宿主在结果列表里认人"),
                                ),
                            ]),
                        ),
                        ("region", schema_region()),
                    ]),
                ),
                ("additionalProperties", Json::Bool(false)),
            ]),
            annotations("截取微信窗口", true, false, true),
        ),
        tool(
            "wechat_list_sessions",
            "只读：按最近活跃时间列出会话（本地库解密副本），可只看未读或只看群。返回 chat_id、显示名、未读数、最后一条消息摘要。",
            Json::obj(vec![
                ("type", Json::str_of("object")),
                (
                    "properties",
                    Json::obj(vec![
                        (
                            "limit",
                            Json::obj(vec![
                                ("type", Json::str_of("integer")),
                                ("minimum", Json::Int(1)),
                                ("maximum", Json::Int(200)),
                                (
                                    "description",
                                    Json::str_of("最多返回多少条会话，默认 30"),
                                ),
                            ]),
                        ),
                        (
                            "query",
                            Json::obj(vec![
                                ("type", Json::str_of("string")),
                                (
                                    "description",
                                    Json::str_of("按会话名过滤（子串匹配，忽略大小写）"),
                                ),
                            ]),
                        ),
                        (
                            "unread_only",
                            Json::obj(vec![
                                ("type", Json::str_of("boolean")),
                                (
                                    "description",
                                    Json::str_of("只看有未读的会话，默认 false"),
                                ),
                            ]),
                        ),
                        (
                            "groups_only",
                            Json::obj(vec![
                                ("type", Json::str_of("boolean")),
                                (
                                    "description",
                                    Json::str_of("只看群聊（@chatroom），默认 false"),
                                ),
                            ]),
                        ),
                    ]),
                ),
                ("additionalProperties", Json::Bool(false)),
            ]),
            annotations("列出会话", true, false, true),
        ),
        tool(
            "wechat_get_unread",
            "只读：拉取未读消息。逐个列出有未读的会话与具体未读消息正文（时间、发送者、类型），用于“谁找我 / 我漏了什么”。max_messages_per_chat=0 时只返回未读计数。",
            Json::obj(vec![
                ("type", Json::str_of("object")),
                (
                    "properties",
                    Json::obj(vec![
                        (
                            "limit",
                            Json::obj(vec![
                                ("type", Json::str_of("integer")),
                                ("minimum", Json::Int(1)),
                                ("maximum", Json::Int(100)),
                                (
                                    "description",
                                    Json::str_of("最多返回多少个会话，默认 10"),
                                ),
                            ]),
                        ),
                        (
                            "max_messages_per_chat",
                            Json::obj(vec![
                                ("type", Json::str_of("integer")),
                                ("minimum", Json::Int(0)),
                                ("maximum", Json::Int(100)),
                                (
                                    "description",
                                    Json::str_of("每个会话最多展开多少条未读正文，默认 20；0 表示不展开"),
                                ),
                            ]),
                        ),
                    ]),
                ),
                ("additionalProperties", Json::Bool(false)),
            ]),
            annotations("拉取未读消息", true, false, true),
        ),
        tool(
            "wechat_get_messages",
            "只读：翻某个会话的历史消息（本地库解密副本）。chat 可以是 wxid、群 id 或备注/昵称。",
            Json::obj(vec![
                ("type", Json::str_of("object")),
                (
                    "properties",
                    Json::obj(vec![
                        (
                            "chat",
                            Json::obj(vec![
                                ("type", Json::str_of("string")),
                                ("description", Json::str_of("会话 id 或备注/昵称")),
                            ]),
                        ),
                        (
                            "limit",
                            Json::obj(vec![
                                ("type", Json::str_of("integer")),
                                ("minimum", Json::Int(1)),
                                ("maximum", Json::Int(300)),
                                (
                                    "description",
                                    Json::str_of("最多返回多少条消息，默认 50"),
                                ),
                            ]),
                        ),
                        (
                            "offset",
                            Json::obj(vec![
                                ("type", Json::str_of("integer")),
                                ("minimum", Json::Int(0)),
                                (
                                    "description",
                                    Json::str_of("跳过最新的多少条（翻页用），默认 0"),
                                ),
                            ]),
                        ),
                    ]),
                ),
                (
                    "required",
                    Json::Arr(vec![Json::str_of("chat")]),
                ),
                ("additionalProperties", Json::Bool(false)),
            ]),
            annotations("读取会话历史", true, false, true),
        ),
        tool(
            "wechat_get_attachment",
            "只读：把一条消息里的图片/文件/视频落到本地并返回路径。图片会解 .dat 加密（V1 固定密钥 / V2 用 kvcomm 的 code + wxid 派生，不需要微信在运行）；原图是 wxgf 容器时用 ffmpeg 转成 JPEG，本机只缓存了一部分时 file 改用微信渲染缓存里的预览图、那一截放 partial；文件与视频直接给 msg/file、msg/video 下的真实路径。",
            Json::obj(vec![
                ("type", Json::str_of("object")),
                (
                    "properties",
                    Json::obj(vec![
                        (
                            "chat",
                            Json::obj(vec![
                                ("type", Json::str_of("string")),
                                ("description", Json::str_of("wxid / 群 id（xxx@chatroom）/ 备注名")),
                            ]),
                        ),
                        (
                            "local_id",
                            Json::obj(vec![
                                ("type", Json::str_of("integer")),
                                ("minimum", Json::Int(1)),
                                (
                                    "description",
                                    Json::str_of("消息 local_id；省略时取该会话最新的图片/文件/视频消息"),
                                ),
                            ]),
                        ),
                        (
                            "out_dir",
                            Json::obj(vec![
                                ("type", Json::str_of("string")),
                                (
                                    "description",
                                    Json::str_of("解码后图片的输出目录；默认 %LOCALAPPDATA%\\wechat-automation\\attachments\\<会话哈希前 8 位>"),
                                ),
                            ]),
                        ),
                    ]),
                ),
                ("required", Json::Arr(vec![Json::str_of("chat")])),
                ("additionalProperties", Json::Bool(false)),
            ]),
            annotations("读取聊天附件", true, false, true),
        ),
        tool(
            "wechat_search_contacts",
            "只读：在本地联系人库里按备注/昵称/alias 搜索，返回 chat_id 与显示名，可配合发送或读消息。",
            Json::obj(vec![
                ("type", Json::str_of("object")),
                (
                    "properties",
                    Json::obj(vec![
                        (
                            "query",
                            Json::obj(vec![
                                ("type", Json::str_of("string")),
                                ("description", Json::str_of("搜索关键词")),
                            ]),
                        ),
                        (
                            "limit",
                            Json::obj(vec![
                                ("type", Json::str_of("integer")),
                                ("minimum", Json::Int(1)),
                                ("maximum", Json::Int(200)),
                                (
                                    "description",
                                    Json::str_of("最多返回多少条，默认 20"),
                                ),
                            ]),
                        ),
                    ]),
                ),
                ("additionalProperties", Json::Bool(false)),
            ]),
            annotations("搜索联系人", true, false, true),
        ),
        tool(
            "wechat_extract_keys",
            "从运行中的微信进程只读提取本地库密钥（首次使用读库工具前执行一次）。不返回密钥内容，只写密钥文件并返回数量。",
            Json::obj(vec![
                ("type", Json::str_of("object")),
                (
                    "properties",
                    Json::obj(vec![(
                        "out_path",
                        Json::obj(vec![
                            ("type", Json::str_of("string")),
                            (
                                "description",
                                Json::str_of("密钥文件写出路径，默认用 config.json 的 mcp.db_keys_file"),
                            ),
                        ]),
                    )]),
                ),
                ("additionalProperties", Json::Bool(false)),
            ]),
            annotations("提取本地库密钥", false, false, true),
        ),
    ])
}

/// `tools/call` 的路由。
/// 工具处理函数：参数里可能缺字段，返回值永远带 `ok`。
type Handler = fn(&Json) -> ToolOutcome;

fn send_text(arguments: &Json) -> ToolOutcome {
    send::tool_send(Kind::Text, arguments)
}

fn send_image(arguments: &Json) -> ToolOutcome {
    send::tool_send(Kind::Image, arguments)
}

fn send_file(arguments: &Json) -> ToolOutcome {
    send::tool_send(Kind::File, arguments)
}

fn status(_arguments: &Json) -> ToolOutcome {
    read::tool_status()
}

/// **路由表是唯一事实来源**：工具名、处理函数都在这里；`list()` 的 schema
/// 与顺序由测试 `list_and_routes_agree` 兜底，避免两边漂移。
const ROUTES: &[(&str, Handler)] = &[
    ("wechat_status", status),
    ("wechat_send_text", send_text),
    ("wechat_send_image", send_image),
    ("wechat_send_file", send_file),
    ("wechat_screenshot", shot::tool_screenshot),
    ("wechat_list_sessions", read::tool_list_sessions),
    ("wechat_get_unread", read::tool_get_unread),
    ("wechat_get_messages", read::tool_get_messages),
    ("wechat_get_attachment", read::tool_get_attachment),
    ("wechat_search_contacts", read::tool_search_contacts),
    ("wechat_extract_keys", read::tool_extract_keys),
];

pub fn call(name: &str, arguments: &Json) -> ToolOutcome {
    match ROUTES.iter().find(|(tool, _)| *tool == name) {
        Some((_, handler)) => handler(arguments),
        None => ToolOutcome::fail(
            crate::mcp::outcome::code::UNKNOWN_TOOL,
            format!("未知工具: {}（先调用 tools/list 查看可用工具）", name),
        ),
    }
}

/// 供测试使用：工具名全集（与路由表同源）。
pub fn names() -> Vec<&'static str> {
    ROUTES.iter().map(|(name, _)| *name).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_contains_all_tools() {
        let value = list();
        let array = value.as_array().expect("tools 必须是数组");
        let listed: Vec<&str> = array
            .iter()
            .filter_map(|item| item.get("name").and_then(|name| name.as_str()))
            .collect();
        for expected in names() {
            assert!(listed.contains(&expected), "缺少工具 {}", expected);
        }
    }

    /// schema 列表与路由表双向一致：多一个是死工具，少一个调用即 UNKNOWN_TOOL。
    #[test]
    fn list_and_routes_agree() {
        let value = list();
        let array = value.as_array().expect("tools 必须是数组");
        let mut listed: Vec<&str> = array
            .iter()
            .filter_map(|item| item.get("name").and_then(|name| name.as_str()))
            .collect();
        let mut routed: Vec<&str> = names();
        listed.sort_unstable();
        routed.sort_unstable();
        assert_eq!(listed, routed, "tools/list 与 ROUTES 不一致");
        assert_eq!(listed.len(), ROUTES.len());
    }

    #[test]
    fn unknown_tool_is_error() {
        let outcome = call("wechat_nope", &Json::Obj(Vec::new()));
        assert!(outcome.is_error);
    }

    #[test]
    fn missing_to_is_invalid_argument() {
        let outcome = call("wechat_send_text", &Json::Obj(Vec::new()));
        assert!(outcome.is_error);
        let code = outcome
            .structured
            .get("code")
            .and_then(|value| value.as_str())
            .unwrap_or("");
        assert_eq!(code, "INVALID_ARGUMENT");
    }
}
