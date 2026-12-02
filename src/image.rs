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
