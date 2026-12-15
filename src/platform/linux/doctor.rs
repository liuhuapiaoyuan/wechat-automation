//! `doctor`（Linux）：只读环境自检，不修改系统设置，也不移动焦点/点击微信。
//! 检查依赖库可加载、X11/XTest、AT-SPI、xclip、微信进程与主窗口、AT-SPI 微信树。

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use crate::json::Json;
use crate::platform::linux::{atspi, dl, paths, screen, x11};
use crate::wcdb::memsniff;

const INSTALL_LIBS: &str =
    "sudo apt install libssl3 libsqlite3-0 libatspi2.0-0 libx11-6 libxtst6 libglib2.0-bin xclip";

fn usage() -> &'static str {
    "用法: wechat-automation doctor [linux] [--json]\n\n\
只读检查 Ubuntu 运行条件（不改设置、不操作微信窗口、不读取聊天内容）：\n\
  - Ubuntu 22.04/24.04 x86_64 基线\n\
  - X11 DISPLAY / X11 连接 / XTest 扩展\n\
  - AT-SPI 总线与微信无障碍树\n\
  - libcrypto/libsqlite3/libatspi/libX11/libXtst、gdbus 与 xclip\n\
  - 官方 Linux 微信进程、可见主窗口\n\n\
  --json     以 JSON 输出检查结果\n\
  -h, --help 显示帮助"
}

#[derive(Clone)]
struct Check {
    name: &'static str,
    ok: bool,
    detail: String,
}

impl Check {
    fn json(&self) -> Json {
        Json::obj(vec![
            ("name", Json::str_of(self.name)),
            ("ok", Json::Bool(self.ok)),
            ("detail", Json::str_of(self.detail.clone())),
        ])
    }
}

fn command_in_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(name);
        let Ok(metadata) = std::fs::metadata(&candidate) else {
            continue;
        };
        if metadata.is_file() && metadata.permissions().mode() & 0o111 != 0 {
            return Some(candidate);
        }
    }
    None
}

fn parse_os_release(text: &str) -> (String, String, Option<String>) {
    let value = |key: &str| -> Option<String> {
        text.lines().find_map(|line| {
            let (name, rest) = line.split_once('=')?;
            if name != key {
                return None;
            }
            Some(rest.trim().trim_matches('"').to_string())
        })
    };
    (
        value("ID").unwrap_or_default().to_ascii_lowercase(),
        value("PRETTY_NAME").unwrap_or_else(|| "未知系统".to_string()),
        value("VERSION_ID"),
    )
}

fn os_detail(text: &str, arch: &str) -> (bool, String) {
    let (id, pretty, version) = parse_os_release(text);
    let supported = id == "ubuntu"
        && matches!(version.as_deref(), Some("22.04") | Some("24.04"))
        && arch == "x86_64";
    let suffix = if supported {
        "符合支持基线".to_string()
    } else {
        "不在 Ubuntu 22.04/24.04 x86_64 支持基线内".to_string()
    };
    (
        supported,
        format!(
            "{}（VERSION_ID={}，arch={}）· {}",
            pretty,
            version.unwrap_or_else(|| "?".to_string()),
            arch,
            suffix
        ),
    )
}

fn libraries_check() -> Check {
    const LIBS: [&str; 5] = [
        "libcrypto.so.3",
        "libsqlite3.so.0",
        "libatspi.so.0",
        "libX11.so.6",
        "libXtst.so.6",
    ];
    let mut missing = Vec::new();
    for name in LIBS {
        if let Err(_err) = dl::DynamicLibrary::open(name) {
            missing.push(name);
        }
    }
    if missing.is_empty() {
        Check {
            name: "libraries",
            ok: true,
            detail: format!(
                "{} 均可加载（运行时 dlopen；无需编译期开发包）",
                LIBS.join(", ")
            ),
        }
    } else {
        Check {
            name: "libraries",
            ok: false,
            detail: format!("缺少: {}。可安装: {}", missing.join(", "), INSTALL_LIBS),
        }
    }
}

/// 返回退出码：0 表示所有检查通过（可尝试文本发送）；1 表示有检查未通过。
pub fn run(args: &[String]) -> i32 {
    let mut json_output = false;
    let mut positional: Vec<&str> = Vec::new();
    for arg in args {
        match arg.as_str() {
            "-h" | "--help" => {
                println!("{}", usage());
                return 0;
            }
            "--json" => json_output = true,
            "linux" => positional.push("linux"),
            other => {
                eprintln!("未知参数: {}", other);
                eprintln!("{}", usage());
                return 2;
            }
        }
    }
    let _ = positional;

    let mut checks: Vec<Check> = Vec::new();
    let mut hints: Vec<String> = Vec::new();

    // 1) OS / architecture
    let os_text = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
    let (os_ok, os_message) = os_detail(&os_text, std::env::consts::ARCH);
    checks.push(Check {
        name: "os",
        ok: os_ok,
        detail: os_message,
    });
    if !os_ok {
        hints.push("支持基线是 Ubuntu 22.04 / 24.04 x86_64（X11/Xorg 为完整支持基线）".to_string());
    }

    // 2) 会话 / DISPLAY
    let session = std::env::var("XDG_SESSION_TYPE").unwrap_or_default();
    let display = std::env::var("DISPLAY").unwrap_or_default();
    let wayland = x11::is_wayland_session();
    let display_ok = !display.trim().is_empty();
    let session_detail = if !display_ok {
        "DISPLAY 未设置：请在已登录的 Ubuntu 图形桌面终端里运行（不要通过无 DISPLAY 的 SSH 或 sudo）".to_string()
    } else if wayland {
        format!("XDG_SESSION_TYPE='{}'，WAYLAND_DISPLAY 存在；v1 以 Xorg 为完整支持基线，Wayland 的 XWayland 仅尽力而为，可能缺少 XTest 或 AT-SPI 窗口", session)
    } else {
        format!(
            "XDG_SESSION_TYPE='{}'，DISPLAY={}；X11 会话",
            session, display
        )
    };
    checks.push(Check {
        name: "session",
        ok: display_ok,
        detail: session_detail.clone(),
    });
    if !display_ok {
        hints.push(
            "在图形桌面里打开终端运行；不要用 sudo（root 的 DISPLAY/AT-SPI 环境不同）".to_string(),
        );
    }
    if display_ok && wayland {
        hints.push(
            "若 XWayland 下 XTest/AT-SPI 不稳定，请改用 Xorg 会话（登录界面选择 Ubuntu on Xorg）"
                .to_string(),
        );
    }

    // 3) X11 连接与 XTest
    let (x11_ok, x11_detail) = x11::probe();
    checks.push(Check {
        name: "x11",
        ok: x11_ok,
        detail: x11_detail.clone(),
    });
    let mut xtest_ok = false;
    let xtest_detail = if x11_ok {
        match x11::DisplayHandle::open() {
            Ok(handle) => match x11::xtest_available(&handle) {
                Ok(()) => {
                    xtest_ok = true;
                    "XTest 扩展可用（可发送点击/按键）".to_string()
                }
                Err(err) => err,
            },
            Err(err) => format!("无法重新打开 DISPLAY: {}", err),
        }
    } else {
        "X11 不可用，无法检查 XTest".to_string()
    };
    checks.push(Check {
        name: "xtest",
        ok: xtest_ok,
        detail: xtest_detail,
    });
    if !x11_ok {
        hints.push(format!(
            "X11 不可用：{}；可尝试安装桌面依赖: {}",
            x11_detail, INSTALL_LIBS
        ));
    }
    if x11_ok && !xtest_ok {
        hints.push(
            "XTest 不可用：请确认使用 Xorg 会话并安装 libxtst6（sudo apt install libxtst6）"
                .to_string(),
        );
    }

    // 4) 依赖库与 xclip
    let libs = libraries_check();
    if !libs.ok {
        hints.push(format!("安装缺失的运行库: {}", INSTALL_LIBS));
    }
    checks.push(libs);
    let xclip = command_in_path("xclip");
    checks.push(Check {
        name: "xclip",
        ok: xclip.is_some(),
        detail: match &xclip {
            Some(path) => format!("找到 xclip: {}", path.display()),
            None => {
                format!("未找到 xclip（用于临时剪贴板粘贴与恢复）。安装: sudo apt install xclip")
            }
        },
    });
    if xclip.is_none() {
        hints.push("安装 xclip: sudo apt install xclip".to_string());
    }

    let gdbus = command_in_path("gdbus");
    checks.push(Check {
        name: "gdbus",
        ok: gdbus.is_some(),
        detail: match &gdbus {
            Some(path) => format!("找到 gdbus: {}", path.display()),
            None => "未找到 gdbus（调用 libatspi 前查询 AT-SPI 总线所需）。安装: sudo apt install libglib2.0-bin".to_string(),
        },
    });
    if gdbus.is_none() {
        hints.push("安装 gdbus: sudo apt install libglib2.0-bin".to_string());
    }

    // 5) AT-SPI 总线
    let (atspi_ok, atspi_detail) = atspi::probe();
    checks.push(Check {
        name: "atspi",
        ok: atspi_ok,
        detail: atspi_detail.clone(),
    });
    if !atspi_ok {
        hints.push("启用 AT-SPI 后重新登录桌面：gsettings set org.gnome.desktop.interface toolkit-accessibility true；也可在启动微信前设置 QT_LINUX_ACCESSIBILITY_ALWAYS_ON=1".to_string());
    }

    // 6) 微信进程
    let pids = memsniff::linux_weixin_pids();
    checks.push(Check {
        name: "wechat_process",
        ok: !pids.is_empty(),
        detail: if pids.is_empty() {
            "没有找到官方 Linux 微信进程（weixin / wechat / xwechat 的可执行名）".to_string()
        } else {
            format!("找到 {} 个候选微信进程: {:?}", pids.len(), pids)
        },
    });
    if pids.is_empty() {
        hints.push("启动并登录官方 Linux 微信 4.1.x 后再运行 doctor".to_string());
    }

    // 7) X11 微信窗口
    let mut window_json = Json::Null;
    let mut window_ok = false;
    let mut window_detail = if pids.is_empty() {
        "没有微信进程，未枚举窗口".to_string()
    } else if !x11_ok {
        "X11 不可用，未枚举窗口".to_string()
    } else {
        match x11::windows_for_pids(&pids) {
            Err(err) => format!("枚举窗口失败: {}", err),
            Ok(windows) => {
                let visible = windows
                    .iter()
                    .filter(|w| w.visible && !w.override_redirect)
                    .count();
                match screen::pick_main_window(&windows) {
                    Ok(main) => {
                        window_ok = true;
                        window_json = Json::obj(vec![
                            ("id", Json::Int(main.id as i64)),
                            ("title", Json::str_of(main.title.clone())),
                            ("x", Json::Int(main.x as i64)),
                            ("y", Json::Int(main.y as i64)),
                            ("width", Json::Int(main.width as i64)),
                            ("height", Json::Int(main.height as i64)),
                        ]);
                        format!("共 {} 个窗口（{} 个可见非 override）；主窗口 id={} size={}x{} title={:?}", windows.len(), visible, main.id, main.width, main.height, main.title)
                    }
                    Err(err) => format!(
                        "共 {} 个窗口（{} 个可见非 override），但未能唯一确定主窗口: {}",
                        windows.len(),
                        visible,
                        err
                    ),
                }
            }
        }
    };
    if pids.is_empty() || !x11_ok {
        window_detail = window_detail.to_string();
    }
    checks.push(Check {
        name: "wechat_window",
        ok: window_ok,
        detail: window_detail,
    });
    if !pids.is_empty() && !window_ok {
        hints.push(
            "确认微信窗口已登录、未最小化并且在当前 X11 桌面；原生 Wayland 窗口不在此链路"
                .to_string(),
        );
    }

    // 8) AT-SPI 微信无障碍树（只读快照）
    let mut atspi_tree_ok = false;
    let mut atspi_tree_detail = "需要可用的 AT-SPI 与微信进程才能读取无障碍树".to_string();
    if atspi_ok && !pids.is_empty() {
        match atspi::Snapshot::from_pids(&pids) {
            Ok(snapshot) => {
                let nodes = snapshot.all_nodes().len();
                let frames = snapshot.frames().len();
                atspi_tree_ok = !snapshot.apps.is_empty() && frames > 0;
                atspi_tree_detail = format!(
                    "匹配到 {} 个微信可访问应用，共 {} 个节点，{} 个 FRAME 节点；弹窗节点 {} 个",
                    snapshot.apps.len(),
                    nodes,
                    frames,
                    snapshot.error_dialogs().len()
                );
                if snapshot.apps.is_empty() {
                    atspi_tree_detail
                        .push_str("（没有 PID 匹配的应用：请确认无障碍总线和微信版本）");
                }
            }
            Err(err) => atspi_tree_detail = format!("读取 AT-SPI 微信树失败: {}", err),
        }
    }
    checks.push(Check {
        name: "wechat_atspi_tree",
        ok: atspi_tree_ok,
        detail: atspi_tree_detail.clone(),
    });
    if atspi_ok && !pids.is_empty() && !atspi_tree_ok {
        hints.push("AT-SPI 总线可用但读不到微信窗口树：确认官方 Linux 微信 4.1.x，关闭后设置 QT_LINUX_ACCESSIBILITY_ALWAYS_ON=1 再启动微信，并重新运行 doctor".to_string());
    }

    // 9) 状态目录（仅报告，不访问 token）
    let state_dir = paths::state_dir()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|| "<无法确定，HOME 未设置>".to_string());
    checks.push(Check {
        name: "state_dir",
        ok: paths::state_dir().is_some(),
        detail: format!("状态目录: {}", state_dir),
    });

    // 去重提示
    let mut unique_hints: Vec<String> = Vec::new();
    for hint in hints {
        if !unique_hints.contains(&hint) {
            unique_hints.push(hint);
        }
    }
    let all_ok = checks.iter().all(|check| check.ok);
    let failed = checks.iter().filter(|check| !check.ok).count();
    let summary = if all_ok {
        "环境自检全部通过；可以尝试用 --dry-run 先核验目标会话".to_string()
    } else {
        format!("未通过：{} 项检查需要处理", failed)
    };

    if json_output {
        let json = Json::obj(vec![
            ("ok", Json::Bool(all_ok)),
            ("platform", Json::str_of("linux")),
            ("summary", Json::str_of(summary)),
            ("checks", Json::Arr(checks.iter().map(Check::json).collect())),
            ("wechat_pids", Json::Arr(pids.iter().map(|pid| Json::Int(*pid as i64)).collect())),
            ("main_window", window_json),
            ("hints", Json::Arr(unique_hints.into_iter().map(Json::str_of).collect())),
            ("note", Json::str_of("只读环境自检，不代表已经完成真实 Ubuntu 微信的 M0 真机验证；首次使用请按 docs/guide/linux.md 验证")),
        ]);
        println!("{}", json.dumps_utf8());
    } else {
        println!("== Ubuntu 环境自检（只读） ==");
        for check in &checks {
            println!(
                "[{}] {}: {}",
                if check.ok { "通过" } else { "未通过" },
                check.name,
                check.detail
            );
        }
        println!();
        println!("结论: {}", summary);
        if !unique_hints.is_empty() {
            println!();
            println!("建议:");
            for hint in &unique_hints {
                println!("  - {}", hint);
            }
        }
        println!();
        println!("注意: 此为只读环境自检，不代表已完成真实 Ubuntu 微信的 M0 真机验证；首次使用请按 docs/guide/linux.md 验证。");
    }
    if all_ok {
        0
    } else {
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_supported_ubuntu_baseline() {
        let text = "NAME=\"Ubuntu\"\nID=ubuntu\nVERSION_ID=\"22.04\"\nPRETTY_NAME=\"Ubuntu 22.04.5 LTS\"\n";
        let (ok, detail) = os_detail(text, "x86_64");
        assert!(ok, "{}", detail);
        assert!(detail.contains("Ubuntu 22.04.5 LTS"));
        assert!(!os_detail(text, "aarch64").0);
        assert!(!os_detail("ID=debian\nVERSION_ID=12\n", "x86_64").0);
        assert!(!os_detail("ID=ubuntu\nVERSION_ID=20.04\n", "x86_64").0);
    }

    #[test]
    fn parse_os_release_strips_quotes() {
        let (id, pretty, version) =
            parse_os_release("ID=\"ubuntu\"\nPRETTY_NAME=\"Ubuntu 24.04 LTS\"\nVERSION_ID=24.04\n");
        assert_eq!(id, "ubuntu");
        assert_eq!(pretty, "Ubuntu 24.04 LTS");
        assert_eq!(version.as_deref(), Some("24.04"));
    }
}
