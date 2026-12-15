//! Ubuntu 内存取证：只用 /proc/<pid>/maps 与 /proc/<pid>/mem 的 pread。
//! 不 ptrace attach、不写进程、不暂停、不注入；候选密钥必须通过 page 1 HMAC。

use super::dbs::DbFile;
use super::TARGET;
use crate::wcdb::crypto::{Ctx, KeyCtx};
use crate::wcdb::keys;
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::os::unix::fs::FileExt;
use std::path::Path;

const CHUNK_BYTES: usize = 4 * 1024 * 1024;
const OVERLAP_BYTES: usize = 128;
const MAX_SCAN_REGION_BYTES: usize = 512 * 1024 * 1024;
const MAX_TOTAL_SCAN_BYTES: usize = 2 * 1024 * 1024 * 1024;

/// 官方 Linux 微信可执行文件白名单式判断：文件名必须是 wechat/weixin，且位于系统安装目录。
/// 用户目录下随手编译的同名程序、脚本解释器等都不算，避免把无关进程内存当密钥源。
/// /opt/wechat/wechat 是最可能的位置，其他位置要等 M0 真机确认后收紧或扩展。
pub(crate) fn is_official_wechat_exe(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|value| value.to_str()) else {
        return false;
    };
    let name = name.to_ascii_lowercase();
    if name != "wechat" && name != "weixin" {
        return false;
    }
    let text = path.to_string_lossy();
    [
        "/opt/wechat/",
        "/opt/weixin/",
        "/snap/wechat/",
        "/snap/weixin/",
        "/usr/lib/wechat/",
        "/usr/lib/weixin/",
    ]
    .iter()
    .any(|prefix| text.starts_with(prefix))
}

fn proc_cmdline_mentions_wechat(pid: u32) -> bool {
    let Ok(bytes) = std::fs::read(format!("/proc/{}/cmdline", pid)) else {
        return false;
    };
    let text = String::from_utf8_lossy(&bytes);
    text.split('\0').any(|arg| {
        let lower = arg.to_ascii_lowercase();
        lower.contains("/opt/wechat/") || lower.contains("/opt/weixin/")
    })
}

/// 读取 /proc 找官方微信进程：优先按 /proc/<pid>/exe 的真实可执行文件路径；
/// 若 exe 不可读则跳过（hidepid 场景不猜测）。不写死 pid。
pub(super) fn weixin_pids() -> Vec<u32> {
    let mut pids = Vec::new();
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return pids;
    };
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        let Ok(pid) = name.parse::<u32>() else {
            continue;
        };
        let Ok(exe) = std::fs::read_link(format!("/proc/{}/exe", pid)) else {
            continue;
        };
        if is_official_wechat_exe(&exe) || proc_cmdline_mentions_wechat(pid) {
            pids.push(pid);
        }
    }
    pids.sort_unstable();
    pids
}

#[derive(Clone, Debug)]
struct Mapping {
    start: u64,
    len: usize,
    anonymous: bool,
}

fn parse_maps(text: &str) -> Vec<Mapping> {
    let mut out = Vec::new();
    for line in text.lines() {
        let mut fields = line.split_whitespace();
        let Some(range) = fields.next() else { continue };
        let Some(perms) = fields.next() else { continue };
        if !perms.starts_with('r') {
            continue;
        }
        let Some((start, end)) = range.split_once('-') else {
            continue;
        };
        let (Ok(start), Ok(end)) = (u64::from_str_radix(start, 16), u64::from_str_radix(end, 16))
        else {
            continue;
        };
        if end <= start {
            continue;
        }
        let len = (end - start).min(MAX_SCAN_REGION_BYTES as u64) as usize;
        // 此时剩余列为 offset、dev、inode、pathname；第 4 列（nth(3)）是路径。
        let path = fields.nth(3).unwrap_or("");
        let anonymous = path.is_empty() || path == "[heap]" || path.starts_with("[anon:");
        out.push(Mapping {
            start,
            len,
            anonymous,
        });
    }
    // 匿名/堆区域优先；文件映射仍会纳入扫描但不是首选。
    out.sort_by_key(|mapping| !mapping.anonymous);
    out
}

pub(super) fn fixed_hex<const N: usize>(text: &str) -> Option<[u8; N]> {
    let bytes = keys::parse_hex(text, N)?;
    let mut out = [0u8; N];
    out.copy_from_slice(&bytes);
    Some(out)
}

/// 在一段（可重叠的）字节里提取 x'<64 或 96 hex>'。
fn literals(data: &[u8]) -> Vec<(String, Option<String>)> {
    let mut out = Vec::new();
    let mut index = 0usize;
    while index + 3 < data.len() {
        if !(data[index] == b'x' || data[index] == b'X') || data[index + 1] != b'\'' {
            index += 1;
            continue;
        }
        let start = index + 2;
        let mut end = start;
        while end < data.len() && (data[end] as char).is_ascii_hexdigit() {
            end += 1;
        }
        let digits = end - start;
        if (digits == 64 || digits == 96) && end < data.len() && data[end] == b'\'' {
            let run = String::from_utf8_lossy(&data[start..end]).to_ascii_lowercase();
            if digits == 64 {
                out.push((run, None));
            } else {
                out.push((run[..64].to_string(), Some(run[64..96].to_string())));
            }
            index = end + 1;
        } else {
            index += 1;
        }
    }
    out
}

/// 与 Windows 相同的验证合同：先按 salt 快速用 page 1 的 HMAC 过滤，
/// 绝不把未通过校验的候选写进密钥文件。salt 提示匹配时只试该组。
fn verify_candidate(
    ctx: &Ctx,
    key: &[u8; 32],
    salt_hint: Option<&str>,
    dbs: &[DbFile],
    by_salt: &HashMap<String, Vec<usize>>,
    key_by_salt: &mut HashMap<String, [u8; 32]>,
) {
    let targets: Vec<String> = match salt_hint {
        Some(salt) if by_salt.contains_key(salt) => vec![salt.to_string()],
        _ => by_salt.keys().cloned().collect(),
    };
    for salt in targets {
        if key_by_salt.contains_key(&salt) {
            continue;
        }
        let Some(indexes) = by_salt.get(&salt) else {
            continue;
        };
        let Some(salt_bytes) = fixed_hex::<16>(&salt) else {
            continue;
        };
        let Ok(key_ctx) = KeyCtx::derive(ctx, *key, &salt_bytes) else {
            continue;
        };
        if indexes
            .iter()
            .all(|index| key_ctx.verify_page1(ctx, &dbs[*index].page1))
        {
            key_by_salt.insert(salt, *key);
        }
    }
}

fn scan_chunk(
    data: &[u8],
    ctx: &Ctx,
    dbs: &[DbFile],
    by_salt: &HashMap<String, Vec<usize>>,
    key_by_salt: &mut HashMap<String, [u8; 32]>,
    seen: &mut HashSet<String>,
) {
    for (key_hex, salt_hex) in literals(data) {
        let tag = format!("{}:{}", key_hex, salt_hex.clone().unwrap_or_default());
        if !seen.insert(tag) {
            continue;
        }
        let Some(key) = fixed_hex::<32>(&key_hex) else {
            continue;
        };
        verify_candidate(ctx, &key, salt_hex.as_deref(), dbs, by_salt, key_by_salt);
        if key_by_salt.len() == by_salt.len() {
            break;
        }
    }
}

/// 在单个进程里分块扫描可读内存，候选一律走 page 1 HMAC 校验。
/// 每块最大 512 MiB，总计最多 2 GiB；跨块保留 128 字节重叠。
pub(super) fn scan_process(
    pid: u32,
    ctx: &Ctx,
    dbs: &[DbFile],
    by_salt: &HashMap<String, Vec<usize>>,
    key_by_salt: &mut HashMap<String, [u8; 32]>,
) {
    let maps = match std::fs::read_to_string(format!("/proc/{}/maps", pid)) {
        Ok(text) => text,
        Err(error) => {
            log_warn!(TARGET, "读取 /proc/{}/maps 失败: {}；若被 Yama 限制，请用 sudo 运行 keys 或授予 CAP_SYS_PTRACE", pid, error);
            return;
        }
    };
    let mem = match File::open(format!("/proc/{}/mem", pid)) {
        Ok(file) => file,
        Err(error) => {
            log_warn!(TARGET, "无法只读打开 /proc/{}/mem: {}；请用 sudo wechat-automation keys（或选配 setcap cap_sys_ptrace=ep）", pid, error);
            return;
        }
    };
    let mappings = parse_maps(&maps);
    let mut scanned = 0usize;
    let mut seen = HashSet::new();
    for mapping in mappings {
        if scanned >= MAX_TOTAL_SCAN_BYTES || key_by_salt.len() == by_salt.len() {
            break;
        }
        let budget = (MAX_TOTAL_SCAN_BYTES - scanned).min(mapping.len);
        let mut offset = 0usize;
        while offset < budget && key_by_salt.len() < by_salt.len() {
            let main = CHUNK_BYTES.min(budget - offset);
            let wants = (main + OVERLAP_BYTES).min(budget - offset);
            let mut buffer = vec![0u8; wants];
            let read = match mem.read_at(&mut buffer, mapping.start + offset as u64) {
                Ok(0) | Err(_) => break,
                Ok(count) => count,
            };
            scan_chunk(&buffer[..read], ctx, dbs, by_salt, key_by_salt, &mut seen);
            offset += main;
        }
        scanned += budget;
    }
    if key_by_salt.is_empty() {
        log_warn!(
            TARGET,
            "pid {} 的可读内存中未找到通过 HMAC 校验的 x'<hex>' 密钥字面量",
            pid
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn official_exe_excludes_unrelated_user_binaries() {
        assert!(is_official_wechat_exe(Path::new("/opt/wechat/wechat")));
        assert!(!is_official_wechat_exe(Path::new("/home/dev/wechat")));
        assert!(!is_official_wechat_exe(Path::new("/opt/other/wechat")));
    }

    #[test]
    fn maps_parser_filters_unreadable_and_sorts_anonymous_first() {
        let text = "00400000-00401000 r--p 00000000 08:01 1 /usr/bin/foo\n7f0000000000-7f0000002000 rw-p 00000000 00:00 0 \n7f0000003000-7f0000004000 ---p 00000000 00:00 0\n";
        let maps = parse_maps(text);
        assert_eq!(maps.len(), 2);
        assert!(maps[0].anonymous);
        assert_eq!(maps[0].len, 0x2000);
    }

    #[test]
    fn literals_accept_only_64_or_96_hex_digits() {
        let key = "ab".repeat(32);
        let salt = "cd".repeat(16);
        let data = format!("junk x'{}' tail x'{}{}' end", key, key, salt);
        let values = literals(data.as_bytes());
        assert_eq!(values.len(), 2);
        assert_eq!(values[0].1, None);
        assert_eq!(values[1].1.as_deref(), Some(salt.as_str()));
        let bad = format!("x'{}'", "ab".repeat(31));
        assert!(literals(bad.as_bytes()).is_empty());
    }
}
