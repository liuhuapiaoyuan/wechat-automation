//! 配置引导：首次运行时自动生成 config.json（对应原版仓库里的
//! config.json.example 手工复制流程）。
//!
//! 设计目标：整个服务可以用「一条命令」跑起来——`wechat-automation serve`
//! 在缺少 config.json 时自动生成一份随机 token 的配置并打印出来。

use crate::config;
#[cfg(windows)]
use crate::win;
use std::path::{Path, PathBuf};

pub const TARGET: &str = "bootstrap";
pub const DEFAULT_PORT: u16 = 8808;

pub struct Bootstrap {
    pub path: PathBuf,
    pub created: bool,
    pub token: Option<String>,
}

/// 确保存在可用的 config.json：已有配置直接返回；缺失则自动生成一份。
pub fn ensure() -> Result<Bootstrap, String> {
    match config::load() {
        Ok(loaded) => Ok(Bootstrap {
            path: loaded.path.clone(),
            created: false,
            token: loaded.token(),
        }),
        Err(load_error) => {
            // 存在但解析失败时不要悄悄覆盖用户配置。
            for path in config::candidate_paths() {
                if path.is_file() {
                    return Err(format!(
                        "{}（配置文件已存在但不能使用，请修复或删除后重试）",
                        load_error
                    ));
                }
            }

            let path = default_path();
            match write_config(&path, DEFAULT_PORT, false)? {
                Some(token) => Ok(Bootstrap {
                    path,
                    created: true,
                    token: Some(token),
                }),
                None => {
                    // 另一个进程刚好创建了它，重新读取。
                    let loaded = config::load()?;
                    Ok(Bootstrap {
                        path: loaded.path.clone(),
                        created: false,
                        token: loaded.token(),
                    })
                }
            }
        }
    }
}

/// 新配置文件的默认位置：
/// 1. `WECHAT_AUTOMATION_CONFIG`；
/// 2. 当前目录是仓库（开发场景）时写仓库根目录；
/// 3. 用户级状态目录 `%LOCALAPPDATA%\wechat-automation\config.json`；
/// 4. 可执行文件所在目录（无法确定状态目录时的最后兜底）。
///
/// 第 3 条让「只装了技能目录」的机器把全局配置写到稳定位置；否则 `serve` 会把
/// 配置生成在 `...\.agents\skills\...\bin\config.json`，技能更新后容易丢，
/// 换一个入口 exe 也读不到。
pub fn default_path() -> PathBuf {
    let env_override = std::env::var("WECHAT_AUTOMATION_CONFIG").ok();
    let cwd = std::env::current_dir().ok();
    #[cfg(target_os = "linux")]
    let state = crate::platform::linux::paths::config_dir();
    #[cfg(not(target_os = "linux"))]
    let state = config::state_dir();
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.to_path_buf()));
    default_path_from(
        env_override.as_deref(),
        cwd.as_deref(),
        state.as_deref(),
        exe_dir.as_deref(),
    )
}

fn default_path_from(
    env_override: Option<&str>,
    cwd: Option<&Path>,
    state_dir: Option<&Path>,
    exe_dir: Option<&Path>,
) -> PathBuf {
    if let Some(value) = env_override {
        let trimmed = value.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    if let Some(dir) = cwd {
        if dir.join("Cargo.toml").is_file()
            || dir.join("run.bat").is_file()
            || dir.join("config.json.example").is_file()
        {
            return dir.join("config.json");
        }
    }
    if let Some(dir) = state_dir {
        return dir.join("config.json");
    }
    match exe_dir {
        Some(dir) => dir.join("config.json"),
        None => PathBuf::from("config.json"),
    }
}

/// 生成 32 位十六进制 token（16 字节随机数）。
pub fn generate_token() -> String {
    let mut bytes = [0u8; 16];
    let random_ok: bool;
    #[cfg(target_os = "linux")]
    {
        use std::io::Read;
        let mut ok = false;
        if let Ok(mut file) = std::fs::File::open("/dev/urandom") {
            ok = file.read_exact(&mut bytes).is_ok();
        }
        random_ok = ok;
    }
    #[cfg(windows)]
    {
        random_ok = win::random_bytes(&mut bytes);
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        random_ok = false;
    }
    if !random_ok {
        // 极少数情况下 BCryptGenRandom 不可用：退化为时间 + PID 混合，
        // 仍然保证每次启动 token 不同（并记录警告）。
        log_warn!(TARGET, "系统随机数不可用，token 退化为时间戳派生值");
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|value| value.as_nanos() as u64)
            .unwrap_or(0)
            ^ ((std::process::id() as u64) << 32);
        let mut state = seed | 1;
        for slot in bytes.iter_mut() {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            *slot = (state & 0xff) as u8;
        }
    }
    let mut token = String::with_capacity(32);
    for byte in bytes {
        token.push_str(&format!("{:02x}", byte));
    }
    token
}

/// 渲染默认配置文件内容（UTF-8，2 空格缩进，键顺序与原版示例一致）。
pub fn config_body(token: &str, port: u16) -> String {
    let mut out = String::new();
    out.push_str("{\n");
    out.push_str(&format!("  \"token\": \"{}\",\n", token));
    out.push_str("  \"host\": \"127.0.0.1\",\n");
    out.push_str(&format!("  \"port\": {},\n", port));
    out.push_str("  \"message_interval\": 1,\n");
    out.push_str("  \"lock_mouse_during_send\": false,\n");
    out.push_str("  \"visual\": false,\n");
    out.push_str("  \"ocr_engine\": \"auto\",\n");
    out.push_str("  \"log_level\": \"INFO\",\n");
    out.push_str("  \"log_file\": \"wechat_automation.log\",\n");
    out.push_str("  \"monitor_interval\": 0,\n");
    out.push_str("  \"monitor_max_retries\": 3,\n");
    out.push_str("  \"wpush\": {\n");
    out.push_str("    \"apikey\": \"你的apikey\",\n");
    out.push_str("    \"title\": \"微信监控通知\",\n");
    out.push_str("    \"content\": \"微信可能已掉线。\"\n");
    out.push_str("  }\n");
    out.push_str("}\n");
    out
}

/// 写入配置文件。返回 Some(token) 表示新建成功，None 表示文件已存在且未加 --force。
pub fn write_config(path: &Path, port: u16, force: bool) -> Result<Option<String>, String> {
    if path.exists() && !force {
        return Ok(None);
    }
    let token = generate_token();
    let body = config_body(&token, port);
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            #[cfg(target_os = "linux")]
            {
                if crate::platform::linux::paths::config_dir().as_deref() == Some(parent) {
                    crate::platform::linux::fs::ensure_private_dir(parent)
                        .map_err(|err| format!("创建配置目录失败: {}", err))?;
                } else {
                    std::fs::create_dir_all(parent)
                        .map_err(|err| format!("创建配置目录失败: {}: {}", parent.display(), err))?;
                }
            }
            #[cfg(not(target_os = "linux"))]
            std::fs::create_dir_all(parent)
                .map_err(|err| format!("创建配置目录失败: {}: {}", parent.display(), err))?;
        }
    }
    #[cfg(target_os = "linux")]
    crate::platform::linux::fs::write_private(path, body.as_bytes())
        .map_err(|err| format!("写入配置文件失败: {}", err))?;
    #[cfg(not(target_os = "linux"))]
    std::fs::write(path, body)
        .map_err(|err| format!("写入配置文件失败: {}: {}", path.display(), err))?;
    Ok(Some(token))
}

/// `wechat-automation init`：显式生成配置文件。
pub fn run_init(args: &[String]) -> i32 {
    let mut force = false;
    let mut port = DEFAULT_PORT;
    let mut path = default_path();

    let mut index = 0usize;
    while index < args.len() {
        let arg = args[index].as_str();
        match arg {
            "-h" | "--help" => {
                print_init_usage();
                return 0;
            }
            "-f" | "--force" => {
                force = true;
                index += 1;
            }
            "--port" => {
                let value = match args.get(index + 1) {
                    Some(value) => value,
                    None => {
                        eprintln!("--port 缺少参数值");
                        return 2;
                    }
                };
                match value.trim().parse::<u16>() {
                    Ok(value) if value > 0 => port = value,
                    _ => {
                        eprintln!("--port 参数无效: {}", value);
                        return 2;
                    }
                }
                index += 2;
            }
            "--path" => {
                let value = match args.get(index + 1) {
                    Some(value) => value,
                    None => {
                        eprintln!("--path 缺少参数值");
                        return 2;
                    }
                };
                path = PathBuf::from(value);
                index += 2;
            }
            other if other.starts_with("--port=") => {
                let value = &other["--port=".len()..];
                match value.trim().parse::<u16>() {
                    Ok(value) if value > 0 => port = value,
                    _ => {
                        eprintln!("--port 参数无效: {}", value);
                        return 2;
                    }
                }
                index += 1;
            }
            other if other.starts_with("--path=") => {
                path = PathBuf::from(&other["--path=".len()..]);
                index += 1;
            }
            other => {
                eprintln!("未知参数: {}", other);
                print_init_usage();
                return 2;
            }
        }
    }

    if path.exists() && !force {
        println!("配置文件已存在: {}", path.display());
        if let Ok(loaded) = config::load_from(&path) {
            if let Some(token) = loaded.token() {
                println!("当前 API token: {}", token);
            }
        }
        println!("如需重新生成（会覆盖现有配置）请加 --force");
        return 0;
    }

    match write_config(&path, port, force) {
        Ok(Some(token)) => {
            println!("已生成配置文件: {}", path.display());
            println!("API token: {}", token);
            println!();
            println!("启动服务: wechat-automation serve");
            log_info!(TARGET, "已生成配置文件: {}", path.display());
            0
        }
        Ok(None) => {
            println!("配置文件已存在: {}", path.display());
            0
        }
        Err(err) => {
            eprintln!("初始化失败: {}", err);
            1
        }
    }
}

fn print_init_usage() {
    println!("用法: wechat-automation init [--force] [--port <端口>] [--path <路径>]");
    println!();
    println!("生成 config.json（默认写到仓库根目录，否则 %LOCALAPPDATA%\\wechat-automation；随机 32 位十六进制 token）。");
    println!("  -f, --force     覆盖已存在的配置文件");
    println!("      --port N    监听端口（默认 8808）");
    println!("      --path P    配置文件路径");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json::Json;

    #[test]
    fn config_body_is_valid_json_with_expected_keys() {
        let body = config_body("abc123", 9000);
        let parsed = Json::parse(&body).expect("generated config parses");
        let object = match &parsed {
            Json::Obj(items) => items,
            other => panic!("expected object, got {:?}", other),
        };
        let get = |key: &str| {
            object
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value)
        };
        assert!(matches!(get("token"), Some(Json::Str(text)) if text == "abc123"));
        assert!(matches!(get("host"), Some(Json::Str(text)) if text == "127.0.0.1"));
        assert!(matches!(get("port"), Some(Json::Int(9000))));
        assert!(matches!(get("message_interval"), Some(Json::Int(1))));
        assert!(matches!(
            get("lock_mouse_during_send"),
            Some(Json::Bool(false))
        ));
        assert!(matches!(get("monitor_interval"), Some(Json::Int(0))));
        assert!(matches!(get("wpush"), Some(Json::Obj(_))));
    }

    #[test]
    fn generate_token_is_32_hex_chars() {
        let token = generate_token();
        assert_eq!(token.len(), 32);
        assert!(token.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(token, generate_token());
    }

    #[test]
    fn write_config_respects_force() {
        let dir = std::env::temp_dir().join(format!(
            "wechat-automation-bootstrap-{}",
            std::process::id()
        ));
        let path = dir.join("config.json");
        let _ = std::fs::remove_dir_all(&dir);

        let token = write_config(&path, 8808, false)
            .expect("first write")
            .expect("token");
        assert!(path.is_file());
        assert_eq!(
            write_config(&path, 8808, false).expect("second write"),
            None
        );

        let forced = write_config(&path, 9100, true)
            .expect("forced write")
            .expect("token");
        assert_ne!(token, forced);
        let loaded = config::load_from(&path).expect("load forced config");
        assert_eq!(loaded.port(), 9100);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn default_path_prefers_env_and_repo_then_state_dir() {
        let base = std::env::temp_dir().join(format!(
            "wechat-automation-bootstrap-paths-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let repo = base.join("repo");
        let empty = base.join("empty");
        std::fs::create_dir_all(&repo).expect("create repo temp dir");
        std::fs::create_dir_all(&empty).expect("create empty temp dir");
        std::fs::write(repo.join("Cargo.toml"), "[package]\nname = \"x\"\n")
            .expect("write repo marker");
        let state = base.join("state");
        let exe = base.join("bin");

        assert_eq!(
            default_path_from(
                Some(" C:\\override\\config.json "),
                Some(&repo),
                Some(&state),
                Some(&exe)
            ),
            PathBuf::from("C:\\override\\config.json")
        );
        assert_eq!(
            default_path_from(Some("   "), Some(&repo), Some(&state), Some(&exe)),
            repo.join("config.json")
        );
        assert_eq!(
            default_path_from(None, Some(&empty), Some(&state), Some(&exe)),
            state.join("config.json")
        );
        assert_eq!(
            default_path_from(None, Some(&empty), None, Some(&exe)),
            exe.join("config.json")
        );
        assert_eq!(
            default_path_from(None, None, None, None),
            PathBuf::from("config.json")
        );

        let _ = std::fs::remove_dir_all(&base);
    }
}
