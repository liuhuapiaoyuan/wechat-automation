//! 只读类工具：本地库状态、会话列表、未读拉取、历史消息、联系人搜索。
//!
//! 这些工具只打开「解密副本」的只读句柄，不启动微信、不模拟点击，
//! 因此可以高频调用，也不会干扰正在发送消息的 UI 自动化线程。

mod args;
mod attach;
mod db;

pub use attach::tool_get_attachment;

use crate::json::Json;
use crate::mcp::outcome::ToolOutcome;
use crate::mcp::send;
use crate::mcp::view;

use args::{bool_arg, int_arg, str_arg};
use db::{db_failure, db_health, open_store};

/// `wechat_status`：窗口/发送状态 + 本地库可用性。
pub fn tool_status() -> ToolOutcome {
    let base = send::status_json();
    let mut items = match base {
        Json::Obj(items) => items,
        other => vec![("base".to_string(), other)],
    };
    items.push(("local_db".to_string(), db_health()));
    items.push((
        "note".to_string(),
        Json::str_of(
            "wechat_status 只做只读诊断：不会打开微信窗口，也不会修改聊天记录。",
        ),
    ));
    ToolOutcome::ok(Json::Obj(items))
}

/// `wechat_list_sessions`
pub fn tool_list_sessions(args: &Json) -> ToolOutcome {
    let store = match open_store() {
        Ok(store) => store,
        Err(outcome) => return outcome,
    };
    let limit = int_arg(args, "limit", 30, 1, 200) as usize;
    let query = str_arg(args, "query");
    let unread_only = bool_arg(args, "unread_only");
    let groups_only = bool_arg(args, "groups_only");
    match store.sessions(limit, unread_only, groups_only, &query) {
        Ok(rows) => ToolOutcome::ok(view::sessions(&rows)),
        Err(err) => db_failure(err),
    }
}

/// `wechat_get_unread`
pub fn tool_get_unread(args: &Json) -> ToolOutcome {
    let store = match open_store() {
        Ok(store) => store,
        Err(outcome) => return outcome,
    };
    let limit = int_arg(args, "limit", 10, 1, 100) as usize;
    let max_messages = int_arg(args, "max_messages_per_chat", 20, 0, 100) as usize;
    match store.unread(limit, max_messages) {
        Ok(summary) => {
            let names = store.contact_names();
            let me = store.self_username().to_string();
            ToolOutcome::ok(view::unread(&summary, &names, &me))
        }
        Err(err) => db_failure(err),
    }
}

/// `wechat_get_messages`
pub fn tool_get_messages(args: &Json) -> ToolOutcome {
    let chat = str_arg(args, "chat");
    if chat.is_empty() {
        return ToolOutcome::fail(
            crate::mcp::outcome::code::INVALID_ARGUMENT,
            "缺少参数 chat（wxid / 群 id / 备注名）",
        );
    }
    let store = match open_store() {
        Ok(store) => store,
        Err(outcome) => return outcome,
    };
    let limit = int_arg(args, "limit", 50, 1, 300) as usize;
    let offset = int_arg(args, "offset", 0, 0, 1_000_000) as usize;
    match store.messages(&chat, limit, offset) {
        Ok(page) => {
            let names = store.contact_names();
            let me = store.self_username().to_string();
            ToolOutcome::ok(view::messages(&page, &names, &me))
        }
        Err(err) => db_failure(err),
    }
}

/// `wechat_search_contacts`
pub fn tool_search_contacts(args: &Json) -> ToolOutcome {
    let store = match open_store() {
        Ok(store) => store,
        Err(outcome) => return outcome,
    };
    let query = str_arg(args, "query");
    let limit = int_arg(args, "limit", 20, 1, 200) as usize;
    match store.search_contacts(&query, limit) {
        Ok(list) => ToolOutcome::ok(view::contacts(&list)),
        Err(err) => db_failure(err),
    }
}

/// 从运行中的微信进程只读提取本地库密钥。
///
/// 返回里永远不含密钥字节：只有数量、pid 与写出位置。写文件是有意的副作用，
/// 所以这个工具不是 `readOnlyHint`，但它也不改微信、不发消息。
pub fn tool_extract_keys(args: &Json) -> ToolOutcome {
    let out_path = {
        let value = str_arg(args, "out_path");
        if value.is_empty() {
            crate::wcdb::keys::keys_file_path()
        } else {
            std::path::PathBuf::from(crate::util::expand_user(&crate::util::expand_vars(&value)))
        }
    };
    match crate::wcdb::memsniff::extract_to_keys_file(&out_path) {
        Ok(report) => {
            let pids: Vec<Json> = report
                .pids
                .iter()
                .map(|pid| Json::Int(*pid as i64))
                .collect();
            let mut items: Vec<(String, Json)> = Vec::new();
            items.push(("ok".to_string(), Json::Bool(true)));
            items.push(("code".to_string(), Json::str_of("OK")));
            items.push((
                "message".to_string(),
                Json::str_of(format!(
                    "已提取 {}/{} 个库的密钥，耗时 {}ms",
                    report.matched, report.total, report.elapsed_ms
                )),
            ));
            items.push(("matched".to_string(), Json::Int(report.matched as i64)));
            items.push(("total".to_string(), Json::Int(report.total as i64)));
            items.push(("pids".to_string(), Json::Arr(pids)));
            items.push(("elapsed_ms".to_string(), Json::Int(report.elapsed_ms as i64)));
            items.push((
                "keys_file".to_string(),
                Json::str_of(report.keys_file.display().to_string()),
            ));
            ToolOutcome::ok(Json::Obj(items))
        }
        Err(err) => ToolOutcome::fail("KEYS_EXTRACT_FAILED", err),
    }
}
