//! 进程内存取证：找 `Weixin.exe`、扫内存里的配置节点、用 page 1 HMAC 校验候选密钥。

use super::dbs::DbFile;
use super::{
    BLOB_MAX, CIPHER_NAME, MAX_REGION, MAX_USER_ADDRESS, MEM_COMMIT, PAGE_GUARD,
    PROCESS_QUERY_INFORMATION, PROCESS_VM_READ, TARGET, TH32CS_SNAPPROCESS, XOR_MASK,
};
use crate::wcdb::crypto::{Ctx, KeyCtx};
use crate::wcdb::keys;
use crate::win;
use std::collections::{HashMap, HashSet};

pub(super) fn weixin_pids() -> Vec<u32> {
    let mut pids = Vec::new();
    let snapshot = unsafe { win::CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot.is_null() || snapshot as isize == -1 {
        return pids;
    }
    let mut entry = win::PROCESSENTRY32W::default();
    let mut ok = unsafe { win::Process32FirstW(snapshot, &mut entry) } != 0;
    while ok {
        let name: String = entry
            .sz_exe_file
            .iter()
            .take_while(|unit| **unit != 0)
            .map(|unit| char::from_u32(*unit as u32).unwrap_or('?'))
            .collect();
        if name.eq_ignore_ascii_case("weixin.exe") || name.eq_ignore_ascii_case("wechat.exe") {
            pids.push(entry.th32_process_id);
        }
        ok = unsafe { win::Process32NextW(snapshot, &mut entry) } != 0;
    }
    unsafe {
        win::CloseHandle(snapshot);
    }
    pids
}

/// 在单个进程里跑两趟扫描，把验证通过的密钥写进 `key_by_salt`。
pub(super) fn scan_process(
    pid: u32,
    ctx: &Ctx,
    dbs: &[DbFile],
    by_salt: &HashMap<String, Vec<usize>>,
    key_by_salt: &mut HashMap<String, [u8; 32]>,
) {
    let handle = unsafe {
        win::OpenProcess(PROCESS_VM_READ | PROCESS_QUERY_INFORMATION, 0, pid)
    };
    if handle.is_null() {
        log_debug!(TARGET, "OpenProcess 失败，跳过 pid {}", pid);
        return;
    }
    let regions = regions(handle);
    // 第一趟：找配置项名称的所有出现地址。
    let mut needles: HashSet<usize> = HashSet::new();
    for (base, size) in &regions {
        if let Some(data) = read_mem(handle, *base, *size) {
            let mut from = 0usize;
            while let Some(found) = find(&data[from..], CIPHER_NAME) {
                needles.insert(base + from + found);
                from += found + 1;
            }
        }
    }
    if needles.is_empty() {
        unsafe {
            win::CloseHandle(handle);
        }
        return;
    }

    let mut seen: HashSet<String> = HashSet::new();
    for (base, size) in &regions {
        let data = match read_mem(handle, *base, *size) {
            Some(data) => data,
            None => continue,
        };
        let mut pos = 0usize;
        while pos + 16 <= data.len() {
            // 用户态地址高 2 字节恒为 0：先做廉价预筛，避免每个字节都查哈希表。
            if data[pos + 6] != 0 || data[pos + 7] != 0 {
                pos += 1;
                continue;
            }
            let pointer = u64::from_le_bytes(data[pos..pos + 8].try_into().unwrap_or([0; 8])) as usize;
            let length = u64::from_le_bytes(data[pos + 8..pos + 16].try_into().unwrap_or([0; 8]));
            if length != CIPHER_NAME.len() as u64 || !needles.contains(&pointer) {
                pos += 1;
                continue;
            }
            pos += 1;
            // 模式串位于节点 +0x10，节点从 pos-0x10 开始。
            let node_start = match pos.checked_sub(0x11) {
                Some(value) => value,
                None => continue,
            };
            if node_start + 0x40 > data.len() {
                continue;
            }
            let node = &data[node_start..node_start + 0x40];
            if u64::from_le_bytes(node[0x10..0x18].try_into().unwrap_or([0; 8])) as usize != pointer {
                continue;
            }
            let cfg_ptr = u64::from_le_bytes(node[0x28..0x30].try_into().unwrap_or([0; 8])) as usize;
            if !(0x10000..MAX_USER_ADDRESS).contains(&cfg_ptr) {
                continue;
            }
            let object = match read_mem(handle, cfg_ptr + 0x88, 0x28) {
                Some(object) => object,
                None => continue,
            };
            if object.len() < 0x18 {
                continue;
            }
            let data_ptr = u64::from_le_bytes(object[0x8..0x10].try_into().unwrap_or([0; 8])) as usize;
            let data_len = u64::from_le_bytes(object[0x10..0x18].try_into().unwrap_or([0; 8])) as usize;
            if data_len == 0
                || data_len > BLOB_MAX
                || !(0x10000..MAX_USER_ADDRESS).contains(&data_ptr)
            {
                continue;
            }
            let blob = match read_mem(handle, data_ptr, data_len) {
                Some(blob) => blob,
                None => continue,
            };
            let decoded = xor_mask(&blob);
            for (key_hex, salt_hex) in literals(&decoded) {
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
        if key_by_salt.len() == by_salt.len() {
            break;
        }
    }
    unsafe {
        win::CloseHandle(handle);
    }
}

/// 用候选密钥逐个 salt 试解 page 1：`salt` 命中时只试该组，否则试全部。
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
        let indexes = match by_salt.get(&salt) {
            Some(indexes) => indexes,
            None => continue,
        };
        let Some(salt_bytes) = fixed_hex::<16>(&salt) else {
            continue;
        };
        let key_ctx = match KeyCtx::derive(ctx, *key, &salt_bytes) {
            Ok(key_ctx) => key_ctx,
            Err(_) => continue,
        };
        if indexes
            .iter()
            .all(|index| key_ctx.verify_page1(ctx, &dbs[*index].page1))
        {
            key_by_salt.insert(salt, *key);
        }
    }
}

/// 枚举可读、已提交、非常驻 guard 的内存区域。
fn regions(handle: win::HANDLE) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut address = 0usize;
    while address < MAX_USER_ADDRESS {
        let mut info = win::MEMORY_BASIC_INFORMATION::default();
        let written = unsafe {
            win::VirtualQueryEx(
                handle,
                address,
                &mut info,
                std::mem::size_of::<win::MEMORY_BASIC_INFORMATION>(),
            )
        };
        if written == 0 || info.region_size == 0 {
            break;
        }
        let readable = info.state == MEM_COMMIT
            && info.protect & PAGE_GUARD == 0
            && info.protect != 0
            && info.region_size <= MAX_REGION;
        if readable {
            out.push((info.base_address, info.region_size));
        }
        let next = info.base_address.saturating_add(info.region_size);
        if next <= address {
            break;
        }
        address = next;
    }
    out
}

fn read_mem(handle: win::HANDLE, address: usize, size: usize) -> Option<Vec<u8>> {
    if size == 0 {
        return None;
    }
    let mut buffer = vec![0u8; size];
    let mut read = 0usize;
    let ok = unsafe {
        win::ReadProcessMemory(handle, address as *const u8, buffer.as_mut_ptr(), size, &mut read)
    };
    if ok == 0 || read == 0 {
        return None;
    }
    buffer.truncate(read);
    Some(buffer)
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    let first = needle[0];
    let end = haystack.len() - needle.len();
    let mut index = 0usize;
    while index <= end {
        if haystack[index] == first && &haystack[index..index + needle.len()] == needle {
            return Some(index);
        }
        index += 1;
    }
    None
}

fn xor_mask(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    for (index, byte) in data.iter().enumerate() {
        out.push(byte ^ XOR_MASK[index % XOR_MASK.len()]);
    }
    out
}

/// 从解码后的 blob 里取 `x'<hex>'`：64 位是 enc_key，其后 32 位（可选）是 salt。
/// 十六进制文本 → 固定长度字节数组（长度不符返回 `None`）。
pub(super) fn fixed_hex<const N: usize>(text: &str) -> Option<[u8; N]> {
    let bytes = keys::parse_hex(text, N)?;
    let mut out = [0u8; N];
    out.copy_from_slice(&bytes);
    Some(out)
}

fn literals(data: &[u8]) -> Vec<(String, Option<String>)> {
    let mut out = Vec::new();
    let mut index = 0usize;
    while index + 3 < data.len() {
        let quote_prefix = (data[index] == b'x' || data[index] == b'X') && data[index + 1] == b'\'';
        if !quote_prefix {
            index += 1;
            continue;
        }
        let start = index + 2;
        let mut end = start;
        while end < data.len() && (data[end] as char).is_ascii_hexdigit() {
            end += 1;
        }
        if end >= data.len() || data[end] != b'\'' || end - start < 64 {
            index += 1;
            continue;
        }
        let run = String::from_utf8_lossy(&data[start..end]).to_ascii_lowercase();
        let key_hex = run.get(..64).map(|value| value.to_string());
        let salt_hex = if run.len() >= 96 {
            run.get(64..96).map(|value| value.to_string())
        } else {
            None
        };
        if let Some(key_hex) = key_hex {
            out.push((key_hex, salt_hex));
        }
        index = end + 1;
    }
    out
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xor_round_trips_with_published_mask() {
        let plain = b"x'0123456789abcdef'";
        let masked = xor_mask(plain);
        assert_ne!(&masked[..], &plain[..]);
        assert_eq!(xor_mask(&masked), plain.to_vec());
    }

    #[test]
    fn literals_extract_key_and_optional_salt() {
        let key = "a".repeat(64);
        let salt = "b".repeat(32);
        let text = format!("xxX'{}{}'yy x'{}'", key, salt, key);
        let found = literals(text.as_bytes());
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].0, key);
        assert_eq!(found[0].1.as_deref(), Some(salt.as_str()));
        assert_eq!(found[1].0, key);
        assert!(found[1].1.is_none());
    }

    #[test]
    fn literals_ignore_short_runs() {
        let text = "x'abcdef'";
        assert!(literals(text.as_bytes()).is_empty());
    }

    #[test]
    fn parses_hex_key() {
        let hex_text = "0123456789abcdef".repeat(4);
        let key = fixed_hex::<32>(&hex_text).expect("hex");
        assert_eq!(key[0], 0x01);
        assert_eq!(key[31], 0xef);
        assert!(fixed_hex::<16>(&hex_text).is_none());
    }
}
