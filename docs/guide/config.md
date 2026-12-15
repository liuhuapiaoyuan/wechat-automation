# 配置参考

配置文件 `config.json`。模板见仓库根的 [`config.json.example`](../../config.json.example)；`init` 会生成带随机 token 的版本。

未知键会被忽略，缺失键取默认值——升级不会因为新增字段而炸。

> Windows 与 Ubuntu 共用这张配置表。Linux 的 XDG 路径、仅文本发送/仅 `ax` 后端以及不受支持的 Windows 开关见本页「Linux（Ubuntu）路径差异」与 [linux.md](linux.md)。

## 查找顺序

这是与 Python 版的**有意偏差**（原版固定读仓库根目录）：

1. 环境变量 `WECHAT_AUTOMATION_CONFIG` 指向的文件；
2. **可执行文件所在目录**的 `config.json`；
3. 从 exe 目录向上最多三级的父目录，各取一次 `config.json`（覆盖 `target\debug` / `target\release` 运行时找到仓库根配置）；
4. 用户级 `%LOCALAPPDATA%\wechat-automation\config.json`（全局安装 / 只装技能目录时也能读到）；

Ubuntu 上第 4 步改为 `$XDG_CONFIG_HOME/wechat-automation/config.json`（`XDG_CONFIG_HOME` 未设置或不是绝对路径时用 `~/.config`）；其余查找顺序相同。
5. 最后才是**当前工作目录**的 `./config.json`。

这样在仓库根、`target\release`、技能目录（`~\.agents\skills\wechat-automation\bin`）以及任意工作目录下运行时都能找到同一份配置，不会因为 exe 旁边没有 `config.json` 就回落默认值。日志写在**实际加载的那份配置**旁边。

## 服务与队列

| 键 | 类型 | 默认 | 说明 |
| --- | --- | --- | --- |
| `token` | string | `""` | HTTP API 鉴权 token |
| `host` | string | `"127.0.0.1"` | 监听地址；`0.0.0.0` 允许其它机器访问（**没有限流**，务必配强 token） |
| `port` | int | `8808` | 监听端口 |
| `message_interval` | number | `1` | 队列里两条消息之间的间隔（秒） |
| `lock_mouse_during_send` | bool | `false` | 发送期间锁鼠标，避免误操作打断点击/粘贴 |

## 发送后端

> 下表是 Windows 的默认发送后端。Ubuntu v1 只有 AT-SPI 文本后端 `ax`，`auto` 等同 `ax`；`visual`/`uia` 在 Linux 返回 `SEND_MODE_UNSUPPORTED`。`visual`、`ocr_*` 与 `llm` 配置在 Linux 不影响发送，图片/文件发送直接返回 `SEND_KIND_UNSUPPORTED`。

| 键 | 类型 | 默认 | 说明 |
| --- | --- | --- | --- |
| `visual` | bool | `false` | 队列默认走视觉模式（截图 + OCR）；`send --visual` 可临时覆盖 |
| `ocr_engine` | string | `"auto"` | `auto`（微信内置优先，失败回退系统）/ `wechat` / `system` |
| `ocr_scale` | number | 随引擎 | 视觉 OCR 前放大倍数（1–6）。不配置时微信引擎 1、系统引擎 4；配置后对所有引擎生效 |

## 歧义决策（可选）

只在**搜索结果有多个相近候选**时才调用：把候选列表（名称 + 分区）发过去，要求只返回 `{"index": N}`。模型只能从候选里选；返回 0 或调用失败都按「无法确定」处理（`AMBIGUOUS_CONTACT` / `LLM_DECISION_FAILED`），不会退化成「随便点一个」。

| 键 | 类型 | 默认 | 说明 |
| --- | --- | --- | --- |
| `llm.base_url` | string | `""` | OpenAI 兼容接口地址，如 `http://127.0.0.1:3425/v1` |
| `llm.api_key` | string | `""` | 以 `Authorization: Bearer …` 发送；本机网关一般不需要 |
| `llm.model` | string | `""` | 模型名。`base_url` 与 `model` 同时配置才启用 |
| `llm.timeout` | int | `20` | 请求超时（秒） |

也可用环境变量覆盖：`WECHAT_AUTOMATION_LLM_BASE_URL` / `_API_KEY` / `_MODEL` / `_TIMEOUT`。

## 日志

| 键 | 类型 | 默认 | 说明 |
| --- | --- | --- | --- |
| `log_level` | string | `"INFO"` | `DEBUG` / `INFO` / `WARNING` / `ERROR` |
| `log_file` | string | `"wechat_automation.log"` | 相对路径相对配置文件目录；绝对路径原样使用 |

## 守护（掉线告警）

| 键 | 类型 | 默认 | 说明 |
| --- | --- | --- | --- |
| `monitor_interval` | number | `0` | 检查间隔（秒），`0` 关闭 |
| `monitor_max_retries` | int | `3` | 连续失败多少次后推送告警 |
| `wpush.apikey` | string | `""` | WPush 的 apikey |
| `wpush.title` | string | `"微信监控通知"` | 告警标题 |
| `wpush.content` | string | `"微信可能已掉线。"` | 告警正文 |

> `serve` 在 `monitor_interval > 0` 时会自动以 `monitor` 子命令拉起自己，不需要单独开窗口。

## MCP

| 键 | 类型 | 默认 | 说明 |
| --- | --- | --- | --- |
| `mcp.send.mode` | string | `"auto"` | 发送默认后端：`auto` / `uia` / `visual` / `ax`。Windows 可用前三种（`uia`/`visual` 是 Windows 专属）；Linux v1 仅 `auto` 或 `ax`，`auto` 解析为 `ax` |
| `mcp.send.require_confirm` | bool | `false` | `true` 时发送工具先返回 `need_confirm` 预览，需带 `confirm: true` 再调一次 |
| `mcp.send.lock_timeout_ms` | int | `30000` | 等发送锁的毫秒数，超时返回 `BUSY` |
| `mcp.db.auto_extract` | bool | `true` | 读工具首次调用若无密钥，是否自动提取一次 |
| `mcp.db_keys_file` | string | `""` | 密钥文件路径。空 = `WECHAT_DB_KEYS` → 用户 state 目录的 `db_keys.json`（Windows `%LOCALAPPDATA%\wechat-automation\db_keys.json`；Linux `$XDG_STATE_HOME/wechat-automation/db_keys.json`，默认 `~/.local/state/...`） |
| `mcp.account_dir` | string | `""` | 指定微信数据目录（多账号）。可写账号目录本身，也可写上级 `xwechat_files`；空 = 自动发现：Windows 用 `%USERPROFILE%\xwechat_files`、`Documents\xwechat_files`、注册表 `FileSavePath`、各逻辑盘根；Linux 用 `user-dirs.dirs` 的文档目录、`~/Documents/xwechat_files`、`~/xwechat_files`、`~/.config/wechat`、`~/.config/weixin`、`~/.xwechat`。多个账号按 `db_storage/message` 下最新文件的 mtime 取最近活跃的。显式指定但无效会报错，不会回退到其他账号 |

## 环境变量一览

| 变量 | 作用 |
| --- | --- |
| `WECHAT_AUTOMATION_CONFIG` | 指定配置文件 |
| `WECHAT_DB_KEYS` | 指定本地库密钥文件 |
| `WECHAT_ACCOUNT_DIR` | 指定微信账号数据目录（账号目录本身或 `xwechat_files` 父目录） |
| `WECHAT_AUTOMATION_OCR_BUNDLE` | 指定 OCR 离线包目录 |
| `WECHAT_AUTOMATION_LLM_*` | 覆盖 `llm` 段 |
| `WECHAT_FFMPEG` | 指定 ffmpeg 路径（wxgf 解码用） |
| `WECHAT_IMAGE_CODE` | 推不出图片密钥时手动指定 code |
| `XDG_CONFIG_HOME` | Linux 配置目录；必须绝对路径，未设置/非绝对时用 `~/.config` |
| `XDG_STATE_HOME` | Linux 状态目录；必须绝对路径，未设置/非绝对时用 `~/.local/state` |
| `XDG_RUNTIME_DIR` | Linux 发送锁目录；绝对路径且目录存在时才用，否则用 state 目录 |
| `SUDO_UID` / `SUDO_GID` | `sudo keys` 时由 sudo 设置，指定要把 state 文件写回哪个原用户 |

## 最小可用配置

```json
{
  "token": "用 init 生成，或自己填一串随机字符",
  "host": "127.0.0.1",
  "port": 8808
}
```

其余全部有默认值。只想发消息、不读库、不做歧义决策的话，到这里就够了。

## 数据目录

| Windows 路径 | Ubuntu/Linux 路径 | 内容 |
| --- | --- | --- |
| `%LOCALAPPDATA%\wechat-automation\config.json` | `$XDG_CONFIG_HOME/wechat-automation/config.json`（默认 `~/.config/wechat-automation/config.json`） | 用户级配置：全局安装 / 技能独立安装时的查找兜底与 `init`/`serve` 默认生成位置（当前目录不是仓库时） |
| `%LOCALAPPDATA%\wechat-automation\db_keys.json` | `$XDG_STATE_HOME/wechat-automation/db_keys.json`（默认 `~/.local/state/wechat-automation/db_keys.json`） | 本地库密钥（只在本机；Linux 为 0600） |
| `%LOCALAPPDATA%\wechat-automation\db_cache\` | `$XDG_STATE_HOME/wechat-automation/db_cache/` | 解密副本（SQLite），可随时删除，会重建 |
| `%LOCALAPPDATA%\wechat-automation\shots\` | `$XDG_STATE_HOME/wechat-automation/shots/` | 截图历史，保留最近 20 张 |
| `%LOCALAPPDATA%\wechat-automation\wechat-ocr-bundle\` | —（`bundle` 仅 Windows） | `bundle` 生成的 OCR 离线包（约 55 MB） |
| `%TEMP%\wechat_image_cache` | —（图片缓存暂仅 Windows） | 下载图片的 PNG 缓存 |

删掉 `db_cache` 和 `shots` 是安全的；删掉 `db_keys.json` 后下次读会自动重新提取。Linux 的 state 目录是 `$XDG_STATE_HOME/wechat-automation`：目录按 0700、配置文件/密钥/解密临时文件按 0600 创建；`sudo wechat-automation keys` 会用 `SUDO_UID`/`SUDO_GID` 写回调用者并以 chown 修复所有权（请用普通用户运行发送和读库，只在取钥时 sudo）。

## Linux（Ubuntu）路径差异

- **配置查找**：和 Windows 一样按 `WECHAT_AUTOMATION_CONFIG` → 可执行文件目录 → 最多三级父目录 → 用户级 → 当前目录；用户级在 Linux 是 `$XDG_CONFIG_HOME/wechat-automation/config.json`。`XDG_CONFIG_HOME` / `XDG_STATE_HOME` 只接受绝对路径，否则回退 `~/.config` / `~/.local/state`。
- **发送锁**：Linux 用 `$XDG_RUNTIME_DIR/wechat-automation-send.lock`（仅绝对且目录存在时）；否则用 `state_dir/wechat-automation-send.lock`。通过 `flock` 互斥，超时返回 `BUSY`。
- **发送配置**：Linux v1 只实现 `ax` 文本后端，`mcp.send.mode` 只能 `auto`（解析为 `ax`）或 `ax`。`visual`、`ocr_engine`、`ocr_scale`、`llm.*`、`wpush.*`、`monitor_*`、`lock_mouse_during_send` 等 Windows 视觉/OCR/守护开关在 Linux 不生效；`mcp.send.require_confirm`、`mcp.send.lock_timeout_ms`、日志、数据库读取配置仍有效。
- **账号发现**：`WECHAT_ACCOUNT_DIR` / `mcp.account_dir` 优先（无效值直接报错）；自动发现包含 XDG 文档目录下的 `xwechat_files`、`~/Documents/xwechat_files`、`~/xwechat_files`、`~/.config/wechat`、`~/.config/weixin`、`~/.xwechat`。
- **路径格式**：`config.json` 里的账号/密钥/截图等路径建议写绝对路径或用 `~`；路径展开同时接受 `$VAR` / `${VAR}` 与 `%VAR%` 语法，但 Linux 通常没有 `%USERPROFILE%` 这个环境变量，请使用 `$HOME` 或 `~`。
