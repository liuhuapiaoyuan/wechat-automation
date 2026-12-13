//! 图片 .dat 的 AES / XOR 密钥派生。
//!
//! 微信 4.x 不再把密钥写进文件：它用 kvcomm 目录下 MMKV 文件名里的一个十进制
//! code（形如 net\kvcomm\key_249978475_4065599796_1_...statistic）和登录账号的
//! wxid 拼起来做种子：
//!
//!     aes_key = md5(十进制(code) + wxid) 的前 16 个 ASCII 字符   [AES-128-ECB]
//!     xor_key = code 的低 8 位
//!
//! 推导结果用密文头 16 字节试解验证（解出来必须是 JPEG/PNG/WXGF 等已知头），
//! 通过后缓存到 %LOCALAPPDATA%\wechat-automation\attach_keys.json。
//! 参考 Weport 的 electron/services/keyService.ts。

use crate::json::Json;
use crate::wcdb::attach::dat;
use std::path::{Path, PathBuf};

const ENV_CODE: &str = "WECHAT_IMAGE_CODE";
const SCAN_DEPTH: usize = 3;
const SCAN_LIMIT: usize = 4000;

pub struct ImageKey {
    pub wxid: String,
    pub code: u64,
    pub aes_key: [u8; 16],
    pub xor_key: u8,
}

impl ImageKey {
    pub fn derive(wxid: &str, code: u64) -> ImageKey {
        let seed = format!("{}{}", code, wxid);
        let digest = crate::md5::md5_hex(seed.as_bytes());
        let mut aes_key = [0u8; 16];
        aes_key.copy_from_slice(&digest.as_bytes()[..16]);
        ImageKey {
            wxid: wxid.to_string(),
            code,
            aes_key,
            xor_key: (code & 0xFF) as u8,
        }
    }

    /// 用 .dat 的 16 字节密文块验证这个密钥：解出来得是已知的图片/视频头。
    pub fn verify(&self, block: &[u8]) -> bool {
        if block.len() < 16 {
            return false;
        }
        match crate::wcdb::crypto::aes_ecb_decrypt(&self.aes_key, &block[..16]) {
            Ok(plain) => dat::sniff(&plain).1 != "bin",
            Err(_) => false,
        }
    }
}

/// 为一个账号目录推出可用的图片密钥：先查缓存，再枚举 kvcomm 里的 code，
/// 最后才试默认值 0。sample 是任意一个该账号的 V2 图片密文。
pub fn resolve(account: &Path, sample: &[u8]) -> Result<ImageKey, String> {
    let block = sample_block(sample)?;
    let dir_key = account.display().to_string();
    if let Some((wxid, code)) = cached(&dir_key) {
        let key = ImageKey::derive(&wxid, code);
        if key.verify(&block) {
            return Ok(key);
        }
    }
    let codes = codes();
    let wxids = wxids(account);
    for code in &codes {
        for wxid in &wxids {
            let key = ImageKey::derive(wxid, *code);
            if key.verify(&block) {
                remember(&dir_key, wxid, *code);
                return Ok(key);
            }
        }
    }
    Err(format!(
        "试了 {} 个 code × {} 个 wxid，都没解出图片头。\n\
         可能微信还没把新的密钥参数写进 kvcomm。办法：\n\
         1) 在微信里把这张图片打开一次，再调用本工具；\n\
         2) 或设置环境变量 {}=<code>（%APPDATA%\\Tencent\\xwechat 下 key_<code>_* 文件名里的数字）。",
        codes.len(),
        wxids.len(),
        ENV_CODE
    ))
}

fn sample_block(sample: &[u8]) -> Result<&[u8], String> {
    let start = dat::HEADER_SZ;
    if sample.len() < start + 16 {
        return Err(format!(
            "这个 .dat 只有 {} 字节，不足以验证图片密钥",
            sample.len()
        ));
    }
    Ok(&sample[start..start + 16])
}

fn codes() -> Vec<u64> {
    let mut out: Vec<u64> = Vec::new();
    if let Ok(text) = std::env::var(ENV_CODE) {
        for part in text.split(|c| c == ',' || c == ';' || c == ' ') {
            if let Ok(code) = part.trim().parse::<u64>() {
                push_code(&mut out, code);
            }
        }
    }
    push_code(&mut out, 0);
    for root in tencent_roots() {
        scan_codes(&root, 0, &mut out);
    }
    out
}

fn tencent_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    for var in ["APPDATA", "LOCALAPPDATA"] {
        let Ok(base) = std::env::var(var) else { continue };
        let tencent = PathBuf::from(base).join("Tencent");
        for name in ["xwechat", "WeChat"] {
            let root = tencent.join(name);
            if root.is_dir() {
                roots.push(root);
            }
        }
    }
    roots
}

fn scan_codes(dir: &Path, depth: usize, out: &mut Vec<u64>) {
    if depth > SCAN_DEPTH {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let mut seen = 0usize;
    for entry in entries.flatten() {
        seen += 1;
        if seen > SCAN_LIMIT {
            return;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if let Some(code) = parse_code_name(&name) {
            push_code(out, code);
        }
        let is_dir = entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false);
        if is_dir && depth < SCAN_DEPTH {
            scan_codes(&entry.path(), depth + 1, out);
        }
    }
}

fn parse_code_name(name: &str) -> Option<u64> {
    let rest = name.strip_prefix("key_")?;
    let digits: String = rest
        .split('_')
        .next()?
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    if digits.is_empty() {
        None
    } else {
        digits.parse().ok()
    }
}

fn push_code(out: &mut Vec<u64>, code: u64) {
    if !out.contains(&code) {
        out.push(code);
    }
}

fn wxids(account: &Path) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let base = account
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_default();
    for name in variants(&base) {
        push_name(&mut out, name);
    }
    if let Some(root) = account.parent() {
        let login = root.join("all_users").join("login");
        if let Ok(entries) = std::fs::read_dir(&login) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                for variant in variants(&name) {
                    push_name(&mut out, variant);
                }
            }
        }
    }
    out
}

/// 账号目录名带后缀（liuhuapiaoyuan_da25、zhuangshuting_110921_0759），
/// wxid 是去掉尾部 _XXXX 之后的部分。
fn variants(name: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut current = name.to_string();
    push_name(&mut out, current.clone());
    while let Some((head, tail)) = current.rsplit_once('_') {
        if tail.len() < 4 || !tail.chars().all(|c| c.is_ascii_alphanumeric()) {
            break;
        }
        current = head.to_string();
        push_name(&mut out, current.clone());
    }
    if let Some(rest) = name.strip_prefix("wxid_") {
        push_name(&mut out, rest.to_string());
    }
    out
}

fn push_name(out: &mut Vec<String>, name: String) {
    if !name.is_empty() && !out.contains(&name) {
        out.push(name);
    }
}

fn cache_path() -> PathBuf {
    crate::wcdb::keys::state_dir().join("attach_keys.json")
}

fn cached(dir: &str) -> Option<(String, u64)> {
    let text = std::fs::read_to_string(cache_path()).ok()?;
    let json = Json::parse(&text).ok()?;
    for item in json.get("accounts")?.as_array()? {
        if item.get("dir")?.as_str()? != dir {
            continue;
        }
        let wxid = item.get("wxid")?.as_str()?.to_string();
        let code = item.get("code")?.as_i64()? as u64;
        return Some((wxid, code));
    }
    None
}

fn remember(dir: &str, wxid: &str, code: u64) {
    let path = cache_path();
    let mut entries: Vec<Json> = Vec::new();
    if let Ok(text) = std::fs::read_to_string(&path) {
        if let Ok(json) = Json::parse(&text) {
            if let Some(list) = json.get("accounts").and_then(|item| item.as_array()) {
                entries.extend(list.iter().cloned());
            }
        }
    }
    entries.retain(|item| item.get("dir").and_then(|dir| dir.as_str()) != Some(dir));
    entries.push(Json::obj(vec![
        ("dir", Json::str_of(dir.to_string())),
        ("wxid", Json::str_of(wxid.to_string())),
        ("code", Json::Int(code as i64)),
    ]));
    let body = Json::obj(vec![("accounts", Json::Arr(entries))]).dumps_utf8();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(&path, body);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derives_known_key() {
        // 实测：code=249978475、wxid=liuhuapiaoyuan 解出了 JPEG 头。
        let key = ImageKey::derive("liuhuapiaoyuan", 249978475);
        assert_eq!(key.xor_key, 0x6B);
        assert_eq!(std::str::from_utf8(&key.aes_key).unwrap(), "55e2b010425d80ea");
    }

    #[test]
    fn strips_account_suffix() {
        let names = variants("liuhuapiaoyuan_da25");
        assert_eq!(names[0], "liuhuapiaoyuan_da25");
        assert_eq!(names[1], "liuhuapiaoyuan");
    }

    #[test]
    fn parses_kvcomm_code() {
        let name = "key_249978475_4065599796_1_1797123101_16750_3600_input.statistic";
        assert_eq!(parse_code_name(name), Some(249978475));
        assert_eq!(parse_code_name("net_1"), None);
    }
}