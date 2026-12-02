//! Chinese OCR: WeChat 4.x's bundled wxocr engine first, Windows.Media.Ocr as fallback.
//!
//! Windows 10/11 already ship a Chinese OCR recognizer, so the rule of no
//! external crates can be kept without bundling any model: the recognizer is
//! addressed through the same raw WinRT ABI used elsewhere (see winrt), with
//! hand written vtable calls instead of a crate.
//!
//! Pipeline:
//!   BGRA pixels -> SoftwareBitmap(Bgra8) -> OcrEngine.RecognizeAsync
//!   -> OcrResult -> lines -> words -> bounding boxes.
//!
//! Input usually comes from capture::Image, which is already BGRA and
//! top-down, so it can be handed over without conversion.

#![allow(non_snake_case)]

use std::cell::RefCell;
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::time::{Duration, Instant};

use crate::capture::{Image, MAX_OCR_DIMENSION};
use crate::winrt::{
    self, check, hr_hex, HStringBuf, Obj, HRESULT, HSTRING, IID_IASYNCINFO, IID_ILANGUAGEFACTORY,
    IID_IMEMORYBUFFER, IID_IMEMORYBUFFERBYTEACCESS, IID_IOCRENGINESTATICS,
    IID_ISOFTWAREBITMAP_FACTORY,
};

/// Pixel format accepted by SoftwareBitmap.Create; matches capture::Image.
const PIXEL_FORMAT_BGRA8: i32 = 87;
/// BitmapBufferAccessMode.ReadWrite.
const BUFFER_ACCESS_READ_WRITE: i32 = 1;
/// Preferred OCR language: Simplified Chinese (installed with the system).
pub const OCR_LANGUAGE_TAG: &str = "zh-Hans-CN";
/// How long to wait for RecognizeAsync before giving up.
const RECOGNIZE_TIMEOUT_MS: u128 = 20_000;

/// Which recognizer to use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Engine {
    /// WeChat's bundled OCR first, Windows.Media.Ocr as the fallback.
    Auto,
    /// Only WeChat's bundled OCR (wxocr.dll driven over mojo IPC).
    WeChat,
    /// Only Windows.Media.Ocr (the Windows 10/11 built-in engine).
    System,
}

impl Engine {
    /// Parses the config / command line spelling of an engine name.
    pub fn parse(text: &str) -> Option<Engine> {
        match text.trim().to_ascii_lowercase().as_str() {
            "" | "auto" => Some(Engine::Auto),
            "wechat" | "wx" | "wxocr" | "wechat-ocr" => Some(Engine::WeChat),
            "system" | "windows" | "winrt" | "windows-ocr" => Some(Engine::System),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Engine::Auto => "auto",
            Engine::WeChat => "wechat",
            Engine::System => "system",
        }
    }

    pub fn display(&self) -> &'static str {
        match self {
            Engine::Auto => "自动（微信优先，失败回退系统）",
            Engine::WeChat => "微信内置 OCR",
            Engine::System => "Windows 系统 OCR",
        }
    }
}

static ENGINE_CHOICE: AtomicU8 = AtomicU8::new(0);
/// Set once WeChat's engine failed in this process, so auto mode does not pay
/// the launch timeout for every message.
static WECHAT_DISABLED: AtomicBool = AtomicBool::new(false);

pub fn set_engine_choice(engine: Engine) {
    let code = match engine {
        Engine::Auto => 0,
        Engine::WeChat => 1,
        Engine::System => 2,
    };
    ENGINE_CHOICE.store(code, Ordering::SeqCst);
}

pub fn engine_choice() -> Engine {
    match ENGINE_CHOICE.load(Ordering::SeqCst) {
        1 => Engine::WeChat,
        2 => Engine::System,
        _ => Engine::Auto,
    }
}

/// Reinterprets a vtable entry as the given COM method signature.
macro_rules! method {
    ($object:expr, $slot:expr, $signature:ty) => {{
        let raw = unsafe { winrt::vtable_slot($object.as_ptr(), $slot) };
        unsafe { std::mem::transmute_copy::<*const c_void, $signature>(&raw) }
    }};
}

/// Windows.Foundation.Rect (four f32 fields, ABI order X, Y, Width, Height).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub X: f32,
    pub Y: f32,
    pub Width: f32,
    pub Height: f32,
}

/// A rectangle in image pixels, top-left origin.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Bounds {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Bounds {
    pub fn from_rect(rect: Rect) -> Bounds {
        Bounds {
            x: rect.X,
            y: rect.Y,
            width: rect.Width,
            height: rect.Height,
        }
    }

    pub fn right(&self) -> f32 {
        self.x + self.width
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.height
    }

    pub fn center(&self) -> (f32, f32) {
        (self.x + self.width / 2.0, self.y + self.height / 2.0)
    }

    pub fn area(&self) -> f32 {
        self.width * self.height
    }

    pub fn is_empty(&self) -> bool {
        self.width <= 0.0 || self.height <= 0.0
    }

    pub fn contains_point(&self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.right() && py >= self.y && py <= self.bottom()
    }

    /// True when the two rectangles overlap.
    pub fn intersects(&self, other: &Bounds) -> bool {
        self.x < other.right()
            && other.x < self.right()
            && self.y < other.bottom()
            && other.y < self.bottom()
    }

    /// True when other lies inside self, with one pixel of tolerance for
    /// OCR box jitter.
    pub fn contains(&self, other: &Bounds) -> bool {
        other.x >= self.x - 1.0
            && other.y >= self.y - 1.0
            && other.right() <= self.right() + 1.0
            && other.bottom() <= self.bottom() + 1.0
    }

    pub fn union(self, other: Bounds) -> Bounds {
        if other.is_empty() {
            return self;
        }
        if self.is_empty() {
            return other;
        }
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        let right = self.right().max(other.right());
        let bottom = self.bottom().max(other.bottom());
        Bounds {
            x,
            y,
            width: right - x,
            height: bottom - y,
        }
    }
}

/// One recognized word.
#[derive(Clone, Debug, PartialEq)]
pub struct OcrWord {
    pub text: String,
    pub bounds: Bounds,
}

/// One recognized line (text plus the union box of its words).
#[derive(Clone, Debug, PartialEq)]
pub struct OcrLine {
    pub text: String,
    pub bounds: Bounds,
    pub words: Vec<OcrWord>,
}

impl OcrLine {
    pub fn normalized(&self) -> String {
        normalize(&self.text)
    }

    pub fn center(&self) -> (f32, f32) {
        self.bounds.center()
    }
}

/// Result of recognizing one image.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OcrText {
    pub text: String,
    pub lines: Vec<OcrLine>,
}

impl OcrText {
    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    pub fn joined_text(&self) -> String {
        self.lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// All lines concatenated with spacing/punctuation removed.
    pub fn all_normalized(&self) -> String {
        self.lines
            .iter()
            .map(|line| line.normalized())
            .collect::<Vec<_>>()
            .join("")
    }

    pub fn find_exact_line(&self, target: &str) -> Option<&OcrLine> {
        self.find_exact_line_in(target, |_| true)
    }

    pub fn find_exact_line_in<F>(&self, target: &str, accept: F) -> Option<&OcrLine>
    where
        F: Fn(&OcrLine) -> bool,
    {
        let wanted = normalize(target);
        if wanted.is_empty() {
            return None;
        }
        self.lines
            .iter()
            .find(|line| accept(line) && line.normalized() == wanted)
    }

    pub fn find_containing(&self, needle: &str) -> Option<&OcrLine> {
        self.find_containing_in(needle, |_| true)
    }

    pub fn find_containing_in<F>(&self, needle: &str, accept: F) -> Option<&OcrLine>
    where
        F: Fn(&OcrLine) -> bool,
    {
        let wanted = normalize(needle);
        if wanted.is_empty() {
            return None;
        }
        self.lines
            .iter()
            .find(|line| accept(line) && line.normalized().contains(&wanted))
    }
}

// ---------------------------------------------------------------------------
// Text normalization
// ---------------------------------------------------------------------------

/// Normalizes OCR text for comparison: whitespace and punctuation are
/// dropped, full-width ASCII is folded to ASCII, common traditional forms are
/// mapped to simplified ones, and the result is lower-cased.
///
/// Dropping spaces matters because Windows OCR separates Chinese characters
/// with a space (\"陈 伟 鹏\"), and punctuation is noisy for UI labels such as
/// \"双源-ERP/WMS开发\".
pub fn normalize(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for raw in text.chars() {
        let ch = fold_full_width(raw);
        if ch.is_whitespace() {
            continue;
        }
        if let Some(simplified) = simplify_char(ch) {
            for lowered in simplified.to_lowercase() {
                out.push(lowered);
            }
        }
    }
    out
}

fn fold_full_width(ch: char) -> char {
    let code = ch as u32;
    if (0xFF01..=0xFF5E).contains(&code) {
        if let Some(mapped) = char::from_u32(code - 0xFEE0) {
            return mapped;
        }
    }
    if code == 0x3000 {
        return ' ';
    }
    ch
}

fn simplify_char(ch: char) -> Option<char> {
    if is_noise(ch) {
        return None;
    }
    Some(to_simplified(ch))
}

fn is_noise(ch: char) -> bool {
    ch.is_ascii_punctuation()
        || matches!(
            ch,
            '，' | '。'
                | '！'
                | '？'
                | '、'
                | '；'
                | '：'
                | '“'
                | '”'
                | '‘'
                | '’'
                | '（'
                | '）'
                | '《'
                | '》'
                | '【'
                | '】'
                | '「'
                | '」'
                | '『'
                | '』'
                | '…'
                | '—'
                | '–'
                | '·'
                | '～'
                | '﹏'
                | '￥'
        )
}

/// Maps the traditional forms most likely to show up in contact names and
/// group titles to their simplified equivalents. Windows OCR occasionally
/// emits a traditional glyph for a simplified character, and WeChat contact
/// names are usually written in simplified Chinese.
fn to_simplified(ch: char) -> char {
    match ch {
        '陳' => '陈',
        '偉' => '伟',
        '鵬' => '鹏',
        '張' => '张',
        '劉' => '刘',
        '楊' => '杨',
        '黃' => '黄',
        '趙' => '赵',
        '吳' => '吴',
        '孫' => '孙',
        '馬' => '马',
        '羅' => '罗',
        '鄭' => '郑',
        '謝' => '谢',
        '許' => '许',
        '韓' => '韩',
        '馮' => '冯',
        '鄧' => '邓',
        '蕭' => '萧',
        '蔣' => '蒋',
        '葉' => '叶',
        '蘇' => '苏',
        '呂' => '吕',
        '盧' => '卢',
        '鍾' => '钟',
        '譚' => '谭',
        '陸' => '陆',
        '賈' => '贾',
        '韋' => '韦',
        '鄒' => '邹',
        '閆' => '闫',
        '龍' => '龙',
        '賀' => '贺',
        '顧' => '顾',
        '龔' => '龚',
        '萬' => '万',
        '錢' => '钱',
        '嚴' => '严',
        '湯' => '汤',
        '雲' => '云',
        '飛' => '飞',
        '電' => '电',
        '腦' => '脑',
        '網' => '网',
        '頁' => '页',
        '風' => '风',
        '點' => '点',
        '線' => '线',
        '連' => '连',
        '運' => '运',
        '營' => '营',
        '銷' => '销',
        '費' => '费',
        '車' => '车',
        '東' => '东',
        '門' => '门',
        '問' => '问',
        '題' => '题',
        '開' => '开',
        '關' => '关',
        '發' => '发',
        '現' => '现',
        '實' => '实',
        '際' => '际',
        '將' => '将',
        '會' => '会',
        '與' => '与',
        '為' => '为',
        '這' => '这',
        '個' => '个',
        '們' => '们',
        '時' => '时',
        '間' => '间',
        '對' => '对',
        '話' => '话',
        '說' => '说',
        '請' => '请',
        '歡' => '欢',
        '後' => '后',
        '裡' => '里',
        '灣' => '湾',
        '豐' => '丰',
        '傑' => '杰',
        other => other,
    }
}
// ---------------------------------------------------------------------------
// WinRT plumbing
// ---------------------------------------------------------------------------

thread_local! {
    static OCR_ENGINE: RefCell<Option<Obj>> = const { RefCell::new(None) };
}

/// Creates a BGRA8 SoftwareBitmap and copies the given BGRA pixels into it.
fn create_software_bitmap(width: u32, height: u32, pixels: &[u8]) -> Result<Obj, String> {
    let expected = width as usize * height as usize * 4;
    if pixels.len() != expected {
        return Err(format!(
            "SoftwareBitmap 像素数据长度不匹配: 期望 {} 字节，实际 {}",
            expected,
            pixels.len()
        ));
    }
    let factory = winrt::activation_factory(
        "Windows.Graphics.Imaging.SoftwareBitmap",
        &IID_ISOFTWAREBITMAP_FACTORY,
    )?;
    let mut bitmap_ptr: *mut c_void = null_mut();
    let create = method!(
        factory,
        6usize,
        unsafe extern "system" fn(*mut c_void, i32, i32, i32, *mut *mut c_void) -> HRESULT
    );
    check(
        unsafe {
            create(
                factory.as_ptr(),
                PIXEL_FORMAT_BGRA8,
                width as i32,
                height as i32,
                &mut bitmap_ptr,
            )
        },
        "SoftwareBitmap.Create",
    )?;
    if bitmap_ptr.is_null() {
        return Err("SoftwareBitmap.Create 返回空指针".to_string());
    }
    let bitmap = Obj::from_raw(bitmap_ptr);

    let mut buffer_ptr: *mut c_void = null_mut();
    let lock_buffer = method!(
        bitmap,
        15usize,
        unsafe extern "system" fn(*mut c_void, i32, *mut *mut c_void) -> HRESULT
    );
    check(
        unsafe { lock_buffer(bitmap.as_ptr(), BUFFER_ACCESS_READ_WRITE, &mut buffer_ptr) },
        "SoftwareBitmap.LockBuffer",
    )?;
    if buffer_ptr.is_null() {
        return Err("SoftwareBitmap.LockBuffer 返回空指针".to_string());
    }
    let buffer = Obj::from_raw(buffer_ptr);

    let memory = buffer.qi(&IID_IMEMORYBUFFER)?;
    let mut reference_ptr: *mut c_void = null_mut();
    let create_reference = method!(
        memory,
        6usize,
        unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT
    );
    check(
        unsafe { create_reference(memory.as_ptr(), &mut reference_ptr) },
        "IMemoryBuffer.CreateReference",
    )?;
    if reference_ptr.is_null() {
        return Err("IMemoryBuffer.CreateReference 返回空指针".to_string());
    }
    let reference = Obj::from_raw(reference_ptr);

    let access = reference.qi(&IID_IMEMORYBUFFERBYTEACCESS)?;
    let mut data: *mut u8 = null_mut();
    let mut capacity: u32 = 0;
    let get_buffer = method!(
        access,
        3usize,
        unsafe extern "system" fn(*mut c_void, *mut *mut u8, *mut u32) -> HRESULT
    );
    check(
        unsafe { get_buffer(access.as_ptr(), &mut data, &mut capacity) },
        "IMemoryBufferByteAccess.GetBuffer",
    )?;
    if data.is_null() {
        return Err("IMemoryBufferByteAccess.GetBuffer 返回空指针".to_string());
    }
    if (capacity as usize) < pixels.len() {
        return Err(format!(
            "SoftwareBitmap 缓冲区太小: 容量 {} 字节，需要 {}",
            capacity,
            pixels.len()
        ));
    }
    unsafe { std::ptr::copy_nonoverlapping(pixels.as_ptr(), data, pixels.len()) };

    // Release the buffer references so the bitmap is unlocked before it is
    // handed to the recognizer; the bitmap itself stays alive.
    drop(access);
    drop(reference);
    drop(memory);
    drop(buffer);

    Ok(bitmap)
}

/// Returns the OCR engine for the current thread (created on first use).
pub fn engine() -> Result<Obj, String> {
    OCR_ENGINE.with(|slot| {
        let mut slot = slot.borrow_mut();
        if let Some(engine) = slot.as_ref() {
            return Ok(engine.clone());
        }
        let created = create_engine()?;
        *slot = Some(created.clone());
        Ok(created)
    })
}

fn create_engine() -> Result<Obj, String> {
    winrt::initialize_mta()?;
    let statics = statics()?;
    match try_create_from_language(&statics, OCR_LANGUAGE_TAG) {
        Ok(Some(engine)) => return Ok(engine),
        Ok(None) => {
            crate::log_debug!(
                "ocr",
                "系统 OCR 不支持 {}，回退到用户语言配置",
                OCR_LANGUAGE_TAG
            );
        }
        Err(error) => {
            crate::log_debug!("ocr", "创建 {} OCR 引擎失败: {}", OCR_LANGUAGE_TAG, error);
        }
    }
    let mut engine_ptr: *mut c_void = null_mut();
    let fallback = method!(
        statics,
        10usize,
        unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT
    );
    check(
        unsafe { fallback(statics.as_ptr(), &mut engine_ptr) },
        "OcrEngine.TryCreateFromUserProfileLanguages",
    )?;
    if engine_ptr.is_null() {
        return Err(
            "系统没有可用的 OCR 识别语言，请安装中文 OCR 语言包（设置 › 时间和语言 › 语言）"
                .to_string(),
        );
    }
    Ok(Obj::from_raw(engine_ptr))
}

fn statics() -> Result<Obj, String> {
    winrt::activation_factory("Windows.Media.Ocr.OcrEngine", &IID_IOCRENGINESTATICS)
}

fn try_create_from_language(statics: &Obj, tag: &str) -> Result<Option<Obj>, String> {
    let factory =
        winrt::activation_factory("Windows.Globalization.Language", &IID_ILANGUAGEFACTORY)?;
    let tag_buffer = HStringBuf::new(tag)?;
    let mut language_ptr: *mut c_void = null_mut();
    let create_language = method!(
        factory,
        6usize,
        unsafe extern "system" fn(*mut c_void, HSTRING, *mut *mut c_void) -> HRESULT
    );
    check(
        unsafe { create_language(factory.as_ptr(), tag_buffer.as_raw(), &mut language_ptr) },
        "Language.CreateLanguage",
    )?;
    if language_ptr.is_null() {
        return Ok(None);
    }
    let language = Obj::from_raw(language_ptr);
    let mut engine_ptr: *mut c_void = null_mut();
    let try_create = method!(
        statics,
        9usize,
        unsafe extern "system" fn(*mut c_void, *mut c_void, *mut *mut c_void) -> HRESULT
    );
    let hr = unsafe { try_create(statics.as_ptr(), language.as_ptr(), &mut engine_ptr) };
    if hr < 0 {
        return Err(format!(
            "OcrEngine.TryCreateFromLanguage 失败: HRESULT {}",
            hr_hex(hr)
        ));
    }
    if engine_ptr.is_null() {
        Ok(None)
    } else {
        Ok(Some(Obj::from_raw(engine_ptr)))
    }
}

/// Recognizes text with the Windows built-in engine only.
pub fn recognize_bgra_system(width: u32, height: u32, pixels: &[u8]) -> Result<OcrText, String> {
    if width == 0 || height == 0 {
        return Err("OCR 输入图片尺寸不能为 0".to_string());
    }
    if width > MAX_OCR_DIMENSION || height > MAX_OCR_DIMENSION {
        return Err(format!(
            "OCR 输入图片过大: {}x{}（上限 {}）",
            width, height, MAX_OCR_DIMENSION
        ));
    }
    winrt::initialize_mta()?;
    let bitmap = create_software_bitmap(width, height, pixels)?;
    let engine = engine()?;
    let mut operation_ptr: *mut c_void = null_mut();
    let recognize = method!(
        engine,
        6usize,
        unsafe extern "system" fn(*mut c_void, *mut c_void, *mut *mut c_void) -> HRESULT
    );
    check(
        unsafe { recognize(engine.as_ptr(), bitmap.as_ptr(), &mut operation_ptr) },
        "OcrEngine.RecognizeAsync",
    )?;
    if operation_ptr.is_null() {
        return Err("OcrEngine.RecognizeAsync 返回空指针".to_string());
    }
    let operation = Obj::from_raw(operation_ptr);
    let result = wait_for_result(&operation)?;
    read_result(&result)
}

/// Recognizes text with the engine selected by set_engine_choice.
pub fn recognize_bgra(width: u32, height: u32, pixels: &[u8]) -> Result<OcrText, String> {
    match engine_choice() {
        Engine::System => return recognize_bgra_system(width, height, pixels),
        Engine::WeChat => return crate::wxocr::recognize_bgra(width, height, pixels),
        Engine::Auto => {}
    }
    if !WECHAT_DISABLED.load(Ordering::SeqCst) {
        match crate::wxocr::recognize_bgra(width, height, pixels) {
            Ok(text) => return Ok(text),
            Err(error) => {
                WECHAT_DISABLED.store(true, Ordering::SeqCst);
                crate::log_debug!(
                    "ocr",
                    "微信内置 OCR 不可用，本次进程回退到系统 OCR: {}（可加 --engine wechat 强制排查）",
                    error
                );
            }
        }
    }
    recognize_bgra_system(width, height, pixels)
}

/// Recognizes text in a captured image.
pub fn recognize_image(image: &Image) -> Result<OcrText, String> {
    recognize_bgra(image.width, image.height, &image.pixels)
}

fn wait_for_result(operation: &Obj) -> Result<Obj, String> {
    let info = operation
        .qi(&IID_IASYNCINFO)
        .map_err(|error| format!("RecognizeAsync 结果不支持 IAsyncInfo: {}", error))?;
    let get_status = method!(
        info,
        7usize,
        unsafe extern "system" fn(*mut c_void, *mut i32) -> HRESULT
    );
    let start = Instant::now();
    loop {
        let mut status: i32 = 0;
        check(
            unsafe { get_status(info.as_ptr(), &mut status) },
            "IAsyncInfo.Status",
        )?;
        match status {
            0 => {
                if start.elapsed().as_millis() > RECOGNIZE_TIMEOUT_MS {
                    return Err("OCR 识别超时".to_string());
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            1 => break,
            2 => return Err("OCR 识别已取消".to_string()),
            3 => {
                return Err(format!("OCR 识别失败: HRESULT {}", async_error_code(&info)));
            }
            other => return Err(format!("未知的异步状态: {}", other)),
        }
    }
    let mut result_ptr: *mut c_void = null_mut();
    let get_results = method!(
        operation,
        8usize,
        unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT
    );
    check(
        unsafe { get_results(operation.as_ptr(), &mut result_ptr) },
        "IAsyncOperation.GetResults",
    )?;
    if result_ptr.is_null() {
        return Err("IAsyncOperation.GetResults 返回空指针".to_string());
    }
    Ok(Obj::from_raw(result_ptr))
}

fn async_error_code(info: &Obj) -> String {
    let get_error_code = method!(
        info,
        8usize,
        unsafe extern "system" fn(*mut c_void, *mut HRESULT) -> HRESULT
    );
    let mut code: HRESULT = 0;
    let hr = unsafe { get_error_code(info.as_ptr(), &mut code) };
    if hr < 0 {
        return hr_hex(hr);
    }
    hr_hex(code)
}

fn read_result(result: &Obj) -> Result<OcrText, String> {
    let text = get_hstring(result, 8usize, "OcrResult.Text")?;
    let mut lines_ptr: *mut c_void = null_mut();
    let get_lines = method!(
        result,
        6usize,
        unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT
    );
    check(
        unsafe { get_lines(result.as_ptr(), &mut lines_ptr) },
        "OcrResult.Lines",
    )?;

    let mut lines = Vec::new();
    if !lines_ptr.is_null() {
        let lines_view = Obj::from_raw(lines_ptr);
        let count = vector_size(&lines_view)?;
        for index in 0..count {
            let line = vector_get_at(&lines_view, index)?;
            let line_text = get_hstring(&line, 7usize, "OcrLine.Text")?;
            let mut words_ptr: *mut c_void = null_mut();
            let get_words = method!(
                line,
                6usize,
                unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT
            );
            check(
                unsafe { get_words(line.as_ptr(), &mut words_ptr) },
                "OcrLine.Words",
            )?;
            let mut words = Vec::new();
            let mut bounds = Bounds::default();
            let mut have_bounds = false;
            if !words_ptr.is_null() {
                let words_view = Obj::from_raw(words_ptr);
                let word_count = vector_size(&words_view)?;
                for word_index in 0..word_count {
                    let word = vector_get_at(&words_view, word_index)?;
                    let word_text = get_hstring(&word, 7usize, "OcrWord.Text")?;
                    let mut rect = Rect::default();
                    let get_rect = method!(
                        word,
                        6usize,
                        unsafe extern "system" fn(*mut c_void, *mut Rect) -> HRESULT
                    );
                    check(
                        unsafe { get_rect(word.as_ptr(), &mut rect) },
                        "OcrWord.BoundingRect",
                    )?;
                    let word_bounds = Bounds::from_rect(rect);
                    bounds = if have_bounds {
                        bounds.union(word_bounds)
                    } else {
                        have_bounds = true;
                        word_bounds
                    };
                    words.push(OcrWord {
                        text: word_text,
                        bounds: word_bounds,
                    });
                }
            }
            lines.push(OcrLine {
                text: line_text,
                bounds,
                words,
            });
        }
    }
    Ok(OcrText { text, lines })
}

fn get_hstring(object: &Obj, slot: usize, context: &str) -> Result<String, String> {
    let getter = method!(
        object,
        slot,
        unsafe extern "system" fn(*mut c_void, *mut HSTRING) -> HRESULT
    );
    let mut raw: HSTRING = null_mut();
    check(unsafe { getter(object.as_ptr(), &mut raw) }, context)?;
    if raw.is_null() {
        return Ok(String::new());
    }
    Ok(HStringBuf::from_raw(raw).to_string_lossy())
}

fn vector_size(view: &Obj) -> Result<u32, String> {
    let size = method!(
        view,
        7usize,
        unsafe extern "system" fn(*mut c_void, *mut u32) -> HRESULT
    );
    let mut count: u32 = 0;
    check(
        unsafe { size(view.as_ptr(), &mut count) },
        "IVectorView.Size",
    )?;
    Ok(count)
}

fn vector_get_at(view: &Obj, index: u32) -> Result<Obj, String> {
    let get_at = method!(
        view,
        6usize,
        unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT
    );
    let mut item: *mut c_void = null_mut();
    check(
        unsafe { get_at(view.as_ptr(), index, &mut item) },
        "IVectorView.GetAt",
    )?;
    if item.is_null() {
        return Err(format!("IVectorView.GetAt 返回空指针 (index={})", index));
    }
    Ok(Obj::from_raw(item))
}

/// Highest image dimension the engine accepts (usually 10000).
pub fn max_image_dimension() -> Result<u32, String> {
    winrt::initialize_mta()?;
    let statics = statics()?;
    let get = method!(
        statics,
        6usize,
        unsafe extern "system" fn(*mut c_void, *mut u32) -> HRESULT
    );
    let mut dimension: u32 = 0;
    check(
        unsafe { get(statics.as_ptr(), &mut dimension) },
        "OcrEngine.MaxImageDimension",
    )?;
    Ok(dimension)
}

/// Language tags the system OCR engine can recognize (for example zh-Hans-CN).
pub fn available_languages() -> Result<Vec<String>, String> {
    winrt::initialize_mta()?;
    let statics = statics()?;
    let mut view_ptr: *mut c_void = null_mut();
    let get = method!(
        statics,
        7usize,
        unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT
    );
    check(
        unsafe { get(statics.as_ptr(), &mut view_ptr) },
        "OcrEngine.AvailableRecognizerLanguages",
    )?;
    if view_ptr.is_null() {
        return Ok(Vec::new());
    }
    let view = Obj::from_raw(view_ptr);
    let count = vector_size(&view)?;
    let mut tags = Vec::new();
    for index in 0..count {
        let language = vector_get_at(&view, index)?;
        tags.push(get_hstring(&language, 6usize, "ILanguage.LanguageTag")?);
    }
    Ok(tags)
}

/// One line summary used by the doctor command and the ocr CLI.
pub fn recognizer_summary() -> Result<String, String> {
    let languages = available_languages()?;
    if languages.is_empty() {
        return Err("系统没有可用的 OCR 识别语言".to_string());
    }
    let dimension = max_image_dimension()?;
    Ok(format!(
        "{}（MaxImageDimension={}）",
        languages.join(", "),
        dimension
    ))
}

/// True when an OCR engine can be created on this thread.
pub fn ready() -> bool {
    engine().is_ok()
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn line(text: &str) -> OcrLine {
        OcrLine {
            text: text.to_string(),
            bounds: Bounds::default(),
            words: Vec::new(),
        }
    }

    #[test]
    fn normalize_strips_spacing_and_traditional_forms() {
        assert_eq!(normalize("陈 伟 鹏"), "陈伟鹏");
        assert_eq!(normalize("陳偉鵬"), "陈伟鹏");
        assert_eq!(normalize("双源-ERP/WMS 开发"), "双源erpwms开发");
        assert_eq!(normalize("ＡＢＣ－１２３"), "abc123");
        assert_eq!(normalize("A B"), "ab");
        assert_eq!(normalize("  \n\t "), "");
    }

    #[test]
    fn bounds_union_and_center() {
        let a = Bounds {
            x: 10.0,
            y: 20.0,
            width: 30.0,
            height: 40.0,
        };
        let b = Bounds {
            x: 5.0,
            y: 25.0,
            width: 10.0,
            height: 10.0,
        };
        let united = a.union(b);
        assert_eq!(
            united,
            Bounds {
                x: 5.0,
                y: 20.0,
                width: 35.0,
                height: 40.0
            }
        );
        assert_eq!(a.center(), (25.0, 40.0));
        assert!(a.intersects(&b));
        assert!(united.contains(&a));
        assert!(!a.contains(&b));
        assert!(a.contains_point(10.0, 20.0));
        assert!(!a.contains_point(41.0, 20.0));
    }

    #[test]
    fn rect_converts_to_bounds() {
        let rect = Rect {
            X: 1.0,
            Y: 2.0,
            Width: 3.0,
            Height: 4.0,
        };
        assert_eq!(
            Bounds::from_rect(rect),
            Bounds {
                x: 1.0,
                y: 2.0,
                width: 3.0,
                height: 4.0
            }
        );
    }

    #[test]
    fn find_exact_line_ignores_spacing_and_punctuation() {
        let text = OcrText {
            text: "陈 伟 鹏\n双源-ERP/WMS开发".to_string(),
            lines: vec![line("陈 伟 鹏"), line("双源-ERP/WMS开发")],
        };
        assert_eq!(
            text.find_exact_line("陈伟鹏").map(|l| l.text.as_str()),
            Some("陈 伟 鹏")
        );
        assert!(text.find_exact_line("陈伟").is_none());
        assert!(text.find_exact_line("双源ERP WMS开发").is_some());
        assert!(text.find_exact_line("陈伟鹏science").is_none());
        assert!(text.find_containing("WMS").is_some());
        assert_eq!(text.all_normalized(), "陈伟鹏双源erpwms开发");
    }

    #[test]
    fn empty_targets_never_match() {
        let text = OcrText {
            text: String::new(),
            lines: vec![line("")],
        };
        assert!(text.find_exact_line("").is_none());
        assert!(text.find_exact_line("  ").is_none());
        assert!(text.find_containing("").is_none());
    }

    #[test]
    #[ignore = "needs the Windows OCR language pack"]
    fn recognizes_a_blank_bitmap() {
        let width = 64u32;
        let height = 32u32;
        let pixels = vec![255u8; (width * height * 4) as usize];
        let result = recognize_bgra(width, height, &pixels).expect("blank OCR should succeed");
        assert!(result.lines.len() <= 1);
    }

    #[test]
    #[ignore = "needs the Windows OCR language pack"]
    fn reports_recognizer_languages() {
        let languages = available_languages().expect("languages");
        assert!(!languages.is_empty());
    }
}
