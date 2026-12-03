//! WeChat desktop controller: window lookup, anti mis-send verification,
//! contact search, and the text / image / file send paths.
//!
//! This is a line by line port of scripts/wechat_controller.py so that the
//! HTTP API, the CLI and the monitor keep exactly the same observable
//! behaviour (result codes, messages, retries and sleeps).

use std::path::PathBuf;

use crate::clipboard;
use crate::config;
use crate::http_client;
use crate::image;
use crate::keys;
use crate::md5;
use crate::uia::{Element, Spec};
use crate::uia_gen;
use crate::util;
use crate::win;

const TARGET: &str = "wechat_controller";

const WINDOW_TYPE: i32 = uia_gen::UIA_WINDOWCONTROLTYPEID;
const EDIT_TYPE: i32 = uia_gen::UIA_EDITCONTROLTYPEID;
const TEXT_TYPE: i32 = uia_gen::UIA_TEXTCONTROLTYPEID;
const GROUP_TYPE: i32 = uia_gen::UIA_GROUPCONTROLTYPEID;
const LIST_TYPE: i32 = uia_gen::UIA_LISTCONTROLTYPEID;

const CHAT_TITLE_AUTOMATION_ID: &str = "content_view.top_content_view.title_h_view.left_v_view.left_content_v_view.left_ui_.big_title_line_h_view.current_chat_name_label";

const IMAGE_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36";

/// 视觉模式搜索到的候选会话。失败时随结果一起返回，方便调用方
/// （人或大模型）判断是否该换一个名字重试。
#[derive(Clone, Debug)]
pub struct MatchInfo {
    pub text: String,
    pub section: String,
    pub score: f64,
}

/// Result of a controller operation (mirrors the Python SendResult).
#[derive(Clone, Debug)]
pub struct SendResult {
    pub success: bool,
    pub code: String,
    pub message: String,
    /// 视觉模式：候选会话（搜索失败或存在歧义时才有值）。
    pub candidates: Vec<MatchInfo>,
    /// 视觉模式：最终用哪种方式选定了会话（exact / prefix / llm / similarity）。
    pub resolved_by: Option<String>,
}

impl SendResult {
    pub fn ok(message: impl Into<String>) -> SendResult {
        SendResult {
            success: true,
            code: "OK".to_string(),
            message: message.into(),
            candidates: Vec::new(),
            resolved_by: None,
        }
    }

    pub fn fail(code: &str, message: impl Into<String>) -> SendResult {
        SendResult {
            success: false,
            code: code.to_string(),
            message: message.into(),
            candidates: Vec::new(),
            resolved_by: None,
        }
    }

    pub fn with_candidates(mut self, candidates: Vec<MatchInfo>) -> SendResult {
        self.candidates = candidates;
        self
    }

    pub fn with_resolved_by(mut self, resolved_by: impl Into<String>) -> SendResult {
        self.resolved_by = Some(resolved_by.into());
        self
    }
}

pub struct Controller {
    lock_mouse_during_send: bool,
    input_lock_depth: u32,
    is_clipped: bool,
    cache_dir: PathBuf,
}

impl Controller {
    /// lock_mouse_during_send = None reads the value from config.json, which is
    /// what the Python constructor does.
    pub fn new(lock_mouse_during_send: Option<bool>) -> Controller {
        let lock_mouse = match lock_mouse_during_send {
            Some(value) => value,
            None => config::load()
                .map(|config| config.lock_mouse_during_send())
                .unwrap_or(false),
        };
        let cache_dir = win::temp_dir().join("wechat_image_cache");
        if !cache_dir.exists() {
            let _ = std::fs::create_dir_all(&cache_dir);
            log_info!(TARGET, "创建图片缓存目录: {}", cache_dir.display());
        }
        Controller {
            lock_mouse_during_send: lock_mouse,
            input_lock_depth: 0,
            is_clipped: false,
            cache_dir,
        }
    }

    pub fn lock_mouse_during_send(&self) -> bool {
        self.lock_mouse_during_send
    }

    /// Mirrors the Python _with_input_lock decorator (reentrant).
    pub fn with_input_lock<T>(&mut self, body: impl FnOnce(&mut Controller) -> T) -> T {
        if !self.lock_mouse_during_send {
            return body(self);
        }
        let should_lock = self.input_lock_depth == 0;
        self.input_lock_depth += 1;
        let original = if should_lock { self.lock_input() } else { None };
        // 即使 body panic 也必须解除 BlockInput / ClipCursor：Python 版用
        // try/finally 保证这一点，否则一次 panic 会把用户鼠标永久锁住。
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| body(self)));
        self.input_lock_depth = self.input_lock_depth.saturating_sub(1);
        if should_lock {
            self.unlock_input(original);
        }
        match result {
            Ok(value) => value,
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }

    fn lock_input(&mut self) -> Option<(i32, i32)> {
        let original = self.get_cursor_pos();
        if let Some((x, y)) = original {
            let rect = win::RECT::new(x, y, x + 1, y + 1);
            win::clip_cursor(Some(&rect));
            self.is_clipped = true;
        }
        win::block_input(true);
        log_debug!(TARGET, "已激活发信输入锁定保护");
        original
    }

    fn unlock_input(&mut self, original: Option<(i32, i32)>) {
        win::block_input(false);
        win::clip_cursor(None);
        self.is_clipped = false;
        if let Some((x, y)) = original {
            self.set_cursor_pos(x, y);
        }
        log_debug!(TARGET, "已解除发信输入锁定保护并复位光标");
    }

    fn get_cursor_pos(&self) -> Option<(i32, i32)> {
        win::get_cursor_pos().map(|point| (point.x, point.y))
    }

    fn set_cursor_pos(&self, x: i32, y: i32) {
        win::set_cursor_pos(x, y);
    }

    /// Clicks the centre of a control without leaving the physical cursor
    /// anywhere else, then restores the cursor and the clip rectangle.
    fn safe_click(&mut self, control: &Element, wait_time: f64) -> bool {
        if !control.is_valid() {
            return false;
        }
        let original = self.get_cursor_pos();
        if self.is_clipped {
            win::clip_cursor(None);
        }
        // Python 的 _safe_click 在没有可点击矩形时返回 False，调用方据此判断失败。
        let mut clicked = false;
        match control.bounding_rect() {
            Some(rect) => {
                let width = rect.width();
                let height = rect.height();
                if width > 0 && height > 0 {
                    let x = rect.left + (width as f64 * 0.5) as i32;
                    let y = rect.top + (height as f64 * 0.5) as i32;
                    win::set_cursor_pos(x, y);
                    win::click_at(x, y, wait_time);
                    clicked = true;
                } else {
                    log_warn!(TARGET, "安全点击控件异常: 控件尺寸为 0");
                }
            }
            None => {
                log_warn!(TARGET, "安全点击控件异常: 无法读取控件位置");
            }
        }
        if let Some((x, y)) = original {
            self.set_cursor_pos(x, y);
            if self.is_clipped {
                let rect = win::RECT::new(x, y, x + 1, y + 1);
                win::clip_cursor(Some(&rect));
            }
        }
        clicked
    }

    /// Focus the chat input, preferring the UIA SetFocus call so the physical
    /// mouse never moves, and falling back to a safe click.
    fn focus_chat_input(&mut self, chat_edit: &Element) -> bool {
        if chat_edit.is_valid() && chat_edit.set_focus() {
            util::sleep(0.05);
            if let Some(focused) = Element::focused() {
                if focused.same(chat_edit) || focused.automation_id() == chat_edit.automation_id() {
                    return true;
                }
            }
        }
        self.safe_click(chat_edit, 0.05)
    }

    /// Resolve a local file path the same way the Python controller does.
    pub fn resolve_local_file(&self, file_path: &str) -> (SendResult, Option<PathBuf>) {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.resolve_local_file_inner(file_path)
        }));
        match result {
            Ok(value) => value,
            Err(payload) => {
                let message = format!("解析本地文件路径异常: {}", panic_message(payload.as_ref()));
                log_error!(TARGET, "{}", message);
                (SendResult::fail("LOCAL_FILE_PATH_ERROR", message), None)
            }
        }
    }

    fn resolve_local_file_inner(&self, file_path: &str) -> (SendResult, Option<PathBuf>) {
        let expanded = util::expand_user(&util::expand_vars(util::strip_quotes(file_path)));
        let raw = PathBuf::from(&expanded);
        let absolute = if raw.is_absolute() {
            raw.clone()
        } else {
            util::current_dir().join(&raw)
        };
        let resolved = match std::fs::canonicalize(&absolute) {
            Ok(value) => value,
            Err(_) => absolute.clone(),
        };
        if !resolved.exists() {
            return (
                SendResult::fail(
                    "LOCAL_FILE_NOT_FOUND",
                    format!("本地文件不存在: {}", resolved.display()),
                ),
                None,
            );
        }
        if !resolved.is_file() {
            return (
                SendResult::fail(
                    "LOCAL_FILE_INVALID",
                    format!("路径不是文件，暂不支持发送目录: {}", resolved.display()),
                ),
                None,
            );
        }
        (SendResult::ok("本地文件路径有效"), Some(resolved))
    }

    fn find_main_window(&mut self) -> Option<Element> {
        let root = Element::root().ok()?;
        let spec = Spec::new()
            .control_type(WINDOW_TYPE)
            .class_name("mmui::MainWindow");
        if let Some(found) = root.find_first(&spec, 1) {
            return Some(found);
        }
        let spec = Spec::new()
            .control_type(WINDOW_TYPE)
            .class_name("WeChatMainWndForPC");
        if let Some(found) = root.find_first(&spec, 1) {
            return Some(found);
        }
        let spec = Spec::new().control_type(WINDOW_TYPE).name("微信");
        root.find_first(&spec, 1)
    }

    /// Look the WeChat window up, waking it with Ctrl+Alt+W when necessary.
    pub fn get_wechat_window_result(&mut self) -> (SendResult, Option<Element>) {
        win::attach_to_default_desktop();
        if let Some(window) = self.find_main_window() {
            if window.is_valid() {
                return (SendResult::ok("已找到微信窗口"), Some(window));
            }
        }
        log_info!(
            TARGET,
            "未找到微信窗口，尝试使用快捷键 Ctrl+Alt+W 唤醒微信..."
        );
        // Python 的 auto.SendKeys 自带 waitTime=0.5，随后再 sleep(1.0)。
        let _ = keys::send_keys("{Ctrl}{Alt}w", 0.01);
        util::sleep(1.5);
        if let Some(window) = self.find_main_window() {
            if window.is_valid() {
                log_info!(TARGET, "成功通过快捷键唤醒微信窗口");
                return (SendResult::ok("已唤醒并找到微信窗口"), Some(window));
            }
        }
        let message = "未找到微信窗口，请确认微信 PC 客户端已启动并登录；如使用精简版或 Ghost 系统，请先开启一次 Windows“讲述人”以激活辅助功能。";
        log_error!(TARGET, "{}", message);
        (SendResult::fail("WECHAT_WINDOW_NOT_FOUND", message), None)
    }

    pub fn get_wechat_window(&mut self) -> Option<Element> {
        let (result, window) = self.get_wechat_window_result();
        if result.success {
            window
        } else {
            None
        }
    }

    fn is_session_selected(&self, session_item: &Element) -> bool {
        match session_item.selection_state() {
            Some(selected) => {
                log_debug!(TARGET, "会话选中状态: {}", selected);
                selected
            }
            None => {
                log_debug!(TARGET, "无法获取选中状态");
                false
            }
        }
    }

    /// Verify the currently open conversation really is the target one.
    fn verify_active_chat(
        &mut self,
        wx: &Element,
        target_name: &str,
        max_retries: u32,
        retry_interval: f64,
    ) -> (bool, String) {
        let target = target_name.trim().to_string();
        let mut last_found_name = "未识别".to_string();

        for attempt in 0..max_retries {
            // Strategy 1: the chat input Name equals the current contact name.
            if let Some(chat_input) = self.find_chat_input(wx, 1) {
                let current = chat_input.name().trim().to_string();
                if !current.is_empty() {
                    last_found_name = current.clone();
                    if current == target || current.contains(&target) {
                        return (true, format!("输入框目标匹配: '{}'", current));
                    }
                }
            }

            // Strategy 2: the big title label at the top of the chat view.
            let spec = Spec::new()
                .control_type(TEXT_TYPE)
                .automation_id(CHAT_TITLE_AUTOMATION_ID);
            if let Some(title_label) = wx.find_first(&spec, 25) {
                let current = title_label.name().trim().to_string();
                if !current.is_empty() {
                    last_found_name = current.clone();
                    if current == target || current.contains(&target) {
                        return (true, format!("顶部标题目标匹配: '{}'", current));
                    }
                }
            }

            // Strategy 3: the session list item is selected.
            let spec = Spec::new()
                .class_name("mmui::ChatSessionCell")
                .automation_id(&format!("session_item_{}", target));
            if let Some(session_item) = wx.find_first(&spec, 25) {
                if self.is_session_selected(&session_item) {
                    return (true, format!("会话列表项「{}」处于选中激活状态", target));
                }
            }

            if attempt + 1 < max_retries {
                util::sleep(retry_interval);
            }
        }

        (
            false,
            format!(
                "当前活动窗口为「{}」，与目标「{}」不一致",
                last_found_name, target
            ),
        )
    }

    /// Focus the WeChat search box (Ctrl+F first, polymorphic probing second).
    fn activate_search_box(&mut self, wx: &Element) -> Option<Element> {
        wx.set_active();
        util::sleep(0.2);

        let mut search_edit: Option<Element> = None;

        // Method 1: the global Ctrl+F shortcut.
        // Python 的 auto.SendKeys 自带 waitTime=0.5，此处补足后再等 0.3。
        let _ = keys::send_keys("{Ctrl}f", 0.01);
        util::sleep(0.8);
        if let Some(focused) = Element::focused() {
            let class_name = focused.class_name();
            if focused.control_type() == EDIT_TYPE
                && (focused.name() == "搜索"
                    || class_name.contains("Edit")
                    || class_name.contains("Validator"))
            {
                search_edit = Some(focused);
            }
        }

        // Method 2: probe the known container shapes and click them.
        // Python re-probes when the focused control disappeared meanwhile:
        // search_edit is None or not search_edit.Exists(0, 0).
        if search_edit.as_ref().map_or(true, |edit| !edit.is_valid()) {
            let mut search_ctrl =
                wx.find_first(&Spec::new().control_type(EDIT_TYPE).name("搜索"), 25);
            if search_ctrl.is_none() {
                search_ctrl = wx.find_first(
                    &Spec::new()
                        .control_type(EDIT_TYPE)
                        .class_name("mmui::XValidatorTextEdit"),
                    25,
                );
            }
            if search_ctrl.is_none() {
                search_ctrl = wx.find_first(&Spec::new().control_type(GROUP_TYPE).name("搜索"), 25);
            }
            if search_ctrl.is_none() {
                search_ctrl = wx.find_first(&Spec::new().name("搜索"), 25);
            }

            if let Some(control) = search_ctrl {
                self.safe_click(&control, 0.05);
                util::sleep(0.3);
                search_edit = wx.find_first(
                    &Spec::new()
                        .control_type(EDIT_TYPE)
                        .class_name("mmui::XValidatorTextEdit"),
                    25,
                );
                if search_edit.is_none() {
                    search_edit =
                        wx.find_first(&Spec::new().control_type(EDIT_TYPE).name("搜索"), 25);
                }
                if search_edit.is_none() {
                    search_edit = Element::focused();
                }
            }
        }

        match search_edit {
            Some(edit) if edit.is_valid() => {
                // SearchEdit.SendKeys: focus, clear contents, wait 0.5s + 0.1s.
                Self::type_into(&edit, "{Ctrl}a{Back}", 0.01);
                util::sleep(0.1);
                Some(edit)
            }
            _ => None,
        }
    }

    /// Activate the contact from the session list when the item is visible.
    fn activate_from_session_list_result(&mut self, contact_name: &str) -> SendResult {
        // Python wraps the whole body in try/except and reports
        // SESSION_ACTIVATE_ERROR; a panic must not kill the queue worker.
        let attempt = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.activate_from_session_list_inner(contact_name)
        }));
        match attempt {
            Ok(result) => result,
            Err(payload) => {
                let message = format!("从会话列表激活失败: {}", panic_message(payload.as_ref()));
                log_debug!(TARGET, "{}", message);
                SendResult::fail("SESSION_ACTIVATE_ERROR", message)
            }
        }
    }

    fn activate_from_session_list_inner(&mut self, contact_name: &str) -> SendResult {
        let (result, window) = self.get_wechat_window_result();
        let wx = match window {
            Some(value) if result.success => value,
            _ => return result,
        };
        wx.set_active();
        util::sleep(0.2);

        let automation_id = format!("session_item_{}", contact_name);
        let spec = Spec::new()
            .class_name("mmui::ChatSessionCell")
            .automation_id(&automation_id);
        match wx.find_first(&spec, 25) {
            Some(session_item) => {
                if !self.is_session_selected(&session_item) {
                    log_info!(TARGET, "点击激活会话: {}", contact_name);
                    self.safe_click(&session_item, 0.05);
                    util::sleep(0.3);
                } else {
                    log_info!(TARGET, "会话 '{}' 已经处于选中状态", contact_name);
                }
                let (verified, reason) = self.verify_active_chat(&wx, contact_name, 3, 0.2);
                if verified {
                    log_info!(
                        TARGET,
                        "从会话列表成功激活并核验联系人: {} ({})",
                        contact_name,
                        reason
                    );
                    SendResult::ok(format!("已从会话列表激活联系人/群组: {}", contact_name))
                } else {
                    log_warn!(TARGET, "会话列表点击后核验未通过: {}", reason);
                    SendResult::fail(
                        "SESSION_VERIFY_FAILED",
                        format!("会话列表选中后核对失败: {}", reason),
                    )
                }
            }
            None => {
                log_debug!(TARGET, "会话列表中未找到 {}，将使用搜索方式", contact_name);
                SendResult::fail(
                    "SESSION_NOT_FOUND",
                    format!("会话列表中未找到: {}", contact_name),
                )
            }
        }
    }

    /// Type text into a control the way Control.SendKeys does: focus first,
    /// then send the key sequence globally, then wait OPERATION_WAIT_TIME
    /// (0.5s) just like uiautomation's Control.SendKeys does.
    fn type_into(control: &Element, text: &str, interval: f64) {
        control.set_focus();
        let _ = keys::send_keys(text, interval);
        util::sleep(0.5);
    }

    /// Search the contact / group and leave the conversation open, mirroring
    /// search_contact_result (session list first, search popover second).
    pub fn search_contact_result(&mut self, contact_name: &str) -> SendResult {
        self.with_input_lock(|this| this.search_contact_guarded(contact_name))
    }

    fn search_contact_guarded(&mut self, contact_name: &str) -> SendResult {
        // Python wraps search_contact_result body in try/except and reports
        // CONTACT_SEARCH_ERROR instead of crashing the whole process.
        let attempt = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.search_contact_inner(contact_name)
        }));
        match attempt {
            Ok(result) => result,
            Err(payload) => {
                let message = format!(
                    "搜索联系人 '{}' 异常: {}",
                    contact_name,
                    panic_message(payload.as_ref())
                );
                log_error!(TARGET, "{}", message);
                SendResult::fail("CONTACT_SEARCH_ERROR", message)
            }
        }
    }

    pub fn search_contact(&mut self, contact_name: &str) -> bool {
        self.search_contact_result(contact_name).success
    }

    fn search_contact_inner(&mut self, contact_name: &str) -> SendResult {
        let target = contact_name.trim().to_string();

        // Prefer the visible session list: it is far more reliable than search.
        let session_result = self.activate_from_session_list_result(&target);
        if session_result.success {
            return session_result;
        }
        if session_result.code == "WECHAT_WINDOW_NOT_FOUND"
            || session_result.code == "WECHAT_WINDOW_ERROR"
        {
            return session_result;
        }

        log_info!(TARGET, "使用搜索框查找联系人/群组: {}", target);

        let (result, window) = self.get_wechat_window_result();
        let wx = match window {
            Some(value) if result.success => value,
            _ => return result,
        };

        let search_box = match self.activate_search_box(&wx) {
            Some(value) if value.is_valid() => value,
            _ => {
                let message = "未找到微信搜索框，可能是微信版本 UI 结构变化、窗口未完全加载或系统 UI 自动化不可用。";
                log_error!(TARGET, "{}", message);
                return SendResult::fail("SEARCH_BOX_NOT_FOUND", message);
            }
        };

        if self.set_clipboard_text(&target) {
            Self::type_into(&search_box, "{Ctrl}v", 0.01);
            util::sleep(0.8);
        } else if util::has_non_ascii(&target) {
            let message = format!(
                "搜索时剪贴板设置失败，且联系人名称「{}」包含中文或多字节字符，SendKeys 漏字会导致搜不到目标。请检查 pyperclip/系统剪贴板是否正常。",
                target
            );
            log_error!(TARGET, "{}", message);
            return SendResult::fail("CLIPBOARD_TEXT_FAILED", message);
        } else {
            log_warn!(
                TARGET,
                "搜索时剪贴板设置失败，使用 SendKeys 方式（仅推荐英文）"
            );
            let escaped = keys::escape_text(&target);
            Self::type_into(&search_box, &escaped, 0.05);
            util::sleep(0.8);
        }

        // The popover lives inside the window in 4.x, or as a top level window.
        let popover_spec = Spec::new()
            .class_name("mmui::SearchContentPopover")
            .control_type(WINDOW_TYPE);
        let mut popover: Option<Element> = wx.find_first(
            &Spec::new()
                .class_name("mmui::SearchContentPopover")
                .control_type(uia_gen::UIA_PANECONTROLTYPEID),
            2,
        );
        if popover.is_none() {
            popover = wx.find_first(&Spec::new().class_name("mmui::SearchContentPopover"), 2);
        }
        if popover.is_none() {
            popover = Element::root()
                .ok()
                .and_then(|root| root.find_first(&popover_spec, u32::MAX));
        }

        let allowed = ["最常使用", "联系人", "群聊", "功能", "服务号"];
        let forbidden = ["聊天记录", "搜索网络结果", "网络查找微信号：", "收藏"];
        let mut matched: Option<Element> = None;

        if let Some(pop) = &popover {
            if pop.is_valid() {
                let list_spec = Spec::new()
                    .control_type(LIST_TYPE)
                    .automation_id("search_list");
                if let Some(search_list) = pop.find_first(&list_spec, u32::MAX) {
                    let mut current_category: Option<String> = None;
                    for item in search_list.children() {
                        let name = item.name().trim().to_string();
                        let aid = item.automation_id();
                        let class_name = item.class_name();
                        if aid.is_empty()
                            && (allowed.contains(&name.as_str())
                                || forbidden.contains(&name.as_str()))
                        {
                            current_category = Some(name);
                            continue;
                        }
                        if class_name == "mmui::SearchMessageCellView"
                            || name.starts_with("查看全部")
                            || name.is_empty()
                        {
                            continue;
                        }
                        let in_allowed = match &current_category {
                            Some(value) => allowed.contains(&value.as_str()),
                            None => false,
                        };
                        if !in_allowed {
                            continue;
                        }
                        let is_exact = name == target
                            || aid == format!("search_item_{}", target)
                            || aid == format!("search_item_function_{}", target)
                            || aid == format!("search_item_contact_{}", target)
                            || aid == format!("search_item_group_{}", target)
                            || aid.ends_with(&format!("_{}", target));
                        if is_exact {
                            log_info!(
                                TARGET,
                                "在搜索分组「{}」中找到完全匹配项: {} (aid={})",
                                current_category.clone().unwrap_or_default(),
                                name,
                                aid
                            );
                            matched = Some(item);
                            break;
                        }
                    }
                }
            }
        }

        if let Some(item) = matched {
            self.safe_click(&item, 0.05);
            util::sleep(0.5);
        } else {
            let popover_alive = match &popover {
                Some(value) => value.is_valid(),
                None => false,
            };
            if popover_alive {
                log_warn!(
                    TARGET,
                    "搜索「{}」未在联系人/群聊/功能分组中找到完全匹配项，安全退出搜索浮层",
                    target
                );
                // Python 的 auto.SendKeys 自带 waitTime=0.5。
                let _ = keys::send_keys("{Esc}", 0.01);
                util::sleep(0.7);
                let message = format!(
                    "未在微信联系人/群聊/功能分组中找到与「{}」完全匹配的会话，为防止误发已安全取消操作。",
                    target
                );
                return SendResult::fail("CONTACT_NOT_FOUND", message);
            }
            log_info!(TARGET, "未检测到 Popover 浮层，使用 Enter 确认旧版搜索...");
            Self::type_into(&search_box, "{Enter}", 0.01);
            util::sleep(0.8);
        }

        let (verified, reason) = self.verify_active_chat(&wx, &target, 3, 0.2);
        if !verified {
            let message = format!(
                "会话激活核验未通过: {}。已拦截并拒绝进入发送流程，以防向错误群聊发送内容！",
                reason
            );
            log_error!(TARGET, "{}", message);
            return SendResult::fail("TARGET_VERIFY_FAILED", message);
        }
        log_info!(
            TARGET,
            "搜索并核验通过，当前处于目标会话: {} ({})",
            target,
            reason
        );
        SendResult::ok(format!("已搜索并确认进入会话: {}", target))
    }

    /// Locate the chat input box, trying the 4.x identities before 3.x.
    fn find_chat_input(&mut self, wx: &Element, max_retries: u32) -> Option<Element> {
        let retry_interval = 0.15;
        let attempts = if max_retries == 0 { 1 } else { max_retries };
        for attempt in 0..attempts {
            let standard = Spec::new()
                .control_type(EDIT_TYPE)
                .automation_id("chat_input_field")
                .class_name("mmui::ChatInputField");
            if let Some(value) = wx.find_first(&standard, 25) {
                return Some(value);
            }

            let by_id = Spec::new()
                .control_type(EDIT_TYPE)
                .automation_id("chat_input_field");
            if let Some(value) = wx.find_first(&by_id, 25) {
                log_warn!(
                    TARGET,
                    "仅以 AutomationId 匹配到聊天输入框，ClassName 可能已变化"
                );
                return Some(value);
            }

            let by_class = Spec::new()
                .control_type(EDIT_TYPE)
                .class_name("mmui::ChatInputField");
            if let Some(value) = wx.find_first(&by_class, 25) {
                log_warn!(
                    TARGET,
                    "仅以 ClassName 匹配到聊天输入框，AutomationId 可能已变化"
                );
                return Some(value);
            }

            let legacy = Spec::new().control_type(EDIT_TYPE).name("输入");
            if let Some(value) = wx.find_first(&legacy, 25) {
                log_info!(TARGET, "匹配到旧版微信聊天输入框 (Name='输入')");
                return Some(value);
            }

            if attempt + 1 < attempts {
                util::sleep(retry_interval);
            }
        }
        log_error!(
            TARGET,
            "未找到聊天输入框，可能未成功进入目标会话或微信 UI 结构已变化"
        );
        None
    }

    /// Set the clipboard and read it back, retrying like the Python version.
    fn set_clipboard_text(&self, text: &str) -> bool {
        let max_retries = 3;
        for attempt in 0..max_retries {
            if clipboard::set_text(text) {
                util::sleep(0.05);
                if let Some(actual) = clipboard::get_text() {
                    if actual == text {
                        return true;
                    }
                    log_warn!(
                        TARGET,
                        "剪贴板内容验证失败，重试中... (尝试 {}/{}) 期望长度={} 实际长度={}",
                        attempt + 1,
                        max_retries,
                        text.chars().count(),
                        actual.chars().count()
                    );
                } else {
                    log_warn!(
                        TARGET,
                        "剪贴板内容验证失败，重试中... (尝试 {}/{}) 期望长度={} 实际长度=0",
                        attempt + 1,
                        max_retries,
                        text.chars().count()
                    );
                }
            } else {
                log_warn!(
                    TARGET,
                    "设置剪贴板失败: 无法写入系统剪贴板，重试中... (尝试 {}/{})",
                    attempt + 1,
                    max_retries
                );
            }
            util::sleep(0.1);
        }
        log_error!(TARGET, "设置剪贴板文本失败，已达最大重试次数");
        false
    }

    pub fn send_message_result(
        &mut self,
        message: &str,
        expected_contact: Option<&str>,
    ) -> SendResult {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.with_input_lock(|this| this.send_message_inner(message, expected_contact))
        }));
        match result {
            Ok(value) => value,
            Err(payload) => {
                let message = format!("发送文本消息异常: {}", panic_message(payload.as_ref()));
                log_error!(TARGET, "{}", message);
                SendResult::fail("SEND_TEXT_ERROR", message)
            }
        }
    }

    pub fn send_message(&mut self, message: &str) -> bool {
        self.send_message_result(message, None).success
    }

    fn send_message_inner(&mut self, message: &str, expected_contact: Option<&str>) -> SendResult {
        let (result, window) = self.get_wechat_window_result();
        let wx = match window {
            Some(value) if result.success => value,
            _ => return result,
        };
        wx.set_active();
        util::sleep(0.2);

        if let Some(contact) = expected_contact {
            let (verified, reason) = self.verify_active_chat(&wx, contact, 3, 0.2);
            if !verified {
                let abort_message = format!("防串群终极拦截: {}，已紧急终止发送！", reason);
                log_error!(TARGET, "{}", abort_message);
                return SendResult::fail("TARGET_MISMATCH_ABORT", abort_message);
            }
        }

        let chat_edit = match self.find_chat_input(&wx, 3) {
            Some(value) => value,
            None => {
                let message = "未找到聊天输入框，可能未成功进入目标会话或微信 UI 结构已变化。";
                log_error!(TARGET, "{}", message);
                return SendResult::fail("CHAT_INPUT_NOT_FOUND", message);
            }
        };
        self.focus_chat_input(&chat_edit);
        util::sleep(0.2);

        if !self.set_clipboard_text(message) {
            if util::has_non_ascii(message) {
                let error_message = "剪贴板设置失败，且消息包含中文或多字节字符，无法可靠发送。请检查 pyperclip/系统剪贴板是否正常。";
                log_error!(TARGET, "{}", error_message);
                return SendResult::fail("CLIPBOARD_TEXT_FAILED", error_message);
            }
            log_warn!(
                TARGET,
                "剪贴板设置失败，尝试使用 SendKeys 方式（仅推荐英文）"
            );
            let mut escaped = keys::escape_text(message);
            escaped.push_str("{Enter}");
            Self::type_into(&chat_edit, &escaped, 0.05);
        } else {
            Self::type_into(&chat_edit, "{Ctrl}v", 0.01);
            util::sleep(0.2);
            Self::type_into(&chat_edit, "{Enter}", 0.01);
        }
        util::sleep(0.3);

        let preview: String = message.replace('\n', "\\n").chars().take(50).collect();
        log_info!(TARGET, "成功发送消息: {}...", preview);
        SendResult::ok("文本消息发送成功")
    }

    /// Download (or reuse) an image and return the cached PNG path.
    fn download_image_result(&self, url: &str) -> (SendResult, Option<PathBuf>) {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.download_image_inner(url)
        }));
        match result {
            Ok(value) => value,
            Err(payload) => {
                let message = format!(
                    "下载图片过程中发生异常: {}",
                    panic_message(payload.as_ref())
                );
                log_error!(TARGET, "{}", message);
                (SendResult::fail("IMAGE_DOWNLOAD_ERROR", message), None)
            }
        }
    }

    fn download_image_inner(&self, url: &str) -> (SendResult, Option<PathBuf>) {
        let url_md5 = md5::md5_hex(url.as_bytes());
        let cache_path = self.cache_dir.join(format!("{}.png", url_md5));
        let cache_text = cache_path.to_string_lossy().to_string();

        if cache_path.exists() {
            let valid = std::fs::metadata(&cache_path)
                .map(|meta| meta.len() > 0)
                .unwrap_or(false);
            if valid {
                log_info!(TARGET, "使用缓存图片: {}", cache_text);
                return (SendResult::ok("已使用缓存图片"), Some(cache_path));
            }
            log_warn!(TARGET, "缓存文件无效，删除后重新下载: {}", cache_text);
            let _ = std::fs::remove_file(&cache_path);
        }

        log_info!(TARGET, "开始下载图片: {}", url);

        let max_retries = 3;
        let mut last_error = String::new();
        for attempt in 0..max_retries {
            let response = match http_client::get(url, 30, Some(IMAGE_USER_AGENT)) {
                Ok(value) => value,
                Err(error) => {
                    last_error = error;
                    if attempt + 1 < max_retries {
                        log_warn!(
                            TARGET,
                            "下载图片失败: {}，重试中... (尝试 {}/{})",
                            last_error,
                            attempt + 1,
                            max_retries
                        );
                        util::sleep(1.0);
                    }
                    continue;
                }
            };

            let content_type = response
                .header("content-type")
                .unwrap_or("")
                .trim()
                .to_string();
            if !content_type.is_empty()
                && !content_type.starts_with("image/")
                && (content_type.contains("text/") || content_type.contains("application/json"))
            {
                log_error!(TARGET, "URL 返回的不是图片类型: {}", content_type);
                return (
                    SendResult::fail(
                        "IMAGE_URL_NOT_IMAGE",
                        format!("URL 返回的不是图片类型: {}", content_type),
                    ),
                    None,
                );
            }

            let temp_path = win::temp_dir().join(format!(
                "wechat_automation_dl_{}_{}.img",
                win::tick_ms(),
                attempt
            ));
            let temp_text = temp_path.to_string_lossy().to_string();

            let decoded = std::fs::write(&temp_path, &response.body)
                .map_err(|error| format!("写入临时图片文件失败: {}", error))
                .and_then(|_| image::image_size(&temp_text))
                .and_then(|_| image::save_png(&temp_text, &cache_text));
            let _ = std::fs::remove_file(&temp_path);

            match decoded {
                Ok(()) => {
                    log_info!(TARGET, "图片已下载并缓存到: {}", cache_text);
                    return (SendResult::ok("图片下载成功"), Some(cache_path));
                }
                Err(error) => {
                    last_error = error;
                    log_error!(TARGET, "处理图片失败: {}", last_error);
                    break;
                }
            }
        }

        let message = format!("下载图片失败，已达最大重试次数: {}", last_error);
        log_error!(TARGET, "{}", message);
        (SendResult::fail("IMAGE_DOWNLOAD_FAILED", message), None)
    }

    /// Decode an image file and put it on the clipboard as CF_DIB.
    fn copy_image_to_clipboard_result(&self, image_path: &str) -> SendResult {
        let max_retries = 3;
        let mut last_error;
        for attempt in 0..max_retries {
            match image::image_to_dib(image_path) {
                Ok(dib) => {
                    if clipboard::set_dib(&dib) {
                        log_info!(TARGET, "图片已复制到剪贴板");
                        return SendResult::ok("图片已复制到剪贴板");
                    }
                    last_error = "无法写入系统剪贴板".to_string();
                }
                Err(error) => last_error = error,
            }
            if attempt + 1 < max_retries {
                log_warn!(
                    TARGET,
                    "复制图片到剪贴板失败: {}，重试中... (尝试 {}/{})",
                    last_error,
                    attempt + 1,
                    max_retries
                );
                util::sleep(0.2);
            } else {
                log_error!(
                    TARGET,
                    "复制图片到剪贴板失败，已达最大重试次数: {}",
                    last_error
                );
            }
        }
        SendResult::fail(
            "IMAGE_CLIPBOARD_FAILED",
            "复制图片到剪贴板失败，请检查图片文件、系统剪贴板或微信窗口状态。",
        )
    }

    /// Put a local file on the clipboard as CF_HDROP.
    fn copy_file_to_clipboard_result(&self, file_path: &str) -> SendResult {
        let (path_result, resolved) = self.resolve_local_file(file_path);
        let resolved_path = match resolved {
            Some(value) if path_result.success => value,
            _ => return path_result,
        };
        let resolved_text = resolved_path.to_string_lossy().to_string();

        let max_retries = 3;
        let mut last_error;
        for attempt in 0..max_retries {
            if clipboard::set_file_list(&[resolved_text.clone()]) {
                log_info!(TARGET, "文件已复制到剪贴板: {}", resolved_text);
                return SendResult::ok(format!("文件已复制到剪贴板: {}", resolved_text));
            }
            last_error = "无法写入系统剪贴板".to_string();
            if attempt + 1 < max_retries {
                log_warn!(
                    TARGET,
                    "复制文件到剪贴板失败: {}，重试中... (尝试 {}/{})",
                    last_error,
                    attempt + 1,
                    max_retries
                );
                util::sleep(0.2);
            } else {
                log_error!(
                    TARGET,
                    "复制文件到剪贴板失败，已达最大重试次数: {}",
                    last_error
                );
            }
        }
        SendResult::fail(
            "FILE_CLIPBOARD_FAILED",
            format!("复制文件到剪贴板失败: {}", resolved_text),
        )
    }

    pub fn send_picture_result(
        &mut self,
        image_url: &str,
        expected_contact: Option<&str>,
    ) -> SendResult {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.with_input_lock(|this| this.send_picture_inner(image_url, expected_contact))
        }));
        match result {
            Ok(value) => value,
            Err(payload) => {
                let message = format!("发送图片异常: {}", panic_message(payload.as_ref()));
                log_error!(TARGET, "{}", message);
                SendResult::fail("SEND_IMAGE_ERROR", message)
            }
        }
    }

    pub fn send_picture(&mut self, image_url: &str) -> bool {
        self.send_picture_result(image_url, None).success
    }

    fn send_picture_inner(
        &mut self,
        image_url: &str,
        expected_contact: Option<&str>,
    ) -> SendResult {
        if !util::is_url(image_url) {
            return self.send_file_result(image_url, expected_contact);
        }

        let (download_result, cache_file) = self.download_image_result(image_url);
        let cache_path = match cache_file {
            Some(value) if download_result.success => value,
            _ => return download_result,
        };
        let cache_text = cache_path.to_string_lossy().to_string();

        let clipboard_result = self.copy_image_to_clipboard_result(&cache_text);
        if !clipboard_result.success {
            return clipboard_result;
        }

        let (result, window) = self.get_wechat_window_result();
        let wx = match window {
            Some(value) if result.success => value,
            _ => return result,
        };
        wx.set_active();
        util::sleep(0.2);

        if let Some(contact) = expected_contact {
            let (verified, reason) = self.verify_active_chat(&wx, contact, 3, 0.2);
            if !verified {
                let abort_message = format!("防串群终极拦截: {}，已紧急终止图片发送！", reason);
                log_error!(TARGET, "{}", abort_message);
                return SendResult::fail("TARGET_MISMATCH_ABORT", abort_message);
            }
        }

        let chat_edit = match self.find_chat_input(&wx, 3) {
            Some(value) => value,
            None => {
                let message = "未找到聊天输入框，可能未成功进入目标会话或微信 UI 结构已变化。";
                log_error!(TARGET, "{}", message);
                return SendResult::fail("CHAT_INPUT_NOT_FOUND", message);
            }
        };
        self.focus_chat_input(&chat_edit);
        util::sleep(0.2);
        Self::type_into(&chat_edit, "{Ctrl}v", 0.01);
        util::sleep(0.5);
        Self::type_into(&chat_edit, "{Enter}", 0.01);
        util::sleep(0.3);

        log_info!(TARGET, "成功发送图片: {}", image_url);
        SendResult::ok("图片消息发送成功")
    }

    pub fn send_file_result(
        &mut self,
        file_path: &str,
        expected_contact: Option<&str>,
    ) -> SendResult {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.with_input_lock(|this| this.send_file_inner(file_path, expected_contact))
        }));
        match result {
            Ok(value) => value,
            Err(payload) => {
                let message = format!("发送本地文件异常: {}", panic_message(payload.as_ref()));
                log_error!(TARGET, "{}", message);
                SendResult::fail("SEND_FILE_ERROR", message)
            }
        }
    }

    pub fn send_file(&mut self, file_path: &str) -> bool {
        self.send_file_result(file_path, None).success
    }

    fn send_file_inner(&mut self, file_path: &str, expected_contact: Option<&str>) -> SendResult {
        let clipboard_result = self.copy_file_to_clipboard_result(file_path);
        if !clipboard_result.success {
            return clipboard_result;
        }

        let (result, window) = self.get_wechat_window_result();
        let wx = match window {
            Some(value) if result.success => value,
            _ => return result,
        };
        wx.set_active();
        util::sleep(0.2);

        if let Some(contact) = expected_contact {
            let (verified, reason) = self.verify_active_chat(&wx, contact, 3, 0.2);
            if !verified {
                let abort_message = format!("防串群终极拦截: {}，已紧急终止文件发送！", reason);
                log_error!(TARGET, "{}", abort_message);
                return SendResult::fail("TARGET_MISMATCH_ABORT", abort_message);
            }
        }

        let chat_edit = match self.find_chat_input(&wx, 3) {
            Some(value) => value,
            None => {
                let message = "未找到聊天输入框，可能未成功进入目标会话或微信 UI 结构已变化。";
                log_error!(TARGET, "{}", message);
                return SendResult::fail("CHAT_INPUT_NOT_FOUND", message);
            }
        };
        self.focus_chat_input(&chat_edit);
        util::sleep(0.2);
        Self::type_into(&chat_edit, "{Ctrl}v", 0.01);
        util::sleep(0.8);
        Self::type_into(&chat_edit, "{Enter}", 0.01);
        util::sleep(0.5);

        let (_, resolved) = self.resolve_local_file(file_path);
        let resolved_text = match resolved {
            Some(value) => value.to_string_lossy().to_string(),
            None => file_path.to_string(),
        };
        log_info!(TARGET, "成功发送文件: {}", resolved_text);
        SendResult::ok(format!("发送成功: 已发送本地文件「{}」。", resolved_text))
    }

    pub fn search_and_send_result(&mut self, contact_name: &str, message: &str) -> SendResult {
        self.with_input_lock(|this| this.search_and_send_inner(contact_name, message))
    }

    pub fn search_and_send(&mut self, contact_name: &str, message: &str) -> bool {
        self.search_and_send_result(contact_name, message).success
    }

    fn search_and_send_inner(&mut self, contact_name: &str, message: &str) -> SendResult {
        log_info!(TARGET, "开始向 '{}' 发送消息", contact_name);
        let search_result = self.search_contact_result(contact_name);
        if !search_result.success {
            log_warn!(
                TARGET,
                "跳过向 '{}' 发送消息（搜索失败: {}）",
                contact_name,
                search_result.message
            );
            return search_result;
        }
        let send_result = self.send_message_result(message, Some(contact_name));
        if !send_result.success {
            log_warn!(
                TARGET,
                "向 '{}' 发送消息失败: {}",
                contact_name,
                send_result.message
            );
            return send_result;
        }
        log_info!(TARGET, "成功向 '{}' 发送消息", contact_name);
        SendResult::ok(format!("发送成功: 已向「{}」发送文本消息。", contact_name))
    }

    pub fn search_and_send_picture_result(
        &mut self,
        contact_name: &str,
        image_url: &str,
    ) -> SendResult {
        self.with_input_lock(|this| this.search_and_send_picture_inner(contact_name, image_url))
    }

    pub fn search_and_send_picture(&mut self, contact_name: &str, image_url: &str) -> bool {
        self.search_and_send_picture_result(contact_name, image_url)
            .success
    }

    fn search_and_send_picture_inner(&mut self, contact_name: &str, image_url: &str) -> SendResult {
        log_info!(TARGET, "开始向 '{}' 发送图片", contact_name);
        let search_result = self.search_contact_result(contact_name);
        if !search_result.success {
            log_warn!(
                TARGET,
                "跳过向 '{}' 发送图片（搜索失败: {}）",
                contact_name,
                search_result.message
            );
            return search_result;
        }
        let send_result = self.send_picture_result(image_url, Some(contact_name));
        if !send_result.success {
            log_warn!(
                TARGET,
                "向 '{}' 发送图片失败: {}",
                contact_name,
                send_result.message
            );
            return send_result;
        }
        log_info!(TARGET, "成功向 '{}' 发送图片", contact_name);
        if !util::is_url(image_url) {
            let (_, resolved) = self.resolve_local_file(image_url);
            let resolved_text = match resolved {
                Some(value) => value.to_string_lossy().to_string(),
                None => image_url.to_string(),
            };
            return SendResult::ok(format!(
                "发送成功: 已向「{}」发送本地文件「{}」。",
                contact_name, resolved_text
            ));
        }
        SendResult::ok(format!("发送成功: 已向「{}」发送图片消息。", contact_name))
    }

    pub fn search_and_send_file_result(
        &mut self,
        contact_name: &str,
        file_path: &str,
    ) -> SendResult {
        self.with_input_lock(|this| this.search_and_send_file_inner(contact_name, file_path))
    }

    pub fn search_and_send_file(&mut self, contact_name: &str, file_path: &str) -> bool {
        self.search_and_send_file_result(contact_name, file_path)
            .success
    }

    fn search_and_send_file_inner(&mut self, contact_name: &str, file_path: &str) -> SendResult {
        log_info!(TARGET, "开始向 '{}' 发送文件", contact_name);
        let search_result = self.search_contact_result(contact_name);
        if !search_result.success {
            log_warn!(
                TARGET,
                "跳过向 '{}' 发送文件（搜索失败: {}）",
                contact_name,
                search_result.message
            );
            return search_result;
        }
        let send_result = self.send_file_result(file_path, Some(contact_name));
        if !send_result.success {
            log_warn!(
                TARGET,
                "向 '{}' 发送文件失败: {}",
                contact_name,
                send_result.message
            );
            return send_result;
        }
        log_info!(TARGET, "成功向 '{}' 发送文件", contact_name);
        let (_, resolved) = self.resolve_local_file(file_path);
        let resolved_text = match resolved {
            Some(value) => value.to_string_lossy().to_string(),
            None => file_path.to_string(),
        };
        SendResult::ok(format!(
            "发送成功: 已向「{}」发送本地文件「{}」。",
            contact_name, resolved_text
        ))
    }
}

/// 把 catch_unwind 捕获的 panic 载荷转成可读文本。
fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(text) = payload.downcast_ref::<&str>() {
        (*text).to_string()
    } else if let Some(text) = payload.downcast_ref::<String>() {
        text.clone()
    } else {
        "未知异常".to_string()
    }
}
