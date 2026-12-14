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
use crate::win;
use std::path::{Path, PathBuf};

#[link(name = "advapi32")]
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

const HKEY_CURRENT_USER: isize = 0x8000_0001u32 as i32 as isize;
const RRF_RT_REG_SZ: u32 = 0x0000_0002;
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

/// `%LOCALAPPDATA%\wechat-automation`
pub fn state_dir() -> PathBuf {
    if let Some(base) = env_path("LOCALAPPDATA") {
        return base.join("wechat-automation");
    }
    env_path("USERPROFILE")
        .unwrap_or_else(|| PathBuf::from("."))
        .join("AppData")
        .join("Local")
        .join("wechat-automation")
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
    std::fs::write(path, format!("{}\n", text))
        .map_err(|err| format!("写入密钥文件 {} 失败: {}", path.display(), err))
}

/// 已知的“文档”目录（注册表 `User Shell Folders\Personal`）。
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

fn is_account_dir(path: &Path) -> bool {
    path.join("db_storage")
        .join("message")
        .join("message_0.db")
        .is_file()
}

/// 在 `root` 的直接子目录里找最近修改过的账号目录，返回 (修改时间, 路径)。
fn newest_account_in(root: &Path) -> Option<(std::time::SystemTime, PathBuf)> {
    let entries = std::fs::read_dir(root).ok()?;
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() || !is_account_dir(&path) {
            continue;
        }
        let stamp = path
            .join("db_storage")
            .metadata()
            .and_then(|meta| meta.modified())
            .unwrap_or(std::time::UNIX_EPOCH);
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

/// 找到一个账号数据目录（含 `db_storage`）。多个时取最近修改的。
pub fn discover_account_dir() -> Option<PathBuf> {
    if let Ok(cfg) = config::load() {
        if let Some(value) = cfg.opt_str_at(&["mcp", "account_dir"]) {
            let path = expand_path(&value);
            if let Some(found) = account_from_hint(&path) {
                return Some(found);
            }
        }
    }
    if let Some(value) = std::env::var("WECHAT_ACCOUNT_DIR")
        .ok()
        .filter(|v| !v.is_empty())
    {
        let path = PathBuf::from(value);
        if let Some(found) = account_from_hint(&path) {
            return Some(found);
        }
    }

    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    for root in candidate_roots() {
        if let Some((stamp, path)) = newest_account_in(&root) {
            if best
                .as_ref()
                .map(|(best_stamp, _)| stamp > *best_stamp)
                .unwrap_or(true)
            {
                best = Some((stamp, path));
            }
        }
    }
    best.map(|(_, path)| path)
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
        if let Some(path) = discover_account_dir() {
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
}
