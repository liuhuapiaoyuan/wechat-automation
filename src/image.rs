//! Image decoding for the clipboard: PNG/JPEG/GIF/BMP -> CF_DIB bytes.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;

use crate::win;
use crate::win::{GdiplusStartupInput, CLSID_BMP_ENCODER, PIXEL_FORMAT_24BPP_RGB};

static GDIPLUS_TOKEN: OnceLock<Option<usize>> = OnceLock::new();
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn ensure_gdiplus() -> Result<usize, String> {
    let token = GDIPLUS_TOKEN.get_or_init(|| unsafe {
        let input = GdiplusStartupInput {
            version: 1,
            callback: std::ptr::null_mut(),
            suppress_background_thread: 0,
            suppress_external_codecs: 0,
        };
        let mut token: usize = 0;
        let status = win::GdiplusStartup(&mut token, &input, std::ptr::null_mut());
        if status == 0 {
            Some(token)
        } else {
            None
        }
    });
    match token {
        Some(value) => Ok(*value),
        None => Err("初始化 GDI+ 失败（GdiplusStartup 返回错误）".to_string()),
    }
}

fn temp_bmp_path() -> std::path::PathBuf {
    let count = TEMP_COUNTER.fetch_add(1, Ordering::SeqCst);
    let name = format!("wechat_automation_{}_{}.bmp", win::tick_ms(), count);
    win::temp_dir().join(name)
}

/// Opens an image file and returns its size if the decoder accepts it.
pub fn image_size(path: &str) -> Result<(u32, u32), String> {
    ensure_gdiplus()?;
    let wide = win::wide(path);
    unsafe {
        let mut bitmap: *mut std::ffi::c_void = std::ptr::null_mut();
        let status = win::GdipCreateBitmapFromFile(wide.as_ptr(), &mut bitmap);
        if status != 0 || bitmap.is_null() {
            return Err(format!("无法解析图片文件（GDI+ 状态码 {}）", status));
        }
        let mut width: u32 = 0;
        let mut height: u32 = 0;
        win::GdipGetImageWidth(bitmap, &mut width);
        win::GdipGetImageHeight(bitmap, &mut height);
        win::GdipDisposeImage(bitmap);
        if width == 0 || height == 0 {
            return Err("图片尺寸无效".to_string());
        }
        Ok((width, height))
    }
}

/// Decodes an image file into 24bpp DIB bytes (BITMAPINFOHEADER + pixels).
pub fn image_to_dib(path: &str) -> Result<Vec<u8>, String> {
    ensure_gdiplus()?;
    let wide = win::wide(path);
    let bmp_path = temp_bmp_path();
    let bmp_wide = win::wide(&bmp_path.to_string_lossy());
    unsafe {
        let mut src: *mut std::ffi::c_void = std::ptr::null_mut();
        let status = win::GdipCreateBitmapFromFile(wide.as_ptr(), &mut src);
        if status != 0 || src.is_null() {
            return Err(format!("无法解析图片文件（GDI+ 状态码 {}）", status));
        }
        let mut width: u32 = 0;
        let mut height: u32 = 0;
        win::GdipGetImageWidth(src, &mut width);
        win::GdipGetImageHeight(src, &mut height);
        if width == 0 || height == 0 {
            win::GdipDisposeImage(src);
            return Err("图片尺寸无效".to_string());
        }
        let mut clone: *mut std::ffi::c_void = std::ptr::null_mut();
        let clone_status = win::GdipCloneBitmapAreaI(
            0,
            0,
            width as i32,
            height as i32,
            PIXEL_FORMAT_24BPP_RGB,
            src,
            &mut clone,
        );
        win::GdipDisposeImage(src);
        if clone_status != 0 || clone.is_null() {
            return Err(format!(
                "转换图片为 24 位位图失败（GDI+ 状态码 {}）",
                clone_status
            ));
        }
        let mut save_ok = false;
        let save_status = win::GdipSaveImageToFile(
            clone,
            bmp_wide.as_ptr(),
            &CLSID_BMP_ENCODER,
            std::ptr::null(),
        );
        if save_status == 0 {
            save_ok = true;
        }
        win::GdipDisposeImage(clone);
        if !save_ok {
            // Encoding failed, possibly after a partial write: never leak the
            // temporary BMP in %TEMP%.
            let _ = std::fs::remove_file(&bmp_path);
            return Err(format!("保存临时 BMP 失败（GDI+ 状态码 {}）", save_status));
        }
    };
    let read_result = std::fs::read(&bmp_path);
    // Always drop the temporary BMP, including when reading it back failed.
    let _ = std::fs::remove_file(&bmp_path);
    let bytes = read_result.map_err(|e| format!("读取临时 BMP 文件失败: {}", e))?;
    if bytes.len() <= 14 {
        return Err("临时 BMP 文件内容无效".to_string());
    }
    Ok(bytes[14..].to_vec())
}

/// Decodes any supported image and re-encodes it as PNG at dest, which is
/// what the Python download path does with PIL (Image.open -> save(..., 'PNG')).
/// Decodes any GDI+-supported image into top-down BGRA8 pixels (the layout
/// that `capture::Image` and the OCR engine use).
pub fn load_bgra(path: &str) -> Result<(u32, u32, Vec<u8>), String> {
    let (width, height) = image_size(path)?;
    let dib = image_to_dib(path)?;
    let width_usize = width as usize;
    let height_usize = height as usize;
    let stride = ((width_usize * 3 + 3) / 4) * 4;
    let expected = stride
        .checked_mul(height_usize)
        .ok_or_else(|| "图片尺寸过大".to_string())?;
    if dib.len() < expected {
        return Err(format!(
            "图片解码数据不完整: 期望至少 {} 字节, 实际 {}",
            expected,
            dib.len()
        ));
    }
    let mut pixels = vec![0u8; width_usize * height_usize * 4];
    for row in 0..height_usize {
        // GDI+ writes bottom-up BMPs: the last DIB row is the top image row.
        let source_row = height_usize - 1 - row;
        let src = &dib[source_row * stride..source_row * stride + width_usize * 3];
        let dst = &mut pixels[row * width_usize * 4..(row + 1) * width_usize * 4];
        for column in 0..width_usize {
            let s = column * 3;
            let d = column * 4;
            dst[d] = src[s];
            dst[d + 1] = src[s + 1];
            dst[d + 2] = src[s + 2];
            dst[d + 3] = 255;
        }
    }
    Ok((width, height, pixels))
}

pub fn save_png(src: &str, dest: &str) -> Result<(), String> {
    ensure_gdiplus()?;
    let src_wide = win::wide(src);
    let dest_wide = win::wide(dest);
    unsafe {
        let mut bitmap: *mut std::ffi::c_void = std::ptr::null_mut();
        let status = win::GdipCreateBitmapFromFile(src_wide.as_ptr(), &mut bitmap);
        if status != 0 || bitmap.is_null() {
            return Err(format!("无法解析图片数据（GDI+ 状态码 {}）", status));
        }
        let mut width: u32 = 0;
        let mut height: u32 = 0;
        win::GdipGetImageWidth(bitmap, &mut width);
        win::GdipGetImageHeight(bitmap, &mut height);
        if width == 0 || height == 0 {
            win::GdipDisposeImage(bitmap);
            return Err("图片尺寸无效".to_string());
        }
        let save_status = win::GdipSaveImageToFile(
            bitmap,
            dest_wide.as_ptr(),
            &win::CLSID_PNG_ENCODER,
            std::ptr::null(),
        );
        win::GdipDisposeImage(bitmap);
        if save_status != 0 {
            return Err(format!("保存 PNG 失败（GDI+ 状态码 {}）", save_status));
        }
    }
    Ok(())
}

/// Encodes top-down BGRA pixels as a PNG file (used to feed WeChat's OCR,
/// which only accepts a file path or encoded bytes).
pub fn save_png_bgra(width: u32, height: u32, pixels: &[u8], dest: &str) -> Result<(), String> {
    if width == 0 || height == 0 {
        return Err("图片尺寸无效".to_string());
    }
    let stride = width as usize * 4;
    if pixels.len() < stride * height as usize {
        return Err(format!(
            "像素数据长度不足: 需要 {} 字节, 实际 {}",
            stride * height as usize,
            pixels.len()
        ));
    }
    let raw = png_filter_rows(width as usize, height as usize, &pixels[..stride * height as usize]);
    let mut png = Vec::with_capacity(raw.len() + raw.len() / 3 + 1024);
    png.extend_from_slice(&PNG_SIGNATURE);
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    png_write_chunk(&mut png, b"IHDR", &ihdr);
    let mut zlib = Vec::with_capacity(raw.len() + raw.len() / 65535 * 5 + 16);
    zlib.extend_from_slice(&[0x78, 0x01]);
    let mut offset = 0usize;
    let total = raw.len();
    if total == 0 {
        zlib.extend_from_slice(&[0x01, 0x00, 0x00, 0xFF, 0xFF]);
    }
    while offset < total {
        let end = (offset + 65535).min(total);
        let chunk = &raw[offset..end];
        let last = end == total;
        zlib.push(if last { 0x01 } else { 0x00 });
        let len = chunk.len() as u16;
        zlib.extend_from_slice(&len.to_le_bytes());
        zlib.extend_from_slice(&(!len).to_le_bytes());
        zlib.extend_from_slice(chunk);
        offset = end;
    }
    zlib.extend_from_slice(&png_adler32(&raw).to_be_bytes());
    png_write_chunk(&mut png, b"IDAT", &zlib);
    png_write_chunk(&mut png, b"IEND", &[]);
    std::fs::write(dest, &png).map_err(|e| format!("写入 PNG 文件失败 {}: {}", dest, e))
}

/// PNG signature used by every file this module writes.
const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

/// Converts top-down BGRA pixels into PNG scanlines (filter 0, RGB 24-bit).
fn png_filter_rows(width: usize, height: usize, pixels: &[u8]) -> Vec<u8> {
    let mut raw = Vec::with_capacity((width * 3 + 1) * height);
    for row in 0..height {
        raw.push(0u8);
        let base = row * width * 4;
        for column in 0..width {
            let index = base + column * 4;
            raw.push(pixels[index + 2]);
            raw.push(pixels[index + 1]);
            raw.push(pixels[index]);
        }
    }
    raw
}

fn png_write_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let mut crc_input = Vec::with_capacity(4 + data.len());
    crc_input.extend_from_slice(kind);
    crc_input.extend_from_slice(data);
    out.extend_from_slice(&png_crc32(&crc_input).to_be_bytes());
}

/// CRC-32 (IEEE 802.3, reflected) used by PNG chunks.
pub fn png_crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for byte in data {
        crc ^= *byte as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    crc ^ 0xFFFF_FFFF
}

/// Adler-32 checksum of the zlib stream trailer.
fn png_adler32(data: &[u8]) -> u32 {
    let mut a = 1u32;
    let mut b = 0u32;
    for byte in data {
        a = (a + *byte as u32) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

