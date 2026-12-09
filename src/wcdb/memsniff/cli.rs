//! `wechat-automation keys`：命令行入口，供排障与首次初始化使用。

use super::extract_to_keys_file;
use crate::json::Json;
use crate::wcdb::keys;
use std::path::PathBuf;

/// `wechat-automation keys`：命令行入口，供排障与首次初始化使用。
pub fn run_cli(args: &[String]) -> i32 {
    let mut out = keys::keys_file_path();
    let mut json_output = false;
    let mut index = 0usize;
    while index < args.len() {
        let arg = args[index].as_str();
        match arg {
            "--out" => {
                index += 1;
                if let Some(value) = args.get(index) {
                    out = PathBuf::from(value);
                }
            }
            "--json" => json_output = true,
            other => {
                eprintln!("未知参数: {}", other);
                return 2;
            }
        }
        index += 1;
    }
    match extract_to_keys_file(&out) {
        Ok(report) => {
            if json_output {
                let pids: Vec<Json> = report.pids.iter().map(|pid| Json::Int(*pid as i64)).collect();
                let items: Vec<(String, Json)> = vec![
                    ("ok".to_string(), Json::Bool(true)),
                    ("matched".to_string(), Json::Int(report.matched as i64)),
                    ("total".to_string(), Json::Int(report.total as i64)),
                    ("pids".to_string(), Json::Arr(pids)),
                    ("elapsed_ms".to_string(), Json::Int(report.elapsed_ms as i64)),
                    (
                        "keys_file".to_string(),
                        Json::str_of(report.keys_file.display().to_string()),
                    ),
                ];
                println!("{}", Json::Obj(items).dumps_utf8());
            } else {
                println!(
                    "已写入 {}：{}/{} 个库",
                    report.keys_file.display(),
                    report.matched,
                    report.total
                );
            }
            0
        }
        Err(error) => {
            if json_output {
                let items: Vec<(String, Json)> = vec![
                    ("ok".to_string(), Json::Bool(false)),
                    ("code".to_string(), Json::str_of("KEYS_EXTRACT_FAILED")),
                    ("message".to_string(), Json::str_of(error)),
                ];
                println!("{}", Json::Obj(items).dumps_utf8());
            } else {
                eprintln!("提取失败: {}", error);
            }
            1
        }
    }
}
