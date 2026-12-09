//! 本地库诊断信息（路径、分片缓存状态、密钥清单），不含密钥字节。

use crate::wcdb::keys;
use crate::wcdb::model::{ShardStatus, StatusInfo};

use super::Store;

impl Store {
    pub fn status_info(&self) -> StatusInfo {
        let shards = self
            .msg_shards()
            .into_iter()
            .map(|shard| ShardStatus {
                path: shard.rel_path.clone(),
                cached: self.cache.destination(&shard.rel_path).is_file(),
            })
            .collect();
        StatusInfo {
            account_dir: self.account_dir.display().to_string(),
            db_storage: self.db_dir.display().to_string(),
            self_username: self.self_username.clone(),
            keys_file: keys::keys_file_path().display().to_string(),
            key_count: self.keys.len(),
            cache_dir: self.cache.dir().display().to_string(),
            shards,
            keys: self.keys.iter().map(|entry| entry.rel_path.clone()).collect(),
        }
    }
}
