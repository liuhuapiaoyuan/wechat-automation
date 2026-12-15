//! Linux 文本发送：AT-SPI 只读定位 + X11/XTest 点击与键盘输入。
//!
//! 两道独立信号同时成立才允许输入：AT-SPI 顶层会话 frame 名精确等于目标，
//! 且主窗口左栏对应行处于 selected。回车前终验内容、焦点、前台与几何；
//! 回车后绝不自动重试，无法确认时返回 SEND_UNCONFIRMED。

mod clipboard;
mod geometry;
mod select;

use std::time::{Duration, Instant};

use crate::mcp::send::lock::SendLock;
use crate::platform::linux::{atspi, screen, x11};
use crate::send::{Kind, Mode, SendResult};
use crate::wcdb::model::Contact;
use crate::wcdb::store::Store;

use clipboard::ClipboardGuard;
use geometry::GeometryMap;
use select::{target_chat_frame, target_row_selected, SelectError};

const VERIFY_TIMEOUT: Duration = Duration::from_millis(3000);
const AFTER_ENTER_TIMEOUT: Duration = Duration::from_millis(4000);
const POLL_INTERVAL: Duration = Duration::from_millis(120);
const MAX_PASTE_ATTEMPTS: usize = 3;

#[derive(Debug)]
struct Failure {
    code: &'static str,
    message: String,
}

impl Failure {
    fn new(code: &'static str, message: impl Into<String>) -> Failure {
        Failure {
            code,
            message: message.into(),
        }
    }
}

#[derive(Default)]
struct FlowFlags {
    dirty: bool,
    entered: bool,
}

fn select_failure(err: SelectError) -> Failure {
    Failure {
        code: err.code,
        message: err.message,
    }
}

fn modal_failure() -> Failure {
    Failure::new(
        "MODAL_DIALOG_PRESENT",
        "微信出现模态/警告弹窗；为避免误点，已中止，未关闭弹窗。请先在桌面处理它后重试。",
    )
}

fn reject_mode_or_kind(kind: Kind, mode: Mode) -> Option<Failure> {
    if mode != Mode::Auto && mode != Mode::Ax {
        return Some(Failure::new(
            "SEND_MODE_UNSUPPORTED",
            "Linux 只支持 auto / ax 发送模式；uia / visual 在 Linux 不可用。",
        ));
    }
    if kind != Kind::Text {
        return Some(Failure::new(
            "SEND_KIND_UNSUPPORTED",
            "Linux v1 仅支持文本发送；图片/文件发送尚未实现，未对微信界面执行任何操作。",
        ));
    }
    None
}

/// 用本地联系人库做精确消歧；库不可用时原样使用 to 作为显示名（由 UI 精确结果兜底）。
fn choose_display_name(contacts: &[Contact], to: &str) -> Result<String, Failure> {
    let wanted = to.trim();
    let mut ids: Vec<&str> = Vec::new();
    for c in contacts {
        if c.display_name.trim() == wanted || c.chat_id.trim() == wanted {
            if !ids.contains(&c.chat_id.as_str()) {
                ids.push(c.chat_id.as_str());
            }
        }
    }
    if ids.len() > 1 {
        return Err(Failure::new("TARGET_AMBIGUOUS", format!("本地联系人库中有 {} 个不同 chat_id 都精确匹配「{}」；请改用唯一 chat_id 或备注名。", ids.len(), wanted)));
    }
    if !ids.is_empty() {
        if let Some(c) = contacts
            .iter()
            .find(|c| c.chat_id == ids[0] && !c.display_name.trim().is_empty())
        {
            return Ok(c.display_name.trim().to_string());
        }
    }
    Ok(wanted.to_string())
}

fn resolve_target(to: &str) -> Result<String, Failure> {
    let Ok(store) = Store::open() else {
        return Ok(to.trim().to_string());
    };
    let Ok((_names, contacts)) = store.contacts() else {
        return Ok(to.trim().to_string());
    };
    choose_display_name(&contacts, to)
}

fn snapshot_or(pids: &[u32]) -> Result<atspi::Snapshot, Failure> {
    let snap = atspi::Snapshot::from_pids(pids)
        .map_err(|err| Failure::new("ATSPI_UNAVAILABLE", format!("AT-SPI 快照失败: {}", err)))?;
    if snap.apps.is_empty() {
        return Err(Failure::new("ATSPI_UNAVAILABLE", "AT-SPI 可达，但没有找到与微信 PID 对应的可访问应用。请确认是官方 Linux 微信 4.1.x，且无障碍客户端已启用。"));
    }
    Ok(snap)
}

fn window_now(window_id: u64, pids: &[u32]) -> Result<x11::WindowInfo, Failure> {
    x11::window_still_exists(window_id, pids)
        .map_err(|err| Failure::new("WECHAT_WINDOW_NOT_FOUND", err))
}

fn require_foreground(window_id: u64) -> Result<(), Failure> {
    let display = x11::DisplayHandle::open().map_err(|err| Failure::new("X11_UNAVAILABLE", err))?;
    if display.is_foreground(window_id) {
        Ok(())
    } else {
        Err(Failure::new(
            "WECHAT_WINDOW_NOT_FOREGROUND",
            "微信主窗口当前不在前台；为防止键盘输入落到其他窗口，已中止。",
        ))
    }
}

fn press(window_id: u64, names: &[&str]) -> Result<(), Failure> {
    require_foreground(window_id)?;
    x11::key_combo(names)
        .map_err(|err| Failure::new("XTEST_INPUT_ERROR", format!("XTest 键盘输入失败: {}", err)))
}

fn sleep_ms(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms));
}

/// 点击前重新读 X11 窗口几何，与当前快照的 AT-SPI frame 对照后才换算鼠标坐标。
fn click_rect(
    pids: &[u32],
    window_id: u64,
    main_rect: atspi::Rect,
    target: atspi::Rect,
) -> Result<(), Failure> {
    let win = window_now(window_id, pids)?;
    let map =
        GeometryMap::fit(&win, main_rect).map_err(|err| Failure::new("GEOMETRY_MISMATCH", err))?;
    let (x, y) = map.rect_center(target).ok_or_else(|| {
        Failure::new(
            "GEOMETRY_MISMATCH",
            "点击位置换算后落在微信窗口之外；已中止。",
        )
    })?;
    require_foreground(window_id)?;
    x11::pointer_click_screen(x, y)
        .map_err(|err| Failure::new("XTEST_UNAVAILABLE", format!("XTest 鼠标点击失败: {}", err)))?;
    Ok(())
}

/// 当前快照必须仍能唯一确定主 frame、目标 chat frame 与选中的联系人行。
fn verified_ui<'a>(
    snap: &'a atspi::Snapshot,
    pids: &[u32],
    window_id: u64,
    target: &str,
) -> Result<(&'a atspi::Node, &'a atspi::Node), Failure> {
    let win = window_now(window_id, pids)?;
    let (main, _map) = select::choose_main_frame(snap, &win).map_err(select_failure)?;
    if select::has_modal(snap, main, None) {
        return Err(modal_failure());
    }
    let chat = target_chat_frame(snap, main, target).ok_or_else(|| {
        Failure::new(
            "TARGET_VERIFY_FAILED",
            format!(
                "AT-SPI 当前没有唯一一个名为「{}」的顶层会话 frame；已中止，未输入。",
                target
            ),
        )
    })?;
    if !target_row_selected(main, target) {
        return Err(Failure::new(
            "TARGET_VERIFY_FAILED",
            format!(
                "AT-SPI 左栏没有唯一且处于 selected 状态的「{}」会话行；已中止，未输入。",
                target
            ),
        ));
    }
    Ok((main, chat))
}

fn input_focused(input: &atspi::Node) -> bool {
    input.focused || input.descendants().iter().any(|node| node.focused)
}

fn await_search_result(
    pids: &[u32],
    window_id: u64,
    target: &str,
    timeout: Duration,
) -> Result<(atspi::Snapshot, atspi::Rect), Failure> {
    let deadline = Instant::now() + timeout;
    let mut last = Failure::new(
        "CONTACT_NOT_FOUND",
        format!("搜索框中没有找到名称精确等于「{}」的会话行。", target),
    );
    loop {
        match snapshot_or(pids) {
            Ok(snap) => match window_now(window_id, pids) {
                Ok(win) => match select::choose_main_frame(&snap, &win) {
                    Ok((main, _map)) => {
                        if select::has_modal(&snap, main, None) {
                            return Err(modal_failure());
                        }
                        let rows = select::collect_left_rows(main, target);
                        if rows.len() > 1 {
                            return Err(Failure::new("SEARCH_RESULT_AMBIGUOUS", format!("左栏有 {} 个精确等于「{}」的候选行；请用更精确的名称或 chat_id 后重试。", rows.len(), target)));
                        }
                        if let Some(row) = rows.first() {
                            return Ok((snap, row.rect));
                        }
                    }
                    Err(err) => {
                        last = select_failure(err);
                    }
                },
                Err(err) => {
                    last = err;
                }
            },
            Err(err) => {
                last = err;
            }
        }
        if Instant::now() >= deadline {
            return Err(last);
        }
        sleep_ms(POLL_INTERVAL.as_millis() as u64);
    }
}

fn await_target_confirmed(
    pids: &[u32],
    window_id: u64,
    target: &str,
    timeout: Duration,
) -> Result<atspi::Snapshot, Failure> {
    let deadline = Instant::now() + timeout;
    let mut last = Failure::new(
        "TARGET_VERIFY_FAILED",
        "点击会话行后，AT-SPI 的会话 frame 名称与左栏 selected 信号未同时成立。",
    );
    loop {
        match snapshot_or(pids) {
            Ok(snap) => match window_now(window_id, pids) {
                Ok(win) => match select::choose_main_frame(&snap, &win) {
                    Ok((main, _map)) => {
                        if select::has_modal(&snap, main, None) {
                            return Err(modal_failure());
                        }
                        if target_chat_frame(&snap, main, target).is_some()
                            && target_row_selected(main, target)
                        {
                            return Ok(snap);
                        }
                    }
                    Err(err) => {
                        last = select_failure(err);
                    }
                },
                Err(err) => {
                    last = err;
                }
            },
            Err(err) => {
                last = err;
            }
        }
        if Instant::now() >= deadline {
            return Err(last);
        }
        sleep_ms(POLL_INTERVAL.as_millis() as u64);
    }
}

fn await_cleared_after_enter(pids: &[u32], window_id: u64, target: &str) -> Result<(), Failure> {
    let deadline = Instant::now() + AFTER_ENTER_TIMEOUT;
    let mut last = "输入框内容尚未清空".to_string();
    loop {
        sleep_ms(150);
        if let Ok(snap) = snapshot_or(pids) {
            if let Ok((main, chat)) = verified_ui(&snap, pids, window_id, target) {
                match select::find_chat_input(chat, main) {
                    Ok(input) => match input.text() {
                        Some(text) if text.trim().is_empty() => return Ok(()),
                        Some(_) => last = "输入框仍非空".to_string(),
                        None => last = "无法回读输入框文本".to_string(),
                    },
                    Err(err) => last = err.message,
                }
            } else {
                // 无法确认目标 frame/选中行/前台或几何时继续等，超时后统一报告。
                last = "回车后界面核验未通过".to_string();
            }
        }
        if Instant::now() >= deadline {
            return Err(Failure::new("SEND_UNCONFIRMED", format!("已按回车，但 {} 秒内无法确认发送成功（{}）。不会自动重试；请手动查看该会话的聊天记录。", AFTER_ENTER_TIMEOUT.as_secs(), last)));
        }
    }
}

fn best_effort_clear_draft(pids: &[u32], window_id: u64, target: &str) {
    if require_foreground(window_id).is_err() {
        return;
    }
    let Ok(snap) = snapshot_or(pids) else {
        return;
    };
    let Ok((main, chat)) = verified_ui(&snap, pids, window_id, target) else {
        return;
    };
    let Ok(input) = select::find_chat_input(chat, main) else {
        return;
    };
    if !input_focused(input) {
        return;
    }
    let _ = x11::key_combo(&["Control_L", "a"]);
    let _ = x11::key_combo(&["BackSpace"]);
    sleep_ms(80);
}

fn run_flow(
    to: &str,
    content: &str,
    dry_run: bool,
    flags: &mut FlowFlags,
) -> Result<String, Failure> {
    let pids = crate::wcdb::memsniff::linux_weixin_pids();
    if pids.is_empty() {
        return Err(Failure::new(
            "WECHAT_WINDOW_NOT_FOUND",
            "没有找到运行中的官方 Linux 微信进程。请先登录 Linux 微信 4.1.x（Xorg 会话）。",
        ));
    }
    let (atspi_ok, atspi_detail) = atspi::probe();
    if !atspi_ok {
        return Err(Failure::new("ATSPI_UNAVAILABLE", format!("AT-SPI 不可用: {}。请确认在已登录的桌面会话里运行；打开无障碍（gsettings set org.gnome.desktop.interface toolkit-accessibility true），并设置 QT_LINUX_ACCESSIBILITY_ALWAYS_ON=1；不要用 sudo 启动本工具。", atspi_detail)));
    }
    let (x11_ok, x11_detail) = x11::probe();
    if !x11_ok {
        return Err(Failure::new("X11_UNAVAILABLE", format!("X11 不可用: {}。需要 Xorg 会话与 DISPLAY；Ubuntu 可安装: sudo apt install libx11-6 libxtst6 xclip。", x11_detail)));
    }
    let display = x11::DisplayHandle::open().map_err(|err| Failure::new("X11_UNAVAILABLE", err))?;
    x11::xtest_available(&display).map_err(|err| Failure::new("XTEST_UNAVAILABLE", err))?;
    drop(display);
    let windows =
        x11::windows_for_pids(&pids).map_err(|err| Failure::new("WECHAT_WINDOW_NOT_FOUND", err))?;
    let win = screen::pick_main_window(&windows)
        .map_err(|err| Failure::new("WECHAT_WINDOW_NOT_FOUND", err))?;
    let window_id = win.id;
    x11::activate_and_verify(window_id)
        .map_err(|err| Failure::new("WECHAT_WINDOW_NOT_FOREGROUND", err))?;
    let target = resolve_target(to)?;
    let mut clipboard = ClipboardGuard::new();

    // 1) 定位主窗口与搜索框，激活并核对焦点。
    let snap = snapshot_or(&pids)?;
    let win = window_now(window_id, &pids)?;
    let (main, _map) = select::choose_main_frame(&snap, &win).map_err(select_failure)?;
    if select::has_modal(&snap, main, None) {
        return Err(modal_failure());
    }
    let main_rect = main
        .rect
        .ok_or_else(|| Failure::new("GEOMETRY_MISMATCH", "AT-SPI 主窗口没有屏幕几何。"))?;
    let search = select::find_search_box(main, main_rect).ok_or_else(|| {
        Failure::new(
            "SEARCH_BOX_NOT_FOUND",
            "主窗口左上区域找不到可编辑的搜索文本框。",
        )
    })?;
    let search_rect = search
        .rect
        .ok_or_else(|| Failure::new("SEARCH_BOX_NOT_FOUND", "搜索框没有屏幕几何。"))?;
    click_rect(&pids, window_id, main_rect, search_rect)?;
    sleep_ms(180);
    let snap = snapshot_or(&pids)?;
    let win = window_now(window_id, &pids)?;
    let (main, _map) = select::choose_main_frame(&snap, &win).map_err(select_failure)?;
    if select::has_modal(&snap, main, None) {
        return Err(modal_failure());
    }
    let main_rect = main
        .rect
        .ok_or_else(|| Failure::new("GEOMETRY_MISMATCH", "AT-SPI 主窗口没有屏幕几何。"))?;
    let search2 = select::find_search_box(main, main_rect)
        .ok_or_else(|| Failure::new("SEARCH_BOX_NOT_FOUND", "点击后搜索框不见了。"))?;
    if !(search2.focused || search2.descendants().iter().any(|node| node.focused)) {
        return Err(Failure::new("SEARCH_BOX_NOT_FOUND", "已点击搜索框，但新快照显示它没有得到键盘焦点；已中止，未输入。请确认窗口未最小化或被其它窗口遮挡。"));
    }

    // 2) 清空并输入目标显示名（CLIPBOARD + Ctrl+V）。
    press(window_id, &["Control_L", "a"])?;
    press(window_id, &["BackSpace"])?;
    sleep_ms(60);
    clipboard
        .set(&target)
        .map_err(|err| Failure::new("CLIPBOARD_TEXT_FAILED", err))?;
    press(window_id, &["Control_L", "v"])?;
    sleep_ms(350);
    let snap = snapshot_or(&pids)?;
    let win = window_now(window_id, &pids)?;
    let (main, _map) = select::choose_main_frame(&snap, &win).map_err(select_failure)?;
    if select::has_modal(&snap, main, None) {
        return Err(modal_failure());
    }
    if let Some(search3) = main
        .rect
        .and_then(|rect| select::find_search_box(main, rect))
    {
        if let Some(text) = search3.text() {
            if !text.trim().is_empty() && text.trim() != target {
                return Err(Failure::new("SEARCH_TEXT_NOT_CONFIRMED", "搜索框回读文本与目标显示名不一致；已中止。请检查输入法/焦点或 xclip 是否可用。"));
            }
        }
    }

    // 3) 等待唯一的精确候选行，点击后做独立双信号核验。
    let (snap, row_rect) = await_search_result(&pids, window_id, &target, VERIFY_TIMEOUT)?;
    let win = window_now(window_id, &pids)?;
    let (main, _map) = select::choose_main_frame(&snap, &win).map_err(select_failure)?;
    let main_rect = main
        .rect
        .ok_or_else(|| Failure::new("GEOMETRY_MISMATCH", "AT-SPI 主窗口没有屏幕几何。"))?;
    click_rect(&pids, window_id, main_rect, row_rect)?;
    let snap = await_target_confirmed(&pids, window_id, &target, VERIFY_TIMEOUT)?;
    let win = window_now(window_id, &pids)?;
    let (main, _map) = select::choose_main_frame(&snap, &win).map_err(select_failure)?;
    if select::has_modal(&snap, main, None) {
        return Err(modal_failure());
    }
    let chat = target_chat_frame(&snap, main, &target).ok_or_else(|| {
        Failure::new(
            "TARGET_VERIFY_FAILED",
            "点击后目标会话 frame 不是唯一可见的。",
        )
    })?;
    if !target_row_selected(main, &target) {
        return Err(Failure::new(
            "TARGET_VERIFY_FAILED",
            "点击后目标会话行不在 selected 状态。",
        ));
    }
    let input = select::find_chat_input(chat, main).map_err(select_failure)?;
    let input_rect = input
        .rect
        .ok_or_else(|| Failure::new("CHAT_INPUT_NOT_FOUND", "输入框没有屏幕几何。"))?;
    if dry_run {
        return Ok(format!(
            "dry_run：已定位「{}」会话并找到唯一输入框，双信号核验通过；未写入内容、未按回车。",
            target
        ));
    }

    // 4) 点击输入框，最多 3 次粘贴并精确回读。
    let main_rect = main.rect.unwrap_or_default();
    click_rect(&pids, window_id, main_rect, input_rect)?;
    sleep_ms(180);
    let mut confirmed = false;
    for attempt in 0..MAX_PASTE_ATTEMPTS {
        let snap = snapshot_or(&pids)?;
        let (main, chat) = verified_ui(&snap, &pids, window_id, &target)?;
        let focus_input = select::find_chat_input(chat, main).map_err(select_failure)?;
        if attempt == 0 && !input_focused(focus_input) {
            return Err(Failure::new(
                "INPUT_NOT_CONFIRMED",
                "点击后输入框没有获得键盘焦点；已中止，未写入内容、未按回车。",
            ));
        }
        if !input_focused(focus_input) {
            return Err(Failure::new(
                "INPUT_NOT_CONFIRMED",
                "粘贴重试前输入框失去焦点；已中止。未按回车。",
            ));
        }
        press(window_id, &["Control_L", "a"])?;
        press(window_id, &["BackSpace"])?;
        sleep_ms(60);
        clipboard
            .set(content)
            .map_err(|err| Failure::new("CLIPBOARD_TEXT_FAILED", err))?;
        flags.dirty = true;
        press(window_id, &["Control_L", "v"])?;
        sleep_ms(if attempt == 0 { 250 } else { 350 });
        let snap = snapshot_or(&pids)?;
        let (main, chat) = verified_ui(&snap, &pids, window_id, &target)?;
        let input = select::find_chat_input(chat, main).map_err(select_failure)?;
        if input.text().as_deref() == Some(content) {
            confirmed = true;
            break;
        }
    }
    if !confirmed {
        return Err(Failure::new(
            "INPUT_NOT_CONFIRMED",
            format!(
                "尝试 {} 次后，输入框回读文本仍不等于待发送内容；未按回车。已尝试清空草稿。",
                MAX_PASTE_ATTEMPTS
            ),
        ));
    }

    // 5) 回车前终验：内容、焦点、双信号、前台、窗口几何、无模态。
    let snap = snapshot_or(&pids)?;
    let (main, chat) = verified_ui(&snap, &pids, window_id, &target)?;
    let input = select::find_chat_input(chat, main).map_err(select_failure)?;
    if input.text().as_deref() != Some(content) {
        return Err(Failure::new(
            "INPUT_NOT_CONFIRMED",
            "回车前输入框内容与待发送内容不一致；已中止，未按回车。",
        ));
    }
    if !input_focused(input) {
        return Err(Failure::new(
            "INPUT_NOT_CONFIRMED",
            "回车前输入框失去焦点；已中止，未按回车。",
        ));
    }
    require_foreground(window_id)?;
    let win_check = window_now(window_id, &pids)?;
    GeometryMap::fit(
        &win_check,
        main.rect
            .ok_or_else(|| Failure::new("GEOMETRY_MISMATCH", "主窗口没有屏幕几何。"))?,
    )
    .map_err(|err| Failure::new("GEOMETRY_MISMATCH", err))?;

    // 6) 只按一次回车；之后只做只读确认，绝不自动重试。
    flags.entered = true;
    if let Err(err) = press(window_id, &["Return"]) {
        return Err(Failure::new("SEND_UNCONFIRMED", format!("尝试按回车时 XTest/前台检查报错（{}: {}）；可能未发送或已发送，未自动重试。请人工查看聊天记录。", err.code, err.message)));
    }
    await_cleared_after_enter(&pids, window_id, &target)?;
    Ok("文本消息发送成功（AT-SPI 已确认目标会话仍选中、输入框已清空且无错误弹窗）。".to_string())
}

/// Linux 发送入口。无论成功失败，backend 都是 "ax"；调用方负责参数校验、确认与外层 JSON。
pub(crate) fn dispatch(
    kind: Kind,
    to: &str,
    content: &str,
    mode: Mode,
    dry_run: bool,
    _point: Option<(i32, i32)>,
) -> (SendResult, &'static str) {
    if let Some(failure) = reject_mode_or_kind(kind, mode) {
        return (SendResult::fail(failure.code, failure.message), "ax");
    }
    if x11::is_wayland_session()
        && std::env::var("DISPLAY")
            .map(|v| v.trim().is_empty())
            .unwrap_or(true)
    {
        return (SendResult::fail("WAYLAND_UNSUPPORTED", "当前是 Wayland 会话且没有可用的 DISPLAY；Linux v1 以 Xorg 为支持基线，不支持原生 Wayland。请改用 Xorg 会话登录后重试。"), "ax");
    }
    let lock =
        match SendLock::acquire(crate::mcp::config::send_lock_timeout_ms()) {
            Ok(lock) => lock,
            Err(err) if err == "BUSY" => return (
                SendResult::fail(
                    "BUSY",
                    "另一个发送任务正在进行（MCP / serve / CLI 共用同一把发送锁），请稍后重试。",
                ),
                "ax",
            ),
            Err(err) => return (SendResult::fail("SEND_LOCK_ERROR", err), "ax"),
        };
    let mut flags = FlowFlags::default();
    let outcome = run_flow(to, content, dry_run, &mut flags);
    if outcome.is_err() && flags.dirty && !flags.entered {
        let pids = crate::wcdb::memsniff::linux_weixin_pids();
        if let Ok(win) =
            x11::windows_for_pids(&pids).and_then(|wins| screen::pick_main_window(&wins))
        {
            let target = resolve_target(to).unwrap_or_else(|_| to.trim().to_string());
            best_effort_clear_draft(&pids, win.id, &target);
        }
    }
    drop(lock);
    let result = match outcome {
        Ok(message) => SendResult::ok(message),
        Err(failure) => SendResult::fail(failure.code, failure.message),
    };
    (result.with_resolved_by("ax"), "ax")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contact(id: &str, name: &str) -> Contact {
        Contact {
            chat_id: id.to_string(),
            display_name: name.to_string(),
            nick_name: String::new(),
            remark: String::new(),
            alias: String::new(),
            is_group: false,
        }
    }

    #[test]
    fn rejects_non_text_and_windows_modes_before_ui() {
        assert_eq!(
            reject_mode_or_kind(Kind::Text, Mode::Uia).unwrap().code,
            "SEND_MODE_UNSUPPORTED"
        );
        assert_eq!(
            reject_mode_or_kind(Kind::Text, Mode::Visual).unwrap().code,
            "SEND_MODE_UNSUPPORTED"
        );
        assert_eq!(
            reject_mode_or_kind(Kind::Image, Mode::Auto).unwrap().code,
            "SEND_KIND_UNSUPPORTED"
        );
        assert_eq!(
            reject_mode_or_kind(Kind::File, Mode::Ax).unwrap().code,
            "SEND_KIND_UNSUPPORTED"
        );
        assert!(reject_mode_or_kind(Kind::Text, Mode::Auto).is_none());
        assert!(reject_mode_or_kind(Kind::Text, Mode::Ax).is_none());
    }

    #[test]
    fn resolves_contact_by_exact_display_name_or_chat_id() {
        let c = vec![contact("wxid_a", "张三"), contact("wxid_b", "李四")];
        assert_eq!(choose_display_name(&c, "张三").unwrap(), "张三");
        assert_eq!(choose_display_name(&c, "wxid_b").unwrap(), "李四");
        assert_eq!(choose_display_name(&c, "没有的人").unwrap(), "没有的人");
        assert_eq!(choose_display_name(&c, "张").unwrap(), "张");
    }

    #[test]
    fn rejects_ambiguous_contacts() {
        let c = vec![
            contact("wxid_a", "张三"),
            contact("wxid_b", "张三"),
            contact("wxid_c", "张三"),
        ];
        assert_eq!(
            choose_display_name(&c, "张三").unwrap_err().code,
            "TARGET_AMBIGUOUS"
        );
        let same = vec![contact("wxid_a", "张三"), contact("wxid_a", "张三")];
        assert_eq!(choose_display_name(&same, "张三").unwrap(), "张三");
    }
}
