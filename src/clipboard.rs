//! Clipboard access for text, DIB images and file drops.

use crate::util::sleep;
use crate::win;
use crate::win::{wide, CF_DIB, CF_HDROP, CF_UNICODETEXT};

fn open_with_retry() -> bool {
    let mut attempt = 0;
    while attempt < 3 {
        if win::clipboard_open() {
            return true;
        }
        sleep(0.05);
        attempt += 1;
    }
    false
}

/// Sets CF_UNICODETEXT. Returns false when the clipboard could not be written.
pub fn set_text(text: &str) -> bool {
    let units: Vec<u16> = wide(text);
    let bytes: Vec<u8> = units.iter().flat_map(|u| u.to_le_bytes()).collect();
    if !open_with_retry() {
        return false;
    }
    let mut ok = false;
    unsafe {
        if win::clipboard_empty() {
            if let Some(handle) = win::global_alloc_copy(&bytes) {
                if !win::SetClipboardData(CF_UNICODETEXT, handle).is_null() {
                    ok = true;
                } else {
                    win::GlobalFree(handle);
                }
            }
        }
    }
    win::clipboard_close();
    ok
}

/// Reads CF_UNICODETEXT from the clipboard, if present.
pub fn get_text() -> Option<String> {
    if !open_with_retry() {
        return None;
    }
    let mut value = None;
    unsafe {
        let handle = win::GetClipboardData(CF_UNICODETEXT);
        if !handle.is_null() {
            let bytes = win::global_read(handle);
            let mut units: Vec<u16> = Vec::with_capacity(bytes.len() / 2);
            let mut i = 0;
            while i + 1 < bytes.len() {
                units.push(u16::from_le_bytes([bytes[i], bytes[i + 1]]));
                i += 2;
            }
            // The buffer is not guaranteed to be NUL terminated (and may be
            // empty), so decode it directly instead of scanning for a terminator
            // past the end of the slice; drop any trailing NULs afterwards.
            let text: String = String::from_utf16_lossy(&units);
            value = Some(text.trim_end_matches('\0').to_string());
        }
    }
    win::clipboard_close();
    value
}

pub fn has_format(format: u32) -> bool {
    unsafe { win::IsClipboardFormatAvailable(format) != 0 }
}

/// Copies raw DIB bytes (BITMAPINFOHEADER and pixels, no BITMAPFILEHEADER) to the clipboard.
pub fn set_dib(dib: &[u8]) -> bool {
    if !open_with_retry() {
        return false;
    }
    let mut ok = false;
    unsafe {
        if win::clipboard_empty() {
            if let Some(handle) = win::global_alloc_copy(dib) {
                if !win::SetClipboardData(CF_DIB, handle).is_null() {
                    ok = true;
                } else {
                    win::GlobalFree(handle);
                }
            }
        }
    }
    win::clipboard_close();
    ok
}

/// Builds the CF_HDROP payload: the DROPFILES header followed by the NUL
/// separated, double-NUL terminated list of wide absolute paths.
fn dropfiles_payload(paths: &[String]) -> Vec<u8> {
    let mut payload: Vec<u8> = Vec::new();
    payload.extend_from_slice(&20u32.to_le_bytes());
    payload.extend_from_slice(&0i32.to_le_bytes());
    payload.extend_from_slice(&0i32.to_le_bytes());
    payload.extend_from_slice(&0u32.to_le_bytes());
    payload.extend_from_slice(&1u32.to_le_bytes());
    for path in paths {
        // `wide()` already appends a NUL to every path; writing that buffer as
        // is and adding another NUL would leave two NULs after the first entry
        // and terminate the list right there, so the path's own terminator is
        // written exactly once instead.
        for unit in path.encode_utf16() {
            payload.extend_from_slice(&unit.to_le_bytes());
        }
        payload.extend_from_slice(&0u16.to_le_bytes());
    }
    // One more NUL ends the list itself (a double NUL after the last path).
    payload.extend_from_slice(&0u16.to_le_bytes());
    payload
}

/// Copies absolute paths to the clipboard as CF_HDROP.
pub fn set_file_list(paths: &[String]) -> bool {
    let payload = dropfiles_payload(paths);
    if !open_with_retry() {
        return false;
    }
    let mut ok = false;
    unsafe {
        if win::clipboard_empty() {
            if let Some(handle) = win::global_alloc_copy(&payload) {
                if !win::SetClipboardData(CF_HDROP, handle).is_null() {
                    ok = true;
                } else {
                    win::GlobalFree(handle);
                }
            }
        }
    }
    win::clipboard_close();
    ok
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::win;

    /// The clipboard tests take over the machine's real clipboard, so they only
    /// run when explicitly enabled.
    fn clipboard_tests_enabled() -> bool {
        std::env::var("WECHAT_AUTOMATION_CLIPBOARD_TESTS").is_ok()
    }

    /// `cargo test` runs tests in parallel while the clipboard can only be opened
    /// by one thread at a time, so the clipboard tests take this lock.
    static CLIPBOARD_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn lock_clipboard_tests() -> std::sync::MutexGuard<'static, ()> {
        CLIPBOARD_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    #[test]
    fn text_roundtrip() {
        if !clipboard_tests_enabled() {
            return;
        }
        let _guard = lock_clipboard_tests();
        // Never destroy the user's clipboard: remember the previous text and put
        // it back once the roundtrip is done.
        let previous = get_text();
        assert!(set_text("测试 clipboard 123"));
        assert_eq!(get_text().as_deref(), Some("测试 clipboard 123"));
        if let Some(text) = previous {
            assert!(set_text(&text), "无法恢复测试前的剪贴板文本");
        }
    }

    /// The bytes `set_file_list` stores must be `path1 NUL path2 NUL NUL`: one
    /// NUL between the entries and a double NUL after the last one. A second NUL
    /// after the first path would make the list terminate right there.
    #[test]
    fn file_list_has_single_nul_between_entries() {
        let paths: Vec<String> = vec![r"C:\tmp\a.txt".to_string(), r"D:\tmp\b.png".to_string()];
        let payload = dropfiles_payload(&paths);
        let expected: Vec<u16> = format!("{}\0{}\0\0", paths[0], paths[1])
            .encode_utf16()
            .collect();
        assert_eq!(payload.len(), 20 + expected.len() * 2);

        // Inspect the bytes exactly as set_file_list stores them: in a moveable
        // global memory block.
        let handle = win::global_alloc_copy(&payload).expect("GlobalAlloc 失败");
        let stored = unsafe {
            let ptr = win::GlobalLock(handle) as *const u8;
            assert!(!ptr.is_null(), "GlobalLock 失败");
            let bytes = std::slice::from_raw_parts(ptr, payload.len()).to_vec();
            win::GlobalUnlock(handle);
            bytes
        };
        unsafe { win::GlobalFree(handle) };

        // DROPFILES header: pOffset=20, pt.x=0, pt.y=0, fNC=0, fWide=1.
        assert_eq!(u32::from_le_bytes([stored[0], stored[1], stored[2], stored[3]]), 20);
        assert_eq!(u32::from_le_bytes([stored[4], stored[5], stored[6], stored[7]]), 0);
        assert_eq!(u32::from_le_bytes([stored[8], stored[9], stored[10], stored[11]]), 0);
        assert_eq!(u32::from_le_bytes([stored[12], stored[13], stored[14], stored[15]]), 0);
        assert_eq!(u32::from_le_bytes([stored[16], stored[17], stored[18], stored[19]]), 1);

        let units: Vec<u16> = stored[20..]
            .chunks_exact(2)
            .map(|unit| u16::from_le_bytes([unit[0], unit[1]]))
            .collect();
        assert_eq!(units, expected);
        // One NUL per path plus the one ending the list.
        assert_eq!(units.iter().filter(|unit| **unit == 0).count(), 3);
    }

    /// End-to-end variant of the check above, through the real clipboard API.
    #[test]
    fn file_list_roundtrip() {
        if !clipboard_tests_enabled() {
            return;
        }
        let _guard = lock_clipboard_tests();
        let previous = get_text();
        let paths: Vec<String> = vec![r"C:\tmp\a.txt".to_string(), r"D:\tmp\b.png".to_string()];
        assert!(set_file_list(&paths), "set_file_list 失败");

        let bytes = {
            assert!(open_with_retry(), "无法打开剪贴板");
            let handle = unsafe { win::GetClipboardData(CF_HDROP) };
            let bytes = if handle.is_null() {
                Vec::new()
            } else {
                win::global_read(handle)
            };
            win::clipboard_close();
            bytes
        };
        assert!(bytes.len() >= 20, "剪贴板中没有可用的 CF_HDROP 数据");

        let units: Vec<u16> = bytes[20..]
            .chunks_exact(2)
            .map(|unit| u16::from_le_bytes([unit[0], unit[1]]))
            .collect();
        let expected: Vec<u16> = format!("{}\0{}\0\0", paths[0], paths[1])
            .encode_utf16()
            .collect();
        assert!(units.starts_with(&expected), "CF_HDROP 文件列表格式不正确");

        if let Some(text) = previous {
            assert!(set_text(&text), "无法恢复测试前的剪贴板文本");
        }
    }
}
