//! 微信 4.x 本地库的只读解密（SQLCipher 4 参数）。
//!
//! Windows 使用 CNG (bcrypt.dll)，Linux 使用运行时加载的 OpenSSL libcrypto.so.3。
//! 两边共用 KeyCtx、页格式、WAL 补丁与测试向量。

#![allow(non_snake_case)]

#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "linux")]
pub use linux::{aes_ecb_decrypt, AesKey, Ctx};
#[cfg(windows)]
pub use windows::{aes_ecb_decrypt, AesKey, Ctx};

use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

pub const PAGE_SZ: usize = 4096;
pub const KEY_SZ: usize = 32;
pub const SALT_SZ: usize = 16;
pub const RESERVE_SZ: usize = 80;
pub const SQLITE_HDR: &[u8; 16] = b"SQLite format 3\0";
const IV_OFFSET: usize = PAGE_SZ - RESERVE_SZ;

pub const WAL_HEADER_SZ: usize = 32;
pub const WAL_FRAME_HEADER_SZ: usize = 24;
pub const WAL_FRAME_SZ: usize = WAL_FRAME_HEADER_SZ + PAGE_SZ;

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
            aes.decrypt_block(
                &mut iv,
                &page[SALT_SZ..IV_OFFSET],
                &mut out[SALT_SZ..IV_OFFSET],
            )?;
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
        let mut output = open_private_tmp(&tmp)?;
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
        output
            .flush()
            .map_err(|err| format!("flush 失败: {}", err))?;
    }
    #[cfg(target_os = "linux")]
    crate::platform::linux::fs::chmod_private(&tmp)?;
    #[cfg(not(target_os = "linux"))]
    if dst.exists() {
        let _ = std::fs::remove_file(dst);
    }
    std::fs::rename(&tmp, dst).map_err(|err| format!("替换 {} 失败: {}", dst.display(), err))?;
    Ok(total_pages as u64)
}

/// 解密临时副本只在 Linux 上要求 0600、新建即私有；Windows 保持原有 CNG 路径行为。
fn open_private_tmp(tmp: &Path) -> Result<File, String> {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        return OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(tmp)
            .map_err(|err| format!("创建 {} 失败: {}", tmp.display(), err));
    }
    #[cfg(not(target_os = "linux"))]
    {
        File::create(tmp).map_err(|err| format!("创建 {} 失败: {}", tmp.display(), err))
    }
}

/// 把 WAL 里已提交的帧覆盖到解密副本上，返回补丁帧数。
pub fn apply_wal(
    key_ctx: &KeyCtx,
    aes: &AesKey,
    wal_path: &Path,
    dst: &Path,
) -> Result<u64, String> {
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
    db.flush()
        .map_err(|err| format!("flush WAL 补丁失败: {}", err))?;
    Ok(patched)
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
    fn crypto_matches_pbkdf2_and_hmac_vectors() {
        // 向量来自 Python hashlib/hmac（见 wcdb 文档），确保 CNG 调用顺序没写反。
        let ctx = Ctx::new().expect("crypto backend 初始化");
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
        let ctx = Ctx::new().expect("crypto backend 初始化");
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
        let ctx = Ctx::new().expect("crypto backend 初始化");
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
