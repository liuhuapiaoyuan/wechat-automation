//! Linux 的 SQLCipher 后端：运行时 dlopen libcrypto.so.3（OpenSSL 3），
//! 不把 OpenSSL 链接进二进制，也不引入 Cargo 依赖。

use super::KEY_SZ;
use crate::platform::linux::dl::DynamicLibrary;
use std::ffi::{c_int, c_uint, c_void};
use std::os::raw::c_char;

type EvpMd = c_void;
type EvpCipher = c_void;
type EvpCipherCtx = c_void;
type HmacCtx = c_void;
type Engine = c_void;

type FnEvpSha512 = unsafe extern "C" fn() -> *const EvpMd;
type FnPbkdf2 = unsafe extern "C" fn(
    *const c_char,
    c_int,
    *const u8,
    c_int,
    c_int,
    *const EvpMd,
    c_int,
    *mut u8,
) -> c_int;
type FnHmacCtxNew = unsafe extern "C" fn() -> *mut HmacCtx;
type FnHmacCtxFree = unsafe extern "C" fn(*mut HmacCtx);
type FnHmacInit =
    unsafe extern "C" fn(*mut HmacCtx, *const c_void, c_int, *const EvpMd, *mut Engine) -> c_int;
type FnHmacUpdate = unsafe extern "C" fn(*mut HmacCtx, *const u8, usize) -> c_int;
type FnHmacFinal = unsafe extern "C" fn(*mut HmacCtx, *mut u8, *mut c_uint) -> c_int;
type FnEvpCipher = unsafe extern "C" fn() -> *const EvpCipher;
type FnCtxNew = unsafe extern "C" fn() -> *mut EvpCipherCtx;
type FnCtxFree = unsafe extern "C" fn(*mut EvpCipherCtx);
type FnDecryptInit = unsafe extern "C" fn(
    *mut EvpCipherCtx,
    *const EvpCipher,
    *mut Engine,
    *const u8,
    *const u8,
) -> c_int;
type FnSetPadding = unsafe extern "C" fn(*mut EvpCipherCtx, c_int) -> c_int;
type FnDecryptUpdate =
    unsafe extern "C" fn(*mut EvpCipherCtx, *mut u8, *mut c_int, *const u8, c_int) -> c_int;
type FnDecryptFinal = unsafe extern "C" fn(*mut EvpCipherCtx, *mut u8, *mut c_int) -> c_int;

fn lib_error(detail: String) -> String {
    format!("{}（Ubuntu 可安装: sudo apt install libssl3）", detail)
}

fn int_len(len: usize, what: &str) -> Result<c_int, String> {
    c_int::try_from(len).map_err(|_| format!("{}超过 OpenSSL 的 int 上限: {}", what, len))
}

/// SHA-512-HMAC（PBKDF2 / HMAC 共用）。只保存库句柄与函数指针。
pub struct Ctx {
    _lib: DynamicLibrary,
    md: *const EvpMd,
    pbkdf2: FnPbkdf2,
    hmac_new: FnHmacCtxNew,
    hmac_free: FnHmacCtxFree,
    hmac_init: FnHmacInit,
    hmac_update: FnHmacUpdate,
    hmac_final: FnHmacFinal,
}

// OpenSSL 的 EVP_MD 对象在库加载期间不可变，可在进程内线程间只读共享。
unsafe impl Send for Ctx {}

impl Ctx {
    pub fn new() -> Result<Ctx, String> {
        let lib = DynamicLibrary::open("libcrypto.so.3").map_err(lib_error)?;
        let sha512 = unsafe { lib.symbol::<FnEvpSha512>("EVP_sha512") }.map_err(lib_error)?;
        let md = unsafe { sha512() };
        if md.is_null() {
            return Err("EVP_sha512 返回空指针".to_string());
        }
        Ok(Ctx {
            pbkdf2: unsafe { lib.symbol("PKCS5_PBKDF2_HMAC") }.map_err(lib_error)?,
            hmac_new: unsafe { lib.symbol("HMAC_CTX_new") }.map_err(lib_error)?,
            hmac_free: unsafe { lib.symbol("HMAC_CTX_free") }.map_err(lib_error)?,
            hmac_init: unsafe { lib.symbol("HMAC_Init_ex") }.map_err(lib_error)?,
            hmac_update: unsafe { lib.symbol("HMAC_Update") }.map_err(lib_error)?,
            hmac_final: unsafe { lib.symbol("HMAC_Final") }.map_err(lib_error)?,
            md,
            _lib: lib,
        })
    }

    pub fn pbkdf2_sha512(
        &self,
        password: &[u8],
        salt: &[u8],
        iterations: u64,
        out: &mut [u8],
    ) -> Result<(), String> {
        let pass_len = int_len(password.len(), "PBKDF2 口令长度")?;
        let salt_len = int_len(salt.len(), "PBKDF2 盐长度")?;
        let out_len = int_len(out.len(), "PBKDF2 输出长度")?;
        let rounds = c_int::try_from(iterations)
            .map_err(|_| format!("PBKDF2 轮数超过 int 上限: {}", iterations))?;
        let ok = unsafe {
            (self.pbkdf2)(
                password.as_ptr().cast::<c_char>(),
                pass_len,
                salt.as_ptr(),
                salt_len,
                rounds,
                self.md,
                out_len,
                out.as_mut_ptr(),
            )
        };
        if ok != 1 {
            return Err("PKCS5_PBKDF2_HMAC 失败".to_string());
        }
        Ok(())
    }

    pub fn hmac_sha512(&self, key: &[u8], parts: &[&[u8]]) -> Result<[u8; 64], String> {
        let key_len = int_len(key.len(), "HMAC 密钥长度")?;
        let ctx = unsafe { (self.hmac_new)() };
        if ctx.is_null() {
            return Err("HMAC_CTX_new 返回空指针".to_string());
        }
        let guard = HmacGuard {
            ctx,
            free: self.hmac_free,
        };
        let ok = unsafe {
            (self.hmac_init)(
                ctx,
                key.as_ptr().cast::<c_void>(),
                key_len,
                self.md,
                std::ptr::null_mut(),
            )
        };
        if ok != 1 {
            return Err("HMAC_Init_ex 失败".to_string());
        }
        for part in parts {
            if part.is_empty() {
                continue;
            }
            let ok = unsafe { (self.hmac_update)(ctx, part.as_ptr(), part.len()) };
            if ok != 1 {
                drop(guard);
                return Err("HMAC_Update 失败".to_string());
            }
        }
        let mut digest = [0u8; 64];
        let mut written: c_uint = 0;
        let ok = unsafe { (self.hmac_final)(ctx, digest.as_mut_ptr(), &mut written) };
        drop(guard);
        if ok != 1 || written != 64 {
            return Err(format!("HMAC_Final 失败 (len={})", written));
        }
        Ok(digest)
    }
}

struct HmacGuard {
    ctx: *mut HmacCtx,
    free: FnHmacCtxFree,
}

impl Drop for HmacGuard {
    fn drop(&mut self) {
        unsafe {
            (self.free)(self.ctx);
        }
    }
}

/// EVP_CIPHER_CTX 的一次性封装 + 通用无填充解密。
struct EvpDecryptor {
    _lib: DynamicLibrary,
    cipher: *const EvpCipher,
    ctx_new: FnCtxNew,
    ctx_free: FnCtxFree,
    decrypt_init: FnDecryptInit,
    set_padding: FnSetPadding,
    decrypt_update: FnDecryptUpdate,
    decrypt_final: FnDecryptFinal,
}

unsafe impl Send for EvpDecryptor {}

impl EvpDecryptor {
    fn new(cipher_name: &str) -> Result<Self, String> {
        let lib = DynamicLibrary::open("libcrypto.so.3").map_err(lib_error)?;
        let cipher_fn = unsafe { lib.symbol::<FnEvpCipher>(cipher_name) }.map_err(lib_error)?;
        let cipher = unsafe { cipher_fn() };
        if cipher.is_null() {
            return Err(format!("{} 返回空指针", cipher_name));
        }
        Ok(Self {
            cipher,
            ctx_new: unsafe { lib.symbol("EVP_CIPHER_CTX_new") }.map_err(lib_error)?,
            ctx_free: unsafe { lib.symbol("EVP_CIPHER_CTX_free") }.map_err(lib_error)?,
            decrypt_init: unsafe { lib.symbol("EVP_DecryptInit_ex") }.map_err(lib_error)?,
            set_padding: unsafe { lib.symbol("EVP_CIPHER_CTX_set_padding") }.map_err(lib_error)?,
            decrypt_update: unsafe { lib.symbol("EVP_DecryptUpdate") }.map_err(lib_error)?,
            decrypt_final: unsafe { lib.symbol("EVP_DecryptFinal_ex") }.map_err(lib_error)?,
            _lib: lib,
        })
    }

    fn decrypt(
        &self,
        key: &[u8],
        iv: Option<&[u8; 16]>,
        input: &[u8],
        out: &mut [u8],
    ) -> Result<usize, String> {
        if input.len() % 16 != 0 {
            return Err(format!(
                "AES 数据长度必须是 16 的整数倍，实际 {} 字节",
                input.len()
            ));
        }
        if output_needed(input.len(), out.len()) {
            return Err("AES 解密输出缓冲区不足".to_string());
        }
        let ctx = unsafe { (self.ctx_new)() };
        if ctx.is_null() {
            return Err("EVP_CIPHER_CTX_new 返回空指针".to_string());
        }
        let guard = EvpGuard {
            ctx,
            free: self.ctx_free,
        };
        let init = unsafe {
            (self.decrypt_init)(
                ctx,
                self.cipher,
                std::ptr::null_mut(),
                key.as_ptr(),
                match iv {
                    Some(iv) => iv.as_ptr(),
                    None => std::ptr::null(),
                },
            )
        };
        if init != 1 {
            return Err("EVP_DecryptInit_ex 失败".to_string());
        }
        if unsafe { (self.set_padding)(ctx, 0) } != 1 {
            return Err("EVP_CIPHER_CTX_set_padding 失败".to_string());
        }
        let in_len = int_len(input.len(), "AES 输入长度")?;
        // 给 final 留一个 block 的余量，避免把刚好填满的 out 末地址交给 OpenSSL。
        let mut temp = vec![0u8; input.len() + 16];
        let mut first: c_int = 0;
        let ok = unsafe {
            (self.decrypt_update)(ctx, temp.as_mut_ptr(), &mut first, input.as_ptr(), in_len)
        };
        if ok != 1 {
            return Err("EVP_DecryptUpdate 失败".to_string());
        }
        let first = first as usize;
        let mut last: c_int = 0;
        let ok = unsafe { (self.decrypt_final)(ctx, temp.as_mut_ptr().add(first), &mut last) };
        drop(guard);
        if ok != 1 {
            return Err("EVP_DecryptFinal_ex 失败".to_string());
        }
        let total = first + last as usize;
        if total > out.len() {
            return Err("AES 解密输出超过缓冲区".to_string());
        }
        out[..total].copy_from_slice(&temp[..total]);
        Ok(total)
    }
}

fn output_needed(input_len: usize, out_len: usize) -> bool {
    out_len < input_len
}

struct EvpGuard {
    ctx: *mut EvpCipherCtx,
    free: FnCtxFree,
}

impl Drop for EvpGuard {
    fn drop(&mut self) {
        unsafe {
            (self.free)(self.ctx);
        }
    }
}

/// 一次性建好的 AES-256-CBC 密钥；解密每页时用该页 IV 重新初始化的 EVP 上下文。
pub struct AesKey {
    dec: EvpDecryptor,
    key: [u8; KEY_SZ],
}

impl AesKey {
    pub fn new(enc_key: &[u8; KEY_SZ]) -> Result<AesKey, String> {
        let dec = EvpDecryptor::new("EVP_aes_256_cbc")?;
        Ok(AesKey { dec, key: *enc_key })
    }

    pub(super) fn decrypt_block(
        &self,
        iv: &mut [u8; 16],
        input: &[u8],
        out: &mut [u8],
    ) -> Result<(), String> {
        debug_assert_eq!(input.len() % 16, 0);
        debug_assert!(out.len() >= input.len());
        let produced = self.dec.decrypt(&self.key, Some(iv), input, out)?;
        if produced != input.len() {
            return Err(format!(
                "AES-CBC 解密长度不符: 期望 {}, 实际 {}",
                input.len(),
                produced
            ));
        }
        if input.len() >= 16 {
            // CBC 链式推进：下一块 IV = 当前最后一段密文。
            iv.copy_from_slice(&input[input.len() - 16..]);
        }
        Ok(())
    }
}

/// AES-ECB 解密一段数据（微信 4.x 的 .dat 附件用，16 / 32 字节密钥）。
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
    let name = if key.len() == 16 {
        "EVP_aes_128_ecb"
    } else {
        "EVP_aes_256_ecb"
    };
    let dec = EvpDecryptor::new(name)?;
    let mut out = vec![0u8; data.len()];
    let produced = dec.decrypt(key, None, data, &mut out)?;
    out.truncate(produced);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unhex(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn openssl_matches_nist_aes256_ecb_vector() {
        let key = unhex("000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f");
        let cipher = unhex("8ea2b7ca516745bfeafc49904b496089");
        let plain = aes_ecb_decrypt(&key, &cipher).expect("AES-ECB 向量");
        assert_eq!(plain, unhex("00112233445566778899aabbccddeeff"));
        let plain128 =
            aes_ecb_decrypt(&key[..16], &unhex("69c4e0d86a7b0430d8cdb78070b4c55a")).unwrap();
        assert_eq!(plain128, unhex("00112233445566778899aabbccddeeff"));
    }

    #[test]
    fn openssl_matches_nist_aes256_cbc_vector() {
        let key_vec = unhex("603deb1015ca71be2b73aef0857d77811f352c073b6108d72d9810a30914dff4");
        let key: [u8; 32] = key_vec.try_into().unwrap();
        let cipher = unhex("f58c4c04d6e5f1ba779eabfb5f7bfbd6");
        let mut iv = unhex("000102030405060708090a0b0c0d0e0f")
            .try_into()
            .unwrap();
        let mut out = vec![0u8; 32];
        let aes = AesKey::new(&key).unwrap();
        aes.decrypt_block(&mut iv, &cipher, &mut out[..16]).unwrap();
        assert_eq!(
            &out[..16],
            unhex("6bc1bee22e409f96e93d7e117393172a").as_slice()
        );
        assert_eq!(&iv[..], cipher.as_slice());
        let ct2 = unhex("9cfc4e967edb808d679f777bc6702c7d");
        aes.decrypt_block(&mut iv, &ct2, &mut out[16..32]).unwrap();
        assert_eq!(
            &out[16..32],
            unhex("ae2d8a571e03ac9c9eb76fac45af8e51").as_slice()
        );
        assert_eq!(&iv[..], ct2.as_slice());
    }
}
