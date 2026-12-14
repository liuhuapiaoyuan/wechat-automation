//! Read only environment / compatibility diagnostics.
//!
//! Used by the doctor subcommand to check that the UI Automation plumbing
//! works on the current machine without touching the WeChat session.

use crate::config;
use crate::uia::{Element, Spec};
use crate::uia_gen;
use crate::win;

pub fn control_type_name(id: i32) -> String {
    let name = match id {
        uia_gen::UIA_BUTTONCONTROLTYPEID => "ButtonControl",
        uia_gen::UIA_EDITCONTROLTYPEID => "EditControl",
        uia_gen::UIA_LISTCONTROLTYPEID => "ListControl",
        uia_gen::UIA_TEXTCONTROLTYPEID => "TextControl",
        uia_gen::UIA_GROUPCONTROLTYPEID => "GroupControl",
        uia_gen::UIA_WINDOWCONTROLTYPEID => "WindowControl",
        uia_gen::UIA_PANECONTROLTYPEID => "PaneControl",
        50001 => "CalendarControl",
        50002 => "CheckBoxControl",
        50003 => "ComboBoxControl",
        50005 => "HyperlinkControl",
        50006 => "ImageControl",
        50007 => "ListItemControl",
        50009 => "MenuControl",
        50010 => "MenuBarControl",
        50011 => "MenuItemControl",
        50012 => "ProgressBarControl",
        50013 => "RadioButtonControl",
        50014 => "ScrollBarControl",
        50015 => "SliderControl",
        50016 => "SpinnerControl",
        50017 => "StatusBarControl",
        50018 => "TabControl",
        50019 => "TabItemControl",
        50021 => "ToolBarControl",
        50022 => "ToolTipControl",
        50023 => "TreeControl",
        50024 => "TreeItemControl",
        50025 => "CustomControl",
        50027 => "DocumentControl",
        50028 => "SplitButtonControl",
        50029 => "DataGridControl",
        50030 => "DataItemControl",
        50031 => "HeaderControl",
        50034 => "HeaderItemControl",
        50035 => "TableControl",
        50036 => "TitleBarControl",
        50037 => "SeparatorControl",
        _ => return format!("Control({})", id),
    };
    name.to_string()
}

fn describe(element: &Element, indent: &str) -> String {
    format!(
        "{}{} class={:?} id={:?} name={:?} pid={}",
        indent,
        control_type_name(element.control_type()),
        element.class_name(),
        element.automation_id(),
        element.name(),
        element.process_id()
    )
}

fn dump(element: &Element, depth: u32, max_depth: u32, budget: &mut i64) {
    if depth >= max_depth || *budget <= 0 {
        return;
    }
    let children = element.children();
    for child in children {
        if *budget <= 0 {
            return;
        }
        *budget -= 1;
        let indent = "  ".repeat(depth as usize);
        let mut line = describe(&child, &indent);
        if let Some(rect) = child.bounding_rect() {
            if rect.width() > 0 && rect.height() > 0 && depth <= 2 {
                line.push_str(&format!(
                    " rect=({},{},{},{})",
                    rect.left, rect.top, rect.right, rect.bottom
                ));
            }
        }
        println!("{}", line);
        dump(&child, depth + 1, max_depth, budget);
    }
}

pub fn run(args: &[String]) -> i32 {
    win::set_console_utf8();
    win::enable_dpi_awareness();
    win::attach_to_default_desktop();

    let mode = args.first().cloned().unwrap_or_default();

    println!("== 环境 ==");
    let (width, height) = win::screen_size();
    println!("屏幕分辨率: {}x{}", width, height);
    println!("进程号: {}", std::process::id());
    println!("鼠标位置: {:?}", win::get_cursor_pos());

    println!("== 视觉兜底（截图 + OCR） ==");
    match crate::ocr::recognizer_summary() {
        Ok(summary) => println!("系统 OCR（回退引擎）可用，识别语言: {}", summary),
        Err(error) => println!("系统 OCR（回退引擎）不可用: {}", error),
    }
    println!("{}", crate::wxocr::describe());
    match crate::wxocr::default_bundle_dir() {
        Some(dir) => println!(
            "OCR 离线包目录: {}（{}；wechat-automation bundle 可生成）",
            dir.display(),
            if dir.is_dir() {
                "已生成"
            } else {
                "未生成"
            }
        ),
        None => println!("OCR 离线包目录: 无法确定（LOCALAPPDATA 未设置，可用 bundle --out 指定）"),
    }
    let configured = config::load()
        .map(|settings| settings.ocr_engine())
        .unwrap_or_else(|_| "auto".to_string());
    println!(
        "OCR 引擎配置: {}（auto = 微信优先，失败回退系统）",
        configured
    );
    println!("OCR 默认放大: 微信引擎 1x / 系统引擎 4x（可用 config.json 的 ocr_scale 覆盖）");
    match win::find_wechat_window() {
        Some(hwnd) => {
            let visible = win::is_window_visible(hwnd);
            let iconic = win::is_iconic(hwnd);
            println!(
                "微信窗口: 0x{:X} class={:?} name={:?} 可见={} 最小化={}",
                hwnd,
                win::window_class_name(hwnd),
                win::window_text(hwnd),
                visible,
                iconic
            );
            // 最小化 / 托盘的窗口几何是占位值（-32000 附近），直接打印会误导。
            if iconic || !visible {
                println!(
                    "视觉窗口位置: （{}，视觉模式会自动还原窗口后再截图）",
                    if iconic {
                        "已最小化"
                    } else {
                        "当前不可见/在托盘"
                    }
                );
            } else {
                match win::window_rect(hwnd) {
                    Some(rect) => println!(
                        "视觉窗口位置: ({}, {})-({}, {}) {}x{}",
                        rect.left,
                        rect.top,
                        rect.right,
                        rect.bottom,
                        rect.width(),
                        rect.height()
                    ),
                    None => println!("视觉窗口位置: <不可用>"),
                }
            }
        }
        None => println!("微信窗口: 未找到"),
    }

    println!("== 大模型决策（可选） ==");
    match crate::config::load() {
        Ok(config) => match crate::llm::LlmConfig::from_config(&config) {
            Some(llm) => {
                println!("大模型决策: {}", llm.describe());
                println!("  仅在搜索结果有多个相近候选时调用；选定后仍会做聊天标题核验。");
            }
            None => println!(
                "大模型决策: 未配置（config.json 增加 llm.base_url / llm.model / llm.api_key 即可；候选有歧义时工具会安全取消并返回候选列表）"
            ),
        },
        Err(_) => println!("大模型决策: 未配置（读取 config.json 失败）"),
    }

    println!("== UI Automation ==");
    println!("窗口查找: Win32 EnumWindows 句柄 → ElementFromHandle（不遍历桌面根元素）");

    if mode == "counts" || mode == "win" {
        let mut depth: u32 = 4;
        let mut budget: i64 = 200;
        let mut needle = String::new();
        if mode == "win" {
            needle = args.get(1).cloned().unwrap_or_default();
            if let Some(value) = args.get(2) {
                depth = value.parse().unwrap_or(4);
            }
            if let Some(value) = args.get(3) {
                budget = value.parse().unwrap_or(200);
            }
        }
        if mode == "counts" {
            // 只看微信候选窗口：遍历所有顶层窗口的 UIA 后代数量在别的机器上很慢，
            // 且会把无关应用（浏览器/Electron 窗口）也逐个 FindAll。
            for hwnd in win::wechat_window_candidates() {
                let window = match Element::from_handle(hwnd) {
                    Ok(value) => value,
                    Err(_) => continue,
                };
                println!(
                    "{} 后代={} pid={} class={:?} name={:?}",
                    control_type_name(window.control_type()),
                    window.descendant_count_native(),
                    window.process_id(),
                    window.class_name(),
                    window.name()
                );
            }
            return 0;
        }
        for hwnd in win::top_level_windows() {
            // 先用纯 Win32 的类名/标题过滤，命中的才绑定 UIA 取子树。
            let raw_name = win::window_text(hwnd);
            let raw_class = win::window_class_name(hwnd);
            if !(raw_name.contains(&needle) || raw_class.contains(&needle)) {
                continue;
            }
            let window = match Element::from_handle(hwnd) {
                Ok(value) => value,
                Err(_) => continue,
            };
            println!("目标窗口: {}", describe(&window, ""));
            println!("原生后代数量: {}", window.descendant_count_native());
            dump(&window, 0, depth, &mut budget);
        }
        return 0;
    }

    if mode == "wx" || mode == "tree" || mode == "windows" {
        let mut depth: u32 = 3;
        let mut budget: i64 = 400;
        if mode == "wx" {
            depth = 6;
            budget = 800;
            if let Some(value) = args.get(1) {
                depth = value.parse().unwrap_or(6);
            }
            if let Some(value) = args.get(2) {
                budget = value.parse().unwrap_or(800);
            }
        } else if mode == "tree" {
            if let Some(value) = args.get(1) {
                depth = value.parse().unwrap_or(3);
            }
            if let Some(value) = args.get(2) {
                budget = value.parse().unwrap_or(400);
            }
        } else {
            depth = 1;
        }
        println!("== 窗口结构 (深度 {} / 上限 {}) ==", depth, budget);
        let started = win::tick_ms();
        if mode == "windows" {
            for hwnd in win::top_level_windows() {
                println!(
                    "0x{:X} visible={} pid={} class={:?} name={:?}",
                    hwnd,
                    win::is_window_visible(hwnd),
                    win::window_pid(hwnd),
                    win::window_class_name(hwnd),
                    win::window_text(hwnd)
                );
            }
        } else if mode == "wx" {
            match find_main_window() {
                Some(element) => {
                    println!("微信主窗口: {}", describe(&element, ""));
                    println!(
                        "原生后代数量 (FindAll Descendants + TrueCondition): {}",
                        element.descendant_count_native()
                    );
                    println!("DFS 子节点数量: {}", element.children().len());
                    dump(&element, 0, depth, &mut budget);
                }
                None => println!("未找到微信主窗口"),
            }
        } else {
            // tree：逐个绑定顶层窗口，不经过桌面根元素的 UIA 遍历。
            for hwnd in win::top_level_windows() {
                if let Ok(element) = Element::from_handle(hwnd) {
                    dump(&element, 0, depth, &mut budget);
                }
            }
        }
        println!("耗时: {} ms", win::tick_ms() - started);
        return 0;
    }

    let mut code = 1;
    let window = find_main_window();
    match &window {
        Some(element) => {
            code = 0;
            let handle = element.native_window_handle();
            println!("微信主窗口: {}", describe(element, ""));
            println!("窗口句柄: 0x{:X} ({})", handle, handle);
            match element.bounding_rect() {
                Some(rect) => println!(
                    "窗口位置: ({}, {})-({}, {}) {}x{}",
                    rect.left,
                    rect.top,
                    rect.right,
                    rect.bottom,
                    rect.width(),
                    rect.height()
                ),
                None => println!("窗口位置: <不可用>"),
            }
            println!("顶层窗口: {}", element.is_top_level());
            println!("窗口已激活: {}", element.set_active());
            println!("前台窗口句柄: 0x{:X}", win::foreground_window());
        }
        None => {
            println!("未找到微信主窗口 (mmui::MainWindow / WeChatMainWndForPC / 微信)");
        }
    }

    if let Some(element) = &window {
        println!("== 聊天输入框 ==");
        let spec = Spec::new()
            .automation_id("chat_input_field")
            .class_name("mmui::ChatInputField");
        match element.find_first(&spec, 25) {
            Some(input) => {
                println!("找到输入框: {}", describe(&input, ""));
                println!("输入框位置: {:?}", input.bounding_rect());
            }
            None => println!("未找到 AutomationId=chat_input_field 的输入框"),
        }
        println!("== 会话列表项 ==");
        let sessions = element.find_all(&Spec::new().class_name("mmui::ChatSessionCell"), 25);
        println!("会话列表项数量: {}", sessions.len());
        for item in sessions.iter().take(10) {
            println!("{}", describe(item, "  "));
        }
        println!("== 窗口结构 ==");
        let mut budget: i64 = 120;
        dump(element, 0, 3, &mut budget);
        if budget <= 0 {
            println!("(输出已达到 120 个节点的上限)");
        }
    }

    code
}

/// The same window lookup the Python controller performs.
pub fn find_main_window() -> Option<Element> {
    Element::wechat_window()
}
