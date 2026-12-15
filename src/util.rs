//! Small helpers shared by every module (no dependencies).

use std::time::Duration;

pub fn sleep(secs: f64) {
    if secs > 0.0 {
        std::thread::sleep(Duration::from_secs_f64(secs));
    }
}

pub fn sleep_ms(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms));
}

/// Python os.path.expandvars (POSIX style $VAR and ${VAR}); unknown vars stay as-is.
pub fn expand_vars(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    while i < chars.len() {
        // Windows 注册表 / 配置文件里常见 %USERPROFILE% 写法；与 $VAR 一样展开。
        if chars[i] == '%' && i + 2 < chars.len() {
            if let Some(close) = chars[i + 1..].iter().position(|c| *c == '%') {
                let name: String = chars[i + 1..i + 1 + close].iter().collect();
                if !name.is_empty()
                    && name
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '(' || c == ')')
                {
                    if let Ok(value) = std::env::var(&name) {
                        out.push_str(&value);
                        i = i + close + 2;
                        continue;
                    }
                }
            }
        }
        if chars[i] == '$' && i + 1 < chars.len() {
            if chars[i + 1] == '{' {
                if let Some(close) = chars[i + 2..].iter().position(|c| *c == '}') {
                    let name: String = chars[i + 2..i + 2 + close].iter().collect();
                    match std::env::var(&name) {
                        Ok(v) => {
                            out.push_str(&v);
                            i = i + 3 + close;
                            continue;
                        }
                        Err(_) => {
                            out.push('$');
                            i += 1;
                            continue;
                        }
                    }
                }
                out.push('$');
                i += 1;
                continue;
            }
            let mut j = i + 1;
            while j < chars.len() && (chars[j].is_ascii_alphanumeric() || chars[j] == '_') {
                j += 1;
            }
            if j > i + 1 {
                let name: String = chars[i + 1..j].iter().collect();
                match std::env::var(&name) {
                    Ok(v) => {
                        out.push_str(&v);
                        i = j;
                        continue;
                    }
                    Err(_) => {
                        out.push('$');
                        i += 1;
                        continue;
                    }
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// Python os.path.expanduser: leading ~ or ~user.
pub fn expand_user(input: &str) -> String {
    if !input.starts_with('~') {
        return input.to_string();
    }
    let rest = &input[1..];
    let (user, tail) = match rest.find(['\\', '/']) {
        Some(pos) => (&rest[..pos], &rest[pos..]),
        None => (rest, ""),
    };
    let home = if user.is_empty() {
        #[cfg(target_os = "linux")]
        {
            std::env::var("HOME")
                .ok()
                .or_else(|| std::env::var("USERPROFILE").ok())
        }
        #[cfg(not(target_os = "linux"))]
        {
            std::env::var("USERPROFILE")
                .ok()
                .or_else(|| std::env::var("HOME").ok())
        }
    } else {
        std::env::var("USERPROFILE").ok()
    };
    match home {
        Some(h) => format!("{}{}", h, tail),
        None => input.to_string(),
    }
}

pub fn is_url(value: &str) -> bool {
    let lower = value.to_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

pub fn strip_quotes(s: &str) -> &str {
    s.trim().trim_matches('"')
}

pub fn has_non_ascii(s: &str) -> bool {
    s.chars().any(|c| (c as u32) > 127)
}

/// Python-style repr of a list of strings, e.g. ['a', 'b'] (used in log lines).
pub fn repr_str_list(items: &[String]) -> String {
    let mut out = String::from("[");
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        out.push('\'');
        for c in item.chars() {
            match c {
                '\'' => out.push_str("\\'"),
                '\\' => out.push_str("\\\\"),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                _ => out.push(c),
            }
        }
        out.push('\'');
    }
    out.push(']');
    out
}

pub fn repr_str(s: &str) -> String {
    repr_str_list(&[s.to_string()])
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_string()
}

/// Current exe directory.
pub fn exe_dir() -> std::path::PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|p| p.to_path_buf()))
        .unwrap_or_else(|| std::path::PathBuf::from("."))
}

pub fn current_dir() -> std::path::PathBuf {
    std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."))
}

/// 把 Unix 时间戳（秒）格式化成 `%Y-%m-%d %H:%M:%S`（本机时区）。
pub fn format_timestamp(seconds: i64) -> String {
    let offset = local_offset_seconds();
    let total = seconds + offset;
    let days = total.div_euclid(86_400);
    let rem = total.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        year,
        month,
        day,
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

/// 本机时区相对 UTC 的偏移秒数（含当前夏令时）。
#[cfg(target_os = "linux")]
fn local_offset_seconds() -> i64 {
    crate::platform::linux::time::local_offset_seconds()
}

#[cfg(not(target_os = "linux"))]
fn local_offset_seconds() -> i64 {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0);
    let st = crate::win::local_time();
    let days = days_from_civil(st.year as i64, st.month as i64, st.day as i64);
    let local =
        days * 86_400 + (st.hour as i64) * 3600 + (st.minute as i64) * 60 + st.second as i64;
    local - now
}

/// Howard Hinnant 的 days_from_civil：公历日期 → 1970-01-01 起的天数。
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let mp = if month > 2 { month - 3 } else { month + 9 } as u64;
    let doy = (153 * mp + 2) / 5 + day as u64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

/// days_from_civil 的逆运算。
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if month <= 2 { y + 1 } else { y }, month, day)
}

/// 把 `catch_unwind` 捕获的 panic 载荷转成可读文本。
///
/// 发送、队列、CLI、监控、MCP 都要在边界处把 panic 变成一条错误信息，
/// 统一放这里，避免每个模块复制一份且回退文案不一致。
pub fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(text) = payload.downcast_ref::<&str>() {
        (*text).to_string()
    } else if let Some(text) = payload.downcast_ref::<String>() {
        text.clone()
    } else {
        "未知错误".to_string()
    }
}

#[cfg(test)]
mod time_tests {
    use super::*;

    #[test]
    fn formats_epoch_like_ctime() {
        // 1970-01-01 00:00:00 UTC 在东八区是 08:00:00。
        let text = format_timestamp(0);
        assert!(
            text == "1970-01-01 08:00:00" || text == "1970-01-01 00:00:00",
            "实际 {}",
            text
        );
    }

    #[test]
    fn round_trips_days() {
        for value in [0i64, 1, 19_000, 20_000, -1, -20_000] {
            let (y, m, d) = civil_from_days(value);
            assert_eq!(days_from_civil(y, m as i64, d as i64), value);
        }
    }

    #[test]
    fn panic_message_reads_supported_payloads() {
        let text: Box<dyn std::any::Any + Send> = Box::new("boom");
        assert_eq!(panic_message(text.as_ref()), "boom");
        let owned: Box<dyn std::any::Any + Send> = Box::new(String::from("坏了"));
        assert_eq!(panic_message(owned.as_ref()), "坏了");
        let other: Box<dyn std::any::Any + Send> = Box::new(42u8);
        assert_eq!(panic_message(other.as_ref()), "未知错误");
    }

    #[test]
    fn expand_vars_supports_windows_percent_syntax() {
        let key = format!("WECHAT_AUTOMATION_PERCENT_TEST_{}", std::process::id());
        std::env::set_var(&key, "C:\\Users\\tester");
        let expanded = expand_vars(&format!("%{}%\\xwechat_files", key));
        std::env::remove_var(&key);
        assert_eq!(expanded, "C:\\Users\\tester\\xwechat_files");
        // 未知或不成对的百分号原样保留。
        assert_eq!(expand_vars("100% done"), "100% done");
    }
}
