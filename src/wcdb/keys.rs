//! 账号目录发现 + 库密钥的读取。
//!
//! 密钥文件格式（与参考实现 `all_keys.json` 兼容）：
//! ```json
//! { "message/message_0.db": { "enc_key": "<64 hex>", "salt": "<32 hex>" } }
//! ```
//! 默认放在 `%LOCALAPPDATA%\wechat-automation\db_keys.json`，可用
//! `config.json` 的 `mcp.db_keys_file`、`mcp.account_dir` 覆盖。

use crate::config;
use crate::json::Json;
#[cfg(windows)]
use crate::win;
use std::path::{Path, PathBuf};

#[cfg(windows)]
#[cfg_attr(windows, link(name = "advapi32"))]
extern "system" {
    fn RegGetValueW(
        hkey: isize,
        sub_key: win::LPCWSTR,
        value: win::LPCWSTR,
        flags: u32,
        value_type: *mut u32,
        data: *mut u8,
        data_size: *mut u32,
    ) -> i32;
}

#[cfg(windows)]
const HKEY_CURRENT_USER: isize = 0x8000_0001u32 as i32 as isize;
#[cfg(windows)]
const RRF_RT_REG_SZ: u32 = 0x0000_0002;
#[cfg(windows)]
const RRF_RT_REG_EXPAND_SZ: u32 = 0x0000_0004;

/// 一个库的密钥条目。
#[derive(Clone, Debug)]
pub struct KeyEntry {
    /// 相对 `db_storage` 的路径，例如 `message/message_0.db`。
    pub rel_path: String,
    pub enc_key: [u8; 32],
    pub salt: [u8; 16],
    /// 库文件大小（MB，仅供诊断展示；从文件读回时为 0）。
    pub size_mb: f64,
}

fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var(name)
        .ok()
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// `%LOCALAPPDATA%\wechat-automation`（由 `config::state_dir` 统一决定）。
/// 两个环境变量都缺失时保留旧的兜底路径，避免把密钥/缓存写进当前目录根。
pub fn state_dir() -> PathBuf {
    config::state_dir().unwrap_or_else(|| {
        PathBuf::from(".")
            .join("AppData")
            .join("Local")
            .join("wechat-automation")
    })
}

/// 密钥文件位置：config `mcp.db_keys_file` → 环境变量 → 状态目录默认值。
pub fn keys_file_path() -> PathBuf {
    if let Ok(cfg) = config::load() {
        if let Some(path) = cfg.opt_str_at(&["mcp", "db_keys_file"]) {
            return expand_path(&path);
        }
    }
    if let Some(path) = std::env::var("WECHAT_DB_KEYS")
        .ok()
        .filter(|v| !v.is_empty())
    {
        return PathBuf::from(path);
    }
    state_dir().join("db_keys.json")
}

fn expand_path(value: &str) -> PathBuf {
    PathBuf::from(crate::util::expand_user(&crate::util::expand_vars(value)))
}

pub(crate) fn parse_hex(text: &str, expected: usize) -> Option<Vec<u8>> {
    let text = text.trim();
    if text.len() != expected * 2 {
        return None;
    }
    let mut out = Vec::with_capacity(expected);
    let bytes = text.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        let high = (bytes[index] as char).to_digit(16)?;
        let low = (bytes[index + 1] as char).to_digit(16)?;
        out.push(((high << 4) | low) as u8);
        index += 2;
    }
    Some(out)
}

/// 读取密钥文件；文件不存在时返回空列表。
pub fn load_keys_file() -> Result<Vec<KeyEntry>, String> {
    let path = keys_file_path();
    if !path.is_file() {
        return Ok(Vec::new());
    }
    let text = std::fs::read_to_string(&path)
        .map_err(|err| format!("读取密钥文件 {} 失败: {}", path.display(), err))?;
    let value = Json::parse(&text).map_err(|err| format!("解析密钥文件失败: {}", err))?;
    let object = match &value {
        Json::Obj(items) => items,
        _ => return Err("密钥文件根节点必须是对象".to_string()),
    };
    let mut entries = Vec::new();
    for (rel_path, item) in object {
        let enc_key_hex = item.get("enc_key").and_then(|value| value.as_str());
        let salt_hex = item.get("salt").and_then(|value| value.as_str());
        let (enc_key_hex, salt_hex) = match (enc_key_hex, salt_hex) {
            (Some(enc), Some(salt)) => (enc, salt),
            _ => continue,
        };
        let enc = match parse_hex(enc_key_hex, 32) {
            Some(bytes) => bytes,
            None => continue,
        };
        let salt = match parse_hex(salt_hex, 16) {
            Some(bytes) => bytes,
            None => continue,
        };
        let mut key = [0u8; 32];
        key.copy_from_slice(&enc);
        let mut salt_bytes = [0u8; 16];
        salt_bytes.copy_from_slice(&salt);
        let size_mb = item
            .get("size_mb")
            .and_then(|value| match value {
                Json::Float(number) => Some(*number),
                Json::Int(number) => Some(*number as f64),
                _ => None,
            })
            .unwrap_or(0.0);
        entries.push(KeyEntry {
            rel_path: rel_path.replace('\\', "/"),
            enc_key: key,
            salt: salt_bytes,
            size_mb,
        });
    }
    entries.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    Ok(entries)
}

/// 把十六进制文本转成小写 hex（写文件用）。
pub(crate) fn hex(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len() * 2);
    for byte in data {
        out.push_str(&format!("{:02x}", byte));
    }
    out
}

/// 写出密钥文件；`entries` 为空时也照写（覆盖旧内容，避免误用过期密钥）。
pub fn save_keys_file(path: &Path, entries: &[KeyEntry]) -> Result<(), String> {
    #[cfg(windows)]
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|err| format!("创建目录 {} 失败: {}", parent.display(), err))?;
    }
    let mut items: Vec<(String, Json)> = Vec::new();
    for entry in entries {
        items.push((
            entry.rel_path.clone(),
            Json::obj(vec![
                ("enc_key", Json::str_of(hex(&entry.enc_key))),
                ("salt", Json::str_of(hex(&entry.salt))),
                (
                    "size_mb",
                    Json::Float((entry.size_mb * 10.0).round() / 10.0),
                ),
            ]),
        ));
    }
    let text = Json::Obj(items).dumps_utf8();
    let bytes = format!("{}\n", text);
    #[cfg(windows)]
    {
        std::fs::write(path, bytes)
            .map_err(|err| format!("写入密钥文件 {} 失败: {}", path.display(), err))
    }
    #[cfg(target_os = "linux")]
    {
        use crate::platform::linux::fs as lfs;
        if let Some(parent) = path.parent() {
            if parent == state_dir() {
                lfs::ensure_private_dir(parent)?;
            } else {
                std::fs::create_dir_all(parent)
                    .map_err(|err| format!("创建目录 {} 失败: {}", parent.display(), err))?;
            }
        }
        lfs::write_private(path, bytes.as_bytes())
            .map_err(|err| format!("写入密钥文件 {} 失败: {}", path.display(), err))
    }
}

/// 已知的“文档”目录（Windows：注册表 `User Shell Folders\Personal`；Linux 见 `paths::documents_dir`）。
#[cfg(windows)]
fn documents_dir() -> Option<PathBuf> {
    let sub_key =
        win::wide("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\User Shell Folders");
    let value_name = win::wide("Personal");
    let mut buffer = vec![0u16; 1024];
    let mut size: u32 = (buffer.len() * 2) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            sub_key.as_ptr(),
            value_name.as_ptr(),
            RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ,
            std::ptr::null_mut(),
            buffer.as_mut_ptr().cast::<u8>(),
            &mut size,
        )
    };
    if status != 0 || size < 2 {
        return None;
    }
    let length = (size as usize / 2).saturating_sub(1);
    let text = String::from_utf16_lossy(&buffer[..length]);
    if text.trim().is_empty() {
        return None;
    }
    Some(expand_path(text.trim()))
}

/// 可能的 `xwechat_files` 根目录。
#[cfg(windows)]
pub fn candidate_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    let mut push = |path: PathBuf| {
        if !roots.contains(&path) {
            roots.push(path);
        }
    };
    if let Some(documents) = documents_dir() {
        push(documents.join("xwechat_files"));
        push(documents.join("WeChat Files"));
        push(documents.join("Tencent Files").join("WeChat Files"));
    }
    if let Some(profile) = env_path("USERPROFILE") {
        // 有的机器（尤其是全新安装 / 迁移过数据目录的微信 4.x）把 xwechat_files
        // 直接放在用户目录根，而不是 Documents 下；必须两个位置都找。
        push(profile.join("xwechat_files"));
        push(profile.join("WeChat Files"));
        push(profile.join("Documents").join("xwechat_files"));
        push(profile.join("Documents").join("WeChat Files"));
        push(
            profile
                .join("OneDrive")
                .join("Documents")
                .join("xwechat_files"),
        );
        push(
            profile
                .join("OneDrive")
                .join("Documents")
                .join("WeChat Files"),
        );
    }
    if let Some(one_drive) = env_path("OneDrive") {
        push(one_drive.join("Documents").join("xwechat_files"));
    }
    // 微信设置里改过“文件保存位置”时，注册表记着自定义目录（3.x）/ 部分 4.x 版本也写这里。
    for key in ["Software\\Tencent\\WeChat", "Software\\Tencent\\Weixin"] {
        if let Some(value) = win::read_registry_string(win::HKEY_CURRENT_USER, key, "FileSavePath")
        {
            let base = expand_path(value.trim());
            if !base.as_os_str().is_empty() {
                push(base.clone());
                push(base.join("xwechat_files"));
                push(base.join("WeChat Files"));
            }
        }
    }
    // 不只枚举 C-G：用 GetLogicalDrives 找所有逻辑盘，用户可能把数据放在任意盘。
    let mask = unsafe { win::GetLogicalDrives() };
    if mask != 0 {
        for index in 0..26u32 {
            if mask & (1 << index) != 0 {
                let drive = (b'A' + index as u8) as char;
                push(PathBuf::from(format!("{}:\\xwechat_files", drive)));
                push(PathBuf::from(format!("{}:\\WeChat Files", drive)));
            }
        }
    } else {
        for drive in ["C", "D", "E", "F", "G"] {
            push(PathBuf::from(format!("{}:\\xwechat_files", drive)));
            push(PathBuf::from(format!("{}:\\WeChat Files", drive)));
        }
    }
    roots
}

/// 从自定义保存位置配置中找 xwechat_files：只接受绝对路径，文件内容按 JSON 字符串
/// 或常见 "save_path=/..." 文本提取。Linux 微信的配置 schema 尚未在真机确认，
/// 因此这里只是候选补充，显式 WECHAT_ACCOUNT_DIR 仍然优先且出错不回退。
#[cfg(target_os = "linux")]
fn add_linux_custom_root(value: &str, roots: &mut Vec<PathBuf>) {
    let value = value.trim();
    if value.is_empty() || !value.starts_with('/') || roots.len() >= 48 {
        return;
    }
    let path = PathBuf::from(value);
    if !path.is_absolute() {
        return;
    }
    let is_wx = path
        .file_name()
        .map(|name| name == "xwechat_files")
        .unwrap_or(false);
    let mut push = |candidate: PathBuf| {
        if candidate.is_absolute() && candidate != PathBuf::from("/") && !roots.contains(&candidate) {
            roots.push(candidate);
        }
    };
    if is_wx {
        push(path);
    } else {
        push(path.join("xwechat_files"));
        push(path);
    }
}

#[cfg(target_os = "linux")]
fn collect_linux_json_paths(value: &Json, roots: &mut Vec<PathBuf>) {
    match value {
        Json::Obj(items) => {
            for (key, item) in items {
                if let Some(text) = item.as_str() {
                    let key_lower = key.to_ascii_lowercase();
                    if key_lower.contains("path") || key_lower.contains("dir") || key_lower.contains("save") {
                        add_linux_custom_root(text, roots);
                    }
                }
                collect_linux_json_paths(item, roots);
            }
        }
        Json::Arr(items) => {
            for item in items {
                collect_linux_json_paths(item, roots);
            }
        }
        _ => {}
    }
}

#[cfg(target_os = "linux")]
fn read_linux_save_roots_from_dir(dir: &Path, depth: u8, budget: &mut usize, roots: &mut Vec<PathBuf>) {
    if depth == 0 || *budget == 0 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        if *budget == 0 || roots.len() >= 48 {
            break;
        }
        let path = entry.path();
        let Ok(kind) = entry.file_type() else { continue };
        if kind.is_symlink() {
            continue;
        }
        if kind.is_dir() {
            read_linux_save_roots_from_dir(&path, depth - 1, budget, roots);
            continue;
        }
        if !kind.is_file() {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        if meta.len() == 0 || meta.len() > 512 * 1024 {
            continue;
        }
        *budget -= 1;
        let Ok(bytes) = std::fs::read(&path) else { continue };
        let text = String::from_utf8_lossy(&bytes);
        if let Ok(json) = Json::parse(&text) {
            collect_linux_json_paths(&json, roots);
        }
        // INI/conf 的文本兜底：只取含 xwechat_files 的绝对路径 token。
        for token in text.split(|ch: char| ch.is_whitespace() || matches!(ch, '"' | '\'' | '=' | ',' | ';' | '<' | '>' | '(' | ')' | '[' | ']' | '{' | '}')) {
            let token = token.trim_end_matches(['/', '\\']);
            if token.starts_with('/') && token.contains("xwechat_files") {
                add_linux_custom_root(token, roots);
            }
        }
    }
}

/// Ubuntu 账号目录候选：XDG 文档目录 → ~/Documents/xwechat_files → ~/xwechat_files
/// → ~/.config/{wechat,weixin}、~/.xwechat 中读到明确保存路径。
/// 实际 schema 以 M0 真机验证为准；找不到时显式配置 WECHAT_ACCOUNT_DIR 永远可用。
#[cfg(target_os = "linux")]
pub fn candidate_roots() -> Vec<PathBuf> {
    use crate::platform::linux::paths;
    let mut roots: Vec<PathBuf> = Vec::new();
    let mut push = |path: PathBuf| {
        if !roots.contains(&path) {
            roots.push(path);
        }
    };
    if let Some(docs) = paths::documents_dir() {
        push(docs.join("xwechat_files"));
    }
    if let Some(home) = paths::effective_home() {
        push(home.join("Documents").join("xwechat_files"));
        push(home.join("xwechat_files"));
        if let Some(config) = paths::config_home() {
            let mut budget = 128usize;
            for dir in [config.join("wechat"), config.join("weixin"), home.join(".xwechat")] {
                read_linux_save_roots_from_dir(&dir, 3, &mut budget, &mut roots);
            }
        }
    }
    roots
}

fn is_account_dir(path: &Path) -> bool {
    path.join("db_storage")
        .join("message")
        .join("message_0.db")
        .is_file()
}

/// 账号的活跃时间：`db_storage/message` 下最新文件的 mtime。
///
/// 不直接用 `db_storage` 目录的 mtime：NTFS 目录 mtime 只在增删子项时更新，
/// 消息库原地写入不会刷新它，会挑错“最近活跃账号”。空目录/读取失败时才退回旧行为。
fn account_activity(account: &Path) -> std::time::SystemTime {
    let message_dir = account.join("db_storage").join("message");
    let mut newest = std::time::UNIX_EPOCH;
    if let Ok(entries) = std::fs::read_dir(&message_dir) {
        for entry in entries.flatten() {
            if let Ok(metadata) = entry.metadata() {
                if metadata.is_file() {
                    if let Ok(stamp) = metadata.modified() {
                        if stamp > newest {
                            newest = stamp;
                        }
                    }
                }
            }
        }
    }
    if newest == std::time::UNIX_EPOCH {
        newest = message_dir
            .metadata()
            .and_then(|meta| meta.modified())
            .unwrap_or(newest);
    }
    newest
}

/// 在 `root` 的直接子目录里找最近修改过的账号目录，返回 (活跃时间, 路径)。
fn newest_account_in(root: &Path) -> Option<(std::time::SystemTime, PathBuf)> {
    let entries = std::fs::read_dir(root).ok()?;
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() || !is_account_dir(&path) {
            continue;
        }
        let stamp = account_activity(&path);
        if best
            .as_ref()
            .map(|(best_stamp, _)| stamp > *best_stamp)
            .unwrap_or(true)
        {
            best = Some((stamp, path));
        }
    }
    best
}

/// `mcp.account_dir` / `WECHAT_ACCOUNT_DIR` 可以指向账号目录本身，也可以指向
/// `xwechat_files` 这一层父目录（用户更常直接复制数据目录）。两种都识别。
fn account_from_hint(path: &Path) -> Option<PathBuf> {
    if is_account_dir(path) {
        return Some(path.to_path_buf());
    }
    newest_account_in(path).map(|(_, found)| found)
}

/// 显式配置（config 优先于环境变量）。空值视为未配置。
fn account_hint() -> Option<(&'static str, String)> {
    if let Ok(cfg) = config::load() {
        if let Some(value) = cfg.opt_str_at(&["mcp", "account_dir"]) {
            let trimmed = value.trim();
            if !trimmed.is_empty() {
                return Some(("mcp.account_dir", trimmed.to_string()));
            }
        }
    }
    if let Ok(value) = std::env::var("WECHAT_ACCOUNT_DIR") {
        let trimmed = value.trim();
        if !trimmed.is_empty() {
            return Some(("WECHAT_ACCOUNT_DIR", trimmed.to_string()));
        }
    }
    None
}

fn searched_locations_with(hint: Option<(&str, &str)>, roots: &[PathBuf]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some((_, value)) = hint {
        out.push(expand_path(value.trim()));
    }
    for root in roots {
        if !out.contains(root) {
            out.push(root.clone());
        }
    }
    out
}

/// 诊断用：显式 hint 的解析路径 + 自动发现候选根（去重）。
pub fn searched_account_locations() -> Vec<PathBuf> {
    let hint = account_hint();
    let roots = candidate_roots();
    searched_locations_with(hint.as_ref().map(|(source, value)| (*source, value.as_str())), &roots)
}

fn discover_account_dir_with(
    hint: Option<(&str, &str)>,
    roots: &[PathBuf],
) -> Result<PathBuf, String> {
    // 显式配置失效时绝不静默回退到另一个账号：只读消息也可能张冠李戴。
    if let Some((source, value)) = hint {
        let path = expand_path(value.trim());
        if let Some(found) = account_from_hint(&path) {
            return Ok(found);
        }
        return Err(format!(
            "配置的微信账号目录不可用（{source}={value}，解析为 {}）。\
             它应指向账号目录（含 db_storage/message/message_0.db）或上级 xwechat_files 目录。",
            path.display()
        ));
    }

    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    for root in roots {
        if let Some((stamp, path)) = newest_account_in(root) {
            if best
                .as_ref()
                .map(|(best_stamp, _)| stamp > *best_stamp)
                .unwrap_or(true)
            {
                best = Some((stamp, path));
            }
        }
    }
    best.map(|(_, path)| path).ok_or_else(|| {
        #[cfg(windows)]
        let detail = "找不到微信 4.x 数据目录（xwechat_files/<账号>/db_storage）。已自动查找 Documents、\
         %USERPROFILE%\\xwechat_files、注册表 FileSavePath 与各逻辑盘根；\
         可在 config.json 设置 mcp.account_dir（或 WECHAT_ACCOUNT_DIR）。";
        #[cfg(target_os = "linux")]
        let detail = "找不到微信 4.x 数据目录（xwechat_files/<账号>/db_storage）。已自动查找\
         XDG 文档目录、~/Documents/xwechat_files、~/xwechat_files 以及 ~/.config/wechat、\
         ~/.config/weixin、~/.xwechat 中的保存路径；可在 config.json 设置 mcp.account_dir\
         或设置 WECHAT_ACCOUNT_DIR。";
        detail.to_string()
    })
}

/// 找到一个账号数据目录（含 `db_storage`）。没有显式配置时，多个账号取最近活跃的。
///
/// 显式 `mcp.account_dir` / `WECHAT_ACCOUNT_DIR` 指向无效目录时返回错误，
/// 不回退到自动发现，防止读错账号。
pub fn discover_account_dir() -> Result<PathBuf, String> {
    let hint = account_hint();
    let roots = candidate_roots();
    discover_account_dir_with(
        hint.as_ref().map(|(source, value)| (*source, value.as_str())),
        &roots,
    )
}

/// `<account>/db_storage`
pub fn db_storage_dir(account: &Path) -> PathBuf {
    account.join("db_storage")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovers_account_or_skips() {
        if let Ok(path) = discover_account_dir() {
            assert!(is_account_dir(&path), "{} 不像账号目录", path.display());
        }
    }

    #[test]
    fn parses_hex_key() {
        let raw = parse_hex(&"ab".repeat(32), 32).expect("解析 64 位 hex");
        assert_eq!(raw.len(), 32);
        assert_eq!(raw[0], 0xab);
    }

    #[test]
    fn candidate_roots_include_user_profile_xwechat_files() {
        if let Some(profile) = env_path("USERPROFILE") {
            let roots = candidate_roots();
            assert!(
                roots.contains(&profile.join("xwechat_files")),
                "必须覆盖 %USERPROFILE%\\xwechat_files 下的默认安装"
            );
            assert!(roots.contains(&profile.join("Documents").join("xwechat_files")));
        }
    }

    #[test]
    fn account_hint_accepts_account_dir_or_its_parent() {
        let base = std::env::temp_dir().join(format!(
            "wechat_keys_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|value| value.as_nanos())
                .unwrap_or(0)
        ));
        let account = base.join("wxid_test_1234");
        std::fs::create_dir_all(account.join("db_storage").join("message"))
            .expect("create account dir");
        std::fs::write(
            account
                .join("db_storage")
                .join("message")
                .join("message_0.db"),
            b"",
        )
        .expect("write marker db");

        assert_eq!(account_from_hint(&account), Some(account.clone()));
        assert_eq!(account_from_hint(&base), Some(account.clone()));
        assert_eq!(
            newest_account_in(&base).map(|(_, path)| path),
            Some(account)
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    fn unique_test_root(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "wechat_keys_{}_{}_{}",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|value| value.as_nanos())
                .unwrap_or(0)
        ))
    }

    fn make_account(root: &Path, name: &str) -> PathBuf {
        let account = root.join(name);
        std::fs::create_dir_all(account.join("db_storage").join("message"))
            .expect("create account dir");
        std::fs::write(
            account
                .join("db_storage")
                .join("message")
                .join("message_0.db"),
            b"",
        )
        .expect("write marker db");
        account
    }

    fn set_modified(path: &Path, time: std::time::SystemTime) {
        let file = std::fs::OpenOptions::new()
            .write(true)
            .open(path)
            .expect("open marker db");
        file.set_modified(time).expect("set marker db mtime");
    }

    #[test]
    fn invalid_explicit_account_hint_does_not_fall_back() {
        let base = unique_test_root("strict_hint");
        let valid = make_account(&base, "good_account");
        let missing = base.join("typo_account");
        let missing_text = missing.to_string_lossy().to_string();
        let err = discover_account_dir_with(
            Some(("WECHAT_ACCOUNT_DIR", missing_text.as_str())),
            std::slice::from_ref(&valid),
        )
        .expect_err("invalid explicit hint must not fall back to another account");
        assert!(err.contains("WECHAT_ACCOUNT_DIR"), "{}", err);
        assert!(err.contains("typo_account"), "{}", err);

        // 指向上级目录的 hint 仍然有效，无需环境变量/配置文件。
        let parent_text = base.to_string_lossy().to_string();
        let found = discover_account_dir_with(
            Some(("mcp.account_dir", parent_text.as_str())),
            &[],
        )
        .expect("parent hint should resolve");
        assert_eq!(found, valid);

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn newest_account_in_uses_message_file_mtime_not_directory_mtime() {
        use std::time::{Duration, SystemTime};

        let base = unique_test_root("activity");
        let old = make_account(&base, "old_account");
        let recent = make_account(&base, "recent_account");
        let old_db = old.join("db_storage").join("message").join("message_0.db");
        let recent_db = recent
            .join("db_storage")
            .join("message")
            .join("message_0.db");
        let now = SystemTime::now();
        set_modified(&old_db, now - Duration::from_secs(3600));
        set_modified(&recent_db, now);
        assert_eq!(
            newest_account_in(&base).map(|(_, path)| path),
            Some(recent.clone())
        );

        // 反转文件 mtime：即使目录创建顺序不变，选择也应跟着消息文件走。
        set_modified(&old_db, now + Duration::from_secs(60));
        assert_eq!(
            newest_account_in(&base).map(|(_, path)| path),
            Some(old)
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn searched_locations_include_explicit_hint_first() {
        let roots = vec![PathBuf::from("C:\\xwechat_files"), PathBuf::from("C:\\same")];
        let locations = searched_locations_with(Some(("mcp.account_dir", "C:\\hint")), &roots);
        assert_eq!(locations[0], PathBuf::from("C:\\hint"));
        assert_eq!(locations.len(), 3);
        assert_eq!(searched_locations_with(None, &roots), roots);
        assert_eq!(
            searched_locations_with(Some(("mcp.account_dir", "C:\\xwechat_files")), &roots).len(),
            2
        );
    }
}
