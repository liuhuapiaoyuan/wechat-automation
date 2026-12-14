# 读取链路设计

> 「谁找我」「往前翻 30 条」「把那张图给我」——这类能力都不碰微信窗口，读的是本地库的**解密副本**。

## 1. 只读保证

| 事情 | 做不做 |
| --- | --- |
| 读微信原库 | ❌ 只读副本；原库文件以只读方式打开且从不写回 |
| 打开聊天窗口 / 标记已读 | ❌ 不做（`wechat_get_unread` 不产生红点变化） |
| 注入 `Weixin.exe` 进程 | ❌ 只用 `PROCESS_VM_READ` 读内存，不做 `WriteProcessMemory`，不建远程线程 |
| 把消息发到网络 | ❌ 不联网；可选大模型只用于「候选会话名二选一」，且默认关闭 |
| 缓存明文 | ⚠️ 解密副本落盘在 `%LOCALAPPDATA%\wechat-automation\db_cache\`，仅在当前用户目录下 |

## 2. 时序

```text
调用读工具
  → KeyStore::ensure()     首次：扫 Weixin.exe 内存找 passphrase（3–4 s，26/26 库）
  → Cache::get(rel)        源库 mtime+size 未变 → 直接复用；否则增量解密
  → Db::open(副本, ro)     winsqlite3.dll（SQLite 3.43.2，系统自带）
  → SQL 查询               session / message_<hash> / contact / biz_message
  → Decode                 ct=4 → zstd 解压；XML → 类型对象
  → 视图对象               view/message.rs 组装对外的字段
```

**惰性**是性能关键：`wechat_status` 不解密任何库；`wechat_list_sessions` 只解 `session.db`（几 MB）；只有拉某个会话的消息才解对应分片（单个分片最大约 285 MB）。

## 3. 密钥提取（`src/wcdb/memsniff/`）

1. Toolhelp32 枚举 `Weixin.exe` / `WeChat.exe` 进程。
2. `OpenProcess(PROCESS_VM_READ | PROCESS_QUERY_INFORMATION)`；`VirtualQueryEx` 只挑 `MEM_COMMIT`、非 `PAGE_GUARD`、单块 ≤ 500 MB 的区域。
3. 第一趟扫标记 `com.Tencent.WCDB.Config.Cipher`，记下出现地址。
4. 第二趟找 `(地址LE64, 长度=27LE64)` 指针对，命中位置即节点起点。
5. 取 `cfg+0x88` 的 blob，与固定 32 字节掩码循环 XOR，抽出 `x'<64~192 hex>'`：前 64 位是 enc_key，后 32 位（可选）是 salt。
6. 用 `mac_salt = salt ^ 0x3A` 派生 MAC 密钥后校验 page 1 的 HMAC-SHA512（不跑 256000 次 PBKDF2，所以快）。
7. 写 `%LOCALAPPDATA%\wechat-automation\db_keys.json`，**密钥不进任何 MCP 返回值**，工具只回数量与 pid。

可用 `config.json` 的 `mcp.db_keys_file` 或环境变量 `WECHAT_DB_KEYS` 覆盖路径。

> **风险**：微信改内存结构 = 提取失效。缓解：算法集中在 `memsniff/scan.rs` 便于替换；失败返回可操作的错误码；发送能力完全不依赖它。

## 4. 解密（SQLCipher 4）

| 参数 | 值 |
| --- | --- |
| 页大小 | 4096 |
| 盐 | 明文库 page 1 前 16 字节 |
| 保留区 | 80 字节 = IV(16) + HMAC-SHA512(64) |
| 加密 | AES-256-CBC，`IV = page[4016..4032]`，密钥 = enc_key |
| 主密钥派生 | PBKDF2-HMAC-SHA512(passphrase, salt, 256000) → 32 B |
| MAC 密钥 | PBKDF2-HMAC-SHA512(enc_key, salt ^ 0x3A, 2) → 32 B |
| page 1 | 跳过前 16 字节盐；解密后前置 `"SQLite format 3\0"`，尾部补 80 字节 0 |
| HMAC | `HMAC-SHA512(mac_key, page[16..4032] + LE32(pgno))`（page 1）；其余页 `page[0..4016+64]` |

实现只用 `bcrypt.dll`：`BCryptDeriveKeyPBKDF2` / `BCryptEncrypt|Decrypt(BCRYPT_MODE_CBC)` / `BCryptCreateHash(BCRYPT_SHA512_ALGORITHM)`。

## 5. 缓存与增量

- 路径：`%LOCALAPPDATA%\wechat-automation\db_cache\<账号>\<库名>_<8 位 hash>.db`，附 `.meta.json` 记录源库 mtime/size、页数、版本号。
- 新鲜度：源库 `mtime + size` 一致 → 直接复用。
- 增量：
  - 主库变大 → 只解密新增页，`seek` 追加；
  - WAL → 从上次 `(salt, last_frame_offset)` 开始重放帧；
  - `mtime` 变小 / salt 变化 → 整库重建（兜底）。
- 原子写：写 `.tmp.<pid>` 再 `rename`，不会留下半个库。
- 上限 2 GB，按 LRU 清理，但保留 `session.db` 与最近 7 天用过的分片。

## 6. SQL 访问

动态 `LoadLibraryW("winsqlite3.dll")` + `sqlite3_open_v2(..., SQLITE_OPEN_READONLY)` 打开**明文副本**。

为什么不用自带 SQLite：定位是「无 vendored C、可 `cargo build --offline`」。`winsqlite3.dll` 是 Windows 10/11 自带，`prepare_v2 / step / column_* / finalize / errmsg` 导出齐全。极老或精简系统缺这个 DLL 时报 `SQLITE_DLL_MISSING`，读能力不可用，但发送不受影响。

## 7. 消息解码

| 类型 | 处理 |
| --- | --- |
| 1 文本 | 群聊形如 `wxid_xxx:\n正文`，切出发送者 id 再解析显示名 |
| 3 图片 / 43 视频 | XML → `md5` → `msg/attach/<hash>`；缩略图走 `media_0.db` |
| 34 语音 | `.silk` 文件与时长，不转写 |
| 49 链接/文件/引用/合并转发/小程序 | 解析 XML 根 `appmsg`：6=文件、57=引用（`refermsg`）、19=合并转发、5=链接、33/36=小程序 |
| 10000 系统 / 10002 撤回 | 直接用文本 |
| 其他 | `type:"other"` + `raw_type` |

**解压/解析失败不抛错**：`text` 给占位、`decode_error` 给原因，保证整批结果可用。zstd（`WCDB_CT_message_content = 4`）由 vendored `ruzstd` 解压，实测覆盖约 40% 的文本消息。

## 8. 未读语义

三个数据源，实测经常互相矛盾：

| 源 | 含义 |
| --- | --- |
| `SessionTable.unread_count` | 会话红点数（实时） |
| `SessionTable.unread_first_pat_msg_local_id` 等 | 首条未读的定位指针（可能为 0） |
| `SessionUnreadListTable_1` | 未读消息清单（**会残留历史**） |

取值策略，从精确到兜底：

```text
① 未读清单表命中 → 按 local_id 去各分片精确查
② 首条未读指针有效 → 取 sort_seq >= 指针 的消息
③ 指针为 0 → 取该会话最近 unread_count 条，标记 "approximate": true
```

对外语义（`wechat_get_unread`）：

- `unread_total` —— **全库**未读总数，不受 `limit` 截断；
- `unread_total_listed` —— 本次返回部分之和；
- 按最近一条消息时间降序；
- 过滤聚合会话（`brandsessionholder` 等「服务号汇总」）与 `@placeholder*`；
- 服务号（如「微信支付」）`unread > 0` 但 `messages` 为空是正常的——正文不在消息库里。

分片定位：表名 `Msg_<md5(chat_id)>`，逐分片查 `sqlite_master` 取 `MAX(create_time)` 最高的分片为主，其余补缺。

## 9. 附件

`wechat_get_attachment` 把消息里的媒体变成可直接打开的本地路径：

| 场景 | 做法 |
| --- | --- |
| 图片 `.dat`（V1） | 单字节 XOR 解密 |
| 图片 `.dat`（V2） | 用 `key_<code>_*` 文件名里的 code 与账号 wxid 离线推 AES 密钥（微信没运行也能解） |
| wxgf 原图（HEIF 类） | 调本机 `ffmpeg` 转 JPEG；没装 ffmpeg 时退回缩略图 |
| 只下载了一部分 | 用微信自己渲染过的完整预览图（`role="preview"`），解出的那一截放 `role="partial"` |
| 视频 / 文件 | 不复制，直接给 `msg\video`、`msg\file` 下的真实路径 |

返回里 `file` 是「优先用这个」，`files[]` 用 `role` 区分 `file / thumbnail / preview / partial / original`，`source` 是微信原始文件。失败码：`ATTACHMENT_MISSING`（本机没下载过）、`IMAGE_KEY_UNAVAILABLE`（推不出密钥）。

## 10. 多账号

`xwechat_files/<wxid_hash>/db_storage` 可能有多个账号目录。默认按 `db_storage/message` 下最新文件的 mtime 选最近活跃账号；显式 `mcp.account_dir` 指向无效目录时直接报错、不回退。多账号场景用 `mcp.account_dir` 显式指定（可写账号目录本身或上级 `xwechat_files`，也可用 `WECHAT_ACCOUNT_DIR`）。自动发现覆盖 `%USERPROFILE%\xwechat_files`、Documents 下的 `xwechat_files` / `WeChat Files`、OneDrive Documents、注册表 `FileSavePath` 与所有逻辑盘根（不只 C-G）。找不到时 `wechat_status.local_db.searched_roots` 会列出实际找过的位置。

## 11. 相关

- [../guide/mcp.md](../guide/mcp.md) — 读工具的参数与返回字段
- [../guide/config.md](../guide/config.md) — `mcp.db.*` 与 `mcp.account_dir`
- [../porting.md](../porting.md) — 与 Python 原版的差异
