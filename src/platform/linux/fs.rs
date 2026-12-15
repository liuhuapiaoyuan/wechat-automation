//! Linux 私有文件 / 目录：state 0700，密钥与 token 0600。

use super::sys;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;

fn io_err(action: &str, path: &Path, error: std::io::Error) -> String {
    format!("{} {} 失败: {}", action, path.display(), error)
}

/// 创建目录并设为 0700；新目录与文件在 sudo 下归还调用者。
pub fn ensure_private_dir(path: &Path) -> Result<(), String> {
    let mut missing: Vec<std::path::PathBuf> = Vec::new();
    let mut cursor = path.to_path_buf();
    while !cursor.exists() {
        missing.push(cursor.clone());
        let Some(parent) = cursor.parent() else {
            break;
        };
        if parent.as_os_str().is_empty() || parent == cursor {
            break;
        }
        cursor = parent.to_path_buf();
    }
    fs::create_dir_all(path).map_err(|err| io_err("创建目录", path, err))?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
        .map_err(|err| io_err("设置目录权限", path, err))?;
    for dir in missing.iter().rev() {
        let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
        sys::adopt(dir)?;
    }
    Ok(())
}

/// 创建（或截断）一个 0600 文件。父目录由调用者先确保存在。
pub fn write_private(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut file = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .mode(0o600)
        .open(path)
        .map_err(|err| io_err("写入", path, err))?;
    file.write_all(bytes)
        .map_err(|err| io_err("写入", path, err))?;
    file.flush().map_err(|err| io_err("刷新", path, err))?;
    drop(file);
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))
        .map_err(|err| io_err("设置文件权限", path, err))?;
    sys::adopt(path)?;
    Ok(())
}

/// 仅收紧已存在文件的权限，不改内容。
pub fn chmod_private(path: &Path) -> Result<(), String> {
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))
        .map_err(|err| io_err("设置文件权限", path, err))?;
    sys::adopt(path)?;
    Ok(())
}
