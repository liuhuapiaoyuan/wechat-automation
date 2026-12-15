//! AT-SPI2 只读快照（dlopen libatspi）。
//!
//! 只加载 getter / Text 读取符号；绝不导入或调用 action.do_action、editable_text 等写接口。
//! 每次操作重新拍快照，不做 selectable 缓存。

use std::ffi::{c_char, c_int, c_uint, c_void, CStr};
use std::process::Command;
use std::sync::OnceLock;

use super::dl::DynamicLibrary;

#[repr(C)]
pub struct GError {
    domain: c_uint,
    code: c_int,
    message: *mut c_char,
}

type Accessible = c_void;
type StateSet = c_void;
type Component = c_void;
type Text = c_void;

struct AtspiApi {
    _atspi: DynamicLibrary,
    _glib: DynamicLibrary,
    _gobject: DynamicLibrary,
    get_desktop_count: unsafe extern "C" fn() -> c_int,
    get_desktop: unsafe extern "C" fn(c_int) -> *mut Accessible,
    get_name: unsafe extern "C" fn(*mut Accessible, *mut *mut GError) -> *mut c_char,
    get_role: unsafe extern "C" fn(*mut Accessible, *mut *mut GError) -> c_int,
    get_child_count: unsafe extern "C" fn(*mut Accessible, *mut *mut GError) -> c_int,
    get_child_at_index:
        unsafe extern "C" fn(*mut Accessible, c_int, *mut *mut GError) -> *mut Accessible,
    get_process_id: unsafe extern "C" fn(*mut Accessible, *mut *mut GError) -> c_uint,
    get_state_set: unsafe extern "C" fn(*mut Accessible) -> *mut StateSet,
    state_set_contains: unsafe extern "C" fn(*mut StateSet, c_int) -> c_int,
    get_component_iface: unsafe extern "C" fn(*mut Accessible) -> *mut Component,
    component_get_extents:
        unsafe extern "C" fn(*mut Component, c_int, *mut *mut GError) -> *mut Rect,
    get_text_iface: unsafe extern "C" fn(*mut Accessible) -> *mut Text,
    text_get_text: unsafe extern "C" fn(*mut Text, c_int, c_int, *mut *mut GError) -> *mut c_char,
    g_free: unsafe extern "C" fn(*mut c_void),
    g_object_unref: unsafe extern "C" fn(*mut c_void),
    g_error_free: unsafe extern "C" fn(*mut GError),
}

unsafe impl Send for AtspiApi {}
unsafe impl Sync for AtspiApi {}

fn api() -> Result<&'static AtspiApi, String> {
    static API: OnceLock<Result<AtspiApi, String>> = OnceLock::new();
    let cached = API.get_or_init(|| {
        let atspi = DynamicLibrary::open("libatspi.so.0")
            .map_err(|err| format!("{}（Ubuntu 可安装: sudo apt install libatspi2.0-0）", err))?;
        let glib = DynamicLibrary::open("libglib-2.0.so.0")
            .map_err(|err| format!("加载 GLib 失败: {}", err))?;
        let gobject = DynamicLibrary::open("libgobject-2.0.so.0")
            .map_err(|err| format!("加载 GObject 失败: {}", err))?;
        let a = AtspiApi {
            get_desktop_count: unsafe { atspi.symbol("atspi_get_desktop_count")? },
            get_desktop: unsafe { atspi.symbol("atspi_get_desktop")? },
            get_name: unsafe { atspi.symbol("atspi_accessible_get_name")? },
            get_role: unsafe { atspi.symbol("atspi_accessible_get_role")? },
            get_child_count: unsafe { atspi.symbol("atspi_accessible_get_child_count")? },
            get_child_at_index: unsafe { atspi.symbol("atspi_accessible_get_child_at_index")? },
            get_process_id: unsafe { atspi.symbol("atspi_accessible_get_process_id")? },
            get_state_set: unsafe { atspi.symbol("atspi_accessible_get_state_set")? },
            state_set_contains: unsafe { atspi.symbol("atspi_state_set_contains")? },
            get_component_iface: unsafe { atspi.symbol("atspi_accessible_get_component_iface")? },
            component_get_extents: unsafe { atspi.symbol("atspi_component_get_extents")? },
            get_text_iface: unsafe { atspi.symbol("atspi_accessible_get_text_iface")? },
            text_get_text: unsafe { atspi.symbol("atspi_text_get_text")? },
            g_free: unsafe { glib.symbol("g_free")? },
            g_error_free: unsafe { glib.symbol("g_error_free")? },
            g_object_unref: unsafe { gobject.symbol("g_object_unref")? },
            _atspi: atspi,
            _glib: glib,
            _gobject: gobject,
        };
        Ok(a)
    });
    match cached {
        Ok(a) => Ok(a),
        Err(err) => Err(err.clone()),
    }
}

pub const ROLE_ALERT: i32 = 2;
pub const ROLE_DIALOG: i32 = 16;
pub const ROLE_FRAME: i32 = 23;
pub const ROLE_LABEL: i32 = 29;
pub const ROLE_LIST: i32 = 31;
pub const ROLE_LIST_ITEM: i32 = 32;
pub const ROLE_PANEL: i32 = 39;
pub const ROLE_PASSWORD_TEXT: i32 = 40;
pub const ROLE_PUSH_BUTTON: i32 = 43;
pub const ROLE_SCROLL_PANE: i32 = 49;
pub const ROLE_TABLE_CELL: i32 = 56;
pub const ROLE_TEXT: i32 = 61;
pub const ROLE_TABLE: i32 = 55;
pub const ROLE_TREE: i32 = 65;
pub const ROLE_TREE_TABLE: i32 = 66;
pub const ROLE_ENTRY: i32 = 79;
pub const ROLE_APPLICATION: i32 = 75;
pub const ROLE_DOCUMENT_FRAME: i32 = 82;
pub const ROLE_TABLE_ROW: i32 = 90;
pub const ROLE_TREE_ITEM: i32 = 91;
pub const ROLE_LIST_BOX: i32 = 98;

const STATE_FOCUSED: i32 = 12;
const STATE_EDITABLE: i32 = 7;
const STATE_SELECTED: i32 = 23;
const STATE_SHOWING: i32 = 25;
const STATE_ENABLED: i32 = 8;
const STATE_MODAL: i32 = 16;
const STATE_VISIBLE: i32 = 30;

const MAX_DEPTH: usize = 12;
const MAX_NODES: usize = 4000;
const MAX_CHILDREN: i32 = 512;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Rect {
    pub fn area(&self) -> i64 {
        self.width.max(0) as i64 * self.height.max(0) as i64
    }
    pub fn contains_point(&self, x: i32, y: i32) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.width && y < self.y + self.height
    }
}

/// 一棵只存在于本次快照的可访问对象树；Drop 逐个释放 GObject 引用。
#[derive(Debug)]
pub struct Node {
    ptr: *mut Accessible,
    pub role: i32,
    pub name: String,
    pub showing: bool,
    pub visible: bool,
    pub selected: bool,
    pub focused: bool,
    pub editable: bool,
    pub enabled: bool,
    pub modal: bool,
    /// 建快照时一次读取的屏幕坐标；后续选择/点击校验只读这份值，不再重复 D-Bus 往返。
    pub rect: Option<Rect>,
    pub children: Vec<Node>,
}

impl Drop for Node {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            if let Ok(api) = api() {
                unsafe {
                    (api.g_object_unref)(self.ptr);
                }
            }
            self.ptr = std::ptr::null_mut();
        }
    }
}

impl Node {
    /// 屏幕根坐标 extents（AT-SPI SCREEN=0）；返回 None 表示无 Component 接口。
    pub fn rect(&self) -> Option<Rect> {
        self.rect
    }

    #[cfg(test)]
    pub(crate) fn stub(
        role: i32,
        name: &str,
        rect: Option<Rect>,
        selected: bool,
        focused: bool,
        editable: bool,
        showing: bool,
        children: Vec<Node>,
    ) -> Node {
        Node {
            ptr: std::ptr::null_mut(),
            role,
            name: name.to_string(),
            showing,
            visible: showing,
            selected,
            focused,
            editable,
            enabled: true,
            modal: false,
            rect,
            children,
        }
    }

    /// 只读 Text 接口回读；读不到返回 None（绝不把设置过剪贴板当作成功）。
    pub fn text(&self) -> Option<String> {
        let api = api().ok()?;
        if self.ptr.is_null() {
            return None;
        }
        unsafe {
            let iface = (api.get_text_iface)(self.ptr);
            if iface.is_null() {
                return None;
            }
            let mut err: *mut GError = std::ptr::null_mut();
            let text = (api.text_get_text)(iface, 0, -1, &mut err);
            free_error(api, err);
            if text.is_null() {
                return None;
            }
            let value = CStr::from_ptr(text).to_string_lossy().into_owned();
            (api.g_free)(text as *mut c_void);
            Some(value)
        }
    }

    pub fn descendants(&self) -> Vec<&Node> {
        let mut out = Vec::new();
        collect_nodes(self, &mut out);
        out
    }

    pub fn has_descendant_role(&self, role: i32) -> bool {
        self.descendants().iter().any(|node| node.role == role)
    }
}

fn collect_nodes<'a>(node: &'a Node, out: &mut Vec<&'a Node>) {
    out.push(node);
    for child in &node.children {
        collect_nodes(child, out);
    }
}

pub struct Snapshot {
    pub apps: Vec<Node>,
}

impl Snapshot {
    /// 每个 PID 的微信应用树快照。只保留 PID 匹配的 application，不做任何写调用。
    pub fn from_pids(pids: &[u32]) -> Result<Snapshot, String> {
        let api = api()?;
        ensure_accessible_bus()?;
        let desktop_count = unsafe { (api.get_desktop_count)() };
        if desktop_count <= 0 {
            return Err("AT-SPI 没有可用的桌面（atspi_get_desktop_count <= 0）".to_string());
        }
        let mut budget = MAX_NODES;
        let mut apps = Vec::new();
        for desktop_index in 0..desktop_count.min(4) {
            let desktop = unsafe { (api.get_desktop)(desktop_index) };
            if desktop.is_null() {
                continue;
            }
            let app_count = unsafe {
                let mut err: *mut GError = std::ptr::null_mut();
                let count = (api.get_child_count)(desktop, &mut err);
                free_error(api, err);
                count
            };
            for index in 0..app_count.min(512) {
                if budget == 0 {
                    break;
                }
                let child = unsafe {
                    let mut err: *mut GError = std::ptr::null_mut();
                    let value = (api.get_child_at_index)(desktop, index, &mut err);
                    free_error(api, err);
                    value
                };
                if child.is_null() {
                    continue;
                }
                let pid = unsafe {
                    let mut err: *mut GError = std::ptr::null_mut();
                    let value = (api.get_process_id)(child, &mut err);
                    free_error(api, err);
                    value
                };
                if !pids.contains(&pid) {
                    unsafe {
                        (api.g_object_unref)(child);
                    }
                    continue;
                }
                budget -= 1;
                apps.push(build_node(api, child, 0, &mut budget));
            }
            unsafe {
                (api.g_object_unref)(desktop);
            }
        }
        Ok(Snapshot { apps })
    }

    pub fn all_nodes(&self) -> Vec<&Node> {
        let mut out = Vec::new();
        for app in &self.apps {
            collect_nodes(app, &mut out);
        }
        out
    }

    /// 顶层 frame（role=FRAME）；名字可能有当前会话名或应用名。
    pub fn frames(&self) -> Vec<&Node> {
        self.all_nodes()
            .into_iter()
            .filter(|node| node.role == ROLE_FRAME)
            .collect()
    }

    /// 所有可见的 dialog/alert 节点（用于确认没有模态弹窗）。
    pub fn error_dialogs(&self) -> Vec<&Node> {
        self.all_nodes()
            .into_iter()
            .filter(|node| (node.role == ROLE_DIALOG || node.role == ROLE_ALERT) && node.showing)
            .collect()
    }
}

unsafe fn free_error(api: &AtspiApi, err: *mut GError) {
    if !err.is_null() {
        (api.g_error_free)(err);
    }
}

fn read_states(api: &AtspiApi, ptr: *mut Accessible) -> (bool, bool, bool, bool, bool, bool, bool) {
    unsafe {
        let set = (api.get_state_set)(ptr);
        if set.is_null() {
            return (false, false, false, false, false, false, false);
        }
        let get = |state: i32| (api.state_set_contains)(set, state) != 0;
        let result = (
            get(STATE_SHOWING),
            get(STATE_VISIBLE),
            get(STATE_SELECTED),
            get(STATE_FOCUSED),
            get(STATE_EDITABLE),
            get(STATE_ENABLED),
            get(STATE_MODAL),
        );
        (api.g_object_unref)(set);
        result
    }
}

fn build_node(api: &AtspiApi, ptr: *mut Accessible, depth: usize, budget: &mut usize) -> Node {
    let name = unsafe {
        let mut err: *mut GError = std::ptr::null_mut();
        let raw = (api.get_name)(ptr, &mut err);
        free_error(api, err);
        if raw.is_null() {
            String::new()
        } else {
            let value = CStr::from_ptr(raw).to_string_lossy().into_owned();
            (api.g_free)(raw as *mut c_void);
            value
        }
    };
    let role = unsafe {
        let mut err: *mut GError = std::ptr::null_mut();
        let value = (api.get_role)(ptr, &mut err);
        free_error(api, err);
        value
    };
    let (showing, visible, selected, focused, editable, enabled, modal) = read_states(api, ptr);
    let rect = read_extents(api, ptr);
    let mut children = Vec::new();
    if depth < MAX_DEPTH && *budget > 0 {
        let count = unsafe {
            let mut err: *mut GError = std::ptr::null_mut();
            let value = (api.get_child_count)(ptr, &mut err);
            free_error(api, err);
            value.max(0)
        };
        for index in 0..count.min(MAX_CHILDREN) {
            if *budget == 0 {
                break;
            }
            let child = unsafe {
                let mut err: *mut GError = std::ptr::null_mut();
                let value = (api.get_child_at_index)(ptr, index, &mut err);
                free_error(api, err);
                value
            };
            if child.is_null() {
                continue;
            }
            *budget -= 1;
            children.push(build_node(api, child, depth + 1, budget));
        }
    }
    Node {
        ptr,
        role,
        name,
        showing,
        visible,
        selected,
        focused,
        editable,
        enabled,
        modal,
        rect,
        children,
    }
}

fn read_extents(api: &AtspiApi, ptr: *mut Accessible) -> Option<Rect> {
    unsafe {
        let iface = (api.get_component_iface)(ptr);
        if iface.is_null() {
            return None;
        }
        let mut err: *mut GError = std::ptr::null_mut();
        let rect = (api.component_get_extents)(iface, 0, &mut err);
        free_error(api, err);
        if rect.is_null() {
            return None;
        }
        let value = *rect;
        (api.g_free)(rect as *mut c_void);
        Some(value)
    }
}

/// 探测 AT-SPI 总线是否可用（只读取 desktop count 和第一个 desktop 指针）。
pub fn probe() -> (bool, String) {
    let api = match api() {
        Ok(value) => value,
        Err(err) => return (false, err),
    };
    if let Err(err) = ensure_accessible_bus() {
        return (false, err);
    }
    let count = unsafe { (api.get_desktop_count)() };
    if count <= 0 {
        return (false, "AT-SPI 可用，但桌面数量为 0（无障碍总线未启动？请检查 AT_SPI_BUS_ADDRESS / at-spi2-core）".to_string());
    }
    let desktop = unsafe { (api.get_desktop)(0) };
    if desktop.is_null() {
        return (
            false,
            "AT-SPI 桌面对象为空（无法连接可访问性总线）".to_string(),
        );
    }
    unsafe {
        (api.g_object_unref)(desktop);
    }
    (true, format!("AT-SPI 可用（desktop_count={}）", count))
}

/// libatspi 在找不到无障碍总线时会走 GLib 的 g_error 直接终止进程，无法用
/// Result 捕获。先通过会话总线查询 org.a11y.Bus.GetAddress：查询失败就返回
/// 可解释的不可用状态，完全不触碰会中止进程的 atspi_get_desktop_count。
fn ensure_accessible_bus() -> Result<(), String> {
    let output = Command::new("gdbus")
        .args([
            "call",
            "--session",
            "--dest",
            "org.a11y.Bus",
            "--object-path",
            "/org/a11y/bus",
            "--method",
            "org.a11y.Bus.GetAddress",
            "--timeout",
            "3",
        ])
        .output()
        .map_err(|err| {
            format!(
                "无法检查 AT-SPI 总线（运行 gdbus 失败: {}；Ubuntu 可安装: sudo apt install libglib2.0-bin）",
                err
            )
        })?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    if output.status.success() && !stdout.trim().is_empty() && stdout.trim() != "()" {
        return Ok(());
    }
    let detail = if !output.status.success() {
        String::from_utf8_lossy(&output.stderr)
            .trim()
            .chars()
            .take(300)
            .collect::<String>()
    } else {
        format!("GetAddress 返回空地址: {}", stdout.trim())
    };
    Err(format!(
        "AT-SPI 无障碍总线不可用：{}。请确认正在图形桌面会话中运行，且 at-spi2-core 已启动（Ubuntu 可安装: sudo apt install at-spi2-core libglib2.0-bin）",
        detail
    ))
}
