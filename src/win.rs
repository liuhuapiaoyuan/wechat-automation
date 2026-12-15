//! Raw Win32 / COM FFI declarations used by this crate.
//!
//! Everything here is std + hand written extern declarations against Windows
//! system DLLs. There are no external crates and no build scripts.

#![allow(non_snake_case, non_camel_case_types, dead_code, clippy::all)]

use std::ffi::c_void;
use std::path::PathBuf;

pub type BOOL = i32;
pub type HWND = isize;
pub type HDESK = isize;
pub type HDC = isize;
pub type HBITMAP = isize;
pub type HGDIOBJ = isize;
pub type HANDLE = *mut c_void;
pub type HINTERNET = *mut c_void;
pub type SOCKET = usize;
pub type DWORD = u32;

/// `PROCESSENTRY32W`：Toolhelp 快照里的进程条目（只用到前几个字段和 exe 名）。
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PROCESSENTRY32W {
    pub dw_size: u32,
    pub cnt_usage: u32,
    pub th32_process_id: u32,
    pub th32_default_heap_id: usize,
    pub th32_module_id: u32,
    pub cnt_threads: u32,
    pub th32_parent_process_id: u32,
    pub pc_pri_class_base: i32,
    pub dw_flags: u32,
    pub sz_exe_file: [u16; 260],
}

impl Default for PROCESSENTRY32W {
    fn default() -> PROCESSENTRY32W {
        PROCESSENTRY32W {
            dw_size: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            cnt_usage: 0,
            th32_process_id: 0,
            th32_default_heap_id: 0,
            th32_module_id: 0,
            cnt_threads: 0,
            th32_parent_process_id: 0,
            pc_pri_class_base: 0,
            dw_flags: 0,
            sz_exe_file: [0; 260],
        }
    }
}

/// `MEMORY_BASIC_INFORMATION`（x64 布局，48 字节）。
#[repr(C)]
#[derive(Clone, Copy)]
pub struct MEMORY_BASIC_INFORMATION {
    pub base_address: usize,
    pub allocation_base: usize,
    pub allocation_protect: u32,
    pub partition_id: u16,
    pub pad1: u16,
    pub region_size: usize,
    pub state: u32,
    pub protect: u32,
    pub kind: u32,
    pub pad2: u32,
}

impl Default for MEMORY_BASIC_INFORMATION {
    fn default() -> MEMORY_BASIC_INFORMATION {
        MEMORY_BASIC_INFORMATION {
            base_address: 0,
            allocation_base: 0,
            allocation_protect: 0,
            partition_id: 0,
            pad1: 0,
            region_size: 0,
            state: 0,
            protect: 0,
            kind: 0,
            pad2: 0,
        }
    }
}
pub type UINT = u32;
pub type LPCWSTR = *const u16;
pub type HMODULE = isize;
pub type HKEY = isize;

pub const TRUE: BOOL = 1;
pub const FALSE: BOOL = 0;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct POINT {
    pub x: i32,
    pub y: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RECT {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl RECT {
    pub fn new(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT {
            left,
            top,
            right,
            bottom,
        }
    }
    pub fn width(&self) -> i32 {
        self.right - self.left
    }
    pub fn height(&self) -> i32 {
        self.bottom - self.top
    }
    pub fn empty(&self) -> bool {
        self.width() == 0 || self.height() == 0
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct SYSTEMTIME {
    pub year: u16,
    pub month: u16,
    pub day_of_week: u16,
    pub day: u16,
    pub hour: u16,
    pub minute: u16,
    pub second: u16,
    pub milliseconds: u16,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct GUID {
    pub data1: u32,
    pub data2: u16,
    pub data3: u16,
    pub data4: [u8; 8],
}

impl GUID {
    pub const fn new(data1: u32, data2: u16, data3: u16, data4: [u8; 8]) -> GUID {
        GUID {
            data1,
            data2,
            data3,
            data4,
        }
    }
}

// CLSID_CUIAutomation {FF48DBA4-60EF-4201-AA87-54103EEF594E}
pub const CLSID_CUIAUTOMATION: GUID = GUID::new(
    0xFF48DBA4,
    0x60EF,
    0x4201,
    [0xAA, 0x87, 0x54, 0x10, 0x3E, 0xEF, 0x59, 0x4E],
);
pub const IID_IUNKNOWN: GUID = GUID::new(
    0x00000000,
    0x0000,
    0x0000,
    [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
);
// IID_IUIAutomation {30CBE57D-D9D0-452A-AB13-7AC5AC4825EE} (UIAutomationClient.h:15122)
pub const IID_IUIAUTOMATION: GUID = GUID::new(
    0x30CBE57D,
    0xD9D0,
    0x452A,
    [0xAB, 0x13, 0x7A, 0xC5, 0xAC, 0x48, 0x25, 0xEE],
);

// BMP encoder CLSID {557CF400-1A04-11D3-9A73-0000F81EF32E}
pub const CLSID_BMP_ENCODER: GUID = GUID::new(
    0x557CF400,
    0x1A04,
    0x11D3,
    [0x9A, 0x73, 0x00, 0x00, 0xF8, 0x1E, 0xF3, 0x2E],
);

// PNG encoder CLSID {557CF406-1A04-11D3-9A73-0000F81EF32E}
pub const CLSID_PNG_ENCODER: GUID = GUID::new(
    0x557CF406,
    0x1A04,
    0x11D3,
    [0x9A, 0x73, 0x00, 0x00, 0xF8, 0x1E, 0xF3, 0x2E],
);

/// VARIANT used by IUIAutomation::CreatePropertyCondition (x64 layout, 24 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct VARIANT {
    pub vt: u16,
    pub r1: u16,
    pub r2: u16,
    pub r3: u16,
    pub data: [u64; 2],
}

pub const VT_EMPTY: u16 = 0;
pub const VT_I4: u16 = 3;
pub const VT_BSTR: u16 = 8;
pub const VT_BOOL: u16 = 11;
pub const VT_UNKNOWN: u16 = 13;

impl VARIANT {
    pub const fn empty() -> VARIANT {
        VARIANT {
            vt: VT_EMPTY,
            r1: 0,
            r2: 0,
            r3: 0,
            data: [0, 0],
        }
    }
    pub fn i4(value: i32) -> VARIANT {
        let mut v = VARIANT::empty();
        v.vt = VT_I4;
        v.data[0] = value as i64 as u64;
        v
    }
    /// Takes ownership of the BSTR pointer (the caller must not free it afterwards).
    pub fn bstr(ptr: *mut u16) -> VARIANT {
        let mut v = VARIANT::empty();
        v.vt = VT_BSTR;
        v.data[0] = ptr as u64;
        v
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct KEYBDINPUT {
    pub wVk: u16,
    pub wScan: u16,
    pub dwFlags: u32,
    pub time: u32,
    pub dwExtraInfo: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct MOUSEINPUT {
    pub dx: i32,
    pub dy: i32,
    pub mouseData: u32,
    pub dwFlags: u32,
    pub time: u32,
    pub dwExtraInfo: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub union INPUTUNION {
    pub ki: KEYBDINPUT,
    pub mi: MOUSEINPUT,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct INPUT {
    pub typ: u32,
    pub u: INPUTUNION,
}

pub const INPUT_MOUSE: u32 = 0;
pub const INPUT_KEYBOARD: u32 = 1;

pub const KEYEVENTF_EXTENDEDKEY: u32 = 0x0001;
pub const KEYEVENTF_KEYUP: u32 = 0x0002;
pub const KEYEVENTF_UNICODE: u32 = 0x0004;

pub const MOUSEEVENTF_LEFTDOWN: u32 = 0x0002;
pub const MOUSEEVENTF_LEFTUP: u32 = 0x0004;
pub const MOUSEEVENTF_ABSOLUTE: u32 = 0x8000;

pub const SW_SHOWNORMAL: i32 = 1;
pub const SW_SHOW: i32 = 5;
pub const SW_RESTORE: i32 = 9;

pub const GA_ROOT: u32 = 2;

pub const SM_CXSCREEN: i32 = 0;
pub const SM_CYSCREEN: i32 = 1;

pub const DESKTOP_ALL_ACCESS: u32 = 0x1FF;

pub const CF_TEXT: u32 = 1;
pub const CF_DIB: u32 = 8;
pub const CF_UNICODETEXT: u32 = 13;
pub const CF_HDROP: u32 = 15;

pub const GMEM_MOVEABLE: u32 = 0x0002;

// Virtual key codes used by the key interpreter / SendKeys port.
pub const VK_LBUTTON: u8 = 0x01;
pub const VK_RBUTTON: u8 = 0x02;
pub const VK_CANCEL: u8 = 0x03;
pub const VK_MBUTTON: u8 = 0x04;
pub const VK_BACK: u8 = 0x08;
pub const VK_TAB: u8 = 0x09;
pub const VK_CLEAR: u8 = 0x0C;
pub const VK_RETURN: u8 = 0x0D;
pub const VK_SHIFT: u8 = 0x10;
pub const VK_CONTROL: u8 = 0x11;
pub const VK_MENU: u8 = 0x12;
pub const VK_PAUSE: u8 = 0x13;
pub const VK_CAPITAL: u8 = 0x14;
pub const VK_ESCAPE: u8 = 0x1B;
pub const VK_SPACE: u8 = 0x20;
pub const VK_PRIOR: u8 = 0x21;
pub const VK_NEXT: u8 = 0x22;
pub const VK_END: u8 = 0x23;
pub const VK_HOME: u8 = 0x24;
pub const VK_LEFT: u8 = 0x25;
pub const VK_UP: u8 = 0x26;
pub const VK_RIGHT: u8 = 0x27;
pub const VK_DOWN: u8 = 0x28;
pub const VK_SELECT: u8 = 0x29;
pub const VK_PRINT: u8 = 0x2A;
pub const VK_EXECUTE: u8 = 0x2B;
pub const VK_SNAPSHOT: u8 = 0x2C;
pub const VK_INSERT: u8 = 0x2D;
pub const VK_DELETE: u8 = 0x2E;
pub const VK_HELP: u8 = 0x2F;
pub const VK_LWIN: u8 = 0x5B;
pub const VK_RWIN: u8 = 0x5C;
pub const VK_APPS: u8 = 0x5D;
pub const VK_SLEEP: u8 = 0x5F;
pub const VK_MULTIPLY: u8 = 0x6A;
pub const VK_ADD: u8 = 0x6B;
pub const VK_SEPARATOR: u8 = 0x6C;
pub const VK_SUBTRACT: u8 = 0x6D;
pub const VK_DECIMAL: u8 = 0x6E;
pub const VK_DIVIDE: u8 = 0x6F;
pub const VK_NUMLOCK: u8 = 0x90;
pub const VK_SCROLL: u8 = 0x91;
pub const VK_LSHIFT: u8 = 0xA0;
pub const VK_RSHIFT: u8 = 0xA1;
pub const VK_LCONTROL: u8 = 0xA2;
pub const VK_RCONTROL: u8 = 0xA3;
pub const VK_LMENU: u8 = 0xA4;
pub const VK_RMENU: u8 = 0xA5;
pub const VK_OEM_1: u8 = 0xBA;
pub const VK_OEM_PLUS: u8 = 0xBB;
pub const VK_OEM_COMMA: u8 = 0xBC;
pub const VK_OEM_MINUS: u8 = 0xBD;
pub const VK_OEM_PERIOD: u8 = 0xBE;
pub const VK_OEM_2: u8 = 0xBF;
pub const VK_OEM_3: u8 = 0xC0;
pub const VK_OEM_4: u8 = 0xDB;
pub const VK_OEM_5: u8 = 0xDC;
pub const VK_OEM_6: u8 = 0xDD;
pub const VK_OEM_7: u8 = 0xDE;

// ---------------------------------------------------------------------------
// user32
// ---------------------------------------------------------------------------
#[cfg_attr(windows, link(name = "user32"))]
extern "system" {
    pub fn GetCursorPos(point: *mut POINT) -> BOOL;
    pub fn SetCursorPos(x: i32, y: i32) -> BOOL;
    pub fn ClipCursor(rect: *const RECT) -> BOOL;
    pub fn BlockInput(block: BOOL) -> BOOL;
    pub fn mouse_event(flags: u32, dx: u32, dy: u32, data: u32, extra: usize);
    pub fn keybd_event(vk: u8, scan: u8, flags: u32, extra: usize);
    pub fn SendInput(count: u32, inputs: *const INPUT, size: i32) -> u32;
    pub fn MapVirtualKeyA(code: u32, map_type: u32) -> u32;
    pub fn SetForegroundWindow(hwnd: HWND) -> BOOL;
    pub fn GetForegroundWindow() -> HWND;
    pub fn IsIconic(hwnd: HWND) -> BOOL;
    pub fn IsWindow(hwnd: HWND) -> BOOL;
    pub fn IsWindowVisible(hwnd: HWND) -> BOOL;
    pub fn ShowWindow(hwnd: HWND, cmd: i32) -> BOOL;
    pub fn GetAncestor(hwnd: HWND, flags: u32) -> HWND;
    pub fn GetWindowThreadProcessId(hwnd: HWND, pid: *mut u32) -> u32;
    pub fn AttachThreadInput(id_attach: u32, id_attach_to: u32, attach: BOOL) -> BOOL;
    pub fn BringWindowToTop(hwnd: HWND) -> BOOL;
    pub fn SwitchToThisWindow(hwnd: HWND, alt_tab: BOOL);
    pub fn GetSystemMetrics(index: i32) -> i32;
    pub fn SetProcessDPIAware() -> BOOL;
    // DPI_AWARENESS_CONTEXT is a HANDLE; pass -4 for PER_MONITOR_AWARE_V2.
    pub fn SetProcessDpiAwarenessContext(context: isize) -> BOOL;
    pub fn OpenDesktopW(name: LPCWSTR, flags: u32, inherit: BOOL, access: u32) -> HDESK;
    pub fn SetThreadDesktop(desktop: HDESK) -> BOOL;
    pub fn CloseDesktop(desktop: HDESK) -> BOOL;
    pub fn GetThreadDesktop(thread_id: u32) -> HDESK;
    pub fn OpenClipboard(hwnd: HWND) -> BOOL;
    pub fn CloseClipboard() -> BOOL;
    pub fn EmptyClipboard() -> BOOL;
    pub fn SetClipboardData(format: u32, mem: HANDLE) -> HANDLE;
    pub fn GetClipboardData(format: u32) -> HANDLE;
    pub fn IsClipboardFormatAvailable(format: u32) -> BOOL;
    pub fn GetClipboardSequenceNumber() -> u32;
    pub fn MessageBoxW(hwnd: HWND, text: LPCWSTR, caption: LPCWSTR, typ: u32) -> i32;
}

// ---------------------------------------------------------------------------
// kernel32
// ---------------------------------------------------------------------------
#[cfg_attr(windows, link(name = "kernel32"))]
extern "system" {
    pub fn Sleep(ms: u32);
    pub fn SetConsoleOutputCP(cp: UINT) -> BOOL;
    pub fn SetConsoleCP(cp: UINT) -> BOOL;
    pub fn GetCurrentThreadId() -> u32;
    pub fn GetLastError() -> u32;
    pub fn GetLogicalDrives() -> u32;
    pub fn GetTickCount64() -> u64;
    pub fn GetLocalTime(time: *mut SYSTEMTIME);
    pub fn GetTempPathW(len: u32, buffer: *mut u16) -> u32;
    pub fn GlobalAlloc(flags: u32, bytes: usize) -> HANDLE;
    pub fn GlobalLock(mem: HANDLE) -> *mut c_void;
    pub fn GlobalUnlock(mem: HANDLE) -> BOOL;
    pub fn GlobalFree(mem: HANDLE) -> HANDLE;
    pub fn GlobalSize(mem: HANDLE) -> usize;
    pub fn LoadLibraryW(name: LPCWSTR) -> HMODULE;
    pub fn GetProcAddress(module: HMODULE, name: *const i8) -> *mut c_void;
    pub fn FreeLibrary(module: HMODULE) -> BOOL;
    pub fn OpenProcess(access: DWORD, inherit: BOOL, pid: DWORD) -> HANDLE;
    pub fn CreateToolhelp32Snapshot(flags: DWORD, pid: DWORD) -> HANDLE;
    pub fn Process32FirstW(snapshot: HANDLE, entry: *mut PROCESSENTRY32W) -> BOOL;
    pub fn Process32NextW(snapshot: HANDLE, entry: *mut PROCESSENTRY32W) -> BOOL;
    pub fn VirtualQueryEx(
        process: HANDLE,
        address: usize,
        buffer: *mut MEMORY_BASIC_INFORMATION,
        length: usize,
    ) -> usize;
    pub fn ReadProcessMemory(
        process: HANDLE,
        base: *const u8,
        buffer: *mut u8,
        size: usize,
        read: *mut usize,
    ) -> BOOL;
    pub fn QueryFullProcessImageNameW(
        process: HANDLE,
        flags: DWORD,
        buffer: *mut u16,
        size: *mut u32,
    ) -> BOOL;
}

// ---------------------------------------------------------------------------
// advapi32 (installation path discovery)
// ---------------------------------------------------------------------------
#[cfg_attr(windows, link(name = "advapi32"))]
extern "system" {
    pub fn RegOpenKeyExW(
        key: HKEY,
        sub_key: LPCWSTR,
        options: u32,
        desired: u32,
        result: *mut HKEY,
    ) -> i32;
    pub fn RegQueryValueExW(
        key: HKEY,
        value_name: LPCWSTR,
        reserved: *mut u32,
        kind: *mut u32,
        data: *mut u8,
        size: *mut u32,
    ) -> i32;
    pub fn RegCloseKey(key: HKEY) -> i32;
}

// ---------------------------------------------------------------------------
// ole32 / oleaut32
// ---------------------------------------------------------------------------
#[cfg_attr(windows, link(name = "ole32"))]
extern "system" {
    pub fn CoInitializeEx(reserved: *mut c_void, mode: u32) -> i32;
    pub fn CoUninitialize();
    pub fn CoCreateInstance(
        clsid: *const GUID,
        outer: *mut c_void,
        context: u32,
        iid: *const GUID,
        out: *mut *mut c_void,
    ) -> i32;
    pub fn CoTaskMemFree(ptr: *mut c_void);
}

#[cfg_attr(windows, link(name = "oleaut32"))]
extern "system" {
    pub fn SysAllocString(src: *const u16) -> *mut u16;
    pub fn SysFreeString(src: *mut u16);
    pub fn SysStringLen(src: *const u16) -> u32;
}

// ---------------------------------------------------------------------------
// ws2_32 (HTTP server)
// ---------------------------------------------------------------------------
#[repr(C)]
#[derive(Clone, Copy)]
pub struct SOCKADDR_IN {
    pub sin_family: i16,
    pub sin_port: u16,
    pub sin_addr: u32,
    pub sin_zero: [u8; 8],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WSADATA {
    pub opaque: [u8; 400],
    pub align: u64,
}

pub const AF_INET: i32 = 2;
pub const SOCK_STREAM: i32 = 1;
pub const IPPROTO_TCP: i32 = 6;
pub const SOL_SOCKET: i32 = 0xFFFF;
pub const SO_REUSEADDR: i32 = 0x0004;
pub const INVALID_SOCKET: SOCKET = usize::MAX;
pub const SOCKET_ERROR: i32 = -1;

#[cfg_attr(windows, link(name = "ws2_32"))]
extern "system" {
    pub fn WSAStartup(version: u16, data: *mut WSADATA) -> i32;
    pub fn WSACleanup() -> i32;
    pub fn WSAGetLastError() -> i32;
    pub fn socket(af: i32, typ: i32, protocol: i32) -> SOCKET;
    pub fn bind(s: SOCKET, name: *const SOCKADDR_IN, len: i32) -> i32;
    pub fn listen(s: SOCKET, backlog: i32) -> i32;
    pub fn accept(s: SOCKET, name: *mut SOCKADDR_IN, len: *mut i32) -> SOCKET;
    pub fn recv(s: SOCKET, buffer: *mut u8, len: i32, flags: i32) -> i32;
    pub fn send(s: SOCKET, buffer: *const u8, len: i32, flags: i32) -> i32;
    pub fn setsockopt(s: SOCKET, level: i32, name: i32, value: *const u8, len: i32) -> i32;
    pub fn closesocket(s: SOCKET) -> i32;
}

// ---------------------------------------------------------------------------
// winhttp (outbound HTTPS)
// ---------------------------------------------------------------------------
pub const WINHTTP_ACCESS_TYPE_DEFAULT_PROXY: u32 = 0;
pub const WINHTTP_FLAG_BYPASS_PROXY_CACHE: u32 = 0x00000100;
pub const WINHTTP_FLAG_SECURE: u32 = 0x00800000;
pub const WINHTTP_FLAG_REFRESH: u32 = 0x00000100;
pub const WINHTTP_QUERY_STATUS_CODE: u32 = 19;
pub const WINHTTP_QUERY_RAW_HEADERS_CRLF: u32 = 22;
pub const WINHTTP_QUERY_FLAG_NUMBER: u32 = 0x20000000;
pub const WINHTTP_OPTION_REDIRECT_POLICY: u32 = 88;
pub const WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS: u32 = 0;

#[cfg_attr(windows, link(name = "winhttp"))]
extern "system" {
    pub fn WinHttpOpen(
        agent: LPCWSTR,
        access_type: u32,
        proxy: LPCWSTR,
        bypass: LPCWSTR,
        flags: u32,
    ) -> HINTERNET;
    pub fn WinHttpConnect(
        session: HINTERNET,
        server: LPCWSTR,
        port: u16,
        reserved: u32,
    ) -> HINTERNET;
    pub fn WinHttpOpenRequest(
        connect: HINTERNET,
        verb: LPCWSTR,
        object: LPCWSTR,
        version: LPCWSTR,
        referrer: LPCWSTR,
        accept_types: *const LPCWSTR,
        flags: u32,
    ) -> HINTERNET;
    pub fn WinHttpSendRequest(
        request: HINTERNET,
        headers: LPCWSTR,
        headers_len: u32,
        optional: *mut c_void,
        optional_len: u32,
        total_len: u32,
        context: usize,
    ) -> BOOL;
    pub fn WinHttpReceiveResponse(request: HINTERNET, reserved: *mut c_void) -> BOOL;
    pub fn WinHttpQueryHeaders(
        request: HINTERNET,
        info_level: u32,
        name: LPCWSTR,
        buffer: *mut c_void,
        buffer_len: *mut u32,
        index: *mut u32,
    ) -> BOOL;
    pub fn WinHttpReadData(
        request: HINTERNET,
        buffer: *mut c_void,
        to_read: u32,
        read: *mut u32,
    ) -> BOOL;
    pub fn WinHttpSetTimeouts(
        handle: HINTERNET,
        resolve: i32,
        connect: i32,
        send: i32,
        receive: i32,
    ) -> BOOL;
    pub fn WinHttpSetOption(handle: HINTERNET, option: u32, buffer: *mut c_void, len: u32) -> BOOL;
    pub fn WinHttpQueryDataAvailable(handle: HINTERNET, len: *mut u32) -> BOOL;
    pub fn WinHttpCloseHandle(handle: HINTERNET) -> BOOL;
}

// ---------------------------------------------------------------------------
// gdiplus (image decode -> BMP bytes for the clipboard)
// ---------------------------------------------------------------------------
#[repr(C)]
#[derive(Clone, Copy)]
pub struct GdiplusStartupInput {
    pub version: u32,
    pub callback: *mut c_void,
    pub suppress_background_thread: BOOL,
    pub suppress_external_codecs: BOOL,
}

pub const PIXEL_FORMAT_24BPP_RGB: i32 = 0x00021808;
/// 32bpp with the alpha channel ignored (screen captures come back with 0 alpha).
pub const PIXEL_FORMAT_32BPP_RGB: i32 = 0x000D200B;

#[cfg_attr(windows, link(name = "gdiplus"))]
extern "system" {
    pub fn GdiplusStartup(
        token: *mut usize,
        input: *const GdiplusStartupInput,
        output: *mut c_void,
    ) -> i32;
    pub fn GdiplusShutdown(token: usize);
    pub fn GdipCreateBitmapFromFile(filename: *const u16, bitmap: *mut *mut c_void) -> i32;
    pub fn GdipCloneBitmapAreaI(
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        format: i32,
        bitmap: *mut c_void,
        clone: *mut *mut c_void,
    ) -> i32;
    pub fn GdipSaveImageToFile(
        image: *mut c_void,
        filename: *const u16,
        clsid_encoder: *const GUID,
        encoder_params: *const c_void,
    ) -> i32;
    pub fn GdipCreateBitmapFromScan0(
        width: i32,
        height: i32,
        stride: i32,
        format: i32,
        scan0: *mut u8,
        bitmap: *mut *mut c_void,
    ) -> i32;
    pub fn GdipDisposeImage(image: *mut c_void) -> i32;
    pub fn GdipGetImageWidth(image: *mut c_void, width: *mut u32) -> i32;
    pub fn GdipGetImageHeight(image: *mut c_void, height: *mut u32) -> i32;
}

// ---------------------------------------------------------------------------
// helpers
// ---------------------------------------------------------------------------

/// UTF-16 + NUL terminator.
pub fn wide(s: &str) -> Vec<u16> {
    let mut v: Vec<u16> = s.encode_utf16().collect();
    v.push(0);
    v
}

pub fn from_wide(ptr: *const u16) -> String {
    if ptr.is_null() {
        return String::new();
    }
    unsafe {
        let mut len = 0usize;
        while *ptr.add(len) != 0 {
            len += 1;
            if len > 4_000_000 {
                break;
            }
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len))
    }
}

pub fn bstr(s: &str) -> *mut u16 {
    let w = wide(s);
    unsafe { SysAllocString(w.as_ptr()) }
}

pub fn free_bstr(ptr: *mut u16) {
    if !ptr.is_null() {
        unsafe { SysFreeString(ptr) };
    }
}

pub fn last_error() -> u32 {
    unsafe { GetLastError() }
}

pub fn get_cursor_pos() -> Option<POINT> {
    let mut pt = POINT::default();
    let ok = unsafe { GetCursorPos(&mut pt) };
    if ok != 0 {
        Some(pt)
    } else {
        None
    }
}

pub fn set_cursor_pos(x: i32, y: i32) -> bool {
    unsafe { SetCursorPos(x, y) != 0 }
}

pub fn clip_cursor(rect: Option<&RECT>) -> bool {
    let ptr = match rect {
        Some(r) => r as *const RECT,
        None => std::ptr::null(),
    };
    unsafe { ClipCursor(ptr) != 0 }
}

pub fn block_input(block: bool) -> bool {
    unsafe { BlockInput(if block { 1 } else { 0 }) != 0 }
}

pub fn screen_size() -> (i32, i32) {
    unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) }
}

pub fn is_window(hwnd: HWND) -> bool {
    hwnd != 0 && unsafe { IsWindow(hwnd) != 0 }
}

pub fn window_pid(hwnd: HWND) -> u32 {
    let mut pid: u32 = 0;
    unsafe {
        GetWindowThreadProcessId(hwnd, &mut pid);
    }
    pid
}

pub fn foreground_window() -> HWND {
    unsafe { GetForegroundWindow() }
}

pub fn set_foreground_window(hwnd: HWND) -> bool {
    unsafe { SetForegroundWindow(hwnd) != 0 }
}

/// Python uiautomation Control.SetActive() equivalent.
/// Foreground activation that also works when the caller is not the
/// foreground process (SetForegroundWindow alone is refused by the foreground
/// lock, which would send every later keystroke to the wrong window).
/// 窗口是否处于最小化状态。最小化窗口的 GetWindowRect / DWM 边框是 -32000 附近的
/// 占位值，读到它们不代表真实几何位置；视觉模式会先还原窗口再截图。
pub fn is_iconic(hwnd: HWND) -> bool {
    unsafe { IsIconic(hwnd) != 0 }
}

pub fn activate_window(hwnd: HWND) -> bool {
    if hwnd == 0 {
        return false;
    }
    unsafe {
        if IsIconic(hwnd) != 0 {
            ShowWindow(hwnd, SW_RESTORE);
        } else if IsWindowVisible(hwnd) == 0 {
            ShowWindow(hwnd, SW_SHOW);
        }
        if foreground_window() == hwnd {
            return true;
        }
        let current_thread = GetCurrentThreadId();
        let mut attempt = 0;
        while attempt < 6 {
            let foreground = GetForegroundWindow();
            let foreground_thread = if foreground != 0 {
                GetWindowThreadProcessId(foreground, std::ptr::null_mut())
            } else {
                0
            };
            let target_thread = GetWindowThreadProcessId(hwnd, std::ptr::null_mut());
            let mut attached_foreground = false;
            let mut attached_target = false;
            if foreground_thread != 0 && foreground_thread != current_thread {
                attached_foreground = AttachThreadInput(current_thread, foreground_thread, 1) != 0;
            }
            if target_thread != 0
                && target_thread != current_thread
                && target_thread != foreground_thread
            {
                attached_target = AttachThreadInput(current_thread, target_thread, 1) != 0;
            }
            BringWindowToTop(hwnd);
            SetForegroundWindow(hwnd);
            if attached_target {
                AttachThreadInput(current_thread, target_thread, 0);
            }
            if attached_foreground {
                AttachThreadInput(current_thread, foreground_thread, 0);
            }
            if foreground_window() == hwnd {
                return true;
            }
            // Last resort: a synthetic ALT press lifts the foreground lock for
            // the next SetForegroundWindow call.
            keybd_event(VK_MENU, 0, 0, 0);
            keybd_event(VK_MENU, 0, KEYEVENTF_KEYUP, 0);
            Sleep(30);
            SwitchToThisWindow(hwnd, 1);
            SetForegroundWindow(hwnd);
            if foreground_window() == hwnd {
                return true;
            }
            attempt += 1;
        }
        foreground_window() == hwnd
    }
}

pub fn is_top_level(hwnd: HWND) -> bool {
    hwnd != 0 && unsafe { GetAncestor(hwnd, GA_ROOT) == hwnd }
}

/// Send one unicode character through SendInput (KEYEVENTF_UNICODE down + up).
pub fn send_unicode_char(c: char) -> bool {
    let code = c as u32;
    let down = INPUT {
        typ: INPUT_KEYBOARD,
        u: INPUTUNION {
            ki: KEYBDINPUT {
                wVk: 0,
                wScan: code as u16,
                dwFlags: KEYEVENTF_UNICODE,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    let up = INPUT {
        typ: INPUT_KEYBOARD,
        u: INPUTUNION {
            ki: KEYBDINPUT {
                wVk: 0,
                wScan: code as u16,
                dwFlags: KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    let arr = [down, up];
    unsafe { SendInput(2, arr.as_ptr(), std::mem::size_of::<INPUT>() as i32) == 2 }
}

pub fn keybd_event_vk(vk: u8, scan: u8, flags: u32) {
    unsafe { keybd_event(vk, scan, flags, 0) };
}

pub fn map_virtual_key(code: u32) -> u32 {
    unsafe { MapVirtualKeyA(code, 0) }
}

pub fn click_at(x: i32, y: i32, wait_secs: f64) {
    let (w, h) = screen_size();
    let (w, h) = if w <= 0 || h <= 0 {
        (1920, 1080)
    } else {
        (w, h)
    };
    let nx = (x as i64 * 65535 / w as i64) as u32;
    let ny = (y as i64 * 65535 / h as i64) as u32;
    set_cursor_pos(x, y);
    unsafe { mouse_event(MOUSEEVENTF_LEFTDOWN | MOUSEEVENTF_ABSOLUTE, nx, ny, 0, 0) };
    crate::util::sleep(0.05);
    unsafe { mouse_event(MOUSEEVENTF_LEFTUP | MOUSEEVENTF_ABSOLUTE, nx, ny, 0, 0) };
    crate::util::sleep(wait_secs);
}

pub fn temp_dir() -> PathBuf {
    let mut buf = vec![0u16; 1024];
    let mut len = unsafe { GetTempPathW(buf.len() as u32, buf.as_mut_ptr()) };
    if len == 0 {
        return std::env::temp_dir();
    }
    // GetTempPathW returns the required buffer length (in TCHARs, including the
    // terminating NUL) when the buffer is too small, so retry with exactly that
    // size instead of slicing past the buffer we actually have.
    if len as usize > buf.len() {
        buf = vec![0u16; len as usize];
        len = unsafe { GetTempPathW(buf.len() as u32, buf.as_mut_ptr()) };
        if len == 0 || len as usize > buf.len() {
            return std::env::temp_dir();
        }
    }
    let s = String::from_utf16_lossy(&buf[..len as usize]);
    PathBuf::from(s)
}

/// Binds the calling thread to the interactive desktop "default" (cached handle).
pub fn attach_to_default_desktop() -> bool {
    static ONCE: std::sync::OnceLock<HDESK> = std::sync::OnceLock::new();
    let handle = *ONCE.get_or_init(|| {
        let name = wide("default");
        unsafe { OpenDesktopW(name.as_ptr(), 0, 0, DESKTOP_ALL_ACCESS) }
    });
    if handle == 0 {
        return false;
    }
    let attached = unsafe { SetThreadDesktop(handle) != 0 };
    if !attached {
        crate::log_warn!(
            "win",
            "SetThreadDesktop 默认桌面失败（error {}），后续点击/激活可能不在默认桌面",
            last_error()
        );
    }
    attached
}

// ERROR_ACCESS_DENIED: DPI awareness is already set (manifest or an earlier call).
const ERROR_ACCESS_DENIED: u32 = 5;

/// Best effort per-monitor-v2 DPI awareness (falls back to system DPI awareness).
///
/// Idempotent: only the first call talks to the OS, later calls just return the
/// cached result. Returns whether the process is DPI-aware afterwards.
pub fn enable_dpi_awareness() -> bool {
    static DPI_AWARE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *DPI_AWARE.get_or_init(|| unsafe {
        // DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2 == -4 (Windows 10 1607+).
        if SetProcessDpiAwarenessContext(-4) != 0 {
            return true;
        }
        // ERROR_ACCESS_DENIED means we were already made DPI-aware.
        if last_error() == ERROR_ACCESS_DENIED {
            return true;
        }
        // Vista+ fallback: system DPI awareness.
        SetProcessDPIAware() != 0
    })
}

pub fn set_console_utf8() {
    unsafe {
        SetConsoleOutputCP(65001);
        SetConsoleCP(65001);
    }
}

pub fn clipboard_open() -> bool {
    unsafe { OpenClipboard(0) != 0 }
}

pub fn clipboard_close() {
    unsafe {
        CloseClipboard();
    }
}

pub fn clipboard_empty() -> bool {
    unsafe { EmptyClipboard() != 0 }
}

/// Allocates a moveable global memory block and copies the bytes into it.
pub fn global_alloc_copy(bytes: &[u8]) -> Option<HANDLE> {
    unsafe {
        let mem = GlobalAlloc(GMEM_MOVEABLE, bytes.len());
        if mem.is_null() {
            return None;
        }
        let dst = GlobalLock(mem);
        if dst.is_null() {
            GlobalFree(mem);
            return None;
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst as *mut u8, bytes.len());
        GlobalUnlock(mem);
        Some(mem)
    }
}

pub fn global_read(mem: HANDLE) -> Vec<u8> {
    unsafe {
        if mem.is_null() {
            return Vec::new();
        }
        let size = GlobalSize(mem);
        let ptr = GlobalLock(mem);
        if ptr.is_null() {
            return Vec::new();
        }
        let out = std::slice::from_raw_parts(ptr as *const u8, size).to_vec();
        GlobalUnlock(mem);
        out
    }
}

pub fn local_time() -> SYSTEMTIME {
    let mut st = SYSTEMTIME::default();
    unsafe { GetLocalTime(&mut st) };
    st
}

pub fn tick_ms() -> u64 {
    unsafe { GetTickCount64() }
}

// ---------------------------------------------------------------------------
// kernel32: job objects and console control (service lifecycle)
// ---------------------------------------------------------------------------
pub const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x00002000;
pub const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS: i32 = 9;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct IO_COUNTERS {
    pub read_operation_count: u64,
    pub write_operation_count: u64,
    pub other_operation_count: u64,
    pub read_transfer_count: u64,
    pub write_transfer_count: u64,
    pub other_transfer_count: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct JOBOBJECT_BASIC_LIMIT_INFORMATION {
    pub per_process_user_time_limit: i64,
    pub per_job_user_time_limit: i64,
    pub limit_flags: u32,
    pub minimum_working_set_size: usize,
    pub maximum_working_set_size: usize,
    pub active_process_limit: u32,
    pub affinity: usize,
    pub priority_class: u32,
    pub scheduling_class: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct JOBOBJECT_EXTENDED_LIMIT_INFORMATION {
    pub basic_limit_information: JOBOBJECT_BASIC_LIMIT_INFORMATION,
    pub io_info: IO_COUNTERS,
    pub process_memory_limit: usize,
    pub job_memory_limit: usize,
    pub peak_process_memory_used: usize,
    pub peak_job_memory_used: usize,
}

#[cfg_attr(windows, link(name = "kernel32"))]
extern "system" {
    pub fn CloseHandle(object: HANDLE) -> BOOL;
    /// 跨进程命名互斥量：MCP / serve / send 三个入口共用一把发送锁。
    pub fn CreateMutexW(attributes: *mut c_void, initial_owner: BOOL, name: LPCWSTR) -> HANDLE;
    pub fn WaitForSingleObject(handle: HANDLE, milliseconds: u32) -> u32;
    pub fn ReleaseMutex(mutex: HANDLE) -> BOOL;
    pub fn CreateJobObjectW(attributes: *mut c_void, name: LPCWSTR) -> HANDLE;
    pub fn SetInformationJobObject(
        job: HANDLE,
        info_class: i32,
        info: *mut c_void,
        info_len: u32,
    ) -> BOOL;
    pub fn AssignProcessToJobObject(job: HANDLE, process: HANDLE) -> BOOL;
    pub fn SetConsoleCtrlHandler(
        handler: Option<unsafe extern "system" fn(u32) -> BOOL>,
        add: BOOL,
    ) -> BOOL;
}

/// Creates a job object that kills every assigned process when the last job
/// handle closes (i.e. when this process exits, however it exits).
pub fn create_kill_on_close_job() -> Option<HANDLE> {
    unsafe {
        let job = CreateJobObjectW(std::ptr::null_mut(), std::ptr::null());
        if job.is_null() {
            return None;
        }
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.basic_limit_information.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let ok = SetInformationJobObject(
            job,
            JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS,
            &mut info as *mut JOBOBJECT_EXTENDED_LIMIT_INFORMATION as *mut c_void,
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        );
        if ok == 0 {
            CloseHandle(job);
            return None;
        }
        Some(job)
    }
}

pub fn assign_process_to_job(job: HANDLE, process: HANDLE) -> bool {
    unsafe { AssignProcessToJobObject(job, process) != 0 }
}

pub fn close_handle(handle: HANDLE) {
    if !handle.is_null() {
        unsafe {
            CloseHandle(handle);
        }
    }
}

pub const CTRL_C_EVENT: u32 = 0;
pub const CTRL_BREAK_EVENT: u32 = 1;
pub const CTRL_CLOSE_EVENT: u32 = 2;
pub const CTRL_LOGOFF_EVENT: u32 = 5;
pub const CTRL_SHUTDOWN_EVENT: u32 = 6;

/// Installs a console control handler that exits the process on Ctrl+C /
/// Ctrl+Break / console close. The monitor child (when started) is assigned to
/// a kill-on-close job object, so it never survives the service process.
pub fn install_ctrl_handler() -> bool {
    unsafe extern "system" fn handler(ctrl_type: u32) -> BOOL {
        if ctrl_type == CTRL_C_EVENT
            || ctrl_type == CTRL_BREAK_EVENT
            || ctrl_type == CTRL_CLOSE_EVENT
            || ctrl_type == CTRL_SHUTDOWN_EVENT
            || ctrl_type == CTRL_LOGOFF_EVENT
        {
            crate::log_info!("app", "收到控制台中断信号，正在退出...");
            std::process::exit(0);
        }
        0
    }
    unsafe { SetConsoleCtrlHandler(Some(handler), TRUE) != 0 }
}

// ---------------------------------------------------------------------------
// bcrypt: cryptographic random bytes for token bootstrap
// ---------------------------------------------------------------------------
pub const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 0x00000002;

#[cfg_attr(windows, link(name = "bcrypt"))]
extern "system" {
    pub fn BCryptGenRandom(algorithm: HANDLE, buffer: *mut u8, buffer_len: u32, flags: u32) -> i32;
}

/// Fills the buffer with cryptographically secure random bytes.
pub fn random_bytes(buffer: &mut [u8]) -> bool {
    if buffer.is_empty() {
        return true;
    }
    unsafe {
        BCryptGenRandom(
            std::ptr::null_mut(),
            buffer.as_mut_ptr(),
            buffer.len() as u32,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        ) >= 0
    }
}

// ---------------------------------------------------------------------------
// window enumeration + screen capture (visual RPA fallback, OCR input)
// ---------------------------------------------------------------------------

/// DWMWA_EXTENDED_FRAME_BOUNDS: visible window bounds without the invisible
/// DWM resize border (plain GetWindowRect adds ~7px of shadow on Win10/11).
pub const DWMWA_EXTENDED_FRAME_BOUNDS: u32 = 9;
pub const SRCCOPY: u32 = 0x00CC0020;
pub const DIB_RGB_COLORS: u32 = 0;
pub const BI_RGB: u32 = 0;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct BITMAPINFOHEADER {
    pub biSize: u32,
    pub biWidth: i32,
    pub biHeight: i32,
    pub biPlanes: u16,
    pub biBitCount: u16,
    pub biCompression: u32,
    pub biSizeImage: u32,
    pub biXPelsPerMeter: i32,
    pub biYPelsPerMeter: i32,
    pub biClrUsed: u32,
    pub biClrImportant: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct RGBQUAD {
    pub rgbBlue: u8,
    pub rgbGreen: u8,
    pub rgbRed: u8,
    pub rgbReserved: u8,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct BITMAPINFO {
    pub bmiHeader: BITMAPINFOHEADER,
    pub bmiColors: [RGBQUAD; 1],
}

pub type WNDENUMPROC = Option<unsafe extern "system" fn(hwnd: HWND, lparam: isize) -> BOOL>;

#[cfg_attr(windows, link(name = "user32"))]
extern "system" {
    pub fn GetWindowRect(hwnd: HWND, rect: *mut RECT) -> BOOL;
    pub fn GetDC(hwnd: HWND) -> HDC;
    pub fn ReleaseDC(hwnd: HWND, dc: HDC) -> i32;
    pub fn GetClassNameW(hwnd: HWND, buf: *mut u16, max: i32) -> i32;
    pub fn GetWindowTextW(hwnd: HWND, buf: *mut u16, max: i32) -> i32;
    pub fn EnumWindows(cb: WNDENUMPROC, lparam: isize) -> BOOL;
}

#[cfg_attr(windows, link(name = "dwmapi"))]
extern "system" {
    pub fn DwmGetWindowAttribute(hwnd: HWND, attr: u32, value: *mut c_void, size: u32) -> i32;
}

#[cfg_attr(windows, link(name = "gdi32"))]
extern "system" {
    pub fn CreateCompatibleDC(dc: HDC) -> HDC;
    pub fn CreateCompatibleBitmap(dc: HDC, width: i32, height: i32) -> HBITMAP;
    pub fn SelectObject(dc: HDC, obj: HGDIOBJ) -> HGDIOBJ;
    pub fn DeleteObject(obj: HGDIOBJ) -> BOOL;
    pub fn DeleteDC(dc: HDC) -> BOOL;
    pub fn BitBlt(
        dst: HDC,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        src: HDC,
        sx: i32,
        sy: i32,
        rop: u32,
    ) -> BOOL;
    pub fn GetDIBits(
        dc: HDC,
        bitmap: HBITMAP,
        start: u32,
        lines: u32,
        bits: *mut c_void,
        info: *mut BITMAPINFO,
        usage: u32,
    ) -> i32;
}

fn read_window_string(hwnd: HWND, class_name: bool) -> String {
    let mut buf = vec![0u16; 512];
    let len = unsafe {
        if class_name {
            GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32)
        } else {
            GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32)
        }
    };
    if len <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..len as usize])
}

pub fn window_class_name(hwnd: HWND) -> String {
    read_window_string(hwnd, true)
}

pub fn window_text(hwnd: HWND) -> String {
    read_window_string(hwnd, false)
}

/// Visible window bounds in screen physical pixels.
pub fn window_rect(hwnd: HWND) -> Option<RECT> {
    let mut rect = RECT::default();
    let hr = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut rect as *mut RECT as *mut c_void,
            std::mem::size_of::<RECT>() as u32,
        )
    };
    if hr >= 0 && !rect.empty() {
        return Some(rect);
    }
    let ok = unsafe { GetWindowRect(hwnd, &mut rect) };
    if ok != 0 && !rect.empty() {
        Some(rect)
    } else {
        None
    }
}

struct WindowEntry {
    hwnd: HWND,
    class: String,
    title: String,
    visible: bool,
}

unsafe extern "system" fn enum_windows_cb(hwnd: HWND, lparam: isize) -> BOOL {
    let out = &mut *(lparam as *mut Vec<WindowEntry>);
    let class = window_class_name(hwnd);
    let title = window_text(hwnd);
    if title.is_empty() && class.is_empty() {
        return TRUE;
    }
    out.push(WindowEntry {
        hwnd,
        class,
        title,
        visible: IsWindowVisible(hwnd) != 0,
    });
    TRUE
}

/// 是否是可见窗口（视觉模式会先把隐藏的微信主窗口显示出来）。
pub fn is_window_visible(hwnd: HWND) -> bool {
    hwnd != 0 && unsafe { IsWindowVisible(hwnd) != 0 }
}

/// 所有顶层窗口句柄（EnumWindows 顺序）。纯 Win32，不碰 UI Automation，
/// 因此桌面控件树再大/有挂起窗口也不会把调用方拖死。
pub fn top_level_windows() -> Vec<HWND> {
    let mut list: Vec<HWND> = Vec::new();
    let ptr = &mut list as *mut Vec<HWND> as isize;
    unsafe {
        EnumWindows(Some(enum_window_handles_cb), ptr);
    }
    list
}

unsafe extern "system" fn enum_window_handles_cb(hwnd: HWND, lparam: isize) -> BOOL {
    let out = &mut *(lparam as *mut Vec<HWND>);
    out.push(hwnd);
    TRUE
}

/// 按「更像是微信主窗口」排序的候选顶层窗口句柄。
///
/// 调用方（`wechat::main_window_element`）直接用每个句柄 `Element::from_handle`，
/// 不再从桌面根元素 `FindFirst` —— 那会逐个读所有顶层窗口的属性，在别的机器上
/// 实测会卡死（`wechat_status` 首屏停在 UIA 探测）。
pub fn wechat_window_candidates() -> Vec<HWND> {
    let mut list: Vec<WindowEntry> = Vec::new();
    let ptr = &mut list as *mut Vec<WindowEntry> as isize;
    unsafe {
        EnumWindows(Some(enum_windows_cb), ptr);
    }
    let mut ranked: Vec<(u8, HWND)> = Vec::new();
    for entry in &list {
        let is_legacy_class =
            entry.class == "WeChatMainWndForPC" || entry.class == "mmui::MainWindow";
        let rank = if entry.visible && entry.class.starts_with("Qt") && entry.title == "微信" {
            6
        } else if entry.visible && is_legacy_class {
            5
        } else if entry.visible && entry.title == "微信" {
            4
        } else if entry.class.starts_with("Qt") && entry.title == "微信" {
            // 被最小化到托盘 / 被隐藏的主窗口：调用方会用 ShowWindow 唤醒它。
            // 注意 Qt51514QWindowToolSaveBits 之类的隐藏辅助窗口标题是 "Weixin"
            // 而不是 "微信"，所以这里不会误选。
            3
        } else if is_legacy_class {
            2
        } else if entry.title == "微信" && !entry.class.starts_with("Qt") {
            1
        } else {
            0
        };
        if rank > 0 {
            ranked.push((rank, entry.hwnd));
        }
    }
    // 稳定排序：同一优先档保持 EnumWindows 的枚举顺序，和旧实现一致。
    ranked.sort_by_key(|(rank, _)| std::cmp::Reverse(*rank));
    ranked.into_iter().map(|(_, hwnd)| hwnd).collect()
}

/// Locates the WeChat main window without UI Automation (WeChat 4.x with an
/// empty accessibility tree still exposes a normal top-level window).
pub fn find_wechat_window() -> Option<HWND> {
    wechat_window_candidates().into_iter().next()
}

/// Clicks at the current cursor position (the caller moves the cursor first).
pub fn click_here(wait_secs: f64) {
    unsafe {
        mouse_event(MOUSEEVENTF_LEFTDOWN, 0, 0, 0, 0);
        crate::util::sleep(0.05);
        mouse_event(MOUSEEVENTF_LEFTUP, 0, 0, 0, 0);
    }
    crate::util::sleep(wait_secs);
}

// ---------------------------------------------------------------------------
// dynamic loading, process paths and the registry (WeChat OCR discovery)
// ---------------------------------------------------------------------------

pub const HKEY_CURRENT_USER: HKEY = 0x8000_0001u32 as i32 as isize;
pub const KEY_READ: u32 = 0x0002_0019;
pub const REG_SZ: u32 = 1;
pub const REG_EXPAND_SZ: u32 = 2;
pub const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;

/// Loads a DLL by path. Callers keep the module for the whole process: the OCR
/// runtime keeps worker threads inside it, unloading it would crash.
pub fn load_library(path: &str) -> Option<HMODULE> {
    let name = wide(path);
    let module = unsafe { LoadLibraryW(name.as_ptr()) };
    if module == 0 {
        None
    } else {
        Some(module)
    }
}

/// Resolves one exported symbol by name.
pub fn proc_address(module: HMODULE, name: &str) -> *mut c_void {
    if module == 0 || name.is_empty() {
        return std::ptr::null_mut();
    }
    let mut bytes: Vec<u8> = name.as_bytes().to_vec();
    bytes.push(0);
    unsafe { GetProcAddress(module, bytes.as_ptr() as *const i8) }
}

/// Reads a REG_SZ / REG_EXPAND_SZ value below the given root key.
pub fn read_registry_string(root: HKEY, sub_key: &str, value_name: &str) -> Option<String> {
    let sub = wide(sub_key);
    let mut key: HKEY = 0;
    let opened = unsafe { RegOpenKeyExW(root, sub.as_ptr(), 0, KEY_READ, &mut key) };
    if opened != 0 || key == 0 {
        return None;
    }
    let name = wide(value_name);
    let mut kind: u32 = 0;
    let mut size: u32 = 0;
    let status = unsafe {
        RegQueryValueExW(
            key,
            name.as_ptr(),
            std::ptr::null_mut(),
            &mut kind,
            std::ptr::null_mut(),
            &mut size,
        )
    };
    let mut result = None;
    if status == 0 && size > 0 && size <= 65536 && (kind == REG_SZ || kind == REG_EXPAND_SZ) {
        let mut buffer = vec![0u8; size as usize];
        let mut written = size;
        let status = unsafe {
            RegQueryValueExW(
                key,
                name.as_ptr(),
                std::ptr::null_mut(),
                &mut kind,
                buffer.as_mut_ptr(),
                &mut written,
            )
        };
        if status == 0 {
            let units: Vec<u16> = buffer
                .chunks_exact(2)
                .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
                .take_while(|unit| *unit != 0)
                .collect();
            let text = String::from_utf16_lossy(&units).trim().to_string();
            if !text.is_empty() {
                result = Some(text);
            }
        }
    }
    unsafe {
        RegCloseKey(key);
    }
    result
}

/// Absolute image path of a running process (fallback for locating WeChat).
pub fn process_image_path(pid: u32) -> Option<PathBuf> {
    if pid == 0 {
        return None;
    }
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return None;
    }
    let mut buffer = vec![0u16; 1024];
    let mut size: u32 = buffer.len() as u32;
    let ok = unsafe { QueryFullProcessImageNameW(handle, 0, buffer.as_mut_ptr(), &mut size) };
    unsafe {
        CloseHandle(handle);
    }
    if ok == 0 || size == 0 {
        return None;
    }
    buffer.truncate(size as usize);
    let text = String::from_utf16_lossy(&buffer);
    if text.is_empty() {
        None
    } else {
        Some(PathBuf::from(text))
    }
}
