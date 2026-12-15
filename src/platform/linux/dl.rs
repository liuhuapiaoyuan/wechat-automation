//! POSIX dlopen/dlsym 的最小安全封装；库句柄 Drop 时 dlclose。

use std::ffi::{c_char, c_int, c_void, CStr, CString};

const RTLD_NOW: c_int = 2;
const RTLD_LOCAL: c_int = 0;

extern "C" {
    fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    fn dlerror() -> *const c_char;
    fn dlclose(handle: *mut c_void) -> c_int;
}

pub struct DynamicLibrary {
    handle: *mut c_void,
}

impl DynamicLibrary {
    pub fn open(name: &str) -> Result<Self, String> {
        let cname = CString::new(name).map_err(|_| "库名包含 NUL".to_string())?;
        let handle = unsafe { dlopen(cname.as_ptr(), RTLD_NOW | RTLD_LOCAL) };
        if handle.is_null() {
            let detail = unsafe {
                let ptr = dlerror();
                if ptr.is_null() {
                    String::new()
                } else {
                    CStr::from_ptr(ptr).to_string_lossy().into_owned()
                }
            };
            return Err(format!("无法加载 {}: {}", name, detail));
        }
        Ok(Self { handle })
    }

    /// # Safety
    /// 调用方必须按符号真实签名使用返回的函数指针，且不得在库关闭后使用。
    pub unsafe fn symbol<T: Copy>(&self, name: &str) -> Result<T, String> {
        let cname = CString::new(name).map_err(|_| "符号名包含 NUL".to_string())?;
        let ptr = dlsym(self.handle, cname.as_ptr());
        if ptr.is_null() {
            return Err(format!("共享库缺少符号 {}", name));
        }
        Ok(std::mem::transmute_copy::<*mut c_void, T>(&ptr))
    }
}

impl Drop for DynamicLibrary {
    fn drop(&mut self) {
        unsafe {
            dlclose(self.handle);
        }
    }
}

impl std::fmt::Debug for DynamicLibrary {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DynamicLibrary")
    }
}
