//! 本地库访问：打开只读副本（密钥缺失时按配置自动提取一次）以及健康摘要。

use crate::json::Json;
use crate::mcp::outcome::ToolOutcome;
use crate::wcdb::store::error::StoreError;
use crate::wcdb::store::Store;

use super::super::config;

/// 本次进程是否已经尝试过自动取密钥（成功或失败都只试一次）。
static AUTO_EXTRACT_TRIED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// 打开本地库：密钥缺失时（默认）自动提取一次再重试，让 MCP 客户端第一次
/// 调用 `wechat_get_unread` 就能拿到数据，而不必先手动跑 `keys` 命令。
pub(super) fn open_store() -> Result<Store, ToolOutcome> {
    match Store::open() {
        Ok(store) => Ok(store),
        Err(err) => {
            let keys_missing = matches!(err, StoreError::KeysMissing(_));
            if !keys_missing || !config::db_auto_extract() {
                return Err(db_failure(err));
            }
            if AUTO_EXTRACT_TRIED.swap(true, std::sync::atomic::Ordering::SeqCst) {
                return Err(db_failure(err));
            }
            let path = crate::wcdb::keys::keys_file_path();
            log_info!("mcp", "本地库密钥缺失，自动提取一次 -> {}", path.display());
            match crate::wcdb::memsniff::extract_to_keys_file(&path) {
                Ok(report) => {
                    log_info!(
                        "mcp",
                        "自动提取完成: {}/{} 个库，用时 {} ms",
                        report.matched,
                        report.total,
                        report.elapsed_ms
                    );
                    Store::open().map_err(db_failure)
                }
                Err(error) => Err(ToolOutcome::fail(
                    crate::wcdb::store::error::KEYS_MISSING,
                    format!(
                        "{}\n自动提取密钥失败: {}。可确认微信已登录后重试，或手动运行 `wechat-automation keys`。",
                        err, error
                    ),
                )),
            }
        }
    }
}

pub(super) fn db_failure(err: StoreError) -> ToolOutcome {
    let message = err.to_string();
    match err.hint() {
        Some(hint) => ToolOutcome::fail_with_hint(err.code(), message, hint),
        None => ToolOutcome::fail(err.code(), message),
    }
}

/// 库健康摘要（供 `wechat_status` 合并，不返回完整密钥清单）。
pub(super) fn db_health() -> Json {
    match Store::open() {
        Ok(store) => {
            let info = store.status_info();
            let shards = info.shards.len() as i64;
            let cached = info.shards.iter().filter(|shard| shard.cached).count() as i64;
            Json::obj(vec![
                ("available", Json::Bool(true)),
                ("account_dir", Json::str_of(info.account_dir)),
                ("self_username", Json::str_of(info.self_username)),
                ("keys_file", Json::str_of(info.keys_file)),
                ("key_count", Json::Int(info.key_count as i64)),
                ("message_shards", Json::Int(shards)),
                ("decrypted_shards", Json::Int(cached)),
            ])
        }
        Err(err) => {
            let searched: Vec<Json> = crate::wcdb::keys::searched_account_locations()
                .iter()
                .map(|path| Json::str_of(path.display().to_string()))
                .collect();
            let hint = err.hint().unwrap_or(
                "读库能力需要库密钥：先打开并登录微信，再调用 wechat_extract_keys；\
                 也可运行 `wechat-automation keys`，或把 all_keys.json 放到 \
                 %LOCALAPPDATA%\\wechat-automation\\db_keys.json，\
                 或在 config.json 里配置 mcp.db_keys_file",
            );
            Json::obj(vec![
                ("available", Json::Bool(false)),
                ("error_code", Json::str_of(err.code())),
                ("error", Json::str_of(err.to_string())),
                ("hint", Json::str_of(hint)),
                ("searched_roots", Json::Arr(searched)),
            ])
        }
    }
}
