//! WeChat's bundled OCR engine (wxocr.dll) driven over mojo IPC.
//!
//! WeChat 4.x ships a native OCR service as a separate child process
//! (weixin.exe --type=wxocr). The child is launched and talked to through
//! mmmojo_64.dll, which is a thin mojo wrapper exported from the WeChat
//! runtime directory. Messages are protobuf encoded.
//!
//! Everything here is std plus hand written FFI: the DLL is loaded at runtime
//! from the local WeChat installation, so no WeChat binary is redistributed
//! with this crate.
//!
//! Wire protocol (WeChat 4.x):
//!   * the service pushes request_id 10001 with { supported = true } once ready
//!   * we push request_id 10010 with ParseOCRReqMessage { task_id, pic_path, rt }
//!   * it pushes request_id 10011 with ParseOCRRespMessage { task_id, err_code, res }
//!
//! The picture is referenced by absolute path, so the engine receives a PNG
//! written to the temp directory by the caller.

use std::collections::HashMap;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicPtr, AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::Duration;

use crate::ocr::{Bounds, OcrLine, OcrText, OcrWord};

const TARGET: &str = "wxocr";

// MMMojoInfoMethod
const METHOD_PUSH: i32 = 1;

// mmmojo environment callback types
const CALLBACK_USER_DATA: i32 = 0;
const CALLBACK_READ_PUSH: i32 = 1;
const CALLBACK_READ_PULL: i32 = 2;
const CALLBACK_READ_SHARED: i32 = 3;
const CALLBACK_REMOTE_CONNECT: i32 = 4;
const CALLBACK_REMOTE_DISCONNECT: i32 = 5;
const CALLBACK_REMOTE_LAUNCHED: i32 = 6;
const CALLBACK_REMOTE_LAUNCH_FAILED: i32 = 7;
const CALLBACK_REMOTE_ERROR: i32 = 8;

// mmmojo environment init params
const PARAM_HOST_PROCESS: i32 = 0;
const PARAM_EXE_PATH: i32 = 2;

// WeChat 4.x OCR request ids
const REQUEST_HANDSHAKE: i32 = 10001;
const REQUEST_OCR: i32 = 10010;
const RESPONSE_OCR: i32 = 10011;

const LAUNCH_TIMEOUT_MS: u64 = 15000;
const RECOGNIZE_TIMEOUT_MS: u64 = 20000;

// ---------------------------------------------------------------------------
// mmmojo_64.dll exports
// ---------------------------------------------------------------------------

type InitializeFn = unsafe extern "C" fn(i32, *const *const i8);
type CreateEnvFn = unsafe extern "C" fn() -> *mut c_void;
type EnvActionFn = unsafe extern "C" fn(*mut c_void);
type EnvSetupFn = unsafe extern "C" fn(*mut c_void, i32, ...);
type AppendSwitchFn = unsafe extern "C" fn(*mut c_void, *const i8, *const u16);
type CreateWriteFn = unsafe extern "C" fn(i32, bool, u32) -> *mut c_void;
type WriteRequestFn = unsafe extern "C" fn(*mut c_void, usize) -> *mut c_void;
type SendWriteFn = unsafe extern "C" fn(*mut c_void, *mut c_void) -> bool;
type RemoveWriteFn = unsafe extern "C" fn(*mut c_void);
type ReadRequestFn = unsafe extern "C" fn(*const c_void, *mut u32) -> *const c_void;
type RemoveReadFn = unsafe extern "C" fn(*const c_void);

struct Api {
    initialize: InitializeFn,
    create_env: CreateEnvFn,
    start_env: EnvActionFn,
    stop_env: EnvActionFn,
    remove_env: EnvActionFn,
    set_callbacks: EnvSetupFn,
    set_init_params: EnvSetupFn,
    append_switch: AppendSwitchFn,
    create_write: CreateWriteFn,
    write_request: WriteRequestFn,
    send_write: SendWriteFn,
    remove_write: RemoveWriteFn,
    read_request: ReadRequestFn,
    remove_read: RemoveReadFn,
}

// The function pointers are immutable once loaded, so sharing them between the
// launcher thread and the mojo callback threads is safe.
unsafe impl Send for Api {}
unsafe impl Sync for Api {}

impl Api {
    fn load(module: crate::win::HMODULE) -> Result<Api, String> {
        unsafe {
            Ok(Api {
                initialize: resolve(module, "InitializeMMMojo")?,
                create_env: resolve(module, "CreateMMMojoEnvironment")?,
                start_env: resolve(module, "StartMMMojoEnvironment")?,
                stop_env: resolve(module, "StopMMMojoEnvironment")?,
                remove_env: resolve(module, "RemoveMMMojoEnvironment")?,
                set_callbacks: resolve(module, "SetMMMojoEnvironmentCallbacks")?,
                set_init_params: resolve(module, "SetMMMojoEnvironmentInitParams")?,
                append_switch: resolve(module, "AppendMMSubProcessSwitchNative")?,
                create_write: resolve(module, "CreateMMMojoWriteInfo")?,
                write_request: resolve(module, "GetMMMojoWriteInfoRequest")?,
                send_write: resolve(module, "SendMMMojoWriteInfo")?,
                remove_write: resolve(module, "RemoveMMMojoWriteInfo")?,
                read_request: resolve(module, "GetMMMojoReadInfoRequest")?,
                remove_read: resolve(module, "RemoveMMMojoReadInfo")?,
            })
        }
    }
}

unsafe fn resolve<T: Copy>(module: crate::win::HMODULE, name: &str) -> Result<T, String> {
    let address = crate::win::proc_address(module, name);
    if address.is_null() {
        return Err(format!("DLL 缺少导出函数 {}", name));
    }
    Ok(std::mem::transmute_copy::<*mut c_void, T>(&address))
}

static API: OnceLock<Api> = OnceLock::new();

fn api_cached() -> Option<&'static Api> {
    API.get()
}

// ---------------------------------------------------------------------------
// shared state (callback threads <-> caller)
// ---------------------------------------------------------------------------

enum Launch {
    Idle,
    Starting,
    Ready,
    Failed(String),
}

struct Shared {
    launch: Launch,
    handshake: Option<bool>,
    results: HashMap<u64, Result<RawResult, String>>,
}

impl Default for Shared {
    fn default() -> Shared {
        Shared {
            launch: Launch::Idle,
            handshake: None,
            results: HashMap::new(),
        }
    }
}

static SHARED: OnceLock<Mutex<Shared>> = OnceLock::new();
static SHARED_CV: Condvar = Condvar::new();
static INIT: Mutex<()> = Mutex::new(());
static ENV: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static NEXT_TASK: AtomicU64 = AtomicU64::new(2);

fn state() -> &'static Mutex<Shared> {
    SHARED.get_or_init(|| Mutex::new(Shared::default()))
}

fn lock_state() -> std::sync::MutexGuard<'static, Shared> {
    state()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

// ---------------------------------------------------------------------------
// installation discovery
// ---------------------------------------------------------------------------

/// 微信内置 OCR 所需文件的来源。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayoutSource {
    /// 由 wechat-automation bundle 生成的离线包。
    Bundle,
    /// 本机安装的微信客户端。
    Installed,
}

impl LayoutSource {
    pub fn label(self) -> &'static str {
        match self {
            LayoutSource::Bundle => "离线包",
            LayoutSource::Installed => "本机微信",
        }
    }
}

/// 拉起微信 OCR 子进程需要的四个路径。
pub struct Layout {
    pub runtime_dir: PathBuf,
    pub mmmojo: PathBuf,
    pub exe: PathBuf,
    pub app_dir: PathBuf,
    pub source: LayoutSource,
}

/// 放在可执行文件旁边即可离线使用的目录名。
pub const BUNDLE_DIR_NAME: &str = "wechat-ocr-bundle";
/// 显式指定离线包目录的环境变量（便于多份离线包共存）。
pub const BUNDLE_ENV: &str = "WECHAT_AUTOMATION_OCR_BUNDLE";

impl Layout {
    /// 按优先级发现 OCR 所需文件：显式离线包、可执行文件旁边的便携包、默认
    /// 离线包目录，最后才回退到本机安装的微信。
    pub fn discover() -> Result<Layout, String> {
        if let Some(dir) = std::env::var_os(BUNDLE_ENV) {
            let root = PathBuf::from(dir);
            return Self::discover_bundle(&root)
                .map_err(|error| format!("环境变量 {} 指定的离线包不可用: {}", BUNDLE_ENV, error));
        }
        if let Some(root) = exe_dir().map(|dir| dir.join(BUNDLE_DIR_NAME)) {
            if root.is_dir() {
                match Self::discover_bundle(&root) {
                    Ok(layout) => return Ok(layout),
                    Err(error) => log_warn!(
                        TARGET,
                        "忽略不完整的便携离线包 {}: {}",
                        root.display(),
                        error
                    ),
                }
            }
        }
        if let Some(root) = default_bundle_dir() {
            if root.is_dir() {
                match Self::discover_bundle(&root) {
                    Ok(layout) => return Ok(layout),
                    Err(error) => {
                        log_warn!(TARGET, "忽略不完整的离线包 {}: {}", root.display(), error)
                    }
                }
            }
        }
        Self::discover_installed()
    }

    /// 把相对路径补成绝对路径。不用 std::fs::canonicalize：它会带上
    /// Windows 的 \\?\ 前缀，既不利于展示，个别老 API 也不认。
    pub fn absolute(path: &Path) -> Result<PathBuf, String> {
        if path.is_absolute() {
            Ok(path.to_path_buf())
        } else {
            std::env::current_dir()
                .map(|cwd| cwd.join(path))
                .map_err(|error| format!("无法获取当前工作目录: {}", error))
        }
    }

    /// 校验离线包目录：Weixin.exe、runtime 目录下的 mmmojo_64.dll、
    /// plugin 目录下的 wxocr.dll。
    pub fn discover_bundle(root: &Path) -> Result<Layout, String> {
        // Weixin.exe 子进程由 mmmojo 拉起，工作目录与本进程不同，
        // --app-path / --user-lib-dir 用相对路径会让子进程找不到插件而立刻退出。
        let root = Self::absolute(root).map_err(|error| {
            format!(
                "离线包路径 {} 无法解析为绝对路径: {}",
                root.display(),
                error
            )
        })?;
        let exe = root.join("Weixin.exe");
        let runtime_dir = root.join("runtime");
        let mmmojo = runtime_dir.join("mmmojo_64.dll");
        let app_dir = root.join("plugin");
        let plugin_dll = app_dir.join("wxocr.dll");
        let mut missing: Vec<String> = Vec::new();
        if !exe.is_file() {
            missing.push(exe.display().to_string());
        }
        if !mmmojo.is_file() {
            missing.push(mmmojo.display().to_string());
        }
        if !plugin_dll.is_file() {
            missing.push(plugin_dll.display().to_string());
        }
        if !missing.is_empty() {
            return Err(format!(
                "离线包 {} 缺少文件: {}（可用 wechat-automation bundle 重新生成）",
                root.display(),
                missing.join("、")
            ));
        }
        Ok(Layout {
            runtime_dir,
            mmmojo,
            exe,
            app_dir,
            source: LayoutSource::Bundle,
        })
    }

    /// 从本机安装的微信客户端发现 OCR 所需文件（也是 bundle 子命令的源）。
    pub fn discover_installed() -> Result<Layout, String> {
        let install = install_dir().ok_or_else(|| {
            "未找到微信安装目录（读取注册表 InstallPath 与微信进程路径均失败）".to_string()
        })?;
        let (runtime_dir, mmmojo) = runtime_with_mmmojo(&install).ok_or_else(|| {
            format!(
                "在 {} 下未找到 mmmojo_64.dll（微信 3.x 为 mmmojo.dll），请确认微信 PC 客户端安装完整",
                install.display()
            )
        })?;
        let exe = find_weixin_exe(&install).ok_or_else(|| {
            format!(
                "在 {} 下未找到 Weixin.exe，请确认微信 PC 客户端安装完整",
                install.display()
            )
        })?;
        let app_dir = wechat_ocr_plugin_dir().ok_or_else(|| {
            "未找到微信 OCR 插件目录（%APPDATA%\\Tencent\\xwechat\\XPlugin\\plugins\\WeChatOcr\\<版本>\\extracted\\wxocr.dll）"
                .to_string()
        })?;
        Ok(Layout {
            runtime_dir,
            mmmojo,
            exe,
            app_dir,
            source: LayoutSource::Installed,
        })
    }

    fn app_name(&self) -> String {
        // 微信 4.x 的子进程 type 取插件 dll 的文件名（wxocr.dll -> wxocr），
        // 不是所在目录名；用目录名会让子进程启动后立刻退出。
        "wxocr".to_string()
    }
}

/// 当前可执行文件所在目录。
pub fn exe_dir() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(|dir| dir.to_path_buf()))
}

/// 默认离线包目录：LOCALAPPDATA 下的 wechat-automation/wechat-ocr-bundle。
pub fn default_bundle_dir() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .map(|dir| dir.join("wechat-automation").join(BUNDLE_DIR_NAME))
}

fn install_dir() -> Option<PathBuf> {
    for key in ["Software\\Tencent\\Weixin", "Software\\Tencent\\WeChat"] {
        if let Some(path) =
            crate::win::read_registry_string(crate::win::HKEY_CURRENT_USER, key, "InstallPath")
        {
            let candidate = PathBuf::from(path);
            if candidate.is_dir() {
                return Some(candidate);
            }
        }
    }
    let hwnd = crate::win::find_wechat_window()?;
    let pid = crate::win::window_pid(hwnd);
    let exe = crate::win::process_image_path(pid)?;
    exe.parent().map(|dir| dir.to_path_buf())
}

fn version_key(name: &str) -> Vec<u64> {
    let mut parts: Vec<u64> = name
        .split('.')
        .map(|part| part.parse::<u64>().unwrap_or(0))
        .collect();
    while parts.len() < 4 {
        parts.push(0);
    }
    parts
}

fn runtime_with_mmmojo(install: &Path) -> Option<(PathBuf, PathBuf)> {
    let direct = install.join("mmmojo_64.dll");
    if direct.is_file() {
        return Some((install.to_path_buf(), direct));
    }
    let mut candidates: Vec<(Vec<u64>, PathBuf, PathBuf)> = Vec::new();
    let entries = std::fs::read_dir(install).ok()?;
    for entry in entries.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let dll = dir.join("mmmojo_64.dll");
        if dll.is_file() {
            let name = dir
                .file_name()
                .map(|value| value.to_string_lossy().to_string())
                .unwrap_or_default();
            candidates.push((version_key(&name), dir, dll));
        }
    }
    candidates.sort_by(|left, right| left.0.cmp(&right.0));
    candidates.pop().map(|(_, dir, dll)| (dir, dll))
}

fn find_weixin_exe(install: &Path) -> Option<PathBuf> {
    for name in ["Weixin.exe", "WeChat.exe"] {
        let candidate = install.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn wechat_ocr_plugin_dir() -> Option<PathBuf> {
    let appdata = std::env::var_os("APPDATA")?;
    let root = PathBuf::from(appdata)
        .join("Tencent")
        .join("xwechat")
        .join("XPlugin")
        .join("plugins")
        .join("WeChatOcr");
    let mut candidates: Vec<(Vec<u64>, PathBuf)> = Vec::new();
    for entry in std::fs::read_dir(&root).ok()? {
        let dir = entry.ok()?.path();
        let dll = dir.join("extracted").join("wxocr.dll");
        if dll.is_file() {
            let name = dir
                .file_name()
                .map(|value| value.to_string_lossy().to_string())
                .unwrap_or_default();
            candidates.push((version_key(&name), dir.join("extracted")));
        }
    }
    candidates.sort_by(|left, right| left.0.cmp(&right.0));
    candidates.pop().map(|(_, dir)| dir)
}

// ---------------------------------------------------------------------------
// callbacks
// ---------------------------------------------------------------------------

unsafe extern "system" fn on_read_push(
    request_id: i32,
    request_info: *const c_void,
    _user_data: *mut c_void,
) {
    let api = match api_cached() {
        Some(api) => api,
        None => return,
    };
    if request_info.is_null() {
        return;
    }
    let mut size: u32 = 0;
    let pointer = (api.read_request)(request_info, &mut size);
    let mut payload: Vec<u8> = Vec::new();
    if !pointer.is_null() && size > 0 {
        payload.extend_from_slice(std::slice::from_raw_parts(
            pointer as *const u8,
            size as usize,
        ));
    }
    (api.remove_read)(request_info as *mut c_void);
    dispatch(request_id, &payload);
}

unsafe extern "system" fn on_remote_connect(_: i32, _: *const c_void, _: *mut c_void) {
    log_debug!(TARGET, "微信 OCR 子进程已连接");
}

unsafe extern "system" fn on_remote_disconnect(_: i32, _: *const c_void, _: *mut c_void) {
    log_warn!(TARGET, "微信 OCR 子进程连接已断开");
}

unsafe extern "system" fn on_remote_launched(_: i32, _: *const c_void, _: *mut c_void) {
    log_debug!(TARGET, "微信 OCR 子进程已启动");
}

unsafe extern "system" fn on_remote_launch_failed(_: i32, _: *const c_void, _: *mut c_void) {
    log_error!(TARGET, "微信 OCR 子进程启动失败");
}

unsafe extern "system" fn on_remote_error(_: i32, _: *const c_void, _: *mut c_void) {
    log_error!(TARGET, "微信 OCR 子进程报告 mojo 错误");
}

unsafe extern "system" fn on_ignored(_: i32, _: *const c_void, _: *mut c_void) {}

fn dispatch(request_id: i32, payload: &[u8]) {
    match request_id {
        REQUEST_HANDSHAKE => {
            let mut supported = false;
            let decoded = crate::pb::decode_message(payload, |field, value| {
                if field == 1 {
                    supported = value.as_bool().unwrap_or(false);
                }
                Ok(())
            });
            if let Err(error) = decoded {
                log_error!(TARGET, "解析握手消息失败: {}", error);
            }
            let mut guard = lock_state();
            guard.handshake = Some(supported);
            drop(guard);
            SHARED_CV.notify_all();
        }
        RESPONSE_OCR => match decode_response(payload) {
            Ok(result) => {
                let task_id = result.task_id;
                let failed = result.err_code != 0;
                let mut guard = lock_state();
                let stored = if failed {
                    Err(format!("微信 OCR 返回错误码 {}", result.err_code))
                } else {
                    Ok(result)
                };
                guard.results.insert(task_id, stored);
                drop(guard);
                SHARED_CV.notify_all();
            }
            Err(error) => log_error!(TARGET, "解析 OCR 结果失败: {}", error),
        },
        other => log_debug!(
            TARGET,
            "收到未处理的 mojo 消息: request_id={}, {} 字节",
            other,
            payload.len()
        ),
    }
}

// ---------------------------------------------------------------------------
// protobuf messages
// ---------------------------------------------------------------------------

#[derive(Default)]
struct RawChar {
    text: String,
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
}

#[derive(Default)]
struct RawLine {
    text: String,
    rate: f32,
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
    chars: Vec<RawChar>,
}

#[derive(Default)]
struct RawResult {
    task_id: u64,
    err_code: i32,
    width: u32,
    height: u32,
    lines: Vec<RawLine>,
}

fn decode_response(data: &[u8]) -> Result<RawResult, String> {
    let mut result = RawResult::default();
    crate::pb::decode_message(data, |field, value| {
        match field {
            1 => result.task_id = value.as_u64().unwrap_or(0),
            2 => result.err_code = value.as_i32().unwrap_or(0),
            3 => {
                if let Some(bytes) = value.as_bytes() {
                    decode_result_info(bytes, &mut result)?;
                }
            }
            _ => {}
        }
        Ok(())
    })?;
    Ok(result)
}

fn decode_result_info(data: &[u8], result: &mut RawResult) -> Result<(), String> {
    crate::pb::decode_message(data, |field, value| {
        match field {
            3 => {
                if let Some(bytes) = value.as_bytes() {
                    let mut line = RawLine::default();
                    decode_line(bytes, &mut line)?;
                    result.lines.push(line);
                }
            }
            4 => result.width = value.as_u64().unwrap_or(0) as u32,
            5 => result.height = value.as_u64().unwrap_or(0) as u32,
            _ => {}
        }
        Ok(())
    })
}

fn decode_line(data: &[u8], line: &mut RawLine) -> Result<(), String> {
    crate::pb::decode_message(data, |field, value| {
        match field {
            2 => line.text = value.as_str().unwrap_or("").to_string(),
            3 => line.rate = value.as_f32().unwrap_or(0.0),
            4 => {
                if let Some(bytes) = value.as_bytes() {
                    let mut block = RawChar::default();
                    decode_char(bytes, &mut block)?;
                    line.chars.push(block);
                }
            }
            5 => line.left = value.as_f32().unwrap_or(0.0),
            6 => line.top = value.as_f32().unwrap_or(0.0),
            7 => line.right = value.as_f32().unwrap_or(0.0),
            8 => line.bottom = value.as_f32().unwrap_or(0.0),
            _ => {}
        }
        Ok(())
    })
}

fn decode_char(data: &[u8], block: &mut RawChar) -> Result<(), String> {
    crate::pb::decode_message(data, |field, value| {
        match field {
            1 => {
                if let Some(bytes) = value.as_bytes() {
                    let rect = decode_box(bytes)?;
                    block.left = rect.0;
                    block.top = rect.1;
                    block.right = rect.2;
                    block.bottom = rect.3;
                }
            }
            2 => block.text = value.as_str().unwrap_or("").to_string(),
            _ => {}
        }
        Ok(())
    })
}

/// A Box is four corner points; returns (left, top, right, bottom).
fn decode_box(data: &[u8]) -> Result<(f32, f32, f32, f32), String> {
    let mut points: Vec<(f32, f32)> = Vec::new();
    crate::pb::decode_message(data, |field, value| {
        if (1..=4).contains(&field) {
            if let Some(bytes) = value.as_bytes() {
                points.push(decode_point(bytes)?);
            }
        }
        Ok(())
    })?;
    if points.is_empty() {
        return Ok((0.0, 0.0, 0.0, 0.0));
    }
    let mut left = f32::MAX;
    let mut top = f32::MAX;
    let mut right = f32::MIN;
    let mut bottom = f32::MIN;
    for (x, y) in points {
        left = left.min(x);
        top = top.min(y);
        right = right.max(x);
        bottom = bottom.max(y);
    }
    Ok((left, top, right, bottom))
}

fn decode_point(data: &[u8]) -> Result<(f32, f32), String> {
    let mut x = 0.0f32;
    let mut y = 0.0f32;
    crate::pb::decode_message(data, |field, value| {
        match field {
            1 => x = value.as_f32().unwrap_or(0.0),
            2 => y = value.as_f32().unwrap_or(0.0),
            _ => {}
        }
        Ok(())
    })?;
    Ok((x, y))
}

impl RawResult {
    fn into_text(self) -> OcrText {
        let mut lines: Vec<OcrLine> = Vec::new();
        for raw in self.lines {
            let text = raw.text.trim().to_string();
            if text.is_empty() {
                continue;
            }
            let bounds = line_bounds(&raw);
            let words = line_words(&raw);
            lines.push(OcrLine {
                text,
                bounds,
                words,
            });
        }
        let text = lines
            .iter()
            .map(|line| line.text.clone())
            .collect::<Vec<String>>()
            .join("\n");
        OcrText { text, lines }
    }
}

fn line_bounds(raw: &RawLine) -> Bounds {
    let mut left = raw.left;
    let mut top = raw.top;
    let mut right = raw.right;
    let mut bottom = raw.bottom;
    if right <= left || bottom <= top {
        // Fall back to the union of the character boxes when the line level
        // rectangle is missing.
        left = f32::MAX;
        top = f32::MAX;
        right = f32::MIN;
        bottom = f32::MIN;
        for block in &raw.chars {
            if block.right <= block.left || block.bottom <= block.top {
                continue;
            }
            left = left.min(block.left);
            top = top.min(block.top);
            right = right.max(block.right);
            bottom = bottom.max(block.bottom);
        }
        if right <= left || bottom <= top {
            return Bounds {
                x: 0.0,
                y: 0.0,
                width: 0.0,
                height: 0.0,
            };
        }
    }
    Bounds {
        x: left,
        y: top,
        width: right - left,
        height: bottom - top,
    }
}

fn line_words(raw: &RawLine) -> Vec<OcrWord> {
    let mut words: Vec<OcrWord> = Vec::new();
    let mut text = String::new();
    let mut bounds: Option<Bounds> = None;
    for block in &raw.chars {
        let piece = block.text.trim();
        if block.right <= block.left || block.bottom <= block.top {
            if !piece.is_empty() {
                text.push_str(piece);
            }
            continue;
        }
        if piece.is_empty() {
            continue;
        }
        text.push_str(piece);
        let rect = Bounds {
            x: block.left,
            y: block.top,
            width: block.right - block.left,
            height: block.bottom - block.top,
        };
        bounds = Some(match bounds {
            Some(existing) => existing.union(rect),
            None => rect,
        });
    }
    if !text.is_empty() {
        if let Some(rect) = bounds {
            words.push(OcrWord { text, bounds: rect });
        }
    }
    if words.is_empty() {
        let line_text = raw.text.trim().to_string();
        if !line_text.is_empty() {
            words.push(OcrWord {
                text: line_text,
                bounds: line_bounds(raw),
            });
        }
    }
    words
}

// ---------------------------------------------------------------------------
// launch
// ---------------------------------------------------------------------------

/// Starts the WeChat OCR child process on first use.
pub fn ensure_engine() -> Result<(), String> {
    {
        let guard = lock_state();
        match &guard.launch {
            Launch::Ready => return Ok(()),
            Launch::Failed(error) => return Err(error.clone()),
            _ => {}
        }
    }
    let _serialized = INIT.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    {
        let guard = lock_state();
        match &guard.launch {
            Launch::Ready => return Ok(()),
            Launch::Failed(error) => return Err(error.clone()),
            _ => {}
        }
    }
    let outcome = launch_engine();
    let mut guard = lock_state();
    match &outcome {
        Ok(()) => guard.launch = Launch::Ready,
        Err(error) => {
            guard.launch = Launch::Failed(error.clone());
            log_error!(TARGET, "微信内置 OCR 启动失败: {}", error);
        }
    }
    outcome
}

fn launch_engine() -> Result<(), String> {
    let layout = Layout::discover()?;
    log_info!(
        TARGET,
        "启动微信内置 OCR（{}）: 运行时={}, 插件={}",
        layout.source.label(),
        layout.runtime_dir.display(),
        layout.app_dir.display()
    );

    let api = match api_cached() {
        Some(api) => api,
        None => {
            let module = crate::win::load_library(&layout.mmmojo.to_string_lossy())
                .ok_or_else(|| format!("无法加载 {}", layout.mmmojo.display()))?;
            let loaded = Api::load(module)?;
            let _ = API.set(loaded);
            API.get()
                .ok_or_else(|| "加载 mmmojo 导出函数失败".to_string())?
        }
    };

    unsafe {
        (api.initialize)(0, std::ptr::null());
    }
    let env = unsafe { (api.create_env)() };
    if env.is_null() {
        return Err("CreateMMMojoEnvironment 返回空指针".to_string());
    }
    ENV.store(env, Ordering::SeqCst);

    unsafe {
        (api.set_callbacks)(env, CALLBACK_USER_DATA, std::ptr::null_mut::<c_void>());
        (api.set_callbacks)(
            env,
            CALLBACK_READ_PUSH,
            on_read_push as *const () as *mut c_void,
        );
        (api.set_callbacks)(
            env,
            CALLBACK_READ_PULL,
            on_read_push as *const () as *mut c_void,
        );
        (api.set_callbacks)(
            env,
            CALLBACK_READ_SHARED,
            on_ignored as *const () as *mut c_void,
        );
        (api.set_callbacks)(
            env,
            CALLBACK_REMOTE_CONNECT,
            on_remote_connect as *const () as *mut c_void,
        );
        (api.set_callbacks)(
            env,
            CALLBACK_REMOTE_DISCONNECT,
            on_remote_disconnect as *const () as *mut c_void,
        );
        (api.set_callbacks)(
            env,
            CALLBACK_REMOTE_LAUNCHED,
            on_remote_launched as *const () as *mut c_void,
        );
        (api.set_callbacks)(
            env,
            CALLBACK_REMOTE_LAUNCH_FAILED,
            on_remote_launch_failed as *const () as *mut c_void,
        );
        (api.set_callbacks)(
            env,
            CALLBACK_REMOTE_ERROR,
            on_remote_error as *const () as *mut c_void,
        );

        (api.set_init_params)(env, PARAM_HOST_PROCESS, 1i32);
        let exe = crate::win::wide(&layout.exe.to_string_lossy());
        (api.set_init_params)(env, PARAM_EXE_PATH, exe.as_ptr());

        let no_sandbox = c_string("no-sandbox");
        let empty = crate::win::wide("");
        (api.append_switch)(env, no_sandbox.as_ptr(), empty.as_ptr());
        let user_lib = c_string("user-lib-dir");
        let runtime = crate::win::wide(&layout.runtime_dir.to_string_lossy());
        (api.append_switch)(env, user_lib.as_ptr(), runtime.as_ptr());
        let kind = c_string("type");
        let app_name_wide = crate::win::wide(&layout.app_name());
        (api.append_switch)(env, kind.as_ptr(), app_name_wide.as_ptr());
        let app_path = c_string("app-path");
        let app_dir = crate::win::wide(&layout.app_dir.to_string_lossy());
        (api.append_switch)(env, app_path.as_ptr(), app_dir.as_ptr());

        // StartMMMojoEnvironment 返回 void；启动失败只会通过回调报告。
        (api.start_env)(env);
    }

    let deadline = crate::win::tick_ms() + LAUNCH_TIMEOUT_MS;
    let mut guard = lock_state();
    loop {
        if let Some(supported) = guard.handshake {
            drop(guard);
            if supported {
                log_info!(TARGET, "微信内置 OCR 已就绪");
                return Ok(());
            }
            return Err("微信内置 OCR 握手返回不支持".to_string());
        }
        let now = crate::win::tick_ms();
        if now >= deadline {
            drop(guard);
            return Err(format!(
                "启动微信内置 OCR 超时（{} 秒内未收到握手消息）",
                LAUNCH_TIMEOUT_MS / 1000
            ));
        }
        let slice = (deadline - now).min(200);
        let (next, _timeout) = SHARED_CV
            .wait_timeout(guard, Duration::from_millis(slice))
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard = next;
    }
}

fn c_string(text: &str) -> Vec<i8> {
    let mut bytes: Vec<i8> = text.as_bytes().iter().map(|byte| *byte as i8).collect();
    bytes.push(0);
    bytes
}

// ---------------------------------------------------------------------------
// requests
// ---------------------------------------------------------------------------

fn next_task_id() -> u64 {
    NEXT_TASK.fetch_add(1, Ordering::SeqCst)
}

fn send_message(request_id: i32, payload: &[u8]) -> Result<(), String> {
    let env = ENV.load(Ordering::SeqCst);
    if env.is_null() {
        return Err("微信内置 OCR 尚未启动".to_string());
    }
    let api = api_cached().ok_or_else(|| "微信内置 OCR 尚未启动".to_string())?;
    unsafe {
        let info = (api.create_write)(METHOD_PUSH, false, request_id as u32);
        if info.is_null() {
            return Err("CreateMMMojoWriteInfo 返回空指针".to_string());
        }
        let request = (api.write_request)(info, payload.len());
        if request.is_null() {
            (api.remove_write)(info);
            return Err("GetMMMojoWriteInfoRequest 返回空指针".to_string());
        }
        std::ptr::copy_nonoverlapping(payload.as_ptr(), request as *mut u8, payload.len());
        if !(api.send_write)(env, info) {
            (api.remove_write)(info);
            return Err("SendMMMojoWriteInfo 返回失败".to_string());
        }
    }
    Ok(())
}

fn wait_result(task_id: u64) -> Result<RawResult, String> {
    let deadline = crate::win::tick_ms() + RECOGNIZE_TIMEOUT_MS;
    let mut guard = lock_state();
    loop {
        if let Some(stored) = guard.results.remove(&task_id) {
            drop(guard);
            return stored;
        }
        if let Launch::Failed(error) = &guard.launch {
            let error = error.clone();
            drop(guard);
            return Err(error);
        }
        let now = crate::win::tick_ms();
        if now >= deadline {
            drop(guard);
            return Err(format!(
                "等待微信 OCR 结果超时（{} 秒）",
                RECOGNIZE_TIMEOUT_MS / 1000
            ));
        }
        let slice = (deadline - now).min(200);
        let (next, _timeout) = SHARED_CV
            .wait_timeout(guard, Duration::from_millis(slice))
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard = next;
    }
}

/// Recognizes one PNG file through WeChat's OCR engine.
pub fn recognize_png_path(path: &Path) -> Result<OcrText, String> {
    ensure_engine()?;
    let text = path
        .to_str()
        .ok_or_else(|| "OCR 图片路径不是有效 UTF-8".to_string())?;
    let task_id = next_task_id();
    let mut writer = crate::pb::Writer::new();
    writer.uint64(1, task_id);
    writer.string(2, text);
    writer.message(6, |inner| {
        inner.bool(1, true);
        inner.bool(2, true);
        inner.bool(3, false);
    });
    send_message(REQUEST_OCR, &writer.into_vec())?;
    Ok(wait_result(task_id)?.into_text())
}

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_png_path() -> String {
    let count = TEMP_COUNTER.fetch_add(1, Ordering::SeqCst);
    let name = format!("wxocr_{}_{}.png", crate::win::tick_ms(), count);
    crate::win::temp_dir()
        .join(name)
        .to_string_lossy()
        .to_string()
}

/// Recognizes top-down BGRA pixels through WeChat's OCR engine.
pub fn recognize_bgra(width: u32, height: u32, pixels: &[u8]) -> Result<OcrText, String> {
    if width == 0 || height == 0 {
        return Err("图片尺寸无效".to_string());
    }
    let path = temp_png_path();
    crate::image::save_png_bgra(width, height, pixels, &path)?;
    let outcome = recognize_png_path(Path::new(&path));
    let _ = std::fs::remove_file(&path);
    outcome
}

/// Human readable status used by doctor and the ocr subcommand.
/// 静默检查微信内置 OCR 所需的文件是否存在（不会启动子进程）。
pub fn available() -> bool {
    Layout::discover().is_ok()
}

pub fn describe() -> String {
    match Layout::discover() {
        Ok(layout) => format!(
            "微信内置 OCR 可用（来源 {}；运行时 {}，插件 {}）",
            layout.source.label(),
            layout.runtime_dir.display(),
            layout.app_dir.display()
        ),
        Err(error) => format!("微信内置 OCR 不可用: {}", error),
    }
}

/// Stops the OCR child process. Safe to call when it never started.
pub fn shutdown() {
    let env = ENV.swap(std::ptr::null_mut(), Ordering::SeqCst);
    if env.is_null() {
        return;
    }
    if let Some(api) = api_cached() {
        unsafe {
            (api.stop_env)(env);
            (api.remove_env)(env);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_key_sorts_numerically() {
        assert!(version_key("8096") > version_key("999"));
        assert!(version_key("4.2.0.53") > version_key("4.1.9"));
        assert_eq!(version_key("4.2"), vec![4, 2, 0, 0]);
    }

    #[test]
    fn decodes_result_wire_format() {
        let mut line = crate::pb::Writer::new();
        line.string(2, "陈伟鹏");
        line.float(3, 0.99);
        line.float(5, 10.0);
        line.float(6, 20.0);
        line.float(7, 50.0);
        line.float(8, 32.0);

        let mut info = crate::pb::Writer::new();
        info.bytes(3, line.as_slice());
        info.uint64(4, 100);
        info.uint64(5, 50);

        let mut response = crate::pb::Writer::new();
        response.uint64(1, 7);
        response.int32(2, 0);
        response.bytes(3, info.as_slice());

        let raw = decode_response(response.as_slice()).unwrap();
        assert_eq!(raw.task_id, 7);
        assert_eq!(raw.err_code, 0);
        assert_eq!(raw.width, 100);
        assert_eq!(raw.height, 50);
        assert_eq!(raw.lines.len(), 1);
        let text = raw.into_text();
        assert_eq!(text.lines[0].text, "陈伟鹏");
        assert_eq!(text.lines[0].bounds.x, 10.0);
        assert_eq!(text.lines[0].bounds.width, 40.0);
    }

    #[test]
    fn decodes_box_corners() {
        let mut point = crate::pb::Writer::new();
        point.float(1, 1.5);
        point.float(2, 2.5);
        let mut corners = crate::pb::Writer::new();
        corners.bytes(1, point.as_slice());
        let rect = decode_box(corners.as_slice()).unwrap();
        assert_eq!(rect, (1.5, 2.5, 1.5, 2.5));
    }
}
