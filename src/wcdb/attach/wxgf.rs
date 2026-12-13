//! wxgf：微信自研的图片容器（HEIF 派生的单帧 HEVC），常见看图软件打不开。
//!
//! 容器头只有 18 或 19 字节：magic "wxgf"、头部长度（1 字节）、版本 2（u16 BE）、
//! 宽高（各 u16 BE）；后面跟着 Annex-B 的 HEVC 码流。码流可能分成 alpha + 彩色
//! 两个分区，每段自带 VPS/SPS/PPS，所以这里挑最大的那个分区丢给 ffmpeg 解一帧、
//! 转成 JPEG（微信自己也是 Vcodec2 解 HEVC 再输出 JPG）。
//!
//! 有些图本机的 .dat 只是一部分数据：ffmpeg 能解出顶部一截，没解码的区域是
//! YUV(0,0,0)，转成 RGB 就是 (0,135,0) 的绿底。解完数一下绿底比例，超过 2% 就把
//! intact 置 false，让调用方去找微信缓存里自己渲染的完整预览图。

use std::io::Write;
use std::process::{Command, Stdio};

/// 转好的 JPEG 与容器头里写的显示尺寸。
pub struct Jpeg {
    pub data: Vec<u8>,
    pub width: u32,
    pub height: u32,
    /// 整帧是否都解出来了（false 表示只有一部分是真图，其余是绿底）。
    pub intact: bool,
}

/// wxgf 头部字段。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header {
    /// 头部字节数（实测 18 或 19）。
    pub head_len: usize,
    /// 容器版本，实测都是 2。
    pub version: u16,
    pub width: u32,
    pub height: u32,
}

/// ffmpeg 解出来的一帧 RGB 像素。
struct Frame {
    rgb: Vec<u8>,
    width: u32,
    height: u32,
}

const MAGIC: &[u8] = b"wxgf";
/// 头部至少要能读到 magic + 头长 + 版本 + 宽高。
const MIN_HEAD: usize = 11;
/// 绿底超过这个比例的帧算「没解完」。
const MAX_GREEN: f32 = 0.02;

pub fn is_wxgf(data: &[u8]) -> bool {
    data.starts_with(MAGIC)
}

/// 解析 wxgf 头部；不是 wxgf 或长度不够就返回 None。
pub fn header(data: &[u8]) -> Option<Header> {
    if data.len() < MIN_HEAD || !is_wxgf(data) {
        return None;
    }
    let head_len = data[4] as usize;
    // 头长只在 13..=64 之间算合理，避免把脏数据当成图片。
    if !(13..=64).contains(&head_len) || head_len > data.len() {
        return None;
    }
    Some(Header {
        head_len,
        version: be16(data, 5),
        width: be16(data, 7) as u32,
        height: be16(data, 9) as u32,
    })
}

/// 把 wxgf 载荷转成 JPEG；ffmpeg 找不到或解不出来就返回错误原因。
///
/// 先用严格模式解（`-xerror -err_detect explode`）：解码器报错说明这段 HEVC 本身残缺，
/// 硬解出来往往是花屏或者只有上半截，不能当原图交给用户。严格模式失败时再宽松解一次，
/// 能看的那一截仍留给 `partial`。
pub fn to_jpeg(data: &[u8]) -> Result<Jpeg, String> {
    header(data).ok_or_else(|| "不是 wxgf 容器：魔数或头部长度不对".to_string())?;
    let mut best: Option<(f32, Jpeg)> = None;
    let mut last = String::from("ffmpeg 没有产出画面");
    for payload in candidates(data) {
        let (frame, strict) = match decode_frame(payload, true) {
            Ok(frame) => (frame, true),
            Err(_) => match decode_frame(payload, false) {
                Ok(frame) => (frame, false),
                Err(err) => {
                    last = err;
                    continue;
                }
            },
        };
        let green = green_fraction(&frame.rgb);
        let intact = strict && green <= MAX_GREEN;
        match encode_jpeg(&frame) {
            Ok(data) => {
                let jpeg = Jpeg {
                    data,
                    width: frame.width,
                    height: frame.height,
                    intact,
                };
                if intact {
                    return Ok(jpeg);
                }
                if best.as_ref().map(|(seen, _)| green < *seen).unwrap_or(true) {
                    best = Some((green, jpeg));
                }
            }
            Err(err) => last = err,
        }
    }
    best.map(|(_, jpeg)| jpeg).ok_or(last)
}

/// 依次尝试的码流：最大分区优先，其次整个载荷（分区切错时还有一次机会）。
fn candidates(data: &[u8]) -> Vec<&[u8]> {
    let mut out = Vec::new();
    if let Some(part) = largest_partition(data) {
        if !part.is_empty() && part.len() < data.len() {
            out.push(part);
        }
    }
    out.push(data);
    out
}

/// 按 Annex-B 起始码切出 HEVC 分区，返回最长的那个（alpha 分区通常只有几百字节）。
fn largest_partition(data: &[u8]) -> Option<&[u8]> {
    let mut vps: Vec<usize> = Vec::new();
    for (start, _sc_len, nal_type) in nals(data) {
        // 32 = VPS，每个分区都以 VPS 开头。
        if nal_type == 32 && vps.last().map(|last| start > *last).unwrap_or(true) {
            vps.push(start);
        }
    }
    if vps.is_empty() {
        return None;
    }
    let mut best: Option<&[u8]> = None;
    for (index, start) in vps.iter().enumerate() {
        let end = vps.get(index + 1).copied().unwrap_or(data.len());
        if end <= *start {
            continue;
        }
        let part = &data[*start..end];
        if best.map(|current| part.len() > current.len()).unwrap_or(true) {
            best = Some(part);
        }
    }
    best
}

/// 扫描 Annex-B 起始码，返回（起始码所在偏移, 起始码长度, NAL 类型）。
fn nals(data: &[u8]) -> Vec<(usize, usize, u8)> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i + 4 <= data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            let start = if i > 0 && data[i - 1] == 0 { i - 1 } else { i };
            let sc_len = i + 3 - start;
            if let Some(&header_byte) = data.get(i + 3) {
                out.push((start, sc_len, (header_byte >> 1) & 0x3F));
            }
            i += 3;
        } else {
            i += 1;
        }
    }
    out
}

/// 解一帧成 RGB（走 PPM 中转，P6 头里带真实宽高），像素用来数绿底。
/// `strict` 为真时解码器一报错就判定这段 HEVC 残缺。
fn decode_frame(payload: &[u8], strict: bool) -> Result<Frame, String> {
    let mut args = vec!["-v", "error", "-nostdin"];
    if strict {
        args.extend_from_slice(&["-xerror", "-err_detect", "explode"]);
    }
    args.extend_from_slice(&[
        "-f",
        "hevc",
        "-i",
        "pipe:0",
        "-frames:v",
        "1",
        "-f",
        "image2pipe",
        "-c:v",
        "ppm",
        "pipe:1",
    ]);
    let out = run_ffmpeg_raw(payload, &args)?;
    if strict && !out.ok {
        return Err(format!("ffmpeg 报了 HEVC 解码错误：{}", last_line(&out.stderr)));
    }
    let ppm = out.stdout;
    let (width, height, raw) =
        parse_ppm(&ppm).ok_or_else(|| "ffmpeg 输出的不是 PPM".to_string())?;
    let need = width as usize * height as usize * 3;
    if raw.len() < need {
        return Err(format!(
            "像素不够：{}x{} 需要 {} 字节，只有 {}",
            width,
            height,
            need,
            raw.len()
        ));
    }
    Ok(Frame {
        rgb: raw[..need].to_vec(),
        width,
        height,
    })
}

/// 解析 PPM（P6）头：magic 宽 高 最大值，然后一个空白字节，后面是 RGB 像素。
fn parse_ppm(data: &[u8]) -> Option<(u32, u32, &[u8])> {
    let mut pos = 0usize;
    let mut fields: Vec<&[u8]> = Vec::new();
    while fields.len() < 4 {
        while pos < data.len() && data[pos].is_ascii_whitespace() {
            pos += 1;
        }
        let start = pos;
        while pos < data.len() && !data[pos].is_ascii_whitespace() {
            pos += 1;
        }
        if start == pos {
            return None;
        }
        fields.push(&data[start..pos]);
    }
    if fields[0] != b"P6" || fields[3] != b"255" {
        return None;
    }
    let width: u32 = std::str::from_utf8(fields[1]).ok()?.parse().ok()?;
    let height: u32 = std::str::from_utf8(fields[2]).ok()?.parse().ok()?;
    // 头和像素之间只有一个空白字节。
    if pos >= data.len() {
        return None;
    }
    Some((width, height, &data[pos + 1..]))
}

/// 微信没解码出来的区域是 YUV(0,0,0)，转成 RGB 就是精确的 (0,135,0)。
/// 只认这一个值（±6 容差），避免把照片里真实的墨绿像素也算成缺失区域。
fn green_fraction(raw: &[u8]) -> f32 {
    let mut green = 0usize;
    let mut count = 0usize;
    for pixel in raw.chunks_exact(3) {
        count += 1;
        if pixel[0] <= 6 && (129..=141).contains(&pixel[1]) && pixel[2] <= 6 {
            green += 1;
        }
    }
    if count == 0 {
        0.0
    } else {
        green as f32 / count as f32
    }
}

/// 把 rgb24 原始像素压成 JPEG。
fn encode_jpeg(frame: &Frame) -> Result<Vec<u8>, String> {
    let size = format!("{}x{}", frame.width, frame.height);
    let jpeg = run_ffmpeg(
        &frame.rgb,
        &[
            "-v",
            "error",
            "-nostdin",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgb24",
            "-s",
            &size,
            "-i",
            "pipe:0",
            "-frames:v",
            "1",
            "-f",
            "image2pipe",
            "-c:v",
            "mjpeg",
            "-q:v",
            "2",
            "pipe:1",
        ],
    )?;
    if jpeg.len() > 3 && jpeg[0] == 0xFF && jpeg[1] == 0xD8 && jpeg[2] == 0xFF {
        Ok(jpeg)
    } else {
        Err("ffmpeg 没有产出 JPEG".to_string())
    }
}

struct FfmpegOut {
    stdout: Vec<u8>,
    ok: bool,
    stderr: String,
}

fn run_ffmpeg_raw(input: &[u8], args: &[&str]) -> Result<FfmpegOut, String> {
    let exe = std::env::var("WECHAT_FFMPEG").unwrap_or_else(|_| "ffmpeg".to_string());
    let mut child = Command::new(&exe)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| format!("起不来 ffmpeg（{}）：{}", exe, err))?;
    if let Some(mut stdin) = child.stdin.take() {
        // ffmpeg 提前退出会让我们写不进去，这时候看输出就行，不算错误。
        let _ = stdin.write_all(input);
    }
    let output = child
        .wait_with_output()
        .map_err(|err| format!("等 ffmpeg 失败：{}", err))?;
    Ok(FfmpegOut {
        stdout: output.stdout,
        ok: output.status.success(),
        stderr: String::from_utf8_lossy(&output.stderr).to_string(),
    })
}

fn run_ffmpeg(input: &[u8], args: &[&str]) -> Result<Vec<u8>, String> {
    let out = run_ffmpeg_raw(input, args)?;
    if !out.stdout.is_empty() {
        return Ok(out.stdout);
    }
    Err(format!("ffmpeg 解不出这一帧：{}", last_line(&out.stderr)))
}

fn last_line(stderr: &str) -> String {
    stderr
        .lines()
        .last()
        .unwrap_or("没有输出")
        .trim()
        .to_string()
}

fn be16(data: &[u8], offset: usize) -> u16 {
    u16::from_be_bytes([data[offset], data[offset + 1]])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(head_len: u8, width: u16, height: u16) -> Vec<u8> {
        let mut data = b"wxgf".to_vec();
        data.push(head_len);
        data.extend_from_slice(&2u16.to_be_bytes());
        data.extend_from_slice(&width.to_be_bytes());
        data.extend_from_slice(&height.to_be_bytes());
        data.resize(head_len as usize, 0);
        data
    }

    #[test]
    fn reads_header() {
        let head = header(&sample(19, 1344, 1792)).expect("应该认出 wxgf");
        assert_eq!(head.head_len, 19);
        assert_eq!(head.version, 2);
        assert_eq!((head.width, head.height), (1344, 1792));
        assert!(header(b"jpeg\xff\xd8").is_none());
    }

    #[test]
    fn picks_largest_partition() {
        let mut data = sample(19, 64, 64);
        let vps = [0u8, 0, 0, 1, 0x40, 0x01];
        let sps = [0u8, 0, 0, 1, 0x42, 0x01, 1, 2];
        let idr = [0u8, 0, 0, 1, 0x26, 0x01, 9, 9, 9, 9];
        data.extend_from_slice(&vps);
        data.extend_from_slice(&sps);
        data.extend_from_slice(&idr);
        let second = data.len();
        data.extend_from_slice(&vps);
        data.extend_from_slice(&sps);
        data.extend_from_slice(&idr);
        let part = largest_partition(&data).expect("应该有分区");
        assert_eq!(part.len(), data.len() - second);
    }

    #[test]
    fn parses_ppm_and_counts_green() {
        let mut ppm = b"P6\n2 1\n255\n".to_vec();
        ppm.extend_from_slice(&[0, 255, 0, 10, 20, 30]);
        let (width, height, raw) = parse_ppm(&ppm).expect("应该能解析 PPM");
        assert_eq!((width, height), (2, 1));
        assert_eq!(raw, &[0, 255, 0, 10, 20, 30]);
        assert!((green_fraction(&[0u8, 135, 0]) - 1.0).abs() < 1e-6);
        assert_eq!(green_fraction(&[0u8, 255, 0]), 0.0);
        assert_eq!(green_fraction(&[10u8, 20, 30]), 0.0);
    }
}
