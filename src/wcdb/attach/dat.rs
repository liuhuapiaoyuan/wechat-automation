//! 微信 4.x 附件 .dat 的解码：旧版单字节 XOR / V1 固定密钥 / V2 派生密钥。
//!
//! 头是 15 字节：
//!
//!     07 08 56 <version> 08 07 | aes_size:u32le | xor_size:u32le | padding:u8
//!
//! version 为 1 或 2。aes_size 那段用 AES-128-ECB 加密（V1 固定密钥
//! cfcd208495d565ef，V2 用 md5(code + wxid) 前 16 字符），末尾 xor_size 字节按
//! padding 字节做单字节 XOR。
//!
//! AES 段和 XOR 段之间还夹着 16 字节明文元数据（每次随机，和文件内容无关），
//! 它不属于解码后的文件，必须丢掉：留着会让 HEVC（wxgf 原图）在偏移 1024 处
//! 错位，解码器只能解出最上面几行、其余补成绿底。实测 5385 个 V2 文件里 5341
//! 个的这段正好 16 字节；去掉之后 wxgf 载荷长度正好等于消息 XML 的 hevc_mid_size。
//! 没有这个头的 .dat 按旧版整文件 XOR 或明文处理。
//!
//! 参考：https://github.com/ZedeX/weixin-decrypte-script/blob/main/WEIXIN_DECRYPT_GUIDE.md

use crate::wcdb::attach::key::ImageKey;
use crate::wcdb::crypto::aes_ecb_decrypt;

pub const HEADER_SZ: usize = 15;
/// AES 段和 XOR 段之间的明文元数据长度，不属于文件内容。
const GAP_SZ: usize = 16;
const V1_KEY: &[u8; 16] = b"cfcd208495d565ef";
const XOR_CANDIDATE: u8 = 0x88;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scheme {
    Plain,
    LegacyXor(u8),
    V1,
    V2,
}

impl Scheme {
    pub fn label(self) -> &'static str {
        match self {
            Scheme::Plain => "plain",
            Scheme::LegacyXor(_) => "legacy-xor",
            Scheme::V1 => "v1",
            Scheme::V2 => "v2",
        }
    }
}

#[derive(Debug, Clone)]
pub enum DatError {
    TooShort(usize),
    NeedKey,
    BadKey,
    Malformed(String),
    Crypto(String),
}

impl std::fmt::Display for DatError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DatError::TooShort(len) => {
                write!(f, "文件太短（{} 字节），不像是微信的 .dat 附件", len)
            }
            DatError::NeedKey => write!(f, "这是 V2 加密的 .dat，需要图片密钥（code + wxid）"),
            DatError::BadKey => write!(
                f,
                "用派生出的密钥解密后不是已知的图片/视频格式，密钥可能已失效（code 轮换或 wxid 不匹配）"
            ),
            DatError::Malformed(detail) | DatError::Crypto(detail) => write!(f, "{}", detail),
        }
    }
}

impl std::error::Error for DatError {}

#[derive(Debug, Clone)]
pub struct Decoded {
    pub data: Vec<u8>,
    pub ext: String,
    pub kind: String,
    pub scheme: Scheme,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

/// 这个 .dat 是否是 V2（必须先拿到图片密钥）加密的。
pub fn needs_image_key(data: &[u8]) -> bool {
    dat_version(data) == Some(2)
}

/// 把 .dat 内容解成明文字节，并识别格式。
pub fn decode(data: &[u8], key: Option<&ImageKey>) -> Result<Decoded, DatError> {
    if data.is_empty() {
        return Err(DatError::TooShort(0));
    }
    if let Some(version) = dat_version(data) {
        // V2 的 XOR 密钥来自图片密钥 code 的低 8 位；头里的填充字节（偏移 12）实测恒为 0，不能当密钥。
        let (aes_key, xor_key): (&[u8], u8) = match version {
            1 => (V1_KEY.as_slice(), XOR_CANDIDATE),
            2 => match key {
                Some(key) => (key.aes_key.as_slice(), key.xor_key),
                None => return Err(DatError::NeedKey),
            },
            other => {
                return Err(DatError::Malformed(format!(
                    "未知的 .dat 版本字节 0x{:02X}",
                    0x30 + other
                )))
            }
        };
        let scheme = if version == 1 { Scheme::V1 } else { Scheme::V2 };
        let plain = split_bytes(data, aes_key, xor_key)?;
        return identified(plain, scheme).ok_or(DatError::BadKey);
    }
    // 没有合法头：可能是明文（视频/文件/已解过的图），也可能是旧版整文件 XOR。
    if let Some(decoded) = identified(data.to_vec(), Scheme::Plain) {
        return Ok(decoded);
    }
    for xor_key in legacy_keys(data) {
        let plain: Vec<u8> = data.iter().map(|byte| byte ^ xor_key).collect();
        if let Some(decoded) = identified(plain, Scheme::LegacyXor(xor_key)) {
            return Ok(decoded);
        }
    }
    Err(DatError::Malformed(
        "无法识别这个 .dat：没有微信头，不是明文图片，旧版 XOR 也解不出来".to_string(),
    ))
}

/// 按文件头识别明文内容；认不出格式（bin）时返回 None。
fn identified(data: Vec<u8>, scheme: Scheme) -> Option<Decoded> {
    let (ext, kind, width, height) = sniff(&data);
    (kind != "bin").then(|| Decoded {
        data,
        ext: ext.to_string(),
        kind: kind.to_string(),
        scheme,
        width,
        height,
    })
}

fn dat_version(data: &[u8]) -> Option<u8> {
    if data.len() < HEADER_SZ + 1 {
        return None;
    }
    if data[0] == 0x07 && data[1] == 0x08 && data[2] == 0x56 && data[4] == 0x08 && data[5] == 0x07 {
        Some(data[3].wrapping_sub(0x30))
    } else {
        None
    }
}

fn split_bytes(data: &[u8], aes_key: &[u8], xor_key: u8) -> Result<Vec<u8>, DatError> {
    let aes_size = le32(data, 6) as usize;
    let xor_size = le32(data, 10) as usize;
    if aes_size > data.len() || xor_size > data.len() {
        return Err(DatError::Malformed(format!(
            "头里的长度越界：aes_size={} xor_size={} 文件={} 字节",
            aes_size,
            xor_size,
            data.len()
        )));
    }
    let aligned = aes_size.div_ceil(16) * 16;
    let aes_end = HEADER_SZ + aligned;
    let xor_start = data.len() - xor_size;
    if aes_end > xor_start {
        return Err(DatError::Malformed(format!(
            "头里的长度互相冲突：AES 段到 {}，XOR 段从 {} 开始",
            aes_end, xor_start
        )));
    }
    let mut out = Vec::with_capacity(data.len());
    if aes_size > 0 {
        let block = &data[HEADER_SZ..aes_end];
        let mut plain = aes_ecb_decrypt(aes_key, block).map_err(DatError::Crypto)?;
        plain.truncate(aes_size);
        out.extend_from_slice(&plain);
    }
    // 这段是微信插的 16 字节元数据，不是文件内容（见文件头注释）。
    let gap = &data[aes_end..xor_start];
    if gap.len() != GAP_SZ {
        out.extend_from_slice(gap);
    }
    if xor_size > 0 {
        out.extend(data[xor_start..].iter().map(|byte| byte ^ xor_key));
    }
    Ok(out)
}

fn le32(data: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        data[offset],
        data[offset + 1],
        data[offset + 2],
        data[offset + 3],
    ])
}

fn legacy_keys(data: &[u8]) -> Vec<u8> {
    let first = data[0];
    let mut out: Vec<u8> = vec![XOR_CANDIDATE];
    for magic in [0xFFu8, 0x89, 0x47, 0x42, 0x52] {
        let key = first ^ magic;
        if !out.contains(&key) {
            out.push(key);
        }
    }
    out
}

/// 按文件头判断格式，返回（扩展名, kind, 宽, 高）。kind 为 bin 表示认不出来。
pub fn sniff(data: &[u8]) -> (&'static str, &'static str, Option<u32>, Option<u32>) {
    if data.starts_with(b"wxgf") {
        return ("wxgf", "wxgf", None, None);
    }
    if data.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return ("jpg", "image", None, None);
    }
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        let (width, height) = if data.len() >= 24 {
            (Some(be32(data, 16)), Some(be32(data, 20)))
        } else {
            (None, None)
        };
        return ("png", "image", width, height);
    }
    if data.starts_with(b"GIF8") {
        return ("gif", "image", None, None);
    }
    if data.starts_with(b"BM") && data.len() > 14 {
        let width = le32(data, 18);
        let height = le32(data, 22);
        return ("bmp", "image", Some(width), Some(height));
    }
    if data.len() >= 12 && data[..4] == *b"RIFF" && data[8..12] == *b"WEBP" {
        return ("webp", "image", None, None);
    }
    if data.starts_with(b"%PDF") {
        return ("pdf", "pdf", None, None);
    }
    if data.starts_with(&[0x50, 0x4B, 0x03, 0x04]) {
        return ("zip", "zip", None, None);
    }
    if data.len() > 8 && data[4..8] == *b"ftyp" {
        return ("mp4", "video", None, None);
    }
    ("bin", "bin", None, None)
}

fn be32(data: &[u8], offset: usize) -> u32 {
    u32::from_be_bytes([
        data[offset],
        data[offset + 1],
        data[offset + 2],
        data[offset + 3],
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sniffs_common_formats() {
        assert_eq!(sniff(&[0xFF, 0xD8, 0xFF, 0xE0]).0, "jpg");
        assert_eq!(sniff(b"wxgf\x00\x00").1, "wxgf");
        assert_eq!(sniff(b"%PDF-1.7").1, "pdf");
        assert_eq!(sniff(&[0x00, 0x01, 0x02, 0x03]).1, "bin");
    }

    #[test]
    fn sniffs_png_size() {
        let mut png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        png.extend_from_slice(&[0, 0, 0, 13]);
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&160u32.to_be_bytes());
        png.extend_from_slice(&120u32.to_be_bytes());
        let (ext, kind, width, height) = sniff(&png);
        assert_eq!((ext, kind), ("png", "image"));
        assert_eq!((width, height), (Some(160), Some(120)));
    }

    #[test]
    fn legacy_xor_roundtrip() {
        let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xE0];
        jpeg.extend_from_slice(&[7u8; 200]);
        let xor_key = 0x88u8;
        let masked: Vec<u8> = jpeg.iter().map(|byte| byte ^ xor_key).collect();
        let decoded = decode(&masked, None).expect("旧版 XOR 应能解出");
        assert_eq!(decoded.data, jpeg);
        assert!(matches!(decoded.scheme, Scheme::LegacyXor(_)));
    }

    #[test]
    fn drops_the_16_byte_gap() {
        // 合成一个 V2 .dat：aes_size=0，16 字节元数据，再跟 XOR 过的 JPEG。
        let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xE0];
        jpeg.extend_from_slice(&[7u8; 200]);
        let mut dat = vec![0x07, 0x08, 0x56, 0x32, 0x08, 0x07];
        dat.extend_from_slice(&0u32.to_le_bytes());
        dat.extend_from_slice(&(jpeg.len() as u32).to_le_bytes());
        dat.push(0);
        dat.extend_from_slice(&[0xAB; GAP_SZ]);
        let xor_key = 0x6B;
        dat.extend(jpeg.iter().map(|byte| byte ^ xor_key));
        let key = ImageKey::derive("wxid_test", 0x6B);
        let decoded = decode(&dat, Some(&key)).expect("应能解出");
        assert_eq!(decoded.data, jpeg);
    }

    #[test]
    fn rejects_short_input() {
        assert!(decode(&[], None).is_err());
    }
}