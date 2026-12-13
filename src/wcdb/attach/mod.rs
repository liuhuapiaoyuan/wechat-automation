//! 聊天附件的本地定位与解密（图片 .dat、文件、视频）。
//!
//! 微信 4.x 的图片不是明文：msg/attach/<md5(chat_id)>/<YYYY-MM>/Img/<32hex>.dat
//! 外面套了 AES-128-ECB + 单字节 XOR 两层。AES 密钥不必读微信进程内存：
//! md5(十进制 code + wxid) 的前 16 个 ASCII 字符（详见 key 模块），其中 code
//! 来自 %APPDATA%\Tencent\xwechat\net*\kvcomm\key_<code>_* 文件名。
//!
//! 微信自己在聊天窗口里渲染过的图片会留一份预览：cache/<yyyy-mm>/Message/
//! <md5(chat_id)>/Bubble/<stem>_b.dat 或 <local_id>_<时间戳>_b.dat，同样是
//! .dat 格式，解出来是明文 JPEG。原图只下载了一部分时用它兜底。

use std::fmt;
use std::path::Path;

pub mod dat;
pub mod key;
pub mod wxgf;

/// 读取并解密一个 .dat：V2 时从账号目录推出图片密钥。
pub fn decode_file(path: &Path, account: &Path) -> Result<dat::Decoded, FileError> {
    let bytes = std::fs::read(path)
        .map_err(|err| FileError::Read(format!("读取附件失败：{}（{}）", path.display(), err)))?;
    let image_key = if dat::needs_image_key(&bytes) {
        Some(key::resolve(account, &bytes).map_err(FileError::Key)?)
    } else {
        None
    };
    dat::decode(&bytes, image_key.as_ref()).map_err(FileError::Decode)
}

/// 微信渲染缓存里对应这条消息的完整预览图（找不到或解不开时返回 None）。
pub fn cached_image(
    account: &Path,
    chat_id: &str,
    local_id: i64,
    stem: &str,
) -> Option<dat::Decoded> {
    let tag = crate::md5::md5_hex(chat_id.as_bytes());
    let by_stem = format!("{}_b", stem);
    let by_id = format!("{}_", local_id);
    for month in std::fs::read_dir(account.join("cache")).ok()?.flatten() {
        let bubble = month.path().join("Message").join(&tag).join("Bubble");
        let Ok(entries) = std::fs::read_dir(&bubble) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            let hit = (!stem.is_empty() && name.starts_with(&by_stem))
                || (name.starts_with(&by_id) && name.ends_with("_b.dat"));
            if !hit {
                continue;
            }
            if let Ok(decoded) = decode_file(&entry.path(), account) {
                if decoded.kind == "image" {
                    return Some(decoded);
                }
            }
        }
    }
    None
}

/// 读取 / 密钥 / 解密三类失败分开，方便 MCP 层给不同的错误码与提示。
#[derive(Debug)]
pub enum FileError {
    Read(String),
    Key(String),
    Decode(dat::DatError),
}

impl fmt::Display for FileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FileError::Read(detail) | FileError::Key(detail) => write!(f, "{}", detail),
            FileError::Decode(err) => write!(f, "{}", err),
        }
    }
}

impl std::error::Error for FileError {}
