//! `db_storage` 目录扫描：找出所有 SQLCipher 库并读出各自的 page 1。

use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

/// 一个待解锁的库：相对路径、明文 page 1、字节大小。
pub(super) struct DbFile {
    pub(super) rel: String,
    pub(super) page1: Vec<u8>,
    pub(super) size_mb: f64,
}

/// 遍历 `db_storage`，收集所有 `.db` 及其 page 1。跳过空库/非 SQLCipher 文件。
pub(super) fn collect_dbs(root: &Path) -> Result<Vec<DbFile>, String> {
    let mut files = Vec::new();
    walk(root, root, &mut files)?;
    files.sort();
    let mut dbs = Vec::new();
    for (rel, path) in files {
        let mut file = match File::open(&path) {
            Ok(file) => file,
            Err(_) => continue,
        };
        let mut page1 = vec![0u8; 4096];
        if file.read_exact(&mut page1).is_err() {
            continue;
        }
        if page1[..16].iter().all(|byte| *byte == 0) {
            continue;
        }
        let size_mb = fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0) as f64 / 1024.0 / 1024.0;
        dbs.push(DbFile { rel, page1, size_mb });
    }
    Ok(dbs)
}

fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) -> Result<(), String> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(_) => return Ok(()),
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            walk(root, &path, out)?;
            continue;
        }
        let name = path.file_name().and_then(|value| value.to_str()).unwrap_or("");
        if !name.ends_with(".db") {
            continue;
        }
        let rel = path
            .strip_prefix(root)
            .map(|value| value.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|_| name.to_string());
        out.push((rel, path.clone()));
    }
    Ok(())
}
