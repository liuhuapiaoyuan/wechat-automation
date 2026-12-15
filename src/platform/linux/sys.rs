//! Linux libc 小封装：euid、sudo 调用者身份与 chown。只用标准 C ABI。

use std::ffi::CString;
use std::os::raw::{c_char, c_int};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

extern "C" {
    fn geteuid() -> u32;
    fn chown(pathname: *const c_char, owner: u32, group: u32) -> c_int;
}

pub fn euid() -> u32 {
    unsafe { geteuid() }
}

/// `/etc/passwd` 行解析：取 uid 对应的 home。
pub fn passwd_home(content: &str, uid: u32) -> Option<std::path::PathBuf> {
    for line in content.lines() {
        let fields: Vec<&str> = line.splitn(7, ':').collect();
        if fields.len() < 7 || fields[0].starts_with('#') {
            continue;
        }
        if fields[2].parse::<u32>().ok() == Some(uid) {
            if !fields[5].is_empty() {
                return Some(std::path::PathBuf::from(fields[5]));
            }
        }
    }
    None
}

pub fn passwd_gid(content: &str, uid: u32) -> Option<u32> {
    for line in content.lines() {
        let fields: Vec<&str> = line.splitn(7, ':').collect();
        if fields.len() < 7 || fields[0].starts_with('#') {
            continue;
        }
        if fields[2].parse::<u32>().ok() == Some(uid) {
            return fields[3].parse::<u32>().ok();
        }
    }
    None
}

/// 通过 sudo 启动时，把新建的 state 目录/密钥文件交还给调用者。
/// 非 root 或普通桌面会话返回 None。
pub fn sudo_owner() -> Option<(u32, u32)> {
    if euid() != 0 {
        return None;
    }
    let uid = std::env::var("SUDO_UID").ok()?.parse::<u32>().ok()?;
    if uid == 0 {
        return None;
    }
    let passwd = std::fs::read_to_string("/etc/passwd").unwrap_or_default();
    let gid = std::env::var("SUDO_GID")
        .ok()
        .and_then(|v| v.parse::<u32>().ok())
        .or_else(|| passwd_gid(&passwd, uid))?;
    Some((uid, gid))
}

pub fn sudo_owner_home() -> Option<std::path::PathBuf> {
    let (uid, _) = sudo_owner()?;
    let passwd = std::fs::read_to_string("/etc/passwd").ok()?;
    passwd_home(&passwd, uid)
}

/// 仅在 sudo 场景下 chown 到原调用者；普通用户调用是空操作。
pub fn adopt(path: &Path) -> Result<(), String> {
    let Some((uid, gid)) = sudo_owner() else {
        return Ok(());
    };
    let cpath = CString::new(path.as_os_str().as_bytes())
        .map_err(|_| format!("路径包含 NUL，无法 chown: {}", path.display()))?;
    let rc = unsafe { chown(cpath.as_ptr(), uid, gid) };
    if rc != 0 {
        return Err(format!(
            "chown {} 失败: {}",
            path.display(),
            std::io::Error::last_os_error()
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_passwd_uid_home_and_gid() {
        let content = "root:x:0:0:root:/root:/bin/bash\ndev:x:1000:1000:Dev:/home/dev:/bin/bash\n";
        assert_eq!(
            passwd_home(content, 1000).unwrap(),
            std::path::PathBuf::from("/home/dev")
        );
        assert_eq!(passwd_gid(content, 1000), Some(1000));
        assert!(passwd_home(content, 42).is_none());
    }
}
