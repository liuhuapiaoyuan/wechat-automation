//! 消息队列模块，逐行移植自 scripts/message_queue.py。
//!
//! 调度策略与 Python 版本完全一致：「贪心粘连当前联系人」——优先把发往同一
//! 联系人的消息连续发完，再切换到下一个联系人；同一联系人内部仍按入队先后
//! 顺序发送。同一联系人连续发送时还会跳过重复的联系人搜索。

use crate::uia;
use crate::util;
use crate::visual::Visual;
use crate::wechat::Controller;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

pub const TARGET: &str = "message_queue";

/// 消息类型，对应 Python 的 action 字符串。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    SendText,
    SendPic,
    SendFile,
}

impl Action {
    /// 解析 action 字符串；未知值按 sendtext 处理（Python 用 send_funcs.get 的默认值）。
    pub fn parse(value: &str) -> Action {
        match value {
            "sendfile" => Action::SendFile,
            "sendpic" => Action::SendPic,
            _ => Action::SendText,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Action::SendText => "sendtext",
            Action::SendPic => "sendpic",
            Action::SendFile => "sendfile",
        }
    }
}

/// 队列中的一条待发送消息，对应 Python 的 dict {to, content, action}。
#[derive(Clone, Debug)]
pub struct Message {
    pub to: String,
    pub content: String,
    pub action: Action,
}

struct State {
    pending: Vec<Message>,
    processing: bool,
    running: bool,
}

struct Shared {
    state: Mutex<State>,
    cond: Condvar,
}

impl Shared {
    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        match self.state.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }
}

/// 线程安全的消息队列，对应 Python 的 MessageQueue。
pub struct MessageQueue {
    shared: Arc<Shared>,
    message_interval: f64,
    lock_mouse_during_send: Option<bool>,
    /// 视觉兜底模式：UIA 不可用（如微信 4.x 空 UI 树）时改用截图 + 系统 OCR。
    visual: AtomicBool,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl MessageQueue {
    /// message_interval: 每条消息之间的间隔秒数；lock_mouse_during_send None 表示读取配置。
    pub fn new(message_interval: f64, lock_mouse_during_send: Option<bool>) -> MessageQueue {
        MessageQueue {
            shared: Arc::new(Shared {
                state: Mutex::new(State {
                    pending: Vec::new(),
                    processing: false,
                    running: false,
                }),
                cond: Condvar::new(),
            }),
            message_interval,
            lock_mouse_during_send,
            visual: AtomicBool::new(false),
            worker: Mutex::new(None),
        }
    }

    /// 开关视觉兜底模式。对 Arc<MessageQueue> 也可调用（内部用原子变量）。
    pub fn set_visual(&self, value: bool) {
        self.visual.store(value, Ordering::SeqCst);
    }

    pub fn visual_enabled(&self) -> bool {
        self.visual.load(Ordering::SeqCst)
    }

    /// 启动后台处理线程。
    pub fn start(&self) {
        {
            let mut slot = match self.worker.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            if let Some(handle) = slot.as_ref() {
                if !handle.is_finished() {
                    log_warn!(TARGET, "消息队列处理线程已在运行");
                    return;
                }
            }
            *slot = None;
        }

        {
            let mut state = self.shared.lock();
            state.running = true;
        }

        let shared = Arc::clone(&self.shared);
        let interval = self.message_interval;
        let lock_mouse = self.lock_mouse_during_send;
        let visual_mode = self.visual_enabled();
        let handle = thread::Builder::new()
            .name("message-queue".to_string())
            .spawn(move || {
                process_queue(&shared, interval, lock_mouse, visual_mode);
            });

        match handle {
            Ok(handle) => {
                let mut slot = match self.worker.lock() {
                    Ok(guard) => guard,
                    Err(poisoned) => poisoned.into_inner(),
                };
                *slot = Some(handle);
                log_info!(TARGET, "消息队列处理线程已启动");
            }
            Err(err) => {
                log_error!(TARGET, "启动消息队列处理线程失败: {}", err);
                let mut state = self.shared.lock();
                state.running = false;
            }
        }
    }

    /// 停止后台处理线程，最多等待 5 秒。
    pub fn stop(&self) {
        {
            let mut state = self.shared.lock();
            state.running = false;
            self.shared.cond.notify_all();
        }
        // 与 Python 的 join(timeout=5) 对齐：最多等 5 秒。超时后**保留**句柄，
        // 这样 start() 会看到线程仍在运行并拒绝再拉起第二个工作线程（Python 用
        // is_alive() 做同样的保护，否则会出现两个线程并发发信）；进程退出时
        // 线程随进程一起结束。
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut timed_out = false;
        loop {
            let finished = {
                let slot = match self.worker.lock() {
                    Ok(guard) => guard,
                    Err(poisoned) => poisoned.into_inner(),
                };
                match slot.as_ref() {
                    Some(handle) => handle.is_finished(),
                    None => true,
                }
            };
            if finished {
                break;
            }
            if std::time::Instant::now() >= deadline {
                timed_out = true;
                break;
            }
            util::sleep_ms(50);
        }
        {
            let mut slot = match self.worker.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            if timed_out {
                log_warn!(
                    TARGET,
                    "消息队列处理线程 5 秒内未退出，放弃等待（进程退出时一并结束）"
                );
            } else if let Some(handle) = slot.take() {
                let _ = handle.join();
            }
        }
        log_info!(TARGET, "消息队列处理线程已停止");
    }

    /// 添加消息到队列，每个联系人一条；返回本次加入的条数。
    pub fn add_message(&self, to_list: &[String], content: &str, action: Action) -> usize {
        let mut count = 0usize;
        {
            let mut state = self.shared.lock();
            for contact in to_list {
                state.pending.push(Message {
                    to: contact.clone(),
                    content: content.to_string(),
                    action,
                });
                count += 1;

                match action {
                    Action::SendFile => log_info!(
                        TARGET,
                        "文件消息已加入队列: 接收者={}, 路径={}",
                        contact,
                        content
                    ),
                    Action::SendPic => log_info!(
                        TARGET,
                        "图片消息已加入队列: 接收者={}, URL={}",
                        contact,
                        content
                    ),
                    Action::SendText => log_info!(
                        TARGET,
                        "文本消息已加入队列: 接收者={}, 内容长度={}",
                        contact,
                        content.chars().count()
                    ),
                }
            }
            self.shared.cond.notify_all();
        }
        count
    }

    /// 当前队列中待处理的消息数量（不含正在发送的那一条）。
    pub fn get_queue_size(&self) -> usize {
        let state = self.shared.lock();
        state.pending.len()
    }

    /// 等待队列处理完所有消息（含正在发送的那一条）。timeout None 表示无限等待。
    pub fn wait_until_empty(&self, timeout: Option<f64>) -> bool {
        let start = Instant::now();
        let mut state = self.shared.lock();
        while !state.pending.is_empty() || state.processing {
            match timeout {
                Some(limit) => {
                    let elapsed = start.elapsed().as_secs_f64();
                    let remaining = limit - elapsed;
                    if remaining <= 0.0 {
                        return false;
                    }
                    let wait = Duration::from_secs_f64(remaining);
                    let (next, _result) = match self.shared.cond.wait_timeout(state, wait) {
                        Ok(pair) => pair,
                        Err(poisoned) => poisoned.into_inner(),
                    };
                    state = next;
                }
                None => {
                    let (next, _result) =
                        match self.shared.cond.wait_timeout(state, Duration::from_secs(1)) {
                            Ok(pair) => pair,
                            Err(poisoned) => poisoned.into_inner(),
                        };
                    state = next;
                }
            }
        }
        true
    }
}

/// 从待发送列表中选出下一条消息（必须在持有锁时调用）。
fn select_next(pending: &mut Vec<Message>, last_contact: Option<&str>) -> Message {
    if let Some(last) = last_contact {
        if let Some(index) = pending.iter().position(|item| item.to == last) {
            return pending.remove(index);
        }
    }
    pending.remove(0)
}

/// 取出下一条消息；running 变为 false 时返回 None。
fn take_next(shared: &Shared, last_contact: Option<&str>) -> Option<Message> {
    let mut state = shared.lock();
    while state.running && state.pending.is_empty() {
        let (next, _result) = match shared.cond.wait_timeout(state, Duration::from_secs(1)) {
            Ok(pair) => pair,
            Err(poisoned) => poisoned.into_inner(),
        };
        state = next;
    }
    if !state.running {
        return None;
    }
    if state.pending.is_empty() {
        return None;
    }
    let message = select_next(&mut state.pending, last_contact);
    state.processing = true;
    Some(message)
}

/// 发送单条消息，返回 (success, session_valid)。
fn deliver(controller: &mut Controller, message: &Message, skip_search: bool) -> (bool, bool) {
    let contact = message.to.as_str();
    let content = message.content.as_str();
    let action = message.action;

    if skip_search {
        log_info!(TARGET, "复用当前会话，跳过联系人搜索: 接收者={}", contact);
    } else {
        let search_result = controller.search_contact_result(contact);
        if !search_result.success {
            log_error!(
                TARGET,
                "搜索联系人失败: 接收者={}, code={}",
                contact,
                search_result.code
            );
            return (false, false);
        }
    }

    let send_result = match action {
        Action::SendFile => controller.send_file_result(content, None),
        Action::SendPic => controller.send_picture_result(content, None),
        Action::SendText => controller.send_message_result(content, None),
    };

    if send_result.success {
        log_info!(
            TARGET,
            "消息发送成功: 接收者={}, action={}",
            contact,
            action.as_str()
        );
        return (true, true);
    }

    log_error!(
        TARGET,
        "消息发送失败: 接收者={}, action={}, code={}",
        contact,
        action.as_str(),
        send_result.code
    );
    (false, false)
}

/// 视觉兜底模式的单条发送：先（必要时）视觉搜索并核验会话，再发送。
fn deliver_visual(visual: &Visual, message: &Message, skip_search: bool) -> (bool, bool) {
    let contact = message.to.as_str();
    let content = message.content.as_str();
    let action = message.action;

    let mut located = false;
    if skip_search {
        log_info!(TARGET, "复用当前会话，跳过联系人搜索: 接收者={}", contact);
        let verify = visual.verify_title(contact);
        if verify.success {
            located = true;
        } else {
            // 期间用户可能切换了会话（或窗口被改动），这时不能硬发；
            // 降级为完整搜索流程重新定位，避免把消息留在错误会话里。
            log_warn!(
                TARGET,
                "复用会话核验失败，改为重新搜索: 接收者={}, code={}",
                contact,
                verify.code
            );
        }
    }
    if !located {
        let search_result = visual.search_contact(contact);
        if !search_result.success {
            log_error!(
                TARGET,
                "搜索联系人失败: 接收者={}, code={}",
                contact,
                search_result.code
            );
            return (false, false);
        }
    }

    let send_result = match action {
        Action::SendFile => visual.send_file(content),
        Action::SendPic => visual.send_picture(content),
        Action::SendText => visual.send_text(content),
    };

    if send_result.success {
        log_info!(
            TARGET,
            "消息发送成功: 接收者={}, action={}",
            contact,
            action.as_str()
        );
        return (true, true);
    }

    log_error!(
        TARGET,
        "消息发送失败: 接收者={}, action={}, code={}",
        contact,
        action.as_str(),
        send_result.code
    );
    (false, false)
}

fn process_queue(
    shared: &Shared,
    message_interval: f64,
    lock_mouse: Option<bool>,
    visual_mode: bool,
) {
    log_info!(TARGET, "消息处理线程开始运行");

    // Python 用 auto.UIAutomationInitializerInThread() 在子线程初始化 COM。
    uia::ensure_com();
    // 控制器延迟创建，并放进 catch_unwind：UIA 初始化异常不能悄悄杀死
    // 工作线程（Python 里创建失败会被外层 try/except 捕获后继续循环）。
    let mut controller: Option<Controller> = None;
    // 视觉兜底模式同样延迟创建：UIA 树为空时构造 Visual（截图 + OCR）。
    let mut visual: Option<Visual> = None;

    let mut last_contact: Option<String> = None;
    let mut session_contact: Option<String> = None;

    loop {
        let message = match take_next(shared, last_contact.as_deref()) {
            Some(message) => message,
            None => {
                // running 已置为 false，或等待期间没有消息（重试）。
                let running = {
                    let state = shared.lock();
                    state.running
                };
                if !running {
                    break;
                }
                continue;
            }
        };

        let contact = message.to.clone();
        let skip_search = session_contact.as_deref() == Some(contact.as_str());

        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if visual_mode {
                if visual.is_none() {
                    match Visual::from_config() {
                        Ok(value) => {
                            visual = Some(value);
                            log_info!(TARGET, "视觉兜底模式已就绪（截图 + 系统 OCR）");
                        }
                        Err(error) => {
                            log_error!(TARGET, "视觉兜底模式不可用: {}", error);
                            return (false, false);
                        }
                    }
                }
                return match visual.as_ref() {
                    Some(visual) => deliver_visual(visual, &message, skip_search),
                    None => (false, false),
                };
            }
            if controller.is_none() {
                controller = Some(Controller::new(lock_mouse));
                log_info!(TARGET, "微信控制器已在线程中初始化");
            }
            match controller.as_mut() {
                Some(controller) => deliver(controller, &message, skip_search),
                None => (false, false),
            }
        }));

        match outcome {
            Ok((_success, session_valid)) => {
                last_contact = Some(contact.clone());
                session_contact = if session_valid { Some(contact) } else { None };
            }
            Err(payload) => {
                log_error!(
                    TARGET,
                    "处理消息时发生错误: {}",
                    panic_message(payload.as_ref())
                );
                // 发送异常后窗口状态未知，下一次必须重新搜索联系人。
                session_contact = None;
            }
        }

        {
            let mut state = shared.lock();
            state.processing = false;
            shared.cond.notify_all();
        }

        // 间隔一段时间再处理下一条，降低发送过快被风控的风险。
        util::sleep(message_interval);
    }

    log_info!(TARGET, "消息处理线程已退出");
}

fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(text) = payload.downcast_ref::<&str>() {
        return (*text).to_string();
    }
    if let Some(text) = payload.downcast_ref::<String>() {
        return text.clone();
    }
    "未知异常".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(to: &str, content: &str) -> Message {
        Message {
            to: to.to_string(),
            content: content.to_string(),
            action: Action::SendText,
        }
    }

    #[test]
    fn selects_first_pending_without_last_contact() {
        let mut pending = vec![message("a", "1"), message("b", "2")];
        let picked = select_next(&mut pending, None);
        assert_eq!(picked.to, "a");
        assert_eq!(pending.len(), 1);
    }

    #[test]
    fn sticky_contact_keeps_fifo_order() {
        let mut pending = vec![message("a", "1"), message("b", "2"), message("a", "3")];
        // Python 的 _select_next_locked 取「最早的、属于上一个联系人」的消息，
        // 因此同一联系人的消息保持 FIFO 顺序。
        let picked = select_next(&mut pending, Some("a"));
        assert_eq!(picked.content, "1");
        assert_eq!(pending.len(), 2);
        let picked = select_next(&mut pending, Some("a"));
        assert_eq!(picked.to, "a");
        assert_eq!(picked.content, "3");
        let picked = select_next(&mut pending, Some("a"));
        assert_eq!(picked.to, "b");
    }

    #[test]
    fn add_message_counts_each_contact() {
        let queue = MessageQueue::new(1.0, Some(false));
        let count = queue.add_message(&["x".to_string(), "y".to_string()], "hi", Action::SendText);
        assert_eq!(count, 2);
        assert_eq!(queue.get_queue_size(), 2);
    }

    #[test]
    fn action_parse_matches_python_dispatch() {
        assert_eq!(Action::parse("sendfile"), Action::SendFile);
        assert_eq!(Action::parse("sendpic"), Action::SendPic);
        assert_eq!(Action::parse("sendtext"), Action::SendText);
        assert_eq!(Action::parse("unknown"), Action::SendText);
        assert_eq!(Action::SendFile.as_str(), "sendfile");
    }
}
