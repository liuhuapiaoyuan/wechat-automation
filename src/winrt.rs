//! Minimal WinRT ABI support: HSTRING, activation factories, IUnknown wrappers.
//!
//! The Windows Runtime is a Windows system component, so using it keeps the
//! "no external crates" promise: everything below is `extern "system"` against
//! combase.dll plus hand written COM vtable calls.

#![allow(non_snake_case, non_upper_case_globals, dead_code)]

use std::ffi::c_void;

use crate::win::{GUID, IID_IUNKNOWN};

pub type HRESULT = i32;
pub type HSTRING = *mut c_void;

pub const S_OK: HRESULT = 0;
pub const S_FALSE: HRESULT = 1;
pub const RO_INIT_MULTITHREADED: i32 = 1;
/// RPC_E_CHANGED_MODE: the thread is already initialized with another
/// apartment model; harmless for our usage.
const RPC_E_CHANGED_MODE: HRESULT = 0x8001_0106u32 as HRESULT;

#[cfg_attr(windows, link(name = "runtimeobject"))]
extern "system" {
    pub fn WindowsCreateString(source: *const u16, len: u32, out: *mut HSTRING) -> HRESULT;
    pub fn WindowsDeleteString(string: HSTRING) -> HRESULT;
    pub fn WindowsGetStringRawBuffer(string: HSTRING, len: *mut u32) -> *const u16;
    pub fn RoInitialize(init_type: i32) -> HRESULT;
    pub fn RoUninitialize();
    pub fn RoGetActivationFactory(
        class_id: HSTRING,
        iid: *const GUID,
        factory: *mut *mut c_void,
    ) -> HRESULT;
}

#[cfg_attr(windows, link(name = "ole32"))]
extern "system" {
    pub fn CoTaskMemFree(ptr: *mut c_void);
}

/// RAII owner of a WinRT HSTRING.
pub struct HStringBuf {
    raw: HSTRING,
}

impl HStringBuf {
    pub fn new(text: &str) -> Result<HStringBuf, String> {
        let mut utf16: Vec<u16> = text.encode_utf16().collect();
        let len = utf16.len() as u32;
        // WindowsCreateString copies the buffer, but pass a valid pointer even
        // for the empty string (Vec::as_ptr on an empty vec is dangling but
        // non-null, which the API accepts with length 0).
        let mut raw: HSTRING = std::ptr::null_mut();
        let hr = unsafe { WindowsCreateString(utf16.as_mut_ptr(), len, &mut raw) };
        check(hr, "WindowsCreateString")?;
        Ok(HStringBuf { raw })
    }

    /// Takes ownership of a raw HSTRING (e.g. returned through an `out` param).
    pub fn from_raw(raw: HSTRING) -> HStringBuf {
        HStringBuf { raw }
    }

    pub fn as_raw(&self) -> HSTRING {
        self.raw
    }

    /// Raw UTF-16 buffer borrowed from the HSTRING (do not free).
    pub fn as_utf16(&self) -> (*const u16, u32) {
        let mut len = 0u32;
        let ptr = unsafe { WindowsGetStringRawBuffer(self.raw, &mut len) };
        (ptr, len)
    }

    pub fn to_string_lossy(&self) -> String {
        let (ptr, len) = self.as_utf16();
        if ptr.is_null() || len == 0 {
            return String::new();
        }
        String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(ptr, len as usize) })
    }
}

impl Drop for HStringBuf {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            unsafe {
                WindowsDeleteString(self.raw);
            }
            self.raw = std::ptr::null_mut();
        }
    }
}

/// Formats an HRESULT like `0x80004005` (the form used by WinRT docs and
/// every COM error message the user might paste into a search box).
pub fn hr_hex(hr: HRESULT) -> String {
    format!("0x{:08X}", hr as u32)
}

pub fn check(hr: HRESULT, context: &str) -> Result<(), String> {
    if hr >= 0 {
        Ok(())
    } else {
        Err(format!("{} 失败: HRESULT {}", context, hr_hex(hr)))
    }
}

/// Initializes the current thread for the Windows Runtime (MTA).
pub fn initialize_mta() -> Result<(), String> {
    let hr = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
    if hr >= 0 || hr == RPC_E_CHANGED_MODE {
        return Ok(());
    }
    Err(format!("RoInitialize 失败: HRESULT {}", hr_hex(hr)))
}

pub fn uninitialize() {
    unsafe { RoUninitialize() };
}

/// A reference-counted COM/WinRT object pointer (AddRef on clone, Release on
/// drop). All interface pointers produced by this crate are wrapped in `Obj`
/// so every early return releases exactly once.
pub struct Obj {
    ptr: *mut c_void,
}

impl Obj {
    pub fn null() -> Obj {
        Obj {
            ptr: std::ptr::null_mut(),
        }
    }

    /// Takes ownership of a raw interface pointer (transfers the reference).
    pub fn from_raw(ptr: *mut c_void) -> Obj {
        Obj { ptr }
    }

    pub fn is_null(&self) -> bool {
        self.ptr.is_null()
    }

    pub fn as_ptr(&self) -> *mut c_void {
        self.ptr
    }

    pub fn add_ref(&self) -> u32 {
        if self.ptr.is_null() {
            return 0;
        }
        unsafe {
            let f: unsafe extern "system" fn(*mut c_void) -> u32 =
                std::mem::transmute(vtable_slot(self.ptr, 1));
            f(self.ptr)
        }
    }

    pub fn release(&self) -> u32 {
        if self.ptr.is_null() {
            return 0;
        }
        unsafe {
            let f: unsafe extern "system" fn(*mut c_void) -> u32 =
                std::mem::transmute(vtable_slot(self.ptr, 2));
            f(self.ptr)
        }
    }

    /// QueryInterface; returns a new owned reference.
    pub fn qi(&self, iid: &GUID) -> Result<Obj, String> {
        if self.ptr.is_null() {
            return Err("QueryInterface 失败: 空接口指针".to_string());
        }
        let mut out: *mut c_void = std::ptr::null_mut();
        unsafe {
            let f: unsafe extern "system" fn(
                *mut c_void,
                *const GUID,
                *mut *mut c_void,
            ) -> HRESULT = std::mem::transmute(vtable_slot(self.ptr, 0));
            let hr = f(self.ptr, iid, &mut out);
            check(hr, "QueryInterface")?;
        }
        if out.is_null() {
            return Err("QueryInterface 返回空接口指针".to_string());
        }
        Ok(Obj { ptr: out })
    }

    /// Queries for IUnknown, i.e. checks that the pointer really is a COM object.
    pub fn as_unknown(&self) -> Result<Obj, String> {
        self.qi(&IID_IUNKNOWN)
    }
}

impl Clone for Obj {
    fn clone(&self) -> Obj {
        if !self.ptr.is_null() {
            self.add_ref();
        }
        Obj { ptr: self.ptr }
    }
}

impl Drop for Obj {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            self.release();
            self.ptr = std::ptr::null_mut();
        }
    }
}

/// Address of a vtable entry (slot 0 = QueryInterface, 1 = AddRef,
/// 2 = Release, then interface methods starting at 6 for WinRT interfaces).
pub unsafe fn vtable_slot(ptr: *mut c_void, slot: usize) -> *const c_void {
    let vtable = *(ptr as *const *const *const c_void);
    *vtable.add(slot)
}

/// Activates a WinRT class and returns the requested interface (or the
/// activation factory when `iid` is the factory interface).
pub fn activation_factory(class: &str, iid: &GUID) -> Result<Obj, String> {
    let name = HStringBuf::new(class)?;
    let mut out: *mut c_void = std::ptr::null_mut();
    let hr = unsafe { RoGetActivationFactory(name.as_raw(), iid, &mut out) };
    check(hr, &format!("RoGetActivationFactory({})", class))?;
    if out.is_null() {
        return Err(format!("激活 {} 返回空工厂指针", class));
    }
    Ok(Obj { ptr: out })
}

// ---------------------------------------------------------------------------
// Interface ids used by the OCR pipeline (Windows.Media.Ocr + SoftwareBitmap)
// ---------------------------------------------------------------------------

pub const IID_ISOFTWAREBITMAP_FACTORY: GUID = GUID::new(
    0xC99FEB69,
    0x2D62,
    0x4D47,
    [0xA6, 0xB3, 0x4F, 0xDB, 0x6A, 0x07, 0xFD, 0xF8],
);
pub const IID_ISOFTWAREBITMAP: GUID = GUID::new(
    0x689E0708,
    0x7EEF,
    0x483F,
    [0x96, 0x3F, 0xDA, 0x93, 0x88, 0x18, 0xE0, 0x73],
);
pub const IID_IBITMAPBUFFER: GUID = GUID::new(
    0xA53E04C4,
    0x399C,
    0x438C,
    [0xB2, 0x8F, 0xA6, 0x3A, 0x6B, 0x83, 0xD1, 0xA1],
);
pub const IID_IMEMORYBUFFER: GUID = GUID::new(
    0xFBC4DD2A,
    0x245B,
    0x11E4,
    [0xAF, 0x98, 0x68, 0x94, 0x23, 0x26, 0x0C, 0xF8],
);
pub const IID_IMEMORYBUFFERREFERENCE: GUID = GUID::new(
    0xFBC4DD29,
    0x245B,
    0x11E4,
    [0xAF, 0x98, 0x68, 0x94, 0x23, 0x26, 0x0C, 0xF8],
);
pub const IID_IMEMORYBUFFERBYTEACCESS: GUID = GUID::new(
    0x5B0D3235,
    0x4DBA,
    0x4D44,
    [0x86, 0x5E, 0x8F, 0x1D, 0x0E, 0x4F, 0xD0, 0x4D],
);
pub const IID_IOCRENGINE: GUID = GUID::new(
    0x5A14BC41,
    0x5B76,
    0x3140,
    [0xB6, 0x80, 0x88, 0x25, 0x56, 0x26, 0x83, 0xAC],
);
pub const IID_IOCRENGINESTATICS: GUID = GUID::new(
    0x5BFFA85A,
    0x3384,
    0x3540,
    [0x99, 0x40, 0x69, 0x91, 0x20, 0xD4, 0x28, 0xA8],
);
pub const IID_IOCRRESULT: GUID = GUID::new(
    0x9BD235B2,
    0x175B,
    0x3D6A,
    [0x92, 0xE2, 0x38, 0x8C, 0x20, 0x6E, 0x2F, 0x63],
);
pub const IID_IOCRLINE: GUID = GUID::new(
    0x0043A16F,
    0xE31F,
    0x3A24,
    [0x89, 0x9C, 0xD4, 0x44, 0xBD, 0x08, 0x81, 0x24],
);
pub const IID_IOCRWORD: GUID = GUID::new(
    0x3C2A477A,
    0x5CD9,
    0x3525,
    [0xBA, 0x2A, 0x23, 0xD1, 0xE0, 0xA6, 0x8A, 0x1D],
);
pub const IID_ILANGUAGE: GUID = GUID::new(
    0xEA79A752,
    0xF7C2,
    0x4265,
    [0xB1, 0xBD, 0xC4, 0xDE, 0xC4, 0xE4, 0xF0, 0x80],
);
pub const IID_ILANGUAGEFACTORY: GUID = GUID::new(
    0x9B0252AC,
    0x0C27,
    0x44F8,
    [0xB7, 0x92, 0x97, 0x93, 0xFB, 0x66, 0xC6, 0x3E],
);
pub const IID_IASYNCINFO: GUID = GUID::new(
    0x00000036,
    0x0000,
    0x0000,
    [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_hresult_as_hex() {
        assert_eq!(hr_hex(0), "0x00000000");
        assert_eq!(hr_hex(0x80004005u32 as i32), "0x80004005");
        assert_eq!(hr_hex(0x80010106u32 as i32), "0x80010106");
    }

    #[test]
    fn check_accepts_success_and_rejects_failure() {
        assert!(check(S_OK, "x").is_ok());
        assert!(check(S_FALSE, "x").is_ok());
        let message = check(0x80004005u32 as i32, "RoInitialize").expect_err("should fail");
        assert!(message.contains("RoInitialize"), "{}", message);
        assert!(message.contains("0x80004005"), "{}", message);
    }

    #[test]
    fn hstring_round_trips_unicode() {
        let buffer = HStringBuf::new("陈伟鹏 ABC").expect("create hstring");
        assert_eq!(buffer.to_string_lossy(), "陈伟鹏 ABC");
        let (_, len) = buffer.as_utf16();
        assert_eq!(len, 7); // 3 CJK + space + 3 ASCII
        let emoji = HStringBuf::new("测试🚀").expect("create emoji hstring");
        assert_eq!(emoji.to_string_lossy(), "测试🚀");
        let (_, emoji_len) = emoji.as_utf16();
        assert_eq!(emoji_len, 4); // surrogate pair counts as two units
        let empty = HStringBuf::new("").expect("create empty hstring");
        assert_eq!(empty.to_string_lossy(), "");
    }

    #[test]
    fn null_object_is_inert() {
        let obj = Obj::null();
        assert!(obj.is_null());
        assert_eq!(obj.add_ref(), 0);
        assert_eq!(obj.release(), 0);
        assert_eq!(obj.as_ptr(), std::ptr::null_mut());
        assert!(obj.as_unknown().is_err());
        let cloned = obj.clone();
        assert!(cloned.is_null());
    }
}
