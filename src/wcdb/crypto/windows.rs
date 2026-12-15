//! Windows CNG (bcrypt.dll) 的 SQLCipher 后端。仅 Windows 编译。

#![allow(non_snake_case)]

use super::KEY_SZ;
use crate::win;
use std::ptr;

// Win32/CNG 的返回类型在文档里就叫 NTSTATUS，保持与系统头文件一致。
#[allow(clippy::upper_case_acronyms)]
type NTSTATUS = i32;
const STATUS_SUCCESS: NTSTATUS = 0;
const BCRYPT_ALG_HANDLE_HMAC_FLAG: u32 = 0x0000_0008;

#[cfg_attr(windows, link(name = "bcrypt"))]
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
        let status = unsafe {
            BCryptOpenAlgorithmProvider(&mut provider, algorithm.as_ptr(), ptr::null(), 0)
        };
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

    pub(super) fn decrypt_block(
        &self,
        iv: &mut [u8; 16],
        input: &[u8],
        out: &mut [u8],
    ) -> Result<(), String> {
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

// ---- 附件解密用的 AES-ECB ----

/// AES-ECB 解密一段数据（微信 4.x 的 .dat 附件用，16 / 32 字节密钥）。
///
/// 微信图片的密钥是 md5(十进制 code + wxid) 的前 16 个 ASCII 字符，只加密文件
/// 头部的一段；这里不追求去填充——明文长度由 .dat 头里的 aes_size 决定，
/// 调用方自己截断。
pub fn aes_ecb_decrypt(key: &[u8], data: &[u8]) -> Result<Vec<u8>, String> {
    if key.len() != 16 && key.len() != 32 {
        return Err(format!(
            "AES 密钥长度必须是 16 或 32 字节，实际 {}",
            key.len()
        ));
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
