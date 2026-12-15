//! Windows 只读密钥提取：扫描 `Weixin.exe` 进程内存里的 WCDB `Config.Cipher` 配置节点。
//!
//! 微信 4.x 用 SQLCipher 4 加密 `db_storage` 下的库，主密钥以
//! `x'<64 位 hex>'` 的形式放在内存里的 `com.Tencent.WCDB.Config.Cipher`
//! 配置对象中（字符串本身再做了一遍 16 字节循环 XOR）。本模块完整复刻参考实现
//! `crypto_engine.py::extract_all_db_keys` 的两趟扫描：
//!
//! 1. 第一趟：全内存搜 `Config.Cipher` 字符串，记下所有出现地址；
//! 2. 第二趟：搜 `(地址, 长度=27)` 这对指针，回溯 0x10 字节拿到配置节点，
//!    顺着 `node+0x28 -> cfg+0x88` 读出 blob，XOR 解码后取 `x'..'` 字面量；
//! 3. 每个候选密钥都用 page 1 的 HMAC 逐个库校验，只保留真正能解开的。
//!
//! 全程只读：`OpenProcess(PROCESS_VM_READ)` + `ReadProcessMemory`，不注入、不写内存、
//! 不 hook，也不需要管理员权限（同一用户会话即可）。提取结果写进密钥文件，
//! 之后读库/发送都不再碰微信进程。
//!
//! 分工：本文件负责流程编排与结果类型；[`dbs`] 负责扫描目录、[`scan`] 负责进程内存
//! 取证与密钥校验、[`cli`] 负责 `wechat-automation keys` 命令行。

use crate::wcdb::crypto::Ctx;
use crate::wcdb::keys::{self, hex};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

mod cli;
mod dbs;
#[cfg(windows)]
mod scan;
#[cfg(target_os = "linux")]
mod scan_linux;

pub use cli::run_cli;
use dbs::collect_dbs;
#[cfg(windows)]
use scan::{fixed_hex, scan_process, weixin_pids};
#[cfg(target_os = "linux")]
use scan_linux::{fixed_hex, scan_process, weixin_pids};

/// Linux 平台模块（状态、X11 前台校验）共享的微信进程列表。
#[cfg(target_os = "linux")]
pub(crate) fn linux_weixin_pids() -> Vec<u32> {
    weixin_pids()
}

pub(super) const TARGET: &str = "wcdb.keys";

/// 配置项名称（C 字符串，长度 27）。
pub(super) const CIPHER_NAME: &[u8] = b"com.Tencent.WCDB.Config.Cipher";
/// 内存里配置字符串的 16 字节循环 XOR 掩码。
pub(super) const XOR_MASK: [u8; 32] = [
    0xd2, 0xc7, 0x44, 0x24, 0x58, 0x02, 0x00, 0x00, 0x00, 0x48, 0x89, 0x44, 0x24, 0x50, 0x48, 0x8b,
    0x45, 0x00, 0x48, 0x84, 0x4c, 0x24, 0x48, 0x48, 0x89, 0x44, 0x25, 0x40, 0x48, 0x58, 0x4c, 0x24,
];

pub(super) const MAX_USER_ADDRESS: usize = 0x0000_8000_0000_0000;
pub(super) const BLOB_MAX: usize = 1024;
pub(super) const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;
pub(super) const PROCESS_VM_READ: u32 = 0x0010;
pub(super) const PROCESS_QUERY_INFORMATION: u32 = 0x0400;
pub(super) const MEM_COMMIT: u32 = 0x1000;
pub(super) const PAGE_GUARD: u32 = 0x100;
pub(super) const MAX_REGION: usize = 500 * 1024 * 1024;

/// 一次提取的结果，面向工具层：不回传任何密钥字节，只给数量与位置。
pub struct ExtractReport {
    pub matched: usize,
    pub total: usize,
    pub pids: Vec<u32>,
    pub keys_file: PathBuf,
    pub elapsed_ms: u64,
}


pub fn extract_to_keys_file(out_path: &Path) -> Result<ExtractReport, String> {
    let started = Instant::now();
    let account = keys::discover_account_dir()?;
    let db_dir = keys::db_storage_dir(&account);
    if !db_dir.is_dir() {
        return Err(format!("db_storage 目录不存在: {}", db_dir.display()));
    }
    let dbs = collect_dbs(&db_dir)?;
    if dbs.is_empty() {
        return Err(format!("{} 下没有可识别的 SQLCipher 库", db_dir.display()));
    }

    let pids = weixin_pids();
    if pids.is_empty() {
        #[cfg(windows)]
        let message = "Weixin.exe 未运行：请先打开并登录微信，再提取密钥";
        #[cfg(target_os = "linux")]
        let message = "未发现官方 Linux 微信进程（/opt/wechat/wechat 等）：请先打开并登录微信再提取；只有已安装的官方微信才被识别";
        return Err(message.to_string());
    }

    let ctx = Ctx::new()?;
    let mut by_salt: HashMap<String, Vec<usize>> = HashMap::new();
    for (index, db) in dbs.iter().enumerate() {
        by_salt
            .entry(hex(&db.page1[..16]))
            .or_default()
            .push(index);
    }

    // 每个 salt 只派生一次 MAC 密钥；候选密钥验证时复用。
    let mut key_by_salt: HashMap<String, [u8; 32]> = HashMap::new();
    for pid in &pids {
        if key_by_salt.len() == by_salt.len() {
            break;
        }
        scan_process(*pid, &ctx, &dbs, &by_salt, &mut key_by_salt);
    }

    if key_by_salt.is_empty() {
        #[cfg(windows)]
        let message = "没有扫描到可校验的数据库密钥：请确认微信已登录、版本为 4.x，并保持运行".to_string();
        #[cfg(target_os = "linux")]
        let message = "没有扫描到可校验的数据库密钥：请确认微信已登录且是官方 4.x；"
            .to_string() + "若日志显示 /proc/<pid>/mem 读取被拒，请用 sudo wechat-automation keys 重试（仅只读 /proc 内存，不 ptrace attach；不推荐长期授予 CAP_SYS_PTRACE）";
        return Err(message);
    }

    let mut entries: Vec<keys::KeyEntry> = Vec::new();
    let mut matched = 0usize;
    for db in &dbs {
        let salt = hex(&db.page1[..16]);
        if let Some(key) = key_by_salt.get(&salt) {
            matched += 1;
            entries.push(keys::KeyEntry {
                rel_path: db.rel.clone(),
                enc_key: *key,
                salt: fixed_hex::<16>(&salt).unwrap_or([0u8; 16]),
                size_mb: db.size_mb,
            });
        }
    }
    keys::save_keys_file(out_path, &entries)?;

    log_info!(
        TARGET,
        "密钥提取完成：{}/{} 个库，pid={:?}，耗时 {}ms，写入 {}",
        matched,
        dbs.len(),
        pids,
        started.elapsed().as_millis(),
        out_path.display()
    );
    Ok(ExtractReport {
        matched,
        total: dbs.len(),
        pids,
        keys_file: out_path.to_path_buf(),
        elapsed_ms: started.elapsed().as_millis() as u64,
    })
}
