//! 微信内置 OCR 离线包：把 OCR 子进程真正需要的少数几个微信文件复制到
//! 一个自包含目录，之后工具不再依赖本机安装的微信。
//!
//! 子进程实际只加载 Weixin.exe、mmmojo_64.dll 和 WeChatOcr 插件目录，
//! 不加载数百 MB 的 Weixin.dll / WeChatOcr.bin，因此离线包只有约 55 MB。

use std::path::{Path, PathBuf};

use crate::json::Json;
use crate::wxocr::{self, Layout, LayoutSource};

const TARGET: &str = "bundle";

pub struct BundleReport {
    pub out: PathBuf,
    pub files: usize,
    pub plugin_files: usize,
    pub bytes: u64,
    pub manifest: PathBuf,
    pub source_label: &'static str,
    pub source_exe: PathBuf,
}

struct Outcome {
    report: BundleReport,
    verify_error: Option<String>,
}

pub fn run(args: &[String]) -> i32 {
    let mut out: Option<PathBuf> = None;
    let mut force = false;
    let mut verify = true;
    let mut json_output = false;

    let mut index = 0usize;
    while index < args.len() {
        let arg = args[index].as_str();
        match arg {
            "-h" | "--help" | "help" => {
                print_help();
                return 0;
            }
            "--out" => {
                index += 1;
                match args.get(index) {
                    Some(value) if !value.is_empty() => out = Some(PathBuf::from(value)),
                    _ => {
                        eprintln!("--out 需要一个目录路径");
                        return 2;
                    }
                }
                index += 1;
            }
            "--force" => {
                force = true;
                index += 1;
            }
            "--verify" => {
                verify = true;
                index += 1;
            }
            "--no-verify" => {
                verify = false;
                index += 1;
            }
            "--json" => {
                json_output = true;
                index += 1;
            }
            other => {
                if let Some(value) = other.strip_prefix("--out=") {
                    if value.is_empty() {
                        eprintln!("--out 需要一个目录路径");
                        return 2;
                    }
                    out = Some(PathBuf::from(value));
                    index += 1;
                } else {
                    eprintln!("未知参数: {}", other);
                    print_help();
                    return 2;
                }
            }
        }
    }

    let out = match out.or_else(wxocr::default_bundle_dir) {
        Some(path) => path,
        None => {
            eprintln!("无法确定默认输出目录（LOCALAPPDATA 未设置），请用 --out 指定");
            return 2;
        }
    };

    let outcome = match build(&out, force, verify) {
        Ok(value) => value,
        Err(error) => {
            if json_output {
                let payload = Json::obj(vec![
                    ("success", Json::Bool(false)),
                    ("error", Json::str_of(error.clone())),
                ]);
                println!("{}", payload.dumps_utf8());
            }
            eprintln!("生成离线包失败: {}", error);
            return 1;
        }
    };

    let report = &outcome.report;
    if json_output {
        let mut fields: Vec<(&str, Json)> = vec![
            ("success", Json::Bool(outcome.verify_error.is_none())),
            ("out", Json::str_of(report.out.display().to_string())),
            ("source", Json::str_of(report.source_label.to_string())),
            (
                "source_exe",
                Json::str_of(report.source_exe.display().to_string()),
            ),
            ("files", Json::Int(report.files as i64)),
            ("plugin_files", Json::Int(report.plugin_files as i64)),
            ("bytes", Json::Int(report.bytes as i64)),
            (
                "manifest",
                Json::str_of(report.manifest.display().to_string()),
            ),
            ("verified", Json::Bool(outcome.verify_error.is_none())),
        ];
        if let Some(error) = &outcome.verify_error {
            fields.push(("error", Json::str_of(error.clone())));
        }
        println!("{}", Json::obj(fields).dumps_utf8());
    } else {
        println!("微信 OCR 离线包已生成");
        println!(
            "  来源: {}（{}）",
            report.source_label,
            report.source_exe.display()
        );
        println!("  输出: {}", report.out.display());
        println!(
            "  文件: {} 个（插件 {} 个），共 {}",
            report.files,
            report.plugin_files,
            format_bytes(report.bytes)
        );
        println!("  清单: {}", report.manifest.display());
        match &outcome.verify_error {
            None => println!("  自检: 通过（微信内置 OCR 已能从离线包启动并完成识别）"),
            Some(error) => {
                println!("  自检: 失败");
                println!("  离线包已复制完成，但自检失败: {}", error);
            }
        }
    }

    if outcome.verify_error.is_some() {
        return 1;
    }
    0
}

fn build(out_path: &Path, force: bool, verify: bool) -> Result<Outcome, String> {
    let source = match Layout::discover_installed() {
        Ok(layout) => layout,
        Err(installed_error) => match Layout::discover() {
            Ok(layout) if layout.source == LayoutSource::Bundle => layout,
            _ => return Err(installed_error),
        },
    };

    let existed = out_path.exists();
    if existed && !force {
        return Err(format!(
            "输出目录已存在: {}（如需覆盖请加 --force）",
            out_path.display()
        ));
    }
    if !existed {
        std::fs::create_dir_all(out_path)
            .map_err(|error| format!("创建输出目录失败: {}", error))?;
    } else {
        remove_managed_entries(out_path)?;
    }
    // 自检子进程用环境变量拿到这个路径，必须是绝对路径，否则它按自己的
    // 工作目录解析会失败。
    let out_path = crate::wxocr::Layout::absolute(out_path)
        .map_err(|error| format!("解析输出目录绝对路径失败: {}", error))?;
    std::fs::create_dir_all(out_path.join("runtime"))
        .map_err(|error| format!("创建 runtime 目录失败: {}", error))?;

    let mut files = 0usize;
    let mut bytes = 0u64;

    let exe_target = out_path.join("Weixin.exe");
    copy_file(&source.exe, &exe_target)?;
    files += 1;
    bytes += file_len(&exe_target)?;

    let mmmojo_target = out_path.join("runtime").join("mmmojo_64.dll");
    copy_file(&source.mmmojo, &mmmojo_target)?;
    files += 1;
    bytes += file_len(&mmmojo_target)?;

    let plugin_target = out_path.join("plugin");
    let mut plugin_files = 0usize;
    copy_tree(
        &source.app_dir,
        &plugin_target,
        &mut plugin_files,
        &mut bytes,
    )?;
    files += plugin_files;

    let manifest = out_path.join("manifest.json");
    let manifest_json = Json::obj(vec![
        ("format", Json::Int(1)),
        ("tool", Json::str_of("wechat-automation")),
        ("created_at", Json::str_of(crate::log::timestamp())),
        ("source", Json::str_of(source.source.label().to_string())),
        ("source_exe", Json::str_of(source.exe.display().to_string())),
        ("files", Json::Int(files as i64)),
        ("plugin_files", Json::Int(plugin_files as i64)),
        ("bytes", Json::Int(bytes as i64)),
    ]);
    std::fs::write(&manifest, manifest_json.dumps_utf8())
        .map_err(|error| format!("写入 manifest.json 失败: {}", error))?;

    let report = BundleReport {
        out: out_path.to_path_buf(),
        files,
        plugin_files,
        bytes,
        manifest,
        source_label: source.source.label(),
        source_exe: source.exe.clone(),
    };

    let verify_error = if verify {
        match verify_bundle(&out_path) {
            Ok(()) => None,
            Err(error) => Some(error),
        }
    } else {
        None
    };

    log_info!(
        TARGET,
        "离线包已生成: {}（{} 个文件，{}）",
        out_path.display(),
        files,
        format_bytes(bytes)
    );

    Ok(Outcome {
        report,
        verify_error,
    })
}

/// 只删除工具自己生成的文件，避免 --force 误删用户放在同一目录里的其他东西。
fn remove_managed_entries(out: &Path) -> Result<(), String> {
    for name in ["Weixin.exe", "runtime", "plugin", "manifest.json"] {
        let path = out.join(name);
        if path.is_dir() {
            std::fs::remove_dir_all(&path)
                .map_err(|error| format!("清理旧离线包 {} 失败: {}", path.display(), error))?;
        } else if path.exists() {
            std::fs::remove_file(&path)
                .map_err(|error| format!("清理旧文件 {} 失败: {}", path.display(), error))?;
        }
    }
    Ok(())
}

fn copy_file(from: &Path, to: &Path) -> Result<(), String> {
    std::fs::copy(from, to).map_err(|error| {
        format!(
            "复制 {} 到 {} 失败: {}",
            from.display(),
            to.display(),
            error
        )
    })?;
    Ok(())
}

fn file_len(path: &Path) -> Result<u64, String> {
    std::fs::metadata(path)
        .map(|meta| meta.len())
        .map_err(|error| format!("读取 {} 大小失败: {}", path.display(), error))
}

fn copy_tree(from: &Path, to: &Path, files: &mut usize, bytes: &mut u64) -> Result<(), String> {
    std::fs::create_dir_all(to)
        .map_err(|error| format!("创建目录 {} 失败: {}", to.display(), error))?;
    let mut entries: Vec<PathBuf> = std::fs::read_dir(from)
        .map_err(|error| format!("读取目录 {} 失败: {}", from.display(), error))?
        .filter_map(|entry| entry.ok().map(|value| value.path()))
        .collect();
    entries.sort();
    for entry in entries {
        let name = match entry.file_name() {
            Some(value) => value.to_os_string(),
            None => continue,
        };
        let target = to.join(name);
        if entry.is_dir() {
            copy_tree(&entry, &target, files, bytes)?;
        } else if entry.is_file() {
            copy_file(&entry, &target)?;
            *files += 1;
            *bytes += file_len(&target)?;
        }
    }
    Ok(())
}

/// 用刚生成的离线包跑一次真实 OCR：设置环境变量后重新执行自己，
/// 这样验证的是「别人拿到这个目录也能用」，而不是当前进程里的缓存。
fn verify_bundle(out: &Path) -> Result<(), String> {
    let exe =
        std::env::current_exe().map_err(|error| format!("无法定位当前可执行文件: {}", error))?;
    let png = std::env::temp_dir().join(format!(
        "wechat_bundle_verify_{}.png",
        crate::win::tick_ms()
    ));
    let width = 64u32;
    let height = 64u32;
    let pixels = vec![255u8; (width * height * 4) as usize];
    crate::image::save_png_bgra(width, height, &pixels, &png.to_string_lossy())?;

    let output = std::process::Command::new(&exe)
        .arg("ocr")
        .arg("--image")
        .arg(&png)
        .arg("--engine")
        .arg("wechat")
        .arg("--lines")
        .env(wxocr::BUNDLE_ENV, out)
        .output()
        .map_err(|error| format!("无法启动自检进程: {}", error));
    let _ = std::fs::remove_file(&png);
    let output = output?;

    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    if !output.status.success() {
        return Err(format!(
            "自检进程退出码 {}；stdout: {}；stderr: {}",
            output
                .status
                .code()
                .map(|code| code.to_string())
                .unwrap_or_else(|| "未知".to_string()),
            trim_for_message(&stdout),
            trim_for_message(&stderr)
        ));
    }
    if !stdout.contains("引擎: 微信内置 OCR") {
        return Err(format!(
            "自检没有使用微信内置 OCR（输出: {}）",
            trim_for_message(&stdout)
        ));
    }
    Ok(())
}

fn trim_for_message(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        "<空>".to_string()
    } else if trimmed.chars().count() > 400 {
        let cut: String = trimmed.chars().take(400).collect();
        format!("{}…", cut)
    } else {
        trimmed.to_string()
    }
}

fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let value = bytes as f64;
    if value >= GB {
        format!("{:.1} GB", value / GB)
    } else if value >= MB {
        format!("{:.1} MB", value / MB)
    } else if value >= KB {
        format!("{:.1} KB", value / KB)
    } else {
        format!("{} B", bytes)
    }
}

fn print_help() {
    println!("用法: wechat-automation bundle [选项]");
    println!();
    println!("把微信内置 OCR 真正需要的少数几个文件（Weixin.exe、mmmojo_64.dll、");
    println!("WeChatOcr 插件）复制成一个自包含的离线包。生成后即使本机没有安装微信，");
    println!("视觉模式也能继续使用微信 OCR（连离线包都没有时才回退到 Windows 系统 OCR）。");
    println!();
    println!("选项:");
    println!("  --out <目录>     输出目录（默认为 LOCALAPPDATA 下的 wechat-automation/wechat-ocr-bundle）");
    println!("  --force          覆盖已经存在的离线包（只删除工具自己生成的文件）");
    println!("  --verify         生成后用离线包跑一次 OCR 自检（默认开启）");
    println!("  --no-verify      跳过自检");
    println!("  --json           以 JSON 输出");
    println!("  -h, --help       显示本帮助");
    println!();
    println!("示例:");
    println!("  wechat-automation bundle");
    println!("  wechat-automation bundle --out D:/tools/wechat-ocr-bundle --json");
    println!("  wechat-automation bundle --force --no-verify");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_sizes() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(1024), "1.0 KB");
        assert_eq!(format_bytes(1024 * 1024), "1.0 MB");
    }

    #[test]
    fn rejects_incomplete_bundle_directory() {
        let dir =
            std::env::temp_dir().join(format!("wechat_bundle_test_{}", crate::win::tick_ms()));
        std::fs::create_dir_all(dir.join("runtime")).unwrap();
        let error = match Layout::discover_bundle(&dir) {
            Ok(_) => panic!("不完整的离线包不应通过校验"),
            Err(error) => error,
        };
        assert!(error.contains("缺少文件"), "{}", error);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
