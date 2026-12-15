//! 解密副本缓存。
//!
//! 微信 4.x 的库在运行中被微信独占打开，本进程只能读、且内容是密文；
//! 每次调用都全量解密 250MB+ 的 message_*.db 是不可接受的，所以：
//!
//! 1. 解密结果按 `<归一化相对路径>_<sha 前缀>.db` 落在 `%LOCALAPPDATA%\wechat-automation\db_cache`；
//! 2. 主库 / WAL 的 (mtime, size) 组成签名写进同名 `.meta` 文件；
//! 3. 主库没变、只有 WAL 变化时，只把新 WAL 帧补丁进已有副本（增量）；
//! 4. 主库变化（微信做了 checkpoint / 重启）才全量重解密。

use crate::json::Json;
use crate::md5;
use crate::wcdb::crypto::{self, Ctx, KeyCtx};
use crate::wcdb::keys::{self, KeyEntry};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

/// 单个库的签名：主库与 WAL 各自的 (mtime_nanos, size)。
#[derive(Clone, Debug, PartialEq, Eq)]
struct Signature {
    db: (u64, u64),
    wal: (u64, u64),
}

fn file_signature(path: &Path) -> (u64, u64) {
    match std::fs::metadata(path) {
        Ok(meta) => {
            let mtime = meta
                .modified()
                .ok()
                .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                .map(|duration| duration.as_nanos() as u64)
                .unwrap_or(0);
            (mtime, meta.len())
        }
        Err(_) => (0, 0),
    }
}

fn signature_of(src: &Path) -> Signature {
    Signature {
        db: file_signature(src),
        wal: file_signature(&wal_path(src)),
    }
}

/// SQLite 的 WAL 文件名规则：`<db>-wal`。
pub fn wal_path(src: &Path) -> PathBuf {
    let mut text = src.as_os_str().to_os_string();
    text.push("-wal");
    PathBuf::from(text)
}

fn sanitize(rel: &str) -> String {
    let mut out = String::with_capacity(rel.len());
    for ch in rel.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' || ch == '.' {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.len() > 96 {
        out = out[out.len() - 96..].to_string();
    }
    out
}

const CACHE_VERSION: i64 = 2;

pub struct DbCache {
    dir: PathBuf,
}

impl DbCache {
    pub fn new() -> DbCache {
        DbCache {
            dir: keys::state_dir().join("db_cache"),
        }
    }

    pub fn with_dir(dir: PathBuf) -> DbCache {
        DbCache { dir }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// 解密副本路径（固定命名：同一个 rel_path 永远映射到同一个文件）。
    pub fn destination(&self, rel_path: &str) -> PathBuf {
        let digest = md5::md5_hex(rel_path.as_bytes());
        let prefix = &digest[..8];
        self.dir
            .join(format!("{}_{}.db", sanitize(rel_path), prefix))
    }

    fn meta_path(&self, dst: &Path) -> PathBuf {
        dst.with_extension("meta")
    }

    /// 确保 `src` 的解密副本可用且最新，返回副本路径。
    pub fn ensure(&self, ctx: &Ctx, entry: &KeyEntry, src: &Path) -> Result<PathBuf, String> {
        let dst = self.destination(&entry.rel_path);
        let meta_path = self.meta_path(&dst);
        let current = signature_of(src);

        if dst.is_file() {
            // 旧版本或异常退出可能留下更宽松的权限；每次复用前收紧。
            #[cfg(target_os = "linux")]
            let _ = crate::platform::linux::fs::chmod_private(&dst);
            if let Some(meta) = self.read_meta(&meta_path) {
                if meta.db == current.db && meta.wal == current.wal {
                    return Ok(dst);
                }
                // 主库没变、只有 WAL 追加：增量补丁，避免 250MB 重解密。
                if meta.db == current.db && dst.is_file() {
                    let key_ctx = self.key_for(ctx, entry, src)?;
                    let aes = key_ctx.aes()?;
                    match crypto::apply_wal(&key_ctx, &aes, &wal_path(src), &dst) {
                        Ok(patched) => {
                            self.write_meta(&meta_path, &current, patched, &entry.rel_path);
                            let _ = patched;
                            return Ok(dst);
                        }
                        Err(_) => {
                            // WAL 帧损坏或盐不匹配：退回全量重解密。
                        }
                    }
                }
            }
        }

        let key_ctx = self.key_for(ctx, entry, src)?;
        let aes = key_ctx.aes()?;
        if let Some(parent) = dst.parent() {
            #[cfg(target_os = "linux")]
            crate::platform::linux::fs::ensure_private_dir(parent)
                .map_err(|err| format!("创建缓存目录失败: {}", err))?;
            #[cfg(not(target_os = "linux"))]
            std::fs::create_dir_all(parent)
                .map_err(|err| format!("创建缓存目录失败: {}", err))?;
        }
        crypto::decrypt_file(&key_ctx, &aes, src, &dst)?;
        let patched = crypto::apply_wal(&key_ctx, &aes, &wal_path(src), &dst).unwrap_or(0);
        self.write_meta(&meta_path, &current, patched, &entry.rel_path);
        Ok(dst)
    }

    /// 用 page1 的盐派生 KeyCtx，并校验 HMAC，密钥不对时给出可操作的报错。
    fn key_for(&self, ctx: &Ctx, entry: &KeyEntry, src: &Path) -> Result<KeyCtx, String> {
        let mut file = File::open(src).map_err(|err| format!("打开 {} 失败: {}", src.display(), err))?;
        let mut salt = [0u8; crypto::SALT_SZ];
        file.read_exact(&mut salt)
            .map_err(|err| format!("读取盐失败: {}", err))?;
        file.seek(SeekFrom::Start(0))
            .map_err(|err| format!("seek 失败: {}", err))?;
        let page1 = crypto::read_page(&mut file, 1)?;
        let key_ctx = KeyCtx::derive(ctx, entry.enc_key, &salt)?;
        if !key_ctx.verify_page1(ctx, &page1) {
            return Err(format!(
                "数据库 {} 的密钥校验失败：密钥文件里的 enc_key 可能已过期（微信重新登录/换账号后需要重新提取）",
                entry.rel_path
            ));
        }
        Ok(key_ctx)
    }

    fn read_meta(&self, path: &Path) -> Option<Signature> {
        let text = std::fs::read_to_string(path).ok()?;
        let json = Json::parse(&text).ok()?;
        let db_mtime = json.get("db_mtime")?.as_i64()? as u64;
        let db_size = json.get("db_size")?.as_i64()? as u64;
        let wal_mtime = json.get("wal_mtime")?.as_i64()? as u64;
        let wal_size = json.get("wal_size")?.as_i64()? as u64;
        // 缓存格式版本：解密实现变化时提升，旧副本自动失效重解。
        if json.get("version")?.as_i64()? != CACHE_VERSION {
            return None;
        }
        Some(Signature {
            db: (db_mtime, db_size),
            wal: (wal_mtime, wal_size),
        })
    }

    fn write_meta(&self, path: &Path, sig: &Signature, patched: u64, rel_path: &str) {
        let json = Json::obj(vec![
            ("db_mtime", Json::Int(sig.db.0 as i64)),
            ("db_size", Json::Int(sig.db.1 as i64)),
            ("wal_mtime", Json::Int(sig.wal.0 as i64)),
            ("wal_size", Json::Int(sig.wal.1 as i64)),
            ("wal_frames", Json::Int(patched as i64)),
            ("rel_path", Json::str_of(rel_path)),
            ("version", Json::Int(CACHE_VERSION)),
        ]);
        #[cfg(target_os = "linux")]
        let _ = crate::platform::linux::fs::write_private(path, json.dumps_utf8().as_bytes());
        #[cfg(not(target_os = "linux"))]
        let _ = std::fs::write(path, json.dumps_utf8());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn destination_is_stable_and_safe() {
        let cache = DbCache::with_dir(PathBuf::from("target/test-cache"));
        let first = cache.destination("message/message_0.db");
        let second = cache.destination("message/message_0.db");
        assert_eq!(first, second);
        let name = first.file_name().unwrap().to_string_lossy().to_string();
        assert!(name.starts_with("message_message_0.db_"), "实际: {}", name);
        assert!(!name.contains('/') && !name.contains('\\'));
    }

    #[test]
    fn wal_path_appends_suffix() {
        let path = wal_path(Path::new(r"D:\x\session.db"));
        assert_eq!(path.to_string_lossy(), r"D:\x\session.db-wal");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn cache_files_are_private_on_linux() {
        use std::os::unix::fs::PermissionsExt;
        let base = std::env::temp_dir().join(format!("wechat-cache-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let dir = base.join("db_cache");
        crate::platform::linux::fs::ensure_private_dir(&dir).expect("private cache dir");
        let meta = dir.join("sample.meta");
        let cache = DbCache::with_dir(dir.clone());
        let sig = Signature { db: (1, 2), wal: (0, 0) };
        cache.write_meta(&meta, &sig, 0, "message/message_0.db");
        let dir_mode = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
        let file_mode = std::fs::metadata(&meta).unwrap().permissions().mode() & 0o777;
        assert_eq!(dir_mode, 0o700);
        assert_eq!(file_mode, 0o600);
        let _ = std::fs::remove_dir_all(&base);
    }
}
