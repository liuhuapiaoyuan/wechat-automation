//! Minimal raw UIAutomation COM client.
//!
//! The Python original uses the uiautomation package; this module reproduces
//! the small subset it relies on directly on top of the COM interfaces, with
//! hand written virtual tables (see uia_gen.rs).
#![allow(dead_code)]

use std::cell::Cell;
use std::ffi::c_void;

use crate::uia_gen::iuiautomation as ia;
use crate::uia_gen::iuiautomation_element as ie;
use crate::uia_gen::iuiautomation_element_array as iarr;
use crate::uia_gen::iuiautomation_selection_item_pattern as isel;
use crate::uia_gen::iuiautomation_tree_walker as iw;
use crate::win;

pub type Ptr = *mut c_void;

const S_OK: i32 = 0;
const RPC_E_CHANGED_MODE: i32 = -2147417850; // 0x80010106

const TREE_SCOPE_CHILDREN: i32 = 2;
const TREE_SCOPE_DESCENDANTS: i32 = 4;
const CLSCTX_INPROC_SERVER: u32 = 1;
const COINIT_MULTITHREADED: u32 = 0;

/// Reads the vtable pointer out of a COM object.
unsafe fn vtbl(obj: Ptr) -> *const *const c_void {
    *(obj as *mut *const *const c_void)
}

macro_rules! vcall {
    ($obj:expr, $idx:expr, ($($ty:ty),*), ($($arg:expr),*)) => {{
        let obj: Ptr = $obj;
        let f: unsafe extern "system" fn(Ptr, $($ty),*) -> i32 =
            unsafe { std::mem::transmute_copy(&*vtbl(obj).add($idx)) };
        unsafe { f(obj, $($arg),*) }
    }};
}

fn com_add_ref(ptr: Ptr) {
    if ptr.is_null() {
        return;
    }
    unsafe {
        let f: unsafe extern "system" fn(Ptr) -> u32 =
            std::mem::transmute_copy(&*vtbl(ptr).add(ia::ADD_REF));
        f(ptr);
    }
}

fn com_release(ptr: Ptr) {
    if ptr.is_null() {
        return;
    }
    unsafe {
        let f: unsafe extern "system" fn(Ptr) -> u32 =
            std::mem::transmute_copy(&*vtbl(ptr).add(ia::RELEASE));
        f(ptr);
    }
}

thread_local! {
    static COM_READY: Cell<bool> = const { Cell::new(false) };
}

/// CoInitializeEx on the current thread (idempotent, never uninitialised).
pub fn ensure_com() {
    let first = COM_READY.with(|c| {
        let was = c.get();
        c.set(true);
        !was
    });
    if first {
        unsafe {
            let _ = win::CoInitializeEx(std::ptr::null_mut(), COINIT_MULTITHREADED);
        }
    }
}

static AUTOMATION: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
static WALKER: std::sync::OnceLock<usize> = std::sync::OnceLock::new();

/// The process wide IUIAutomation instance (MTA, agile).
pub fn automation() -> Ptr {
    ensure_com();
    let value = *AUTOMATION.get_or_init(|| unsafe {
        let mut out: Ptr = std::ptr::null_mut();
        let hr = win::CoCreateInstance(
            &win::CLSID_CUIAUTOMATION,
            std::ptr::null_mut(),
            CLSCTX_INPROC_SERVER,
            &win::IID_IUIAUTOMATION,
            &mut out as *mut Ptr,
        );
        if hr < 0 || out.is_null() {
            0usize
        } else {
            out as usize
        }
    });
    value as Ptr
}

fn raw_view_walker() -> Ptr {
    let auto = automation();
    if auto.is_null() {
        return std::ptr::null_mut();
    }
    let value = *WALKER.get_or_init(|| {
        let mut out: Ptr = std::ptr::null_mut();
        let hr = vcall!(
            auto,
            ia::RAW_VIEW_WALKER,
            (*mut Ptr),
            (&mut out as *mut Ptr)
        );
        if hr < 0 || out.is_null() {
            0usize
        } else {
            out as usize
        }
    });
    value as Ptr
}

fn get_bstr(ptr: Ptr, index: usize) -> String {
    if ptr.is_null() {
        return String::new();
    }
    let mut out: *mut u16 = std::ptr::null_mut();
    let hr = vcall!(ptr, index, (*mut *mut u16), (&mut out as *mut *mut u16));
    if hr < 0 || out.is_null() {
        return String::new();
    }
    let text = win::from_wide(out);
    win::free_bstr(out);
    text
}

// ---------------------------------------------------------------------------
// Search specification
// ---------------------------------------------------------------------------

/// Search properties, evaluated in the same order as uiautomation's
/// _CompareFunction: Name, ClassName, AutomationId, ControlType.
#[derive(Clone, Debug, Default)]
pub struct Spec {
    pub name: Option<String>,
    pub class_name: Option<String>,
    pub automation_id: Option<String>,
    pub control_type: Option<i32>,
}

impl Spec {
    pub fn new() -> Spec {
        Spec::default()
    }
    pub fn name(mut self, value: &str) -> Spec {
        self.name = Some(value.to_string());
        self
    }
    pub fn class_name(mut self, value: &str) -> Spec {
        self.class_name = Some(value.to_string());
        self
    }
    pub fn automation_id(mut self, value: &str) -> Spec {
        self.automation_id = Some(value.to_string());
        self
    }
    pub fn control_type(mut self, value: i32) -> Spec {
        self.control_type = Some(value);
        self
    }
    pub fn is_empty(&self) -> bool {
        self.name.is_none()
            && self.class_name.is_none()
            && self.automation_id.is_none()
            && self.control_type.is_none()
    }
}

// ---------------------------------------------------------------------------
// Element
// ---------------------------------------------------------------------------

pub struct Element {
    ptr: Ptr,
}

impl std::fmt::Debug for Element {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Element({:p})", self.ptr)
    }
}

impl Clone for Element {
    fn clone(&self) -> Element {
        com_add_ref(self.ptr);
        Element { ptr: self.ptr }
    }
}

impl Drop for Element {
    fn drop(&mut self) {
        com_release(self.ptr);
    }
}

impl Element {
    fn own(ptr: Ptr) -> Option<Element> {
        if ptr.is_null() {
            None
        } else {
            Some(Element { ptr })
        }
    }

    pub fn as_ptr(&self) -> Ptr {
        self.ptr
    }

    /// Mirrors uiautomation's Control.Exists(0, 0): the element must still be
    /// alive, which is checked by actually asking it for a property.
    pub fn is_valid(&self) -> bool {
        if self.ptr.is_null() {
            return false;
        }
        let mut out: i32 = 0;
        let hr = vcall!(
            self.ptr,
            ie::CURRENT_CONTROL_TYPE,
            (*mut i32),
            (&mut out as *mut i32)
        );
        hr >= 0
    }

    /// Pointer identity of two wrappers around the same UIA element.
    pub fn same(&self, other: &Element) -> bool {
        self.ptr == other.ptr
    }

    /// The desktop root element.
    pub fn root() -> Result<Element, String> {
        let auto = automation();
        if auto.is_null() {
            return Err("无法初始化 UI Automation".to_string());
        }
        let mut out: Ptr = std::ptr::null_mut();
        let hr = vcall!(
            auto,
            ia::GET_ROOT_ELEMENT,
            (*mut Ptr),
            (&mut out as *mut Ptr)
        );
        if hr < 0 || out.is_null() {
            return Err(format!(
                "获取 UI Automation 根元素失败 (0x{:08X})",
                hr as u32
            ));
        }
        Ok(Element { ptr: out })
    }

    pub fn from_handle(hwnd: isize) -> Result<Element, String> {
        let auto = automation();
        if auto.is_null() {
            return Err("无法初始化 UI Automation".to_string());
        }
        let mut out: Ptr = std::ptr::null_mut();
        let hr = vcall!(
            auto,
            ia::ELEMENT_FROM_HANDLE,
            (*mut c_void, *mut Ptr),
            (hwnd as *mut c_void, &mut out as *mut Ptr)
        );
        if hr < 0 || out.is_null() {
            return Err(format!("从窗口句柄获取元素失败 (0x{:08X})", hr as u32));
        }
        Ok(Element { ptr: out })
    }

    /// 直接绑定到微信顶层窗口句柄，绕开桌面根元素的遍历。
    ///
    /// 有些机器上 `IUIAutomation::GetRootElement()` 的 GetFirstChild/FindFirst
    /// 会阻塞几十秒甚至更久（status 就卡在这里）。Win32 的 EnumWindows 很快，
    /// 拿到 HWND 后 ElementFromHandle 只接触这一个窗口，不再扫整个桌面。
    pub fn wechat_window() -> Option<Element> {
        for hwnd in crate::win::wechat_window_candidates() {
            if let Ok(element) = Element::from_handle(hwnd) {
                if element.is_valid() {
                    return Some(element);
                }
            }
        }
        None
    }

    pub fn focused() -> Option<Element> {
        let auto = automation();
        if auto.is_null() {
            return None;
        }
        let mut out: Ptr = std::ptr::null_mut();
        let hr = vcall!(
            auto,
            ia::GET_FOCUSED_ELEMENT,
            (*mut Ptr),
            (&mut out as *mut Ptr)
        );
        if hr < 0 {
            return None;
        }
        Element::own(out)
    }

    pub fn parent(&self) -> Option<Element> {
        let walker = raw_view_walker();
        if walker.is_null() {
            return None;
        }
        let mut out: Ptr = std::ptr::null_mut();
        let hr = vcall!(
            walker,
            iw::GET_PARENT_ELEMENT,
            (Ptr, *mut Ptr),
            (self.ptr, &mut out as *mut Ptr)
        );
        if hr < 0 {
            return None;
        }
        Element::own(out)
    }

    pub fn first_child(&self) -> Option<Element> {
        let walker = raw_view_walker();
        if walker.is_null() {
            return None;
        }
        let mut out: Ptr = std::ptr::null_mut();
        let hr = vcall!(
            walker,
            iw::GET_FIRST_CHILD_ELEMENT,
            (Ptr, *mut Ptr),
            (self.ptr, &mut out as *mut Ptr)
        );
        if hr < 0 {
            return None;
        }
        Element::own(out)
    }

    pub fn next_sibling(&self) -> Option<Element> {
        let walker = raw_view_walker();
        if walker.is_null() {
            return None;
        }
        let mut out: Ptr = std::ptr::null_mut();
        let hr = vcall!(
            walker,
            iw::GET_NEXT_SIBLING_ELEMENT,
            (Ptr, *mut Ptr),
            (self.ptr, &mut out as *mut Ptr)
        );
        if hr < 0 {
            return None;
        }
        Element::own(out)
    }

    /// Direct children (uiautomation Control.GetChildren).
    pub fn children(&self) -> Vec<Element> {
        let mut list: Vec<Element> = Vec::new();
        if let Some(mut child) = self.first_child() {
            loop {
                let next = child.next_sibling();
                list.push(child);
                match next {
                    Some(value) => child = value,
                    None => break,
                }
            }
        }
        list
    }

    pub fn name(&self) -> String {
        get_bstr(self.ptr, ie::CURRENT_NAME)
    }

    pub fn automation_id(&self) -> String {
        get_bstr(self.ptr, ie::CURRENT_AUTOMATION_ID)
    }

    pub fn class_name(&self) -> String {
        get_bstr(self.ptr, ie::CURRENT_CLASS_NAME)
    }

    pub fn control_type(&self) -> i32 {
        let mut out: i32 = 0;
        let hr = vcall!(
            self.ptr,
            ie::CURRENT_CONTROL_TYPE,
            (*mut i32),
            (&mut out as *mut i32)
        );
        if hr < 0 {
            0
        } else {
            out
        }
    }

    pub fn bounding_rect(&self) -> Option<win::RECT> {
        let mut out = win::RECT::new(0, 0, 0, 0);
        let hr = vcall!(
            self.ptr,
            ie::CURRENT_BOUNDING_RECTANGLE,
            (*mut win::RECT),
            (&mut out as *mut win::RECT)
        );
        if hr < 0 {
            None
        } else {
            Some(out)
        }
    }

    pub fn native_window_handle(&self) -> isize {
        let mut out: *mut c_void = std::ptr::null_mut();
        let hr = vcall!(
            self.ptr,
            ie::CURRENT_NATIVE_WINDOW_HANDLE,
            (*mut *mut c_void),
            (&mut out as *mut *mut c_void)
        );
        if hr < 0 {
            0
        } else {
            out as isize
        }
    }

    pub fn process_id(&self) -> u32 {
        let mut out: i32 = 0;
        let hr = vcall!(
            self.ptr,
            ie::CURRENT_PROCESS_ID,
            (*mut i32),
            (&mut out as *mut i32)
        );
        if hr < 0 {
            0
        } else {
            out as u32
        }
    }

    pub fn is_offscreen(&self) -> bool {
        let mut out: i32 = 0;
        let hr = vcall!(
            self.ptr,
            ie::CURRENT_IS_OFFSCREEN,
            (*mut i32),
            (&mut out as *mut i32)
        );
        hr >= 0 && out != 0
    }

    /// IUIAutomationElement::SetFocus, true when the call succeeded.
    pub fn set_focus(&self) -> bool {
        if self.ptr.is_null() {
            return false;
        }
        let hr = vcall!(self.ptr, ie::SET_FOCUS, (), ());
        hr == S_OK
    }

    /// Gets a pattern object; the caller owns the returned pointer.
    pub fn pattern(&self, pattern_id: i32) -> Option<Ptr> {
        if self.ptr.is_null() {
            return None;
        }
        let mut out: Ptr = std::ptr::null_mut();
        let hr = vcall!(
            self.ptr,
            ie::GET_CURRENT_PATTERN,
            (i32, *mut Ptr),
            (pattern_id, &mut out as *mut Ptr)
        );
        if hr < 0 || out.is_null() {
            None
        } else {
            Some(out)
        }
    }

    /// SelectionItemPattern.CurrentIsSelected; None when the pattern is absent.
    pub fn selection_state(&self) -> Option<bool> {
        let pattern = self.pattern(crate::uia_gen::UIA_SELECTIONITEMPATTERNID)?;
        let mut out: i32 = 0;
        let hr = vcall!(
            pattern,
            isel::CURRENT_IS_SELECTED,
            (*mut i32),
            (&mut out as *mut i32)
        );
        com_release(pattern);
        if hr < 0 {
            None
        } else {
            Some(out != 0)
        }
    }

    /// SelectionItemPattern.CurrentIsSelected (false when unsupported).
    pub fn is_selected(&self) -> bool {
        self.selection_state().unwrap_or(false)
    }

    /// Control.IsTopLevel from uiautomation: the native window handle is a root.
    pub fn is_top_level(&self) -> bool {
        let handle = self.native_window_handle();
        if handle == 0 {
            return false;
        }
        win::is_top_level(handle)
    }

    /// Control.SetActive from uiautomation.
    pub fn set_active(&self) -> bool {
        let handle = self.native_window_handle();
        if handle == 0 {
            return false;
        }
        if !win::is_top_level(handle) {
            return false;
        }
        win::activate_window(handle)
    }

    pub fn matches(&self, spec: &Spec) -> bool {
        if let Some(value) = &spec.name {
            if &self.name() != value {
                return false;
            }
        }
        if let Some(value) = &spec.class_name {
            if &self.class_name() != value {
                return false;
            }
        }
        if let Some(value) = &spec.automation_id {
            if &self.automation_id() != value {
                return false;
            }
        }
        if let Some(value) = spec.control_type {
            if self.control_type() != value {
                return false;
            }
        }
        true
    }

    /// WalkControl/FindControl port: depth limited pre-order depth first
    /// search that never compares the start element itself.
    pub fn find_first(&self, spec: &Spec, max_depth: u32) -> Option<Element> {
        if spec.is_empty() || max_depth == 0 || self.ptr.is_null() {
            return None;
        }
        let mut stack: Vec<Element> = Vec::new();
        let mut node = match self.first_child() {
            Some(value) => value,
            None => return None,
        };
        let mut depth: u32 = 1;
        loop {
            if node.matches(spec) {
                return Some(node);
            }
            let mut descended = false;
            // Python WalkControl yields nodes at depths 1..=maxDepth and descends while
            // the parent depth is below maxDepth, so descendants at exactly maxDepth are
            // still visited.
            if depth < max_depth {
                if let Some(child) = node.first_child() {
                    stack.push(node.clone());
                    node = child;
                    depth += 1;
                    descended = true;
                }
            }
            if descended {
                continue;
            }
            loop {
                if let Some(sibling) = node.next_sibling() {
                    node = sibling;
                    break;
                }
                match stack.pop() {
                    Some(parent) => {
                        node = parent;
                        depth -= 1;
                        if depth == 0 {
                            return None;
                        }
                    }
                    None => return None,
                }
            }
        }
    }

    /// All matches inside the depth limit, in walk order.
    pub fn find_all(&self, spec: &Spec, max_depth: u32) -> Vec<Element> {
        let mut found: Vec<Element> = Vec::new();
        if spec.is_empty() || max_depth == 0 || self.ptr.is_null() {
            return found;
        }
        let mut stack: Vec<Element> = Vec::new();
        let mut node = match self.first_child() {
            Some(value) => value,
            None => return found,
        };
        let mut depth: u32 = 1;
        loop {
            if node.matches(spec) {
                found.push(node.clone());
            }
            let mut descended = false;
            // Python WalkControl yields nodes at depths 1..=maxDepth and descends while
            // the parent depth is below maxDepth, so descendants at exactly maxDepth are
            // still visited.
            if depth < max_depth {
                if let Some(child) = node.first_child() {
                    stack.push(node.clone());
                    node = child;
                    depth += 1;
                    descended = true;
                }
            }
            if descended {
                continue;
            }
            loop {
                if let Some(sibling) = node.next_sibling() {
                    node = sibling;
                    break;
                }
                match stack.pop() {
                    Some(parent) => {
                        node = parent;
                        depth -= 1;
                        if depth == 0 {
                            return found;
                        }
                    }
                    None => return found,
                }
            }
        }
    }

    /// Count of element array children through FindAll (unused helper kept for
    /// diagnostics: it exercises the IUIAutomationElementArray vtable).
    pub fn find_all_native(&self, spec: &Spec, descendants: bool) -> Vec<Element> {
        let mut out: Vec<Element> = Vec::new();
        if spec.is_empty() || self.ptr.is_null() {
            return out;
        }
        let mut condition: Ptr = std::ptr::null_mut();
        for (property, value) in spec.conditions() {
            let mut single: Ptr = std::ptr::null_mut();
            let hr = vcall!(
                automation(),
                ia::CREATE_PROPERTY_CONDITION,
                (i32, win::VARIANT, *mut Ptr),
                (property, value, &mut single as *mut Ptr)
            );
            // CreatePropertyCondition copies the value (comtypes frees its
            // VARIANT right after the call), so this BSTR copy is ours to free.
            if value.vt == win::VT_BSTR {
                win::free_bstr(value.data[0] as *mut u16);
            }
            if hr < 0 || single.is_null() {
                continue;
            }
            if condition.is_null() {
                condition = single;
                continue;
            }
            let mut combined: Ptr = std::ptr::null_mut();
            let hr = vcall!(
                automation(),
                ia::CREATE_AND_CONDITION,
                (Ptr, Ptr, *mut Ptr),
                (condition, single, &mut combined as *mut Ptr)
            );
            if hr >= 0 && !combined.is_null() {
                com_release(condition);
                com_release(single);
                condition = combined;
            } else {
                // Keep the previous condition alive: releasing it here used to
                // leave a dangling pointer that the next loop iteration reused.
                com_release(single);
            }
        }
        if condition.is_null() {
            return out;
        }
        let scope = if descendants {
            TREE_SCOPE_DESCENDANTS
        } else {
            TREE_SCOPE_CHILDREN
        };
        let mut array: Ptr = std::ptr::null_mut();
        let hr = vcall!(
            self.ptr,
            ie::FIND_ALL,
            (i32, Ptr, *mut Ptr),
            (scope, condition, &mut array as *mut Ptr)
        );
        com_release(condition);
        if hr < 0 || array.is_null() {
            return out;
        }
        let mut length: i32 = 0;
        let hr = vcall!(array, iarr::LENGTH, (*mut i32), (&mut length as *mut i32));
        if hr >= 0 {
            let mut index: i32 = 0;
            while index < length {
                let mut element: Ptr = std::ptr::null_mut();
                let hr = vcall!(
                    array,
                    iarr::GET_ELEMENT,
                    (i32, *mut Ptr),
                    (index, &mut element as *mut Ptr)
                );
                if hr >= 0 && !element.is_null() {
                    out.push(Element { ptr: element });
                }
                index += 1;
            }
        }
        com_release(array);
        out
    }

    /// Number of descendants reported by the native FindAll(TrueCondition).
    /// Used by diagnostics to validate the walker based search.
    pub fn descendant_count_native(&self) -> usize {
        if self.ptr.is_null() {
            return 0;
        }
        let mut condition: Ptr = std::ptr::null_mut();
        let hr = vcall!(
            automation(),
            ia::CREATE_TRUE_CONDITION,
            (*mut Ptr),
            (&mut condition as *mut Ptr)
        );
        if hr < 0 || condition.is_null() {
            return 0;
        }
        let mut array: Ptr = std::ptr::null_mut();
        let hr = vcall!(
            self.ptr,
            ie::FIND_ALL,
            (i32, Ptr, *mut Ptr),
            (TREE_SCOPE_DESCENDANTS, condition, &mut array as *mut Ptr)
        );
        com_release(condition);
        if hr < 0 || array.is_null() {
            return 0;
        }
        let mut length: i32 = 0;
        let _ = vcall!(array, iarr::LENGTH, (*mut i32), (&mut length as *mut i32));
        com_release(array);
        if length < 0 {
            0
        } else {
            length as usize
        }
    }

    /// Relative depth to the given ancestor (built for diagnostics).
    pub fn depth_below(&self, ancestor: &Element) -> Option<u32> {
        let mut depth = 0u32;
        let mut current = self.parent();
        while let Some(node) = current {
            depth += 1;
            if node.ptr == ancestor.ptr {
                return Some(depth);
            }
            if depth > 512 {
                return None;
            }
            current = node.parent();
        }
        None
    }
}

impl Spec {
    /// Property/value pairs for native condition creation.
    fn conditions(&self) -> Vec<(i32, win::VARIANT)> {
        let mut list: Vec<(i32, win::VARIANT)> = Vec::new();
        if let Some(value) = &self.name {
            list.push((
                crate::uia_gen::UIA_NAMEPROPERTYID,
                win::VARIANT::bstr(win::bstr(value)),
            ));
        }
        if let Some(value) = &self.class_name {
            list.push((
                crate::uia_gen::UIA_CLASSNAMEPROPERTYID,
                win::VARIANT::bstr(win::bstr(value)),
            ));
        }
        if let Some(value) = &self.automation_id {
            list.push((
                crate::uia_gen::UIA_AUTOMATIONIDPROPERTYID,
                win::VARIANT::bstr(win::bstr(value)),
            ));
        }
        if let Some(value) = self.control_type {
            list.push((
                crate::uia_gen::UIA_CONTROLTYPEPROPERTYID,
                win::VARIANT::i4(value),
            ));
        }
        list
    }
}
