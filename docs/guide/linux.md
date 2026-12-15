# Ubuntu / Linux 使用指南（v1）

> 目标平台：Ubuntu 22.04 或 24.04，x86_64，官方 Linux 微信 4.1.x，已登录的 Xorg 桌面会话。XWayland 只做尽力支持；纯 Wayland、ARM64 不在 v1 范围。

这是 wechat-automation 的 Linux 后端，与 Windows 版共用同一个二进制名、MCP 工具名、配置格式和结果结构。**v1 只做三件事：读本地库消息、通过官方客户端界面发送文本、在 X11 下截图**；不是 Windows 全功能的等价替代。

## 1. 能力范围

| 能力 | Ubuntu v1 |
| --- | --- |
| 读 `status` / 未读 / 会话 / 历史 / 联系人 / 附件与 `keys` | 支持，基于 `/proc` 取钥 + OpenSSL 解密 + `libsqlite3.so.0` 查询解密副本 |
| 发送文本：CLI `send`、MCP `wechat_send_text`、HTTP `POST /` | 支持，后端为 `ax`（AT-SPI 只读核验 + X11 几何 + XTest 输入 + `xclip` 粘贴） |
| HTTP `serve`（`/`, `/status`, `/health`） | 支持，std TCP 实现；无 `monitor` 自动守护 |
| `screenshot` | 支持 X11 整窗或 `--region x,y,w,h`；不支持 `--search` |
| `doctor` / `init` / `version` | 支持，Linux 版诊断 |
| 发送图片 / 文件 | **不支持**，返回 `SEND_KIND_UNSUPPORTED` |
| UIA / 视觉 / OCR 发送、`ocr` | **不支持**；`mode=uia|visual` 返回 `SEND_MODE_UNSUPPORTED`，`ocr` 子命令仅 Windows |
| `monitor` / `bundle` / HTTP 客户端 / 附件图片下载 | **不支持**（仅 Windows） |
| `screenshot --search` | 未实现，明确报错 |

`mode=auto` 在 Linux 只会解析为 `ax`，不会自动降级到截图 + OCR，也不会退到 Windows 的 UIA。MCP 仍列出 11 个工具以保持 schema 一致；图片/文件/`uia`/`visual` 请求会以明确的不支持错误返回，不会半途操作微信。

## 2. 当前验证状态（请先读）

- **已做**：Linux 条件编译通过，纯函数/选择器/几何/配置/密钥解析等无 GUI 单元测试可运行；Ubuntu 22.04 构建、`--help`/`doctor` 等无桌面自检行为可在 WSL 执行（详见仓库 CI 与本页末尾）。
- **尚未做（M0）**：在安装了真实 Linux 微信和桌面的 Ubuntu 机器上，验证官方安装路径与进程识别、AT-SPI 窗口树/角色与选择状态、X11 窗口与 AT-SPI 坐标映射、真实库 schema/WAL 解密。**没有真机验证就不能把本页的发送流程当作已验收**；设计中的 M0 是上线前必须补的 Go/No-Go。
- CI 的 `ubuntu-22.04` / `ubuntu-24.04` job 只做无 GUI 的构建与测试，托管 runner 没有微信、X11 会话和 AT-SPI 目标，不能替代真机端到端验收。
- 完整 M0 清单见 [porting.md §5.1](../porting.md#51-ubuntu-验证清单m0尚未在真机执行)；背景与取舍见 [design/linux-support.md](../design/linux-support.md)。

## 3. 安装

### 3.1 运行依赖

Ubuntu 22.04：

```bash
sudo apt update
sudo apt install libssl3 libsqlite3-0 libatspi2.0-0 libx11-6 libxtst6 libglib2.0-bin xclip
```

Ubuntu 24.04 的部分包名带 `t64`（如 `libssl3t64`、`libatspi2.0-0t64`）；如上面的包名不可用，按 apt 给出的替代包安装即可。运行时这些库通过 `dlopen` 加载，不需要 `-dev` 开发包。

`gdbus`（`libglib2.0-bin`）用于在调用 `libatspi` 前查询 `org.a11y.Bus.GetAddress`。缺无障碍总线时工具会返回「AT-SPI 无障碍总线不可用」的 JSON 诊断，不会让 libatspi 的 `g_error` 终止整个进程；没有图形桌面时 `doctor`/`wechat_status` 仍能给出结果。

### 3.2 取得二进制

从 GitHub Release 下载 Linux 资产 `wechat-automation-linux-x64`（`release.yml` 在 Ubuntu 22.04 上构建；如果当前 Release 还没有该资产，用下面的源码方式构建）。安装到 PATH，例如：

```bash
install -Dm755 wechat-automation-linux-x64 ~/.local/bin/wechat-automation
export PATH="$HOME/.local/bin:$PATH"
wechat-automation version
```

源码构建（需要 Rust 工具链和 C 链接器）：

```bash
# 如未装 Rust：按 rustup 官方说明安装稳定版；或 sudo apt install build-essential curl
sudo apt install build-essential
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
source "$HOME/.cargo/env"
git clone <本仓库地址> wechat-automation && cd wechat-automation
cargo build --release --offline --locked
ls -l target/release/wechat-automation
```

不引入系统开发包编译依赖；编译只需要 Rust 标准库链接器和 vendored `ruzstd`。发布物基线为 Ubuntu 22.04 的 glibc 2.35；为兼容更老的 glibc，不要用 Ubuntu 24.04 构建发布包。

## 4. 桌面与微信准备

1. 用普通用户登录图形桌面，启动并登录官方 Linux 微信 4.1.x，保持微信运行。推荐使用 **Ubuntu on Xorg** 会话：`echo $XDG_SESSION_TYPE` 应为 `x11`，且 `echo $DISPLAY` 非空。Wayland 会话请从登录界面的齿轮选 Xorg 会话后再登录；XWayland 不保证可用。
2. 让微信暴露 AT-SPI。GNOME 下可执行：

```bash
gsettings get org.gnome.desktop.interface toolkit-accessibility   # 应为 true
gsettings set org.gnome.desktop.interface toolkit-accessibility true
```

然后注销/重新登录。也可以在启动微信前设置 `QT_LINUX_ACCESSIBILITY_ALWAYS_ON=1`（从终端用实际启动命令启动）。微信与工具必须在同一个用户、同一个桌面会话中；不要用 `sudo` 运行 `send`、`serve` 或 `mcp`。

3. 确认 `xclip` 可执行文件在 PATH 中；它负责把正文临时写入 CLIPBOARD，再通过 `Ctrl+V` 粘贴到聊天输入框，并在结束后尽力恢复原剪贴板文本。

### 4.1 取库密钥（需要权限）

读本地库要扫描微信进程内存的密钥候选（不 attach、不用 ptrace）。Linux 默认的 Yama `ptrace_scope=1` 只允许同用户已授权的进程读取；因此首次取钥需要 euid 0 或 `CAP_SYS_PTRACE`：

```bash
sudo wechat-automation keys
# 或仅对二进制授予能力（推荐替代长期 sudo；在换版本后需重新授予）：
sudo setcap cap_sys_ptrace+ep "$(command -v wechat-automation)"
wechat-automation keys
```

`sudo keys` 会把结果写回 `SUDO_UID` 对应的用户 state 目录并修正所有者，不打印密钥值。之后用普通用户运行读工具；`serve` 和 `send` **不要**用 sudo。密钥缺失时读工具可能自动再试提取，失败并非发送失败（文本发送不依赖本地库密钥）。

## 5. 快速开始

```bash
# 只读自检。--json 便于贴给排查者；不修改系统设置。
wechat-automation doctor --json

# 配置：首次可用 init；serve 也会在缺配置时生成随机 token 并打印一次。
wechat-automation init --port 8808
wechat-automation version

# 只读库（MCP 或 CLI）；11 个工具名和 schema 与 Windows 相同。
wechat-automation mcp

# 发送前先 dry-run：只搜索、点开目标并双信号核验、找到输入框；不写正文、不回车。
wechat-automation send --to '文件传输助手' --content '测试内容' --dry-run --json
# 真正发送文本：
wechat-automation send --to '文件传输助手' --content '测试内容' --json

# X11 截图（整窗 / 区域）：
wechat-automation screenshot --json
wechat-automation screenshot --region 0,0,900,600 --json
```

`send` 的 `--to` 必须是微信里精确显示的联系人/群名称（或 `chat_id`）；Linux 不做模糊搜索或 OCR 候选。存在两个同名目标时返回 `TARGET_AMBIGUOUS`，应换唯一名称。`--action sendtext` 是唯一支持的类型；传 `sendpic`/`sendfile` 会在操作 UI 前返回 `SEND_KIND_UNSUPPORTED`。

### 5.1 配置与路径

- 配置查找顺序：`WECHAT_AUTOMATION_CONFIG` → 可执行文件目录 → 最多三级父目录 → `$XDG_CONFIG_HOME/wechat-automation/config.json`（默认 `~/.config/wechat-automation/config.json`）→ 当前目录 `./config.json`。在仓库目录内运行 `init`/`serve` 可能写 `./config.json`；其他位置默认写 XDG 用户配置。`$XDG_CONFIG_HOME` / `$XDG_STATE_HOME` 必须为绝对路径，否则回退 `~/.config` / `~/.local/state`。
- state 目录：`$XDG_STATE_HOME/wechat-automation`（默认 `~/.local/state/wechat-automation`），保存 `db_keys.json`、`db_cache/`、`shots/`。目录 0700，密钥/解密临时文件/新配置文件 0600；`sudo keys` 会 chown 回调用者。
- 发送锁：`$XDG_RUNTIME_DIR/wechat-automation-send.lock`（仅绝对路径且目录存在时），否则 `state_dir/wechat-automation-send.lock`；`flock` 互斥，锁超时返回 `BUSY`。
- 账号目录发现：`WECHAT_ACCOUNT_DIR` 或配置 `mcp.account_dir` 优先（无效时直接报错）；否则看 XDG 用户文档目录下的 `xwechat_files`、`~/Documents/xwechat_files`、`~/xwechat_files`、`~/.config/wechat`、`~/.config/weixin`、`~/.xwechat`。多个账号按 `db_storage/message` 最新 mtime 选。
- `mcp.db_keys_file` / `WECHAT_DB_KEYS` 可换密钥文件；`WECHAT_FFMPEG` 用于 wxgf 附件解码，`WECHAT_IMAGE_CODE` 可手动补图片密钥。
- Linux 仅有 `mode=auto`/`ax`；`visual`、`ocr_engine`、`ocr_scale`、`llm.*`、`wpush.*`、`monitor_*`、`lock_mouse_during_send` 等 Windows 视觉/OCR/守护配置在 v1 不生效。详见 [config.md](config.md)。

### 5.2 可选：技能目录里的 `wechat.sh`

如果你通过 skills 安装（`npx skills add ...`），`skills/wechat-automation/` 里有 `scripts/wechat.sh` 和随技能打包的 `bin/wechat-automation-linux-x64`（发布时由 `release.yml` 同步）。在技能目录中执行（需要 `python3`，只用标准库）：

```bash
bash scripts/wechat.sh status
bash scripts/wechat.sh unread --limit 5
bash scripts/wechat.sh read "联系人名" --limit 20
bash scripts/wechat.sh send "联系人名" "内容" --dry-run
bash scripts/wechat.sh send "联系人名" "内容"
```

脚本通过 MCP stdio 调用同一份二进制并统一输出 JSON（退出码 0/1/2）；按 `--exe`/`WECHAT_AUTOMATION_EXE` → 技能 `bin/wechat-automation-linux-x64` → 仓库 `target/release` → `~/.local/bin/wechat-automation` → PATH 找二进制，并跳过不支持 `mcp` 的旧版。还支持 `sessions`、`contacts`、`attach`、`screenshot`、`keys`、`version`、`raw`，完整列表看 `bash scripts/wechat.sh --help`。发送只支持文本、`mode` 仅 `auto|ax`；`--dry-run` 只核验不写正文不回车，遇到 `SEND_UNCONFIRMED` 绝不自动重试。MCP 客户端不需要脚本，直接按上文配置 `command: wechat-automation`、`args: ["mcp"]`。


## 6. HTTP 服务（`serve`）

`wechat-automation serve` 默认监听 `127.0.0.1:8808`；与 Windows 相同：`GET /health`、`GET /status`、`POST /`（JSON 请求）。先 `init` 或读启动日志里的 token（不要贴出来）。示例：

```bash
wechat-automation serve
# 另开终端：
curl -s http://127.0.0.1:8808/health
curl -s http://127.0.0.1:8808/status
curl -s -X POST http://127.0.0.1:8808/ \
  -H 'Content-Type: application/json' \
  -d '{"token":"<你的token>","action":"sendtext","to":["文件传输助手"],"content":"你好"}'
```

入队成功只表示排队，不表示已发送；真正发送由串行 worker 通过 `ax` 执行，失败详情在日志。`sendpic`/`sendfile` 会以不支持错误结束。默认只绑定 loopback；如改为非 loopback 地址，必须配置非空 token（v1 没有 TLS，不建议暴露公网）。`serve` 不启动 `monitor` 守护；日志级别和位置由配置的 `log_level` / `log_file` 控制。

## 7. 发送的安全边界（为什么有时会中止）

Linux 发送不需要 OCR。它每一步都重新取 AT-SPI 只读快照，并用 X11 窗口几何把 AT-SPI 坐标映射到屏幕像素；**只有两道独立信号同时成立**才允许继续：

1. 顶层 chat frame 的名称精确等于目标名称（不是包含，也不是搜索框文本）；
2. 主窗口左侧会话列表中对应目标项处于 AT-SPI `SELECTED` 状态。

随后工具点击会话、找到唯一的聊天输入框，经 `xclip` + `Ctrl+V` 写入，回读 AT-SPI Text 必须与正文**逐字节相等**（不 trim），重试上限 3 次。回车前还会重新确认双信号、焦点、X11 前台窗口、无模态对话框及几何映射仍一致。任何一步不满足都中止，`dry-run` 在写输入框前停止。回车之后不会自动重试：若无法确认输入框变空，只返回 `SEND_UNCONFIRMED`，请人工检查是否收到，切勿自动重发。

AT-SPI 只使用 getter 读取（名称、角色、状态、文本、矩形）；不调用 Action / EditableText setter（第三方实测会让 Qt 微信崩溃）。因此这不是通用 UIA 自动化替代品，而是严格限定在官方微信 4.1.x 的可验证流程。

常见中止码：`ATSPI_UNAVAILABLE`、`X11_UNAVAILABLE`、`XTEST_UNAVAILABLE`、`WAYLAND_UNSUPPORTED`、`SEARCH_BOX_NOT_FOUND`、`CONTACT_NOT_FOUND`、`TARGET_AMBIGUOUS`、`TARGET_VERIFY_FAILED`、`MODAL_DIALOG_PRESENT`、`GEOMETRY_MISMATCH`、`CHAT_INPUT_NOT_FOUND`、`INPUT_NOT_CONFIRMED`、`CLIPBOARD_TEXT_FAILED`、`SEND_UNCONFIRMED`。对应处理见 [troubleshooting.md §8](troubleshooting.md)。

## 8. 诊断与排障

```bash
wechat-automation doctor --json
wechat-automation version
echo "$XDG_SESSION_TYPE DISPLAY=$DISPLAY WAYLAND_DISPLAY=$WAYLAND_DISPLAY"
```

`doctor` 只读，检查：会话类型、X11、XTEST、`libcrypto`/`libsqlite3`/`libatspi`/`libX11`/`libXtst`、`gdbus`、`xclip`、微信进程 PID、X11 窗口、AT-SPI 快照与微信窗口、state 目录。`wechat_status` 中 Linux 相关字段为 `platform:"linux"`、`wechat.ax_usable`、`wechat.atspi`、`wechat.x11`、`send.default_mode`、`send.lock`、`local_db`。

- `ATSPI_UNAVAILABLE`：检查 accessibility 设置并重新登录窗口会话；或使用 `QT_LINUX_ACCESSIBILITY_ALWAYS_ON=1`。若详情是 `gdbus` 查询 `org.a11y.Bus.GetAddress` 失败，确认已装 `libglib2.0-bin`，并且当前在同一个图形会话内运行。
- `X11_UNAVAILABLE` / `WAYLAND_UNSUPPORTED`：切到 Xorg 会话，不要设置假 DISPLAY；纯 Wayland 不在 v1 支持范围。
- `GEOMETRY_MISMATCH`：通常来自缩放或窗口合成器几何不一致。使用 100% 缩放，工具会安全中止，不会点错位置。
- `WECHAT_WINDOW_NOT_FOUND`：确认微信已登录、是官方安装路径的进程并在当前用户桌面；查看 `doctor` 的 PID/窗口。
- `keys` 权限：见 §4.1；不要用 sudo 启动整个服务。
- 更多见 [troubleshooting.md](troubleshooting.md) 的 Ubuntu 段。

## 9. 没有真机时如何参与验证

请按 [porting.md §5.1](../porting.md) 的清单逐步记录：`doctor --json`、`keys`、真实库只读查询、`send --dry-run`、`send` 成功、`SEND_UNCONFIRMED` 的人工确认、HTTP、`screenshot` 以及干净系统重装。反馈请附：Ubuntu 版本与桌面会话、`wechat-automation version`、微信版本、doctor 输出（先遮蔽 token 与隐私）、结果码与复现命令；**不要**附 `db_keys.json`、token、聊天正文或密钥。

在 M0 通过前，Linux 后端只适合作为需要你自行验证的开发预览；Windows 既有使用方式完全不变。
