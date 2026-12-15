//! X11 最小运行时绑定（dlopen libX11 / libXtst）：窗口枚举、几何、前台确认、XTest 输入和 XGetImage。
//!
//! 只用于 X11 / XWayland；不链接 X11 头文件，不引入 crate 依赖。

use std::ffi::{c_char, c_int, c_long, c_uint, c_ulong, c_void, CStr, CString};
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::OnceLock;

use super::dl::DynamicLibrary;

type Display = c_void;
pub type XWindow = c_ulong;
type Atom = c_ulong;
type Bool = c_int;

const ALL_PLANES: c_ulong = !0u64;
const Z_PIXMAP: c_int = 2;
const IS_VIEWABLE: c_int = 2;
const ANY_PROPERTY_TYPE: Atom = 0;
const CLIENT_MESSAGE: c_int = 33;
const SUBSTRUCTURE_NOTIFY_MASK: c_long = 1 << 19;
const SUBSTRUCTURE_REDIRECT_MASK: c_long = 1 << 20;
const REVERT_TO_PARENT: c_int = 2;
const CURRENT_TIME: c_ulong = 0;

#[repr(C)]
struct XWindowAttributes {
    x: c_int,
    y: c_int,
    width: c_int,
    height: c_int,
    border_width: c_int,
    depth: c_int,
    visual: *mut c_void,
    root: XWindow,
    class: c_int,
    bit_gravity: c_int,
    win_gravity: c_int,
    backing_store: c_int,
    backing_planes: c_ulong,
    backing_pixel: c_ulong,
    save_under: Bool,
    colormap: c_ulong,
    map_installed: Bool,
    map_state: c_int,
    all_event_masks: c_long,
    your_event_masks: c_long,
    do_not_propagate_mask: c_long,
    override_redirect: Bool,
    screen: *mut c_void,
}

#[repr(C)]
struct XErrorEvent {
    kind: c_int,
    display: *mut Display,
    resourceid: c_ulong,
    serial: c_ulong,
    error_code: u8,
    request_code: u8,
    minor_code: u8,
}

#[repr(C)]
struct XClientMessageEvent {
    kind: c_int,
    serial: c_ulong,
    send_event: Bool,
    display: *mut Display,
    window: XWindow,
    message_type: Atom,
    format: c_int,
    data: [c_long; 5],
}

#[repr(C)]
struct XImageHeader {
    width: c_int,
    height: c_int,
    xoffset: c_int,
    format: c_int,
    data: *mut u8,
    byte_order: c_int,
    bitmap_unit: c_int,
    bitmap_bit_order: c_int,
    bitmap_pad: c_int,
    depth: c_int,
    bytes_per_line: c_int,
    bits_per_pixel: c_int,
    red_mask: c_ulong,
    green_mask: c_ulong,
    blue_mask: c_ulong,
}

static LAST_X_ERROR: AtomicI32 = AtomicI32::new(0);

unsafe extern "C" fn on_x_error(_display: *mut Display, event: *mut c_void) -> c_int {
    if !event.is_null() {
        let event = &*(event as *const XErrorEvent);
        LAST_X_ERROR.store(event.error_code as i32, Ordering::SeqCst);
    }
    0
}

struct X11Api {
    _x11: DynamicLibrary,
    open_display: unsafe extern "C" fn(*const c_char) -> *mut Display,
    close_display: unsafe extern "C" fn(*mut Display) -> c_int,
    default_screen: unsafe extern "C" fn(*mut Display) -> c_int,
    root_window: unsafe extern "C" fn(*mut Display, c_int) -> XWindow,
    screen_count: unsafe extern "C" fn(*mut Display) -> c_int,
    intern_atom: unsafe extern "C" fn(*mut Display, *const c_char, Bool) -> Atom,
    get_window_property: unsafe extern "C" fn(
        *mut Display,
        XWindow,
        Atom,
        c_long,
        c_long,
        Bool,
        Atom,
        *mut Atom,
        *mut c_int,
        *mut c_ulong,
        *mut c_ulong,
        *mut *mut u8,
    ) -> c_int,
    free: unsafe extern "C" fn(*mut c_void) -> c_int,
    query_tree: unsafe extern "C" fn(
        *mut Display,
        XWindow,
        *mut XWindow,
        *mut XWindow,
        *mut *mut XWindow,
        *mut c_uint,
    ) -> c_int,
    fetch_name: unsafe extern "C" fn(*mut Display, XWindow, *mut *mut c_char) -> c_int,
    get_geometry: unsafe extern "C" fn(
        *mut Display,
        XWindow,
        *mut XWindow,
        *mut c_int,
        *mut c_int,
        *mut c_uint,
        *mut c_uint,
        *mut c_uint,
        *mut c_uint,
    ) -> c_int,
    translate_coordinates: unsafe extern "C" fn(
        *mut Display,
        XWindow,
        XWindow,
        c_int,
        c_int,
        *mut c_int,
        *mut c_int,
        *mut XWindow,
    ) -> Bool,
    send_event: unsafe extern "C" fn(*mut Display, XWindow, Bool, c_long, *mut c_void) -> c_int,
    get_input_focus: unsafe extern "C" fn(*mut Display, *mut XWindow, *mut c_int) -> c_int,
    raise_window: unsafe extern "C" fn(*mut Display, XWindow) -> c_int,
    set_input_focus: unsafe extern "C" fn(*mut Display, XWindow, c_int, c_ulong) -> c_int,
    flush: unsafe extern "C" fn(*mut Display) -> c_int,
    sync: unsafe extern "C" fn(*mut Display, Bool) -> c_int,
    get_image: unsafe extern "C" fn(
        *mut Display,
        XWindow,
        c_int,
        c_int,
        c_uint,
        c_uint,
        c_ulong,
        c_int,
    ) -> *mut c_void,
    destroy_image: unsafe extern "C" fn(*mut c_void) -> c_int,
    string_to_keysym: unsafe extern "C" fn(*const c_char) -> c_ulong,
    keysym_to_keycode: unsafe extern "C" fn(*mut Display, c_ulong) -> u8,
    get_window_attributes:
        unsafe extern "C" fn(*mut Display, XWindow, *mut XWindowAttributes) -> c_int,
    set_error_handler: unsafe extern "C" fn(
        Option<unsafe extern "C" fn(*mut Display, *mut c_void) -> c_int>,
    ) -> *mut c_void,
}

unsafe impl Send for X11Api {}
unsafe impl Sync for X11Api {}

fn api() -> Result<&'static X11Api, String> {
    static API: OnceLock<Result<X11Api, String>> = OnceLock::new();
    let cached = API.get_or_init(|| {
        let lib = DynamicLibrary::open("libX11.so.6")
            .map_err(|err| format!("{}（Ubuntu 可安装: sudo apt install libx11-6）", err))?;
        let a = X11Api {
            open_display: unsafe { lib.symbol("XOpenDisplay")? },
            close_display: unsafe { lib.symbol("XCloseDisplay")? },
            default_screen: unsafe { lib.symbol("XDefaultScreen")? },
            root_window: unsafe { lib.symbol("XRootWindow")? },
            screen_count: unsafe { lib.symbol("XScreenCount")? },
            intern_atom: unsafe { lib.symbol("XInternAtom")? },
            get_window_property: unsafe { lib.symbol("XGetWindowProperty")? },
            free: unsafe { lib.symbol("XFree")? },
            query_tree: unsafe { lib.symbol("XQueryTree")? },
            fetch_name: unsafe { lib.symbol("XFetchName")? },
            get_geometry: unsafe { lib.symbol("XGetGeometry")? },
            translate_coordinates: unsafe { lib.symbol("XTranslateCoordinates")? },
            send_event: unsafe { lib.symbol("XSendEvent")? },
            get_input_focus: unsafe { lib.symbol("XGetInputFocus")? },
            raise_window: unsafe { lib.symbol("XRaiseWindow")? },
            set_input_focus: unsafe { lib.symbol("XSetInputFocus")? },
            flush: unsafe { lib.symbol("XFlush")? },
            sync: unsafe { lib.symbol("XSync")? },
            get_image: unsafe { lib.symbol("XGetImage")? },
            destroy_image: unsafe { lib.symbol("XDestroyImage")? },
            string_to_keysym: unsafe { lib.symbol("XStringToKeysym")? },
            keysym_to_keycode: unsafe { lib.symbol("XKeysymToKeycode")? },
            get_window_attributes: unsafe { lib.symbol("XGetWindowAttributes")? },
            set_error_handler: unsafe { lib.symbol("XSetErrorHandler")? },
            _x11: lib,
        };
        // 默认 X 错误处理会直接 exit(1)；窗口/属性可能在枚举和操作之间消失，
        // 必须把异步 X 错误变成返回值检查，不能让一个竞态把整个进程带走。
        unsafe {
            (a.set_error_handler)(Some(on_x_error));
        }
        Ok(a)
    });
    match cached {
        Ok(a) => Ok(a),
        Err(err) => Err(err.clone()),
    }
}

/// 打开一个独立的 X Display。每次操作都重新打开，避免长期缓存失效的窗口/树。
pub struct DisplayHandle {
    api: &'static X11Api,
    display: *mut Display,
    screen: c_int,
    root: XWindow,
}

impl DisplayHandle {
    pub fn open() -> Result<DisplayHandle, String> {
        let api = api()?;
        let name = std::env::var("DISPLAY")
            .ok()
            .filter(|value| !value.is_empty());
        if name.is_none() {
            return Err(
                "未设置 DISPLAY（没有可用的 X11 显示；Wayland 原生窗口不在 v1 支持范围内）"
                    .to_string(),
            );
        }
        let cname = CString::new(name.unwrap()).map_err(|_| "DISPLAY 包含 NUL".to_string())?;
        let display = unsafe { (api.open_display)(cname.as_ptr()) };
        if display.is_null() {
            return Err("XOpenDisplay 失败：DISPLAY 指向的 X 服务器不可用".to_string());
        }
        let screen = unsafe { (api.default_screen)(display) };
        let root = unsafe { (api.root_window)(display, screen) };
        Ok(DisplayHandle {
            api,
            display,
            screen,
            root,
        })
    }

    pub fn root(&self) -> XWindow {
        self.root
    }
    pub fn screen(&self) -> c_int {
        self.screen
    }

    fn atom(&self, name: &str) -> Result<Atom, String> {
        let cname = CString::new(name).map_err(|_| "X atom 名包含 NUL".to_string())?;
        let atom = unsafe { (self.api.intern_atom)(self.display, cname.as_ptr(), 0) };
        if atom == 0 {
            return Err(format!("XInternAtom 失败: {}", name));
        }
        Ok(atom)
    }

    fn get_prop(&self, window: XWindow, name: &str) -> Result<Option<Property>, String> {
        let atom = self.atom(name)?;
        let mut actual_type: Atom = 0;
        let mut actual_format: c_int = 0;
        let mut nitems: c_ulong = 0;
        let mut bytes_after: c_ulong = 0;
        let mut data: *mut u8 = std::ptr::null_mut();
        let status = unsafe {
            (self.api.get_window_property)(
                self.display,
                window,
                atom,
                0,
                1_048_576,
                0,
                ANY_PROPERTY_TYPE,
                &mut actual_type,
                &mut actual_format,
                &mut nitems,
                &mut bytes_after,
                &mut data,
            )
        };
        if status != 0 {
            return Err(format!(
                "XGetWindowProperty({}) 返回值 {}（窗口可能已关闭）",
                name, status
            ));
        }
        if data.is_null() {
            return Ok(None);
        }
        let word_count = nitems as usize;
        let result = if actual_format == 32 {
            // Xlib 的 format 32 在 LP64 上每项是 unsigned long（8 字节）。
            Property {
                format: 32,
                words: unsafe { std::slice::from_raw_parts(data as *const c_ulong, word_count) }
                    .to_vec(),
                bytes: Vec::new(),
            }
        } else if actual_format == 8 {
            Property {
                format: 8,
                words: Vec::new(),
                bytes: unsafe { std::slice::from_raw_parts(data, word_count) }.to_vec(),
            }
        } else {
            Property {
                format: actual_format,
                words: Vec::new(),
                bytes: Vec::new(),
            }
        };
        unsafe {
            (self.api.free)(data as *mut c_void);
        }
        if actual_format == 0 || result.words.is_empty() && result.bytes.is_empty() {
            return Ok(None);
        }
        Ok(Some(result))
    }

    fn win32_prop(&self, window: XWindow, name: &str) -> Option<Vec<XWindow>> {
        match self.get_prop(window, name) {
            Ok(Some(prop)) if prop.format == 32 => Some(prop.words),
            _ => None,
        }
    }

    fn window_pid(&self, window: XWindow) -> Option<u32> {
        self.win32_prop(window, "_NET_WM_PID")?
            .first()
            .map(|value| *value as u32)
    }

    fn window_title(&self, window: XWindow) -> String {
        if let Ok(Some(prop)) = self.get_prop(window, "_NET_WM_NAME") {
            let text = String::from_utf8_lossy(&prop.bytes)
                .trim_end_matches('\0')
                .to_string();
            if !text.is_empty() {
                return text;
            }
        }
        let mut name: *mut c_char = std::ptr::null_mut();
        let rc = unsafe { (self.api.fetch_name)(self.display, window, &mut name) };
        if rc != 0 && !name.is_null() {
            let text = unsafe { CStr::from_ptr(name) }
                .to_string_lossy()
                .into_owned();
            unsafe {
                (self.api.free)(name as *mut c_void);
            }
            return text;
        }
        String::new()
    }

    fn flags(&self, window: XWindow) -> Option<(bool, bool)> {
        let mut attrs: XWindowAttributes = unsafe { std::mem::zeroed() };
        let rc = unsafe { (self.api.get_window_attributes)(self.display, window, &mut attrs) };
        if rc == 0 {
            return None;
        }
        Some((attrs.map_state == IS_VIEWABLE, attrs.override_redirect != 0))
    }

    fn geometry(&self, window: XWindow) -> Option<(i32, i32, u32, u32)> {
        let mut root_ret: XWindow = 0;
        let mut x: c_int = 0;
        let mut y: c_int = 0;
        let mut width: c_uint = 0;
        let mut height: c_uint = 0;
        let mut border: c_uint = 0;
        let mut depth: c_uint = 0;
        let ok = unsafe {
            (self.api.get_geometry)(
                self.display,
                window,
                &mut root_ret,
                &mut x,
                &mut y,
                &mut width,
                &mut height,
                &mut border,
                &mut depth,
            )
        };
        if ok == 0 {
            return None;
        }
        let mut root_x: c_int = 0;
        let mut root_y: c_int = 0;
        let mut child: XWindow = 0;
        let translated = unsafe {
            (self.api.translate_coordinates)(
                self.display,
                window,
                self.root,
                0,
                0,
                &mut root_x,
                &mut root_y,
                &mut child,
            )
        };
        if translated == 0 {
            return None;
        }
        Some((root_x, root_y, width, height))
    }

    fn top_level_of(&self, window: XWindow) -> Option<XWindow> {
        let mut current = window;
        for _ in 0..64 {
            let mut root_ret: XWindow = 0;
            let mut parent: XWindow = 0;
            let mut children: *mut XWindow = std::ptr::null_mut();
            let mut count: c_uint = 0;
            let ok = unsafe {
                (self.api.query_tree)(
                    self.display,
                    current,
                    &mut root_ret,
                    &mut parent,
                    &mut children,
                    &mut count,
                )
            };
            if !children.is_null() {
                unsafe {
                    (self.api.free)(children as *mut c_void);
                }
            }
            if ok == 0 || parent == 0 || parent == self.root {
                return if ok == 0 { None } else { Some(current) };
            }
            current = parent;
        }
        None
    }

    /// 枚举属于给定 PID 的窗口。EWMH 客户端列表按 stacking 顺序返回（后出现的更靠上）。
    pub fn windows_for_pids(&self, pids: &[u32]) -> Result<Vec<WindowInfo>, String> {
        if pids.is_empty() {
            return Ok(Vec::new());
        }
        let mut windows = self
            .win32_prop(self.root, "_NET_CLIENT_LIST_STACKING")
            .or_else(|| self.win32_prop(self.root, "_NET_CLIENT_LIST"))
            .unwrap_or_default();
        if windows.is_empty() {
            let mut root_ret: XWindow = 0;
            let mut parent: XWindow = 0;
            let mut children: *mut XWindow = std::ptr::null_mut();
            let mut count: c_uint = 0;
            let ok = unsafe {
                (self.api.query_tree)(
                    self.display,
                    self.root,
                    &mut root_ret,
                    &mut parent,
                    &mut children,
                    &mut count,
                )
            };
            if ok != 0 && !children.is_null() {
                let slice = unsafe { std::slice::from_raw_parts(children, count as usize) };
                windows = slice.to_vec();
            }
            if !children.is_null() {
                unsafe {
                    (self.api.free)(children as *mut c_void);
                }
            }
        }
        let mut out = Vec::new();
        for window in windows {
            let pid = match self.window_pid(window) {
                Some(pid) if pids.contains(&pid) => pid,
                _ => continue,
            };
            let title = self.window_title(window);
            let (visible, override_redirect) = self.flags(window).unwrap_or((false, false));
            let (x, y, width, height) = match self.geometry(window) {
                Some(value) => value,
                None => continue,
            };
            out.push(WindowInfo {
                id: window as u64,
                pid,
                title,
                x,
                y,
                width,
                height,
                visible,
                override_redirect,
            });
        }
        Ok(out)
    }

    /// 当前 EWMH 活动窗口（没有属性时返回 None）。
    pub fn active_window(&self) -> Option<u64> {
        self.win32_prop(self.root, "_NET_ACTIVE_WINDOW")?
            .first()
            .copied()
            .map(|w| w as u64)
    }

    /// 键盘焦点所在窗口的顶层窗口（不含 PointerRoot/None）。
    pub fn focused_top_level(&self) -> Option<u64> {
        let mut focus: XWindow = 0;
        let mut revert: c_int = 0;
        let rc = unsafe { (self.api.get_input_focus)(self.display, &mut focus, &mut revert) };
        if rc == 0 || focus == 0 || focus == 1 {
            return None;
        }
        self.top_level_of(focus).map(|window| window as u64)
    }

    pub fn is_foreground(&self, window: u64) -> bool {
        if self.active_window() == Some(window) {
            return true;
        }
        self.focused_top_level() == Some(window)
    }

    /// 用 EWMH 请求激活并置顶窗口；调用方必须再次读前台状态确认，不能只信 XSendEvent。
    pub fn request_activate(&self, window: u64) -> Result<(), String> {
        let atom = self.atom("_NET_ACTIVE_WINDOW")?;
        let mut event = XClientMessageEvent {
            kind: CLIENT_MESSAGE,
            serial: 0,
            send_event: 1,
            display: self.display,
            window: window as XWindow,
            message_type: atom,
            format: 32,
            data: [2, CURRENT_TIME as c_long, 0, 0, 0],
        };
        let mask = SUBSTRUCTURE_REDIRECT_MASK | SUBSTRUCTURE_NOTIFY_MASK;
        unsafe {
            (self.api.send_event)(
                self.display,
                self.root,
                0,
                mask,
                &mut event as *mut _ as *mut c_void,
            );
            (self.api.raise_window)(self.display, window as XWindow);
            (self.api.sync)(self.display, 0);
        }
        Ok(())
    }

    pub fn set_input_focus(&self, window: u64) {
        unsafe {
            (self.api.set_input_focus)(
                self.display,
                window as XWindow,
                REVERT_TO_PARENT,
                CURRENT_TIME,
            );
            (self.api.flush)(self.display);
        }
    }

    /// 等待窗口成为前台（调用者传入前已校验窗口仍是同一目标）。
    pub fn wait_foreground(&self, window: u64, timeout_ms: u64) -> bool {
        let start = std::time::Instant::now();
        loop {
            if self.is_foreground(window) {
                return true;
            }
            if start.elapsed().as_millis() as u64 >= timeout_ms {
                return false;
            }
            std::thread::sleep(std::time::Duration::from_millis(30));
        }
    }

    pub fn capture_bgra(&self, window: u64) -> Result<(u32, u32, Vec<u8>), String> {
        let (_, _, width, height) = self
            .geometry(window as XWindow)
            .ok_or_else(|| "窗口几何不可用（可能已关闭）".to_string())?;
        if width == 0
            || height == 0
            || width > 16_384
            || height > 16_384
            || (width as u64) * (height as u64) > 64_000_000
        {
            return Err(format!("窗口尺寸异常，拒绝截图: {}x{}", width, height));
        }
        LAST_X_ERROR.store(0, Ordering::SeqCst);
        let image = unsafe {
            (self.api.get_image)(
                self.display,
                window as XWindow,
                0,
                0,
                width,
                height,
                ALL_PLANES,
                Z_PIXMAP,
            )
        };
        if image.is_null() {
            return Err(format!(
                "XGetImage 返回空（窗口不可见或被合成器遮挡；X error={}）",
                LAST_X_ERROR.load(Ordering::SeqCst)
            ));
        }
        let result = image_to_bgra(image);
        unsafe {
            (self.api.destroy_image)(image);
        }
        result
    }
}

impl Drop for DisplayHandle {
    fn drop(&mut self) {
        unsafe {
            (self.api.close_display)(self.display);
        }
    }
}

fn image_to_bgra(image: *mut c_void) -> Result<(u32, u32, Vec<u8>), String> {
    if image.is_null() {
        return Err("XGetImage 返回空".to_string());
    }
    let header = unsafe { &*(image as *const XImageHeader) };
    if header.width <= 0 || header.height <= 0 || header.data.is_null() {
        return Err("XImage 尺寸或数据无效".to_string());
    }
    if header.format != Z_PIXMAP {
        return Err(format!("不支持的 XImage format={}", header.format));
    }
    if !matches!(header.bits_per_pixel, 16 | 24 | 32) {
        return Err(format!(
            "不支持的 XImage bits_per_pixel={}",
            header.bits_per_pixel
        ));
    }
    let width = header.width as usize;
    let height = header.height as usize;
    let bpp = header.bits_per_pixel as usize;
    let stride = header.bytes_per_line as usize;
    if stride < width.saturating_mul((bpp + 7) / 8) {
        return Err("XImage bytes_per_line 无效".to_string());
    }
    let masks = [header.red_mask, header.green_mask, header.blue_mask];
    if masks.iter().any(|m| *m == 0) {
        return Err("XImage 缺少 RGB mask（不是 TrueColor 视觉）".to_string());
    }
    let mut pixels = Vec::with_capacity(width * height * 4);
    let mut non_black = false;
    for row in 0..height {
        let row_start = unsafe { header.data.add(row * stride) };
        for col in 0..width {
            let pointer = unsafe { row_start.add(col * bpp / 8) };
            let raw = unsafe { read_pixel(pointer, bpp, header.byte_order) };
            let mut rgb = [0u8; 3];
            for (index, mask) in masks.iter().enumerate() {
                let mask = *mask;
                let shift = mask.trailing_zeros();
                let max = mask >> shift;
                let value = (raw & mask) >> shift;
                rgb[index] = if max == 0 {
                    0
                } else {
                    ((value * 255 + max / 2) / max).min(255) as u8
                };
            }
            if rgb != [0, 0, 0] {
                non_black = true;
            }
            pixels.extend_from_slice(&[rgb[2], rgb[1], rgb[0], 255]);
        }
    }
    if !non_black {
        return Err(
            "XGetImage 得到全黑图像（常见于 Wayland 合成器不提供像素）；拒绝把它当作成功截图"
                .to_string(),
        );
    }
    Ok((header.width as u32, header.height as u32, pixels))
}

unsafe fn read_pixel(pointer: *const u8, bpp: usize, byte_order: c_int) -> u64 {
    let bytes = match bpp {
        32 => 4,
        24 => 3,
        _ => 2,
    };
    let mut value = 0u64;
    if byte_order == 1 {
        // MSBFirst
        for index in 0..bytes {
            value = (value << 8) | *pointer.add(index) as u64;
        }
    } else {
        // LSBFirst
        for index in 0..bytes {
            value |= (*pointer.add(index) as u64) << (8 * index);
        }
    }
    value
}

struct Property {
    format: c_int,
    words: Vec<XWindow>,
    bytes: Vec<u8>,
}

#[derive(Clone, Debug)]
pub struct WindowInfo {
    pub id: u64,
    pub pid: u32,
    pub title: String,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub visible: bool,
    pub override_redirect: bool,
}

impl WindowInfo {
    pub fn area(&self) -> u64 {
        self.width as u64 * self.height as u64
    }
    pub fn frame(&self) -> crate::shot::Frame {
        crate::shot::Frame::new(self.x, self.y, self.width as i32, self.height as i32)
    }
}

/// 枚举给定微信 PID 的 X11 窗口（关闭 display 前完成所有读数）。
pub fn windows_for_pids(pids: &[u32]) -> Result<Vec<WindowInfo>, String> {
    let display = DisplayHandle::open()?;
    display.windows_for_pids(pids)
}

pub fn is_wayland_session() -> bool {
    let session = std::env::var("XDG_SESSION_TYPE")
        .unwrap_or_default()
        .to_ascii_lowercase();
    let display = std::env::var("WAYLAND_DISPLAY")
        .map(|v| !v.is_empty())
        .unwrap_or(false);
    session == "wayland" || display
}

/// 检查 libX11 / libXtst 与 DISPLAY 是否可用，返回人类可读结论。
pub fn probe() -> (bool, String) {
    if let Err(err) = api() {
        return (false, err);
    }
    match DisplayHandle::open() {
        Ok(display) => (
            true,
            format!(
                "X11 可用（screen {}）；会话{}",
                display.screen(),
                if is_wayland_session() {
                    "含 Wayland，仅尝试 XWayland"
                } else {
                    "为 X11"
                }
            ),
        ),
        Err(err) => (false, err),
    }
}

/// 通过 XTest 发送 X11 键盘/鼠标输入。
struct XTestApi {
    _xtst: DynamicLibrary,
    query_extension:
        unsafe extern "C" fn(*mut Display, *mut c_int, *mut c_int, *mut c_int, *mut c_int) -> Bool,
    fake_motion: unsafe extern "C" fn(*mut Display, c_int, c_int, c_int, c_ulong) -> c_int,
    fake_button: unsafe extern "C" fn(*mut Display, c_uint, Bool, c_ulong) -> c_int,
    fake_key: unsafe extern "C" fn(*mut Display, c_uint, Bool, c_ulong) -> c_int,
}

unsafe impl Send for XTestApi {}
unsafe impl Sync for XTestApi {}

fn xtest_api() -> Result<&'static XTestApi, String> {
    static API: OnceLock<Result<XTestApi, String>> = OnceLock::new();
    let cached = API.get_or_init(|| {
        let lib = DynamicLibrary::open("libXtst.so.6")
            .map_err(|err| format!("{}（Ubuntu 可安装: sudo apt install libxtst6）", err))?;
        let a = XTestApi {
            query_extension: unsafe { lib.symbol("XTestQueryExtension")? },
            fake_motion: unsafe { lib.symbol("XTestFakeMotionEvent")? },
            fake_button: unsafe { lib.symbol("XTestFakeButtonEvent")? },
            fake_key: unsafe { lib.symbol("XTestFakeKeyEvent")? },
            _xtst: lib,
        };
        Ok(a)
    });
    match cached {
        Ok(a) => Ok(a),
        Err(err) => Err(err.clone()),
    }
}

pub fn xtest_available(display: &DisplayHandle) -> Result<(), String> {
    let api = xtest_api()?;
    let mut event_base = 0;
    let mut error_base = 0;
    let mut major = 0;
    let mut minor = 0;
    let ok = unsafe {
        (api.query_extension)(
            display.display,
            &mut event_base,
            &mut error_base,
            &mut major,
            &mut minor,
        )
    };
    if ok == 0 {
        return Err("XTest 扩展不可用（XWayland 也可能不提供）".to_string());
    }
    Ok(())
}

pub fn pointer_click_screen(x: i32, y: i32) -> Result<(), String> {
    let display = DisplayHandle::open()?;
    let api = xtest_api()?;
    xtest_available(&display)?;
    LAST_X_ERROR.store(0, Ordering::SeqCst);
    unsafe {
        (api.fake_motion)(display.display, -1, x, y, 0);
        (api.fake_button)(display.display, 1, 1, 0);
        (api.fake_button)(display.display, 1, 0, 0);
        (display.api.sync)(display.display, 0);
    }
    let err = LAST_X_ERROR.load(Ordering::SeqCst);
    if err != 0 {
        return Err(format!("XTest 点击失败（X error={}）", err));
    }
    Ok(())
}

pub fn key_combo(names: &[&str]) -> Result<(), String> {
    if names.is_empty() {
        return Err("key_combo 需要至少一个按键".to_string());
    }
    let display = DisplayHandle::open()?;
    let api = xtest_api()?;
    xtest_available(&display)?;
    let mut codes = Vec::with_capacity(names.len());
    for name in names {
        let cname = CString::new(*name).map_err(|_| "按键名包含 NUL".to_string())?;
        let sym = unsafe { (display.api.string_to_keysym)(cname.as_ptr()) };
        let code = if sym == 0 {
            0
        } else {
            unsafe { (display.api.keysym_to_keycode)(display.display, sym) }
        };
        if code == 0 {
            return Err(format!("无法把按键 {} 转成 keycode", name));
        }
        codes.push(code);
    }
    LAST_X_ERROR.store(0, Ordering::SeqCst);
    for code in &codes {
        unsafe {
            (api.fake_key)(display.display, *code as c_uint, 1, 0);
        }
    }
    for code in codes.iter().rev() {
        unsafe {
            (api.fake_key)(display.display, *code as c_uint, 0, 0);
        }
    }
    unsafe {
        (display.api.sync)(display.display, 0);
    }
    let err = LAST_X_ERROR.load(Ordering::SeqCst);
    if err != 0 {
        return Err(format!("XTest 键盘输入失败（X error={}）", err));
    }
    Ok(())
}

/// 激活并等待前台确认；每一步都重新打开 Display，返回可以继续使用的 DisplayHandle。
pub fn activate_and_verify(window: u64) -> Result<DisplayHandle, String> {
    let mut last_error = String::new();
    for _attempt in 0..12 {
        let display = DisplayHandle::open()?;
        if display.is_foreground(window) {
            return Ok(display);
        }
        if let Err(err) = display.request_activate(window) {
            last_error = err;
        }
        std::thread::sleep(std::time::Duration::from_millis(80));
        drop(display);
    }
    let display = DisplayHandle::open()?;
    if display.is_foreground(window) {
        return Ok(display);
    }
    Err(format!(
        "无法把微信窗口激活到前台（{}）。请确认窗口没有最小化，也没有被锁屏/模态对话框挡住。",
        if last_error.is_empty() {
            "等待前台确认超时"
        } else {
            &last_error
        }
    ))
}

/// 确认给定窗口仍未关闭且仍属于微信进程，返回最新几何。
pub fn window_still_exists(window: u64, pids: &[u32]) -> Result<WindowInfo, String> {
    let display = DisplayHandle::open()?;
    let windows = display.windows_for_pids(pids)?;
    windows
        .into_iter()
        .find(|info| info.id == window)
        .ok_or_else(|| "目标微信窗口已不存在（可能已关闭或切换了账号）".to_string())
}

/// 读取当前活动窗口 id 的辅助检查（用于测试/状态）。
pub fn foreground_window() -> Result<Option<u64>, String> {
    let display = DisplayHandle::open()?;
    Ok(display
        .active_window()
        .or_else(|| display.focused_top_level()))
}
