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
        std::env::var("USERPROFILE")
            .ok()
            .or_else(|| std::env::var("HOME").ok())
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
