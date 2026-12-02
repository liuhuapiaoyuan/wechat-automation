//! Configuration loading (config.json) compatible with the original Python layout.

use crate::json::Json;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct Config {
    pub path: PathBuf,
    pub root: PathBuf,
    pub data: Json,
}

/// Directory that holds the running executable.
fn exe_dir() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
}

/// Candidate config locations, most specific first:
/// 1. `WECHAT_AUTOMATION_CONFIG`（非空时）；
/// 2. 可执行文件所在目录；
/// 3. 可执行文件目录向上最多 3 级（覆盖 target/release -> 仓库根目录）；
/// 4. 当前工作目录（最后兜底；工作目录里可能恰好有别的项目的 config.json）。
pub fn candidate_paths() -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    if let Ok(value) = std::env::var("WECHAT_AUTOMATION_CONFIG") {
        let trimmed = value.trim().to_string();
        if !trimmed.is_empty() {
            out.push(PathBuf::from(trimmed));
        }
    }
    if let Some(dir) = exe_dir() {
        out.push(dir.join("config.json"));
        let mut cur = dir;
        for _ in 0..3 {
            match cur.parent() {
                Some(parent) => {
                    cur = parent.to_path_buf();
                    out.push(cur.join("config.json"));
                }
                None => break,
            }
        }
    }
    out.push(PathBuf::from("config.json"));

    // 去掉重复项（例如可执行文件就在当前目录），保持“越具体越靠前”的顺序。
    let mut seen: Vec<PathBuf> = Vec::new();
    out.retain(|candidate| {
        if seen.iter().any(|existing| existing == candidate) {
            false
        } else {
            seen.push(candidate.clone());
            true
        }
    });
    out
}

pub fn load_from(path: &Path) -> Result<Config, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("配置文件 {} 读取失败: {}", path.display(), e))?;
    // Windows 记事本 / PowerShell 5.1 的 -Encoding UTF8 都会在文件开头写入 UTF-8 BOM，
    // 直接交给 JSON 解析器会报“非法字符”，这里先剥离。
    let text = text.strip_prefix('\u{feff}').unwrap_or(text.as_str());
    let data =
        Json::parse(text).map_err(|e| format!("配置文件 {} 解析失败: {}", path.display(), e))?;
    if !matches!(data, Json::Obj(_)) {
        return Err(format!("配置文件 {} 必须是 JSON 对象", path.display()));
    }
    let root = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
        _ => PathBuf::from("."),
    };
    Ok(Config {
        path: path.to_path_buf(),
        root,
        data,
    })
}

pub fn load() -> Result<Config, String> {
    let candidates = candidate_paths();
    for candidate in &candidates {
        if candidate.is_file() {
            return load_from(candidate);
        }
    }
    let primary = candidates
        .first()
        .cloned()
        .unwrap_or_else(|| PathBuf::from("config.json"));
    let mut message = format!("配置文件 {} 不存在", primary.display());
    if candidates.len() > 1 {
        let listed: Vec<String> = candidates.iter().map(|p| p.display().to_string()).collect();
        message.push_str(&format!("（已查找: {}）", listed.join(", ")));
    }
    Err(message)
}

/// 建议的初始化配置文件路径，供 bootstrap 引导流程使用。
///
/// 优先当前目录（仓库根目录 / 开发目录），其次可执行文件所在目录，
/// 两者都不成立时才返回相对路径 `config.json`。
pub fn recommended_init_path() -> PathBuf {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    choose_init_path(&cwd, exe_dir())
}

fn choose_init_path(cwd: &Path, exe_dir: Option<PathBuf>) -> PathBuf {
    if cwd.join("Cargo.toml").is_file() || cwd.join("config.json.example").is_file() {
        return cwd.join("config.json");
    }
    match exe_dir {
        Some(dir) => dir.join("config.json"),
        None => PathBuf::from("config.json"),
    }
}

impl Config {
    pub fn get(&self, key: &str) -> Option<&Json> {
        self.data.get(key)
    }

    pub fn at(&self, keys: &[&str]) -> Option<&Json> {
        self.data.at(keys)
    }

    pub fn str_or(&self, key: &str, default: &str) -> String {
        self.get(key)
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| default.to_string())
    }

    pub fn opt_str(&self, key: &str) -> Option<String> {
        self.get(key)
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
    }

    pub fn opt_str_at(&self, keys: &[&str]) -> Option<String> {
        self.at(keys)
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
    }

    pub fn bool_or(&self, key: &str, default: bool) -> bool {
        match self.get(key) {
            Some(Json::Bool(b)) => *b,
            Some(Json::Int(i)) => *i != 0,
            Some(Json::Float(f)) => *f != 0.0,
            Some(Json::Str(s)) => !s.is_empty(),
            Some(Json::Null) | None => default,
            Some(_) => true,
        }
    }

    pub fn i64_or(&self, key: &str, default: i64) -> i64 {
        self.get(key).and_then(|v| v.as_i64()).unwrap_or(default)
    }

    pub fn f64_or(&self, key: &str, default: f64) -> f64 {
        self.get(key).and_then(|v| v.as_f64()).unwrap_or(default)
    }

    /// 是否使用「截图 + 中文 OCR（微信内置优先）」的视觉兜底模式发送（微信 4.x 的 UIA 树不可用时）。
    pub fn visual(&self) -> bool {
        self.bool_or("visual", false)
    }

    /// 视觉模式下的截图放大倍数，默认 4.0（OCR 对小字号中文更稳）。
    pub fn ocr_scale(&self) -> f64 {
        self.f64_or("ocr_scale", 4.0)
    }

    /// OCR 引擎：auto（默认，微信内置 OCR 优先，失败回退系统）/ wechat / system。
    pub fn ocr_engine(&self) -> String {
        self.str_or("ocr_engine", "auto")
    }

    pub fn opt_i64(&self, key: &str) -> Option<i64> {
        self.get(key).and_then(|v| v.as_i64())
    }

    pub fn token(&self) -> Option<String> {
        self.get("token")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
    }

    pub fn host(&self) -> String {
        self.str_or("host", "127.0.0.1")
    }

    pub fn port(&self) -> u16 {
        let port = self.i64_or("port", 8808);
        if port <= 0 || port > 65535 {
            crate::log_warn!("config", "配置项 port 无效: {}，已回退到 8808", port);
            8808
        } else {
            port as u16
        }
    }

    pub fn message_interval(&self) -> f64 {
        let value = self.f64_or("message_interval", 1.0);
        if value < 0.0 {
            0.0
        } else {
            value
        }
    }

    pub fn lock_mouse_during_send(&self) -> bool {
        self.bool_or("lock_mouse_during_send", false)
    }

    pub fn log_level_name(&self) -> String {
        self.str_or("log_level", "INFO")
    }

    pub fn log_file_path(&self) -> PathBuf {
        let name = self.str_or("log_file", "wechat_automation.log");
        let candidate = PathBuf::from(&name);
        if candidate.is_absolute() {
            candidate
        } else {
            self.root.join(candidate)
        }
    }

    pub fn monitor_interval(&self) -> f64 {
        self.f64_or("monitor_interval", 0.0)
    }

    pub fn monitor_max_retries(&self) -> i64 {
        self.i64_or("monitor_max_retries", 3)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_basic_config() {
        let text = "{\"token\":\"t\",\"host\":\"0.0.0.0\",\"port\":9000,\"message_interval\":0.5}";
        let data = Json::parse(text).unwrap();
        let cfg = Config {
            path: PathBuf::from("config.json"),
            root: PathBuf::from("."),
            data,
        };
        assert_eq!(cfg.token().as_deref(), Some("t"));
        assert_eq!(cfg.host(), "0.0.0.0");
        assert_eq!(cfg.port(), 9000);
        assert!((cfg.message_interval() - 0.5).abs() < 1e-9);
        assert_eq!(cfg.port(), 9000);
    }

    #[test]
    fn defaults_match_python() {
        let data = Json::parse("{}").unwrap();
        let cfg = Config {
            path: PathBuf::from("config.json"),
            root: PathBuf::from("."),
            data,
        };
        assert_eq!(cfg.host(), "127.0.0.1");
        assert_eq!(cfg.port(), 8808);
        assert!((cfg.message_interval() - 1.0).abs() < 1e-9);
        assert_eq!(cfg.log_level_name(), "INFO");
        assert!(!cfg.lock_mouse_during_send());
    }

    fn unique_suffix() -> String {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0);
        format!("{}_{}", std::process::id(), nanos)
    }

    #[test]
    fn strips_leading_utf8_bom() {
        let mut path = std::env::temp_dir();
        path.push(format!("wechat_automation_bom_{}.json", unique_suffix()));
        let text = "\u{feff}{\"token\":\"bom-token\",\"port\":9001}";
        std::fs::write(&path, text.as_bytes()).expect("write temp config");
        let loaded = load_from(&path);
        let _ = std::fs::remove_file(&path);
        let cfg = loaded.expect("带 BOM 的配置应能正常解析");
        assert_eq!(cfg.token().as_deref(), Some("bom-token"));
        assert_eq!(cfg.port(), 9001);
    }

    #[test]
    fn invalid_port_falls_back_to_8808() {
        for text in ["{\"port\":70000}", "{\"port\":0}", "{\"port\":-1}"] {
            let cfg = Config {
                path: PathBuf::from("config.json"),
                root: PathBuf::from("."),
                data: Json::parse(text).unwrap(),
            };
            assert_eq!(cfg.port(), 8808, "{}", text);
        }
    }

    #[test]
    fn recommended_init_path_prefers_project_directory() {
        let mut cwd = std::env::temp_dir();
        cwd.push(format!("wechat_automation_init_{}", unique_suffix()));
        std::fs::create_dir_all(&cwd).expect("create temp dir");
        let exe = PathBuf::from("C:\\Program Files\\wechat-automation");
        assert_eq!(
            choose_init_path(&cwd, Some(exe.clone())),
            exe.join("config.json")
        );

        std::fs::write(cwd.join("Cargo.toml"), "[package]\nname = \"x\"\n")
            .expect("write Cargo.toml");
        assert_eq!(
            choose_init_path(&cwd, Some(exe.clone())),
            cwd.join("config.json")
        );

        std::fs::remove_file(cwd.join("Cargo.toml")).expect("remove Cargo.toml");
        std::fs::write(cwd.join("config.json.example"), "{}").expect("write example");
        assert_eq!(choose_init_path(&cwd, Some(exe)), cwd.join("config.json"));

        let _ = std::fs::remove_dir_all(&cwd);
    }
}
