//! 微信 4.x 本地库的只读解密（SQLCipher 4 参数），基于 Windows CNG
//! （`bcrypt.dll`）提供的 PBKDF2 / AES-256-CBC / HMAC-SHA512。
//!
//! 参数（由参考实现 `wechat-readonly-mcp/server/crypto_engine.py` 与实测核对）：
//! - 页大小 4096，保留区 80 字节 = IV(16) + HMAC-SHA512(64)；
//! - page 1 前 16 字节是盐（明文），其余每页末尾 80 字节是 IV + MAC；
//! - 主密钥 = PBKDF2-HMAC-SHA512(密钥, 盐, 256000) → 32 字节（密钥文件里已存成品）；
//! - MAC 密钥 = PBKDF2-HMAC-SHA512(主密钥, 盐 ^ 0x3A, 2) → 32 字节；
//! - HMAC 计算范围：page1 为 `page[16 .. 4096-80+16]`（即密文尾部再含 IV），
//!   其余页为 `page[0 .. 4096-64]`；末尾追加 LE32(页号)。
//!
//! WAL 帧（24 字节帧头 + 4096 字节页）用同样的 `decrypt_page` 解出后，按
//! `(pgno-1)*4096` 覆盖到解密副本上，这样未 checkpoint 的最新消息也能读到。

#![allow(non_snake_case)]

use crate::win;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::ptr;

pub const PAGE_SZ: usize = 4096;
pub const KEY_SZ: usize = 32;
pub const SALT_SZ: usize = 16;
pub const RESERVE_SZ: usize = 80;
pub const SQLITE_HDR: &[u8; 16] = b"SQLite format 3\0";
const IV_OFFSET: usize = PAGE_SZ - RESERVE_SZ;

pub const WAL_HEADER_SZ: usize = 32;
pub const WAL_FRAME_HEADER_SZ: usize = 24;
pub const WAL_FRAME_SZ: usize = WAL_FRAME_HEADER_SZ + PAGE_SZ;

// Win32/CNG 的返回类型在文档里就叫 NTSTATUS，保持与系统头文件一致。
#[allow(clippy::upper_case_acronyms)]
type NTSTATUS = i32;
const STATUS_SUCCESS: NTSTATUS = 0;
const BCRYPT_ALG_HANDLE_HMAC_FLAG: u32 = 0x0000_0008;

#[link(name = "bcrypt")]
extern "system" {
    fn BCryptOpenAlgorithmProvider(
        ph_algorithm: *mut win::HANDLE,
        psz_algorithm: win::LPCWSTR,
        psz_implementation: win::LPCWSTR,
        dw_flags: u32,
    ) -> NTSTATUS;
    fn BCryptCloseAlgorithmProvider(h_algorithm: win::HANDLE, dw_flags: u32) -> NTSTATUS;
    fn BCryptGetProperty(
        h_object: win::HANDLE,
        psz_property: win::LPCWSTR,
        pb_output: *mut u8,
        cb_output: u32,
        pcb_result: *mut u32,
        dw_flags: u32,
    ) -> NTSTATUS;
    fn BCryptSetProperty(
        h_object: win::HANDLE,
        psz_property: win::LPCWSTR,
        pb_input: *const u8,
        cb_input: u32,
        dw_flags: u32,
    ) -> NTSTATUS;
    fn BCryptGenerateSymmetricKey(
        h_algorithm: win::HANDLE,
        ph_key: *mut win::HANDLE,
        pb_key_object: *mut u8,
        cb_key_object: u32,
        pb_secret: *const u8,
        cb_secret: u32,
        dw_flags: u32,
    ) -> NTSTATUS;
    fn BCryptDestroyKey(h_key: win::HANDLE) -> NTSTATUS;
    fn BCryptDecrypt(
        h_key: win::HANDLE,
        pb_input: *mut u8,
        cb_input: u32,
        p_padding_info: *const std::ffi::c_void,
        pb_iv: *mut u8,
        cb_iv: u32,
        pb_output: *mut u8,
        cb_output: u32,
        pcb_result: *mut u32,
        dw_flags: u32,
    ) -> NTSTATUS;
    fn BCryptCreateHash(
        h_algorithm: win::HANDLE,
        ph_hash: *mut win::HANDLE,
        pb_hash_object: *mut u8,
        cb_hash_object: u32,
        pb_secret: *const u8,
        cb_secret: u32,
        dw_flags: u32,
    ) -> NTSTATUS;
    fn BCryptHashData(
        h_hash: win::HANDLE,
        pb_input: *const u8,
        cb_input: u32,
        dw_flags: u32,
    ) -> NTSTATUS;
    fn BCryptFinishHash(
        h_hash: win::HANDLE,
        pb_output: *mut u8,
        cb_output: u32,
        dw_flags: u32,
    ) -> NTSTATUS;
    fn BCryptDestroyHash(h_hash: win::HANDLE) -> NTSTATUS;
    fn BCryptDeriveKeyPBKDF2(
        h_prf: win::HANDLE,
        pb_salt: *const u8,
        cb_salt: u32,
        pb_password: *const u8,
        cb_password: u32,
        c_iterations: u64,
        pb_derived_key: *mut u8,
        cb_derived_key: u32,
        dw_flags: u32,
    ) -> NTSTATUS;
}

fn status_error(stage: &str, status: NTSTATUS) -> String {
    format!("{} 失败 (NTSTATUS=0x{:08X})", stage, status as u32)
}

fn wide_bytes(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity((text.len() + 1) * 2);
    for unit in text.encode_utf16() {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    out.extend_from_slice(&[0, 0]);
    out
}

fn property_u32(handle: win::HANDLE, name: &str) -> Result<u32, String> {
    let property = win::wide(name);
    let mut value: u32 = 0;
    let mut written: u32 = 0;
    let status = unsafe {
        BCryptGetProperty(
            handle,
            property.as_ptr(),
            (&mut value as *mut u32).cast::<u8>(),
            4,
            &mut written,
            0,
        )
    };
    if status != STATUS_SUCCESS {
        return Err(status_error("BCryptGetProperty", status));
    }
    Ok(value)
}

/// 进程级算法句柄：SHA512-HMAC（PBKDF2 / HMAC 共用）。
pub struct Ctx {
    sha512_hmac: win::HANDLE,
}

unsafe impl Send for Ctx {}

impl Ctx {
    pub fn new() -> Result<Ctx, String> {
        let algorithm = win::wide("SHA512");
        let mut handle = ptr::null_mut();
        let status = unsafe {
            BCryptOpenAlgorithmProvider(
                &mut handle,
                algorithm.as_ptr(),
                ptr::null(),
                BCRYPT_ALG_HANDLE_HMAC_FLAG,
            )
        };
        if status != STATUS_SUCCESS {
            return Err(status_error("BCryptOpenAlgorithmProvider(SHA512)", status));
        }
        Ok(Ctx {
            sha512_hmac: handle,
        })
    }

    pub fn pbkdf2_sha512(
        &self,
        password: &[u8],
        salt: &[u8],
        iterations: u64,
        out: &mut [u8],
    ) -> Result<(), String> {
        // 注意：bcrypt 的形参名（pbSalt / pbPassword）与实际语义相反——第一个
        // 缓冲区当 PBKDF2 的 P（口令），第二个当 S（盐）。这里按实测顺序传，
        // 结果与 Python `hashlib.pbkdf2_hmac("sha512", password, salt, n)` 一致。
        let status = unsafe {
            BCryptDeriveKeyPBKDF2(
                self.sha512_hmac,
                password.as_ptr(),
                password.len() as u32,
                salt.as_ptr(),
                salt.len() as u32,
                iterations,
                out.as_mut_ptr(),
                out.len() as u32,
                0,
            )
        };
        if status != STATUS_SUCCESS {
            return Err(status_error("BCryptDeriveKeyPBKDF2", status));
        }
        Ok(())
    }

    pub fn hmac_sha512(&self, key: &[u8], parts: &[&[u8]]) -> Result<[u8; 64], String> {
        let object_len = property_u32(self.sha512_hmac, "ObjectLength")?;
        let mut object = vec![0u8; object_len as usize];
        let mut hash: win::HANDLE = ptr::null_mut();
        let status = unsafe {
            BCryptCreateHash(
                self.sha512_hmac,
                &mut hash,
                object.as_mut_ptr(),
                object_len,
                key.as_ptr(),
                key.len() as u32,
                0,
            )
        };
        if status != STATUS_SUCCESS {
            return Err(status_error("BCryptCreateHash", status));
        }
        for part in parts {
            let status = unsafe { BCryptHashData(hash, part.as_ptr(), part.len() as u32, 0) };
            if status != STATUS_SUCCESS {
                unsafe { BCryptDestroyHash(hash) };
                return Err(status_error("BCryptHashData", status));
            }
        }
        let mut digest = [0u8; 64];
        let status = unsafe { BCryptFinishHash(hash, digest.as_mut_ptr(), 64, 0) };
        unsafe { BCryptDestroyHash(hash) };
        if status != STATUS_SUCCESS {
            return Err(status_error("BCryptFinishHash", status));
        }
        Ok(digest)
    }
}

impl Drop for Ctx {
    fn drop(&mut self) {
        unsafe {
            BCryptCloseAlgorithmProvider(self.sha512_hmac, 0);
        }
    }
}

/// 一次性建好的 AES-256 密钥句柄，解密整库时复用（每页只换 IV）。
pub struct AesKey {
    handle: win::HANDLE,
    _object: Vec<u8>,
    _provider: win::HANDLE,
}

unsafe impl Send for AesKey {}

impl AesKey {
    pub fn new(enc_key: &[u8; KEY_SZ]) -> Result<AesKey, String> {
        let algorithm = win::wide("AES");
        let mut provider = ptr::null_mut();
        let status =
            unsafe { BCryptOpenAlgorithmProvider(&mut provider, algorithm.as_ptr(), ptr::null(), 0) };
        if status != STATUS_SUCCESS {
            return Err(status_error("BCryptOpenAlgorithmProvider(AES)", status));
        }
        let guard = ProviderGuard(provider);
        let mode = wide_bytes("ChainingModeCBC");
        let status = unsafe {
            BCryptSetProperty(
                guard.0,
                win::wide("ChainingMode").as_ptr(),
                mode.as_ptr(),
                mode.len() as u32,
                0,
            )
        };
        if status != STATUS_SUCCESS {
            return Err(status_error("BCryptSetProperty(ChainingMode)", status));
        }
        let object_len = property_u32(guard.0, "ObjectLength")?;
        let mut object = vec![0u8; object_len as usize];
        let mut handle: win::HANDLE = ptr::null_mut();
        let status = unsafe {
            BCryptGenerateSymmetricKey(
                guard.0,
                &mut handle,
                object.as_mut_ptr(),
                object_len,
                enc_key.as_ptr(),
                KEY_SZ as u32,
                0,
            )
        };
        if status != STATUS_SUCCESS {
            return Err(status_error("BCryptGenerateSymmetricKey", status));
        }
        std::mem::forget(guard); // provider 交给 AesKey 管理
        Ok(AesKey {
            handle,
            _object: object,
            _provider: provider,
        })
    }

    fn decrypt_block(&self, iv: &mut [u8; 16], input: &[u8], out: &mut [u8]) -> Result<(), String> {
        debug_assert_eq!(input.len() % 16, 0);
        debug_assert!(out.len() >= input.len());
        let mut produced: u32 = out.len() as u32;
        let status = unsafe {
            BCryptDecrypt(
                self.handle,
                input.as_ptr() as *mut u8,
                input.len() as u32,
                ptr::null(),
                iv.as_mut_ptr(),
                16,
                out.as_mut_ptr(),
                out.len() as u32,
                &mut produced,
                0,
            )
        };
        if status != STATUS_SUCCESS {
            return Err(status_error("BCryptDecrypt", status));
        }
        Ok(())
    }
}

impl Drop for AesKey {
    fn drop(&mut self) {
        unsafe {
            BCryptDestroyKey(self.handle);
            BCryptCloseAlgorithmProvider(self._provider, 0);
        }
    }
}

struct ProviderGuard(win::HANDLE);
impl Drop for ProviderGuard {
    fn drop(&mut self) {
        unsafe {
            BCryptCloseAlgorithmProvider(self.0, 0);
        }
    }
}

/// 主密钥 + 派生的 MAC 密钥。
pub struct KeyCtx {
    pub enc_key: [u8; KEY_SZ],
    mac_key: [u8; KEY_SZ],
}

impl KeyCtx {
    pub fn derive(ctx: &Ctx, enc_key: [u8; KEY_SZ], salt: &[u8]) -> Result<KeyCtx, String> {
        let mut mac_salt = [0u8; SALT_SZ];
        for (index, byte) in salt.iter().take(SALT_SZ).enumerate() {
            mac_salt[index] = byte ^ 0x3A;
        }
        let mut mac_key = [0u8; KEY_SZ];
        ctx.pbkdf2_sha512(&enc_key, &mac_salt, 2, &mut mac_key)?;
        Ok(KeyCtx { enc_key, mac_key })
    }

    pub fn aes(&self) -> Result<AesKey, String> {
        AesKey::new(&self.enc_key)
    }

    /// 校验 page 1 的 HMAC-SHA512。
    pub fn verify_page1(&self, ctx: &Ctx, page1: &[u8]) -> bool {
        if page1.len() < PAGE_SZ {
            return false;
        }
        let data = &page1[SALT_SZ..IV_OFFSET + 16];
        let stored = &page1[PAGE_SZ - 64..PAGE_SZ];
        match ctx.hmac_sha512(&self.mac_key, &[data, &1u32.to_le_bytes()]) {
            Ok(digest) => digest.as_slice() == stored,
            Err(_) => false,
        }
    }

    /// 解密单页（pgno 从 1 开始）。`out` 长度必须 >= 4096。
    pub fn decrypt_page(
        &self,
        aes: &AesKey,
        page: &[u8],
        pgno: u32,
        out: &mut [u8],
    ) -> Result<(), String> {
        if page.len() < PAGE_SZ || out.len() < PAGE_SZ {
            return Err("页面长度不足".to_string());
        }
        let mut iv = [0u8; 16];
        iv.copy_from_slice(&page[IV_OFFSET..IV_OFFSET + 16]);
        if pgno == 1 {
            aes.decrypt_block(&mut iv, &page[SALT_SZ..IV_OFFSET], &mut out[SALT_SZ..IV_OFFSET])?;
            out[..SALT_SZ].copy_from_slice(SQLITE_HDR);
        } else {
            aes.decrypt_block(&mut iv, &page[..IV_OFFSET], &mut out[..IV_OFFSET])?;
        }
        for byte in out[IV_OFFSET..PAGE_SZ].iter_mut() {
            *byte = 0;
        }
        Ok(())
    }
}

pub fn read_page(file: &mut File, pgno: u32) -> Result<Vec<u8>, String> {
    file.seek(SeekFrom::Start((pgno as u64 - 1) * PAGE_SZ as u64))
        .map_err(|err| format!("seek 失败: {}", err))?;
    let mut page = vec![0u8; PAGE_SZ];
    file.read_exact(&mut page)
        .map_err(|err| format!("读取第 {} 页失败: {}", pgno, err))?;
    Ok(page)
}

/// 用 page 1 判定密钥是否正确。
pub fn verify_file_key(ctx: &Ctx, key: &[u8], db_path: &Path) -> bool {
    let mut file = match File::open(db_path) {
        Ok(file) => file,
        Err(_) => return false,
    };
    let page1 = match read_page(&mut file, 1) {
        Ok(page) => page,
        Err(_) => return false,
    };
    if key.len() != KEY_SZ {
        return false;
    }
    let mut enc_key = [0u8; KEY_SZ];
    enc_key.copy_from_slice(key);
    match KeyCtx::derive(ctx, enc_key, &page1[..SALT_SZ]) {
        Ok(key_ctx) => key_ctx.verify_page1(ctx, &page1),
        Err(_) => false,
    }
}

/// 完整解密一个库到目标文件。返回总页数。
pub fn decrypt_file(key_ctx: &KeyCtx, aes: &AesKey, src: &Path, dst: &Path) -> Result<u64, String> {
    let mut input =
        File::open(src).map_err(|err| format!("打开 {} 失败: {}", src.display(), err))?;
    let size = input
        .metadata()
        .map_err(|err| format!("读取大小失败: {}", err))?
        .len() as usize;
    let total_pages = size / PAGE_SZ;
    if total_pages == 0 {
        return Err(format!("{} 不是有效的加密库（0 页）", src.display()));
    }
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent).map_err(|err| format!("创建缓存目录失败: {}", err))?;
    }
    let tmp = dst.with_extension(format!("tmp{}", std::process::id()));
    {
        let mut output =
            File::create(&tmp).map_err(|err| format!("创建 {} 失败: {}", tmp.display(), err))?;
        let mut page = vec![0u8; PAGE_SZ];
        let mut plain = vec![0u8; PAGE_SZ];
        for index in 0..total_pages {
            input
                .read_exact(&mut page)
                .map_err(|err| format!("读取第 {} 页失败: {}", index + 1, err))?;
            key_ctx.decrypt_page(aes, &page, index as u32 + 1, &mut plain)?;
            output
                .write_all(&plain)
                .map_err(|err| format!("写入失败: {}", err))?;
        }
        output.flush().map_err(|err| format!("flush 失败: {}", err))?;
    }
    if dst.exists() {
        let _ = std::fs::remove_file(dst);
    }
    std::fs::rename(&tmp, dst).map_err(|err| format!("替换 {} 失败: {}", dst.display(), err))?;
    Ok(total_pages as u64)
}

/// 把 WAL 里已提交的帧覆盖到解密副本上，返回补丁帧数。
pub fn apply_wal(key_ctx: &KeyCtx, aes: &AesKey, wal_path: &Path, dst: &Path) -> Result<u64, String> {
    if !wal_path.is_file() {
        return Ok(0);
    }
    let mut wal = File::open(wal_path).map_err(|err| format!("打开 WAL 失败: {}", err))?;
    let wal_size = wal
        .metadata()
        .map_err(|err| format!("读取 WAL 大小失败: {}", err))?
        .len() as usize;
    if wal_size <= WAL_HEADER_SZ {
        return Ok(0);
    }
    let mut header = [0u8; WAL_HEADER_SZ];
    wal.read_exact(&mut header)
        .map_err(|err| format!("读取 WAL 头失败: {}", err))?;
    let wal_salt1 = u32::from_be_bytes([header[16], header[17], header[18], header[19]]);
    let wal_salt2 = u32::from_be_bytes([header[20], header[21], header[22], header[23]]);

    let mut db = OpenOptions::new()
        .write(true)
        .open(dst)
        .map_err(|err| format!("打开解密副本失败: {}", err))?;
    let mut frame = vec![0u8; WAL_FRAME_SZ];
    let mut plain = vec![0u8; PAGE_SZ];
    let mut patched = 0u64;
    let mut position = WAL_HEADER_SZ;
    while position + WAL_FRAME_SZ <= wal_size {
        wal.seek(SeekFrom::Start(position as u64))
            .map_err(|err| format!("seek WAL 失败: {}", err))?;
        if wal.read_exact(&mut frame).is_err() {
            break;
        }
        position += WAL_FRAME_SZ;
        let pgno = u32::from_be_bytes([frame[0], frame[1], frame[2], frame[3]]);
        let salt1 = u32::from_be_bytes([frame[8], frame[9], frame[10], frame[11]]);
        let salt2 = u32::from_be_bytes([frame[12], frame[13], frame[14], frame[15]]);
        if pgno == 0 || pgno > 2_000_000 {
            continue;
        }
        if salt1 != wal_salt1 || salt2 != wal_salt2 {
            continue;
        }
        let page = &frame[WAL_FRAME_HEADER_SZ..];
        key_ctx.decrypt_page(aes, page, pgno, &mut plain)?;
        db.seek(SeekFrom::Start((pgno as u64 - 1) * PAGE_SZ as u64))
            .map_err(|err| format!("seek 副本失败: {}", err))?;
        db.write_all(&plain)
            .map_err(|err| format!("写入 WAL 帧失败: {}", err))?;
        patched += 1;
    }
    db.flush().map_err(|err| format!("flush WAL 补丁失败: {}", err))?;
    Ok(patched)
}

// ---- 附件解密用的 AES-ECB ----

/// AES-ECB 解密一段数据（微信 4.x 的 .dat 附件用，16 / 32 字节密钥）。
///
/// 微信图片的密钥是 md5(十进制 code + wxid) 的前 16 个 ASCII 字符，只加密文件
/// 头部的一段；这里不追求去填充——明文长度由 .dat 头里的 aes_size 决定，
/// 调用方自己截断。
pub fn aes_ecb_decrypt(key: &[u8], data: &[u8]) -> Result<Vec<u8>, String> {
    if key.len() != 16 && key.len() != 32 {
        return Err(format!("AES 密钥长度必须是 16 或 32 字节，实际 {}", key.len()));
    }
    if data.is_empty() || data.len() % 16 != 0 {
        return Err(format!(
            "AES-ECB 数据长度必须是 16 的整数倍，实际 {} 字节",
            data.len()
        ));
    }
    let algorithm = win::wide("AES");
    let mut provider = ptr::null_mut();
    let status =
        unsafe { BCryptOpenAlgorithmProvider(&mut provider, algorithm.as_ptr(), ptr::null(), 0) };
    if status != STATUS_SUCCESS {
        return Err(status_error("BCryptOpenAlgorithmProvider(AES)", status));
    }
    let guard = ProviderGuard(provider);
    let mode = wide_bytes("ChainingModeECB");
    let chaining = win::wide("ChainingMode");
    let status = unsafe {
        BCryptSetProperty(
            guard.0,
            chaining.as_ptr(),
            mode.as_ptr(),
            mode.len() as u32,
            0,
        )
    };
    if status != STATUS_SUCCESS {
        return Err(status_error("BCryptSetProperty(ChainingModeECB)", status));
    }
    let object_len = property_u32(guard.0, "ObjectLength")?;
    let mut object = vec![0u8; object_len as usize];
    let mut handle: win::HANDLE = ptr::null_mut();
    let status = unsafe {
        BCryptGenerateSymmetricKey(
            guard.0,
            &mut handle,
            object.as_mut_ptr(),
            object_len,
            key.as_ptr(),
            key.len() as u32,
            0,
        )
    };
    if status != STATUS_SUCCESS {
        return Err(status_error("BCryptGenerateSymmetricKey", status));
    }
    let mut out = vec![0u8; data.len()];
    let mut produced: u32 = 0;
    let status = unsafe {
        BCryptDecrypt(
            handle,
            data.as_ptr() as *mut u8,
            data.len() as u32,
            ptr::null(),
            ptr::null_mut(),
            0,
            out.as_mut_ptr(),
            out.len() as u32,
            &mut produced,
            0,
        )
    };
    unsafe {
        BCryptDestroyKey(handle);
    }
    if status != STATUS_SUCCESS {
        return Err(status_error("BCryptDecrypt(ECB)", status));
    }
    out.truncate(produced as usize);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_key() -> Option<([u8; KEY_SZ], std::path::PathBuf)> {
        let keys = crate::wcdb::keys::load_keys_file().ok()?;
        let account = crate::wcdb::keys::discover_account_dir().ok()?;
        let entry = keys
            .iter()
            .find(|entry| entry.rel_path.ends_with("message/message_0.db"))?;
        let base = crate::wcdb::keys::db_storage_dir(&account);
        Some((entry.enc_key, base.join(&entry.rel_path)))
    }


    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{:02x}", byte)).collect()
    }

    #[test]
    fn cng_matches_pbkdf2_and_hmac_vectors() {
        // 向量来自 Python hashlib/hmac（见 wcdb 文档），确保 CNG 调用顺序没写反。
        let ctx = Ctx::new().expect("CNG 初始化");
        let mut out = [0u8; KEY_SZ];
        ctx.pbkdf2_sha512(b"password", b"salt", 1, &mut out)
            .expect("PBKDF2 x1");
        assert_eq!(
            hex(&out),
            "867f70cf1ade02cff3752599a3a53dc4af34c7a669815ae5d513554e1c8cf252"
        );
        ctx.pbkdf2_sha512(b"password", b"salt", 2, &mut out)
            .expect("PBKDF2 x2");
        assert_eq!(
            hex(&out),
            "e1d9c16aa681708a45f5c7c4e215ceb66e011a2e9f0040713f18aefdb866d53c"
        );
        let digest = ctx.hmac_sha512(b"key", &[b"data"]).expect("HMAC");
        assert_eq!(
            hex(&digest),
            "3c5953a18f7303ec653ba170ae334fafa08e3846f2efe317b87efce82376253c\
             b52a8c31ddcde5a3a2eee183c2b34cb91f85e64ddbc325f7692b199473579c58"
                .replace([' ', '\n'], "")
        );
    }

    #[test]
    fn verifies_real_message_db_key() {
        let (key, path) = match sample_key() {
            Some(value) => value,
            None => return,
        };
        if !path.is_file() {
            return;
        }
        let ctx = Ctx::new().expect("CNG 初始化");
        assert!(
            verify_file_key(&ctx, &key, &path),
            "密钥与 page1 不匹配: {}",
            path.display()
        );
    }

    #[test]
    fn decrypts_first_page_to_sqlite_header() {
        let (key, path) = match sample_key() {
            Some(value) => value,
            None => return,
        };
        if !path.is_file() {
            return;
        }
        let ctx = Ctx::new().expect("CNG 初始化");
        let mut file = File::open(&path).expect("打开库");
        let page1 = read_page(&mut file, 1).expect("读取 page1");
        let key_ctx = KeyCtx::derive(&ctx, key, &page1[..SALT_SZ]).expect("派生");
        let aes = key_ctx.aes().expect("AES 句柄");
        let mut plain = vec![0u8; PAGE_SZ];
        key_ctx
            .decrypt_page(&aes, &page1, 1, &mut plain)
            .expect("解密 page1");
        assert_eq!(&plain[..16], SQLITE_HDR);
    }
}
