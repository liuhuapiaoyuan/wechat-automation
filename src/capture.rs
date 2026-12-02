//! Screen capture and image resampling for the visual (OCR) fallback path.
//!
//! Capture uses only GDI32/user32: BitBlt the screen region into a 32bpp DIB
//! section and read it back with GetDIBits. Resampling is a hand written
//! Catmull-Rom bicubic (separable, two passes), which is the quality the OCR
//! engine needs when we upscale the WeChat window before recognition.

#![allow(dead_code)]

use std::ffi::c_void;

use crate::win;

/// Max dimension Windows.Media.Ocr accepts for an input bitmap.
pub const MAX_OCR_DIMENSION: u32 = 10000;

/// A top-down 32bpp BGRA image in memory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    /// `width * height * 4` bytes, BGRA order, row stride = width * 4.
    pub pixels: Vec<u8>,
}

impl Image {
    pub fn new(width: u32, height: u32) -> Image {
        Image {
            width,
            height,
            pixels: vec![0u8; (width as usize) * (height as usize) * 4],
        }
    }

    pub fn is_empty(&self) -> bool {
        self.width == 0 || self.height == 0
    }

    pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        let index = ((y as usize) * (self.width as usize) + (x as usize)) * 4;
        [
            self.pixels[index],
            self.pixels[index + 1],
            self.pixels[index + 2],
            self.pixels[index + 3],
        ]
    }

    /// Crops a rectangle; the rectangle must be fully inside the image.
    pub fn crop(&self, x: u32, y: u32, width: u32, height: u32) -> Result<Image, String> {
        if width == 0 || height == 0 {
            return Err("裁剪区域宽高必须大于 0".to_string());
        }
        if x.saturating_add(width) > self.width || y.saturating_add(height) > self.height {
            return Err(format!(
                "裁剪区域超出图像范围: 图像 {}x{}，区域 ({},{}) {}x{}",
                self.width, self.height, x, y, width, height
            ));
        }
        let mut out = Image::new(width, height);
        for row in 0..height as usize {
            let src_start = ((y as usize + row) * (self.width as usize) + x as usize) * 4;
            let src_end = src_start + (width as usize) * 4;
            let dst_start = row * (width as usize) * 4;
            out.pixels[dst_start..dst_start + (width as usize) * 4]
                .copy_from_slice(&self.pixels[src_start..src_end]);
        }
        Ok(out)
    }

    /// Scales by `factor` with a separable Catmull-Rom bicubic filter.
    pub fn scale(&self, factor: f64) -> Result<Image, String> {
        if !(factor.is_finite() && factor > 0.0) {
            return Err(format!("缩放倍数无效: {}", factor));
        }
        let width = ((self.width as f64) * factor).round().max(1.0);
        let height = ((self.height as f64) * factor).round().max(1.0);
        if width > MAX_OCR_DIMENSION as f64 || height > MAX_OCR_DIMENSION as f64 {
            return Err(format!(
                "缩放后尺寸 {}x{} 超过 OCR 上限 {}",
                width, height, MAX_OCR_DIMENSION
            ));
        }
        resample(self, width as u32, height as u32)
    }
}

/// Screen region capture (physical pixels, works on multi-monitor setups).
pub fn capture_rect(x: i32, y: i32, width: i32, height: i32) -> Result<Image, String> {
    if width <= 0 || height <= 0 {
        return Err(format!("截图区域尺寸无效: {}x{}", width, height));
    }
    if width as u32 > MAX_OCR_DIMENSION || height as u32 > MAX_OCR_DIMENSION {
        return Err(format!("截图区域过大: {}x{}", width, height));
    }

    unsafe {
        let screen_dc = win::GetDC(0);
        if screen_dc == 0 {
            return Err("GetDC 获取屏幕设备上下文失败".to_string());
        }
        let mem_dc = win::CreateCompatibleDC(screen_dc);
        if mem_dc == 0 {
            win::ReleaseDC(0, screen_dc);
            return Err("CreateCompatibleDC 失败".to_string());
        }
        let bitmap = win::CreateCompatibleBitmap(screen_dc, width, height);
        if bitmap == 0 {
            win::DeleteDC(mem_dc);
            win::ReleaseDC(0, screen_dc);
            return Err("CreateCompatibleBitmap 失败".to_string());
        }

        let old = win::SelectObject(mem_dc, bitmap);
        let copied = win::BitBlt(mem_dc, 0, 0, width, height, screen_dc, x, y, win::SRCCOPY);
        let result: Result<Image, String> = if copied == 0 {
            Err(format!(
                "BitBlt 截图失败（窗口可能已最小化或在别的虚拟桌面）: error {}",
                win::last_error()
            ))
        } else {
            let pixel_count = (width as usize) * (height as usize);
            let mut pixels = vec![0u8; pixel_count * 4];
            let mut info = win::BITMAPINFO::default();
            info.bmiHeader.biSize = std::mem::size_of::<win::BITMAPINFOHEADER>() as u32;
            info.bmiHeader.biWidth = width;
            // Negative height requests a top-down DIB (the layout Image uses).
            info.bmiHeader.biHeight = -height;
            info.bmiHeader.biPlanes = 1;
            info.bmiHeader.biBitCount = 32;
            info.bmiHeader.biCompression = win::BI_RGB;
            let lines = win::GetDIBits(
                mem_dc,
                bitmap,
                0,
                height as u32,
                pixels.as_mut_ptr() as *mut c_void,
                &mut info,
                win::DIB_RGB_COLORS,
            );
            if lines == 0 {
                Err(format!(
                    "GetDIBits 读取像素失败: error {}",
                    win::last_error()
                ))
            } else {
                // GDI screenshots leave the alpha channel at 0; OCR treats the
                // bitmap as opaque, but SoftwareBitmap expects sensible alpha.
                for alpha in pixels.chunks_exact_mut(4) {
                    alpha[3] = 255;
                }
                Ok(Image {
                    width: width as u32,
                    height: height as u32,
                    pixels,
                })
            }
        };

        win::SelectObject(mem_dc, old);
        win::DeleteObject(bitmap);
        win::DeleteDC(mem_dc);
        win::ReleaseDC(0, screen_dc);
        result
    }
}

/// Captures the visible bounds of `hwnd` (DWM extended frame bounds).
pub fn capture_window(hwnd: win::HWND) -> Result<Image, String> {
    let rect = win::window_rect(hwnd).ok_or_else(|| "无法获取窗口位置".to_string())?;
    capture_rect(rect.left, rect.top, rect.width(), rect.height())
}

// ---------------------------------------------------------------------------
// separable Catmull-Rom bicubic resampling (a = -0.5)
// ---------------------------------------------------------------------------

const CATMULL_ROM_A: f64 = -0.5;

fn cubic_kernel(x: f64, a: f64) -> f64 {
    let x = x.abs();
    if x <= 1.0 {
        (a + 2.0) * x * x * x - (a + 3.0) * x * x + 1.0
    } else if x < 2.0 {
        a * x * x * x - 5.0 * a * x * x + 8.0 * a * x - 4.0 * a
    } else {
        0.0
    }
}

/// Precomputed taps: for every destination index, the four source indices and
/// normalized weights.
fn taps(src_len: u32, dst_len: u32) -> Vec<[(usize, f64); 4]> {
    let scale = src_len as f64 / dst_len as f64;
    let mut out = Vec::with_capacity(dst_len as usize);
    for dst in 0..dst_len {
        // Center-aligned mapping: dest pixel centers map onto source centers.
        let src = (dst as f64 + 0.5) * scale - 0.5;
        let base = src.floor() as i64;
        let mut entries = [(0usize, 0.0f64); 4];
        let mut total = 0.0f64;
        for tap in 0..4 {
            let index = base - 1 + tap as i64;
            let weight = cubic_kernel(src - index as f64, CATMULL_ROM_A);
            let clamped = index.clamp(0, src_len as i64 - 1) as usize;
            entries[tap] = (clamped, weight);
            total += weight;
        }
        if total.abs() > 1e-12 {
            for entry in entries.iter_mut() {
                entry.1 /= total;
            }
        }
        out.push(entries);
    }
    out
}

fn resample(src: &Image, dst_width: u32, dst_height: u32) -> Result<Image, String> {
    if src.is_empty() {
        return Err("无法缩放空图像".to_string());
    }
    if dst_width == 0 || dst_height == 0 {
        return Err("缩放目标尺寸必须大于 0".to_string());
    }
    let x_taps = taps(src.width, dst_width);
    let y_taps = taps(src.height, dst_height);

    // Horizontal pass: src.width x src.height -> dst_width x src.height.
    let mut horizontal = Image::new(dst_width, src.height);
    for y in 0..src.height as usize {
        for (x, entries) in x_taps.iter().enumerate() {
            let mut bgra = [0.0f64; 4];
            for (index, weight) in entries {
                let offset = (y * src.width as usize + index) * 4;
                for channel in 0..4 {
                    bgra[channel] += src.pixels[offset + channel] as f64 * weight;
                }
            }
            let offset = (y * dst_width as usize + x) * 4;
            for channel in 0..4 {
                horizontal.pixels[offset + channel] = bgra[channel].round().clamp(0.0, 255.0) as u8;
            }
        }
    }

    // Vertical pass: dst_width x src.height -> dst_width x dst_height.
    let mut vertical = Image::new(dst_width, dst_height);
    for (y, entries) in y_taps.iter().enumerate() {
        for x in 0..dst_width as usize {
            let mut bgra = [0.0f64; 4];
            for (index, weight) in entries {
                let offset = (index * dst_width as usize + x) * 4;
                for channel in 0..4 {
                    bgra[channel] += horizontal.pixels[offset + channel] as f64 * weight;
                }
            }
            let offset = (y * dst_width as usize + x) * 4;
            for channel in 0..4 {
                vertical.pixels[offset + channel] = bgra[channel].round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    Ok(vertical)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(width: u32, height: u32, bgra: [u8; 4]) -> Image {
        let mut image = Image::new(width, height);
        for pixel in image.pixels.chunks_exact_mut(4) {
            pixel.copy_from_slice(&bgra);
        }
        image
    }

    #[test]
    fn crop_extracts_the_requested_region() {
        let mut image = solid(3, 2, [10, 20, 30, 255]);
        // Distinct pixel at (1, 1).
        let offset = (1 * 3 + 1) * 4;
        image.pixels[offset..offset + 4].copy_from_slice(&[1, 2, 3, 200]);
        let cropped = image.crop(1, 1, 2, 1).expect("crop");
        assert_eq!(cropped.width, 2);
        assert_eq!(cropped.height, 1);
        assert_eq!(cropped.pixel(0, 0), [1, 2, 3, 200]);
        assert_eq!(cropped.pixel(1, 0), [10, 20, 30, 255]);
    }

    #[test]
    fn crop_rejects_out_of_bounds() {
        let image = solid(4, 4, [0, 0, 0, 255]);
        assert!(image.crop(0, 0, 5, 1).is_err());
        assert!(image.crop(3, 3, 2, 2).is_err());
        assert!(image.crop(0, 0, 0, 1).is_err());
    }

    #[test]
    fn scaling_a_solid_image_keeps_the_color() {
        let image = solid(4, 4, [12, 34, 56, 255]);
        for factor in [0.5, 1.0, 2.0, 3.7] {
            let scaled = image.scale(factor).expect("scale");
            assert!(scaled.width >= 1 && scaled.height >= 1);
            for pixel in scaled.pixels.chunks_exact(4) {
                assert_eq!(pixel, &[12, 34, 56, 255], "factor {}", factor);
            }
        }
    }

    #[test]
    fn scaling_computes_expected_dimensions() {
        let image = solid(5, 3, [1, 2, 3, 255]);
        let scaled = image.scale(2.0).expect("scale");
        assert_eq!((scaled.width, scaled.height), (10, 6));
        let scaled = image.scale(0.5).expect("scale");
        assert_eq!((scaled.width, scaled.height), (3, 2)); // 2.5 -> 3, 1.5 -> 2
    }

    #[test]
    fn scaling_rejects_invalid_factors_and_empty_images() {
        let image = solid(2, 2, [0, 0, 0, 255]);
        assert!(image.scale(0.0).is_err());
        assert!(image.scale(-1.0).is_err());
        assert!(image.scale(f64::NAN).is_err());
        assert!(image.scale(100000.0).is_err());
        let empty = Image::new(0, 0);
        assert!(empty.scale(2.0).is_err());
    }

    #[test]
    fn kernel_weights_are_continuous_at_integers() {
        // The Catmull-Rom kernel passes through 1 at 0 and 0 at 1 and 2.
        assert!((cubic_kernel(0.0, CATMULL_ROM_A) - 1.0).abs() < 1e-9);
        assert!(cubic_kernel(1.0, CATMULL_ROM_A).abs() < 1e-9);
        assert!(cubic_kernel(2.0, CATMULL_ROM_A).abs() < 1e-9);
        // Symmetric around 0.
        assert!(
            (cubic_kernel(0.3, CATMULL_ROM_A) - cubic_kernel(-0.3, CATMULL_ROM_A)).abs() < 1e-9
        );
    }

    #[test]
    fn taps_are_normalized_and_clamped() {
        let entries = taps(4, 9);
        assert_eq!(entries.len(), 9);
        for row in &entries {
            let total: f64 = row.iter().map(|entry| entry.1).sum();
            assert!((total - 1.0).abs() < 1e-6, "weights sum {}", total);
            for entry in row {
                assert!(entry.0 < 4);
            }
        }
    }
}
