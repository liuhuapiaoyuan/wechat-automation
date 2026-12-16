<div align="center">

# wechat-automation

**让 AI Agent 直接操作你本机已登录的 Windows 或 Ubuntu 微信。**

读未读 · 读聊天记录 · 取图片与附件 · 发文本/图片/文件（平台能力见下）

[![CI](https://github.com/liuhuapiaoyuan/wechat-automation/actions/workflows/ci.yml/badge.svg)](https://github.com/liuhuapiaoyuan/wechat-automation/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/liuhuapiaoyuan/wechat-automation?color=blue)](https://github.com/liuhuapiaoyuan/wechat-automation/releases)
[![License: MIT](https://img.shields.io/badge/license-MIT-green.svg)](LICENSE)
[![Platform](https://img.shields.io/badge/platform-Windows%2010%2F11%20x64-0078D6.svg)](#环境要求)
[![Linux](https://img.shields.io/badge/platform-Ubuntu%2022.04%20%7C%2024.04%20x64-E95420.svg)](#环境要求)
[![WeChat](https://img.shields.io/badge/WeChat-4.x%20%7C%203.x-07C160.svg)](#兼容性与边界)

```powershell
npx skills add liuhuapiaoyuan/wechat-automation -g -y --copy
```

装完这句，你的 Agent 就会用微信了 —— 不需要 Python、不需要 Rust、不需要 Node 运行时。

> **平台范围**：Windows 完整支持；Ubuntu 22.04 / 24.04 x64 的 v1 支持读库、附件、文本发送、X11 截图与 HTTP serve，**暂不支持**发图片/文件、视觉 / OCR 发送、`monitor` / `ocr` / `bundle`。详见 [Ubuntu 指南](docs/guide/linux.md)（含尚未完成的真机 M0 验证状态）。

</div>

---

## 为什么需要它

微信是国内最常用的沟通入口，但它没有开放 API。已有的自动化方案大多要求你逆向协议、维护登录态，或者先搭一套 Python 环境。

这个项目换了个思路，**只做两件不越界的事**：

- **读**：微信本地库是加密 SQLite。Windows 用系统自带的 `bcrypt.dll` / `winsqlite3.dll`，Ubuntu 运行时加载 `libcrypto.so.3`（OpenSSL）与 `libsqlite3.so.0`，都是解密**副本**再查询——原库只读，一个字节都不写。
- **写**：发消息就老老实实操作官方客户端——搜索会话、核验目标、粘贴内容、回车。

所以 Windows 版是**一个不到 2 MB 的 exe**；Ubuntu 版也是单个可执行文件，但依赖系统 OpenSSL、SQLite 等共享库（见[环境要求](#环境要求)）。两者都不带解释器，直接把微信当 GUI 用，而不是当协议来破解。

## 功能

| | 能力 | Agent 工具 | 说明 |
| --- | --- | --- | --- |
| **读** | 未读汇总 | `wechat_get_unread` | 谁在等你回：按会话给出未读数、最新消息、时间 |
| | 会话列表 | `wechat_list_sessions` | 最近会话，支持过滤与分页 |
| | 聊天记录 | `wechat_get_messages` | 按会话读历史，支持时间范围、条数、分页、只看自己发的 |
| | 取图片/附件 | `wechat_get_attachment` | 图片、语音、文件、视频；未下载的给可读原因 |
| | 找联系人 | `wechat_search_contacts` | 按昵称/备注/微信号/群名搜索 |
| **写** | 发文本 | `wechat_send_text` | 中文安全，支持一次发多人（逐个入队） |
| | 发图片 | `wechat_send_image` | 本地文件或 URL |
| | 发文件 | `wechat_send_file` | 任意本地文件，走微信「发送文件」 |
| **看** | 截图 | `wechat_screenshot` | 只截图、不识别：把图交给宿主的多模态模型看清楚界面 |

> 上表是 Windows 完整能力。Ubuntu v1 仅支持读类全部、`wechat_send_text` 与 X11 `wechat_screenshot`；`wechat_send_image` / `wechat_send_file` 会返回 `SEND_KIND_UNSUPPORTED`，不会操作界面。

> **Windows 写模式**：通过 Agent 技能发送时，默认走 **DSH-电脑自动化**（用 DSH 的 cua 工具操作微信窗口，见技能 §3.0）；只有选择了 **鼠标控制**，才调用上表的 `wechat_send_*`（UIA / 视觉 / `point` 流程）。首次用 `install.ps1` 安装会询问并存下选择；`npx skills add` 不运行安装脚本，没有保存值时默认 `dsh`。

同一套能力有三种入口：**MCP 工具**（给 Agent）、**HTTP API**（给后台服务）、**CLI**（给人调试）。语义一致，错误码共用。

## 典型场景

Agent 装上这个技能之后，你可以直接说人话：

> 「**看下微信，谁找我？**」
> 汇总未读会话，按紧急程度排好，把需要回的挑出来。

> 「**张三问我什么时候上线，帮我回一下。**」
> 读上下文 → 拟好回复 → 发送（可配置成先给你看草稿）。

> 「**把「产品研发群」今天的需求整理成文档。**」
> 拉取聊天记录，过滤出需求条目，落成 Markdown。

> 「**看看李四昨天发的那个 PDF。**」
> 定位消息 → 取附件 → 下载到本地 → 交给后续步骤处理。

> 「**把这个报表发给财务和老板。**」
> 一次提交多个接收者，队列按间隔逐条发送。

除了对话场景，也可以当**基础设施**用（Windows）：值班告警推微信（`monitor` + WPush）、内部系统通知（`serve` 的 HTTP API）、CI 完成后给相关人报个信。

## 安装

### 方式一：作为 Agent 技能安装（推荐）

```powershell
npx skills add liuhuapiaoyuan/wechat-automation -g -y --copy
```

这一行做完三件事：装好 `SKILL.md`（Agent 才知道什么时候该用、怎么用）、装好预编译 exe、把工具接进技能的调用约定。**不用装 Rust、Python 或 Node 运行时**——`npx` 只是下载器。

装完就可以在 Agent 里说「看下微信谁找我」。技能会自动调用 exe，包括首次读库时自动提取密钥（约 4 秒，只做一次）。

> **写操作模式**：首次运行 `install.ps1` 会问一次——`[1] DSH-电脑自动化`（直接回车，默认）或 `[2] 鼠标控制`，保存在 `%LOCALAPPDATA%\wechat-automation\automation-mode.txt`，重装沿用。`npx skills add` 装法不经过安装脚本，没有保存值时默认 `dsh`；要改用鼠标控制，可明确对 Agent 说「鼠标控制」，或跑 `install.ps1 -Mode mouse` 保存。

<details>
<summary>从本仓库安装（开发时）</summary>

```powershell
npx skills add .\skills\wechat-automation -y
```

> ⚠️ **不要**在仓库根目录跑 `npx skills add .`。根目录散落着测试截图、临时脚本和 `.tmp` 目录，会被一起打包进技能，体积暴涨还可能带出无关文件。CI 里有守卫，但守卫只覆盖 `SKILL.md` 的路径，不代表本地可以这么装。

</details>

升级：

```powershell
npx skills update wechat-automation -g -y
```

想看装到哪、装了什么，用 `npx skills add liuhuapiaoyuan/wechat-automation --list`。完整说明见 [docs/guide/skill.md](docs/guide/skill.md)。

### Ubuntu 22.04 / 24.04（v1）

Ubuntu 后端已通过 Linux 条件编译和无 GUI 单测，但**尚未在装有真实微信与桌面的 Ubuntu 上完成 M0 验收**；使用前先读 [Ubuntu 指南](docs/guide/linux.md) 的能力范围与验证状态。

```bash
# 运行时依赖（Ubuntu 22.04；24.04 部分包为 *t64 变体）
sudo apt install libssl3 libsqlite3-0 libatspi2.0-0 libx11-6 libxtst6 libglib2.0-bin xclip

# 从 Release 下载 wechat-automation-linux-x64 后安装
install -Dm755 wechat-automation-linux-x64 ~/.local/bin/wechat-automation
wechat-automation doctor --json
```

也可以从源码构建：安装 Rust 工具链与 `build-essential` 后，在仓库内运行 `cargo build --release --offline --locked`。首次取库密钥用 `sudo wechat-automation keys`（或用 `setcap cap_sys_ptrace+ep` 授权）；`send` 需要 Xorg 会话、AT-SPI 与 `xclip`，**不要用 sudo 运行 `send` / `serve` / `mcp`**。完整步骤见 [docs/guide/linux.md](docs/guide/linux.md)。

如果通过 skills 使用，技能目录同时带 `scripts/wechat.sh` 和（发布时同步的）`bin/wechat-automation-linux-x64`：在技能目录运行 `bash scripts/wechat.sh unread` 即可（需要 `python3`）；完整命令见 [Ubuntu 指南](docs/guide/linux.md) 的 5.2 节。

### 方式二：接入 MCP 客户端

任何支持 stdio MCP 的客户端（Claude Desktop / Cursor / Codex / Cherry Studio …）都是同一段配置：

```json
{
  "mcpServers": {
    "wechat": {
      "command": "C:\\path\\to\\wechat-automation.exe",
      "args": ["mcp"]
    }
  }
}
```

exe 从 [Releases](https://github.com/liuhuapiaoyuan/wechat-automation/releases/latest/download/wechat-automation-windows-x64.exe) 下载，或从 `skills\wechat-automation\bin\` 拿。首次调用读类工具会自动提取密钥；密钥文件位置可用 `WECHAT_DB_KEYS` 覆盖。

两个建议：

- 发送类工具建议在配置里打开确认：`"mcp": {"send": {"require_confirm": true}}`，这样 Agent 会先返回草稿，你点头再发。模型偶尔会编造内容，这条能挡住。
- 11 个工具的参数与返回字段见 [docs/guide/mcp.md](docs/guide/mcp.md)。

> 走 MCP 时不需要 `serve`、不需要 token，一个进程一条管道。

### 方式三：直接跑 exe（HTTP API / CLI）

不接 Agent 也能用：

```powershell
# 生成配置（随机 token）
.\wechat-automation.exe init

# 发一条
.\wechat-automation.exe send --to "文件传输助手" --content "hello"

# 起 HTTP 服务（默认 127.0.0.1:8808）
.\wechat-automation.exe serve
```

`serve` 之后可以用 `POST /` 提交消息、`GET /status` 看队列、`GET /health` 探活。接口与 Python 原版逐字节兼容，已有调用方不用改。详见 [docs/guide/http-api.md](docs/guide/http-api.md)。

### 方式四：从源码构建

```powershell
git clone https://github.com/liuhuapiaoyuan/wechat-automation.git
cd wechat-automation
cargo build --release --offline
.\run.bat              # 需要时自动编译，然后 serve
```

或者用安装脚本，它会编译、初始化配置，并把技能一起装好：

```powershell
powershell -ExecutionPolicy Bypass -File .\install.ps1
```

首次运行会问一次微信操作模式（只影响写操作）：直接回车或 `1` 是 **DSH-电脑自动化**（默认，用 DSH 的 cua 工具操作微信窗口）；`2` 是 **鼠标控制**（沿用 `wechat-automation.exe` 的 UIA / 视觉定位 / 鼠标输入流程）。选择保存在 `%LOCALAPPDATA%\wechat-automation\automation-mode.txt`（`dsh` / `mouse`），重装时沿用。

| 参数 | 作用 |
| --- | --- |
| `-SkipBuild` | 跳过编译，用现成的 exe |
| `-Port 9000` | 改 HTTP 端口 |
| `-Bundle` | 生成微信 OCR 离线包（约 55 MB） |
| `-Global` | 配置装到 `%LOCALAPPDATA%\wechat-automation` |
| `-NoSkill` | 不装技能 |
| `-Mode dsh` / `-Mode mouse` | 指定并保存微信操作模式，跳过询问；`dsh` = DSH-电脑自动化（默认），`mouse` = 鼠标控制 |
| `-NoPrompt` | 不询问：有保存值时沿用，没有则用默认的 `dsh` |

### 环境要求

| 项 | 要求 |
| --- | --- |
| 系统 | **Windows**：Windows 10 / 11 x64。**Ubuntu**：22.04 / 24.04 x86_64，Xorg 会话；XWayland 尽力支持 |
| 微信 | Windows：PC 版 **4.x 优先**（Qt 客户端），3.x 走兼容路径。Ubuntu：官方 Linux 微信 4.1.x |
| 登录 | 必须已登录微信客户端——本项目不开协议、不代登录；Ubuntu 需与工具处于同一桌面用户会话 |
| 运行时 | Windows 预编译 exe 无需安装运行时；Ubuntu 需 apt 安装 `libssl3`、`libsqlite3-0`、`libatspi2.0-0`、`libx11-6`、`libxtst6`、`libglib2.0-bin`（`gdbus`）、`xclip`；源码构建需 Rust 与 C 链接器 |
| 可选 | `ffmpeg`（解码 wxgf 格式的图片，可后补） |

### 换一台电脑也能直接跑（Windows）

跨机器安装时最常踩的几个坑已经内建处理：

- **配置**：查找顺序包含 `%LOCALAPPDATA%\wechat-automation\config.json`，只装了技能目录、从任意工作目录调用也能读到全局配置；非仓库目录下 `init`/`serve` 默认也写到这里。
- **账号目录**：自动搜索 `%USERPROFILE%\xwechat_files`（很多新机器在这里）、`Documents\xwechat_files`、注册表 `FileSavePath` 与所有逻辑盘根；`mcp.account_dir` / `WECHAT_ACCOUNT_DIR` 可指账号目录或上级 `xwechat_files`。`DB_NOT_FOUND` 时 `wechat_status.local_db.searched_roots` 会列出找过的位置。
- **UIA 探测**：先用 Win32 `EnumWindows` 拿微信窗口句柄，再 `ElementFromHandle` 绑定。不再从桌面根元素遍历所有顶层窗口——旧版在部分机器上会卡死 `wechat_status`。
- **微信 4.2 视觉搜索**：分区按出现顺序动态切换，顶部出现「搜索网络结果」后仍能识别后面的本地结果；OCR 逐字加空格时标题/噪声/打分统一去空白归一化。

## 五分钟上手（Windows）

Ubuntu 的操作路径（`doctor` → `init` → `keys` / `mcp` → `send --dry-run` → `send` → `screenshot`）见 [Linux 指南](docs/guide/linux.md)。

下面先用 exe 手工验证 CLI / UIA 的发送链路（属于**鼠标控制**）；Agent 技能默认的 **DSH-电脑自动化** 是用 DSH 的 cua 工具操作微信窗口，不走这条命令，见 [SKILL.md §3.0](skills/wechat-automation/SKILL.md)。

```powershell
# 1. 确认环境：窗口、UIA 概况、OCR 引擎
.\wechat-automation.exe doctor

# 2. 发第一条（先 dry-run 看会解析到谁）
.\wechat-automation.exe send --to "小王" --content "测试" --dry-run
.\wechat-automation.exe send --to "小王" --content "测试"

# 3. 看到底发了什么
.\wechat-automation.exe send --to "小王" --content "测试" --json
```

`--dry-run` 只搜索、核对目标，不输入任何内容——不确定「小王」解析到哪个会话时先跑它。

读能力不需要额外命令：Agent 装着技能时直接说人话；手工调试可以截图看界面：

```powershell
.\wechat-automation.exe screenshot --window
```

`doctor` 是排障起点：`doctor counts` 看微信候选窗口的 UIA 后代数量，`doctor windows` 列出顶层窗口。详见 [docs/guide/troubleshooting.md](docs/guide/troubleshooting.md)。

## 它为什么不会发错人

自动发消息最怕两件事：发错人、发错内容。这里的防线是三道——**搜索后核验目标会话**、**写入后核验输入框内容**（UIA 读控件值，视觉读 OCR）、**回车前再做一次最终检查**，任何一步对不上就中止，宁可不发。

同理，失败不是静默重试，而是返回结构化错误码（`TARGET_VERIFY_FAILED`、`AMBIGUOUS_CONTACT`、`INPUT_NOT_CONFIRMED` …），由 Agent 或人来决定下一步。

细节在 [docs/design/send-pipeline.md](docs/design/send-pipeline.md)。Ubuntu 用 AT-SPI 只读树 + X11 几何做等价核验，安全边界见 [Linux 指南](docs/guide/linux.md)。

## 兼容性与边界

**已经做到的**

- Windows：微信 4.x（4.2.x 实测）与 3.x 双路径；4.x UIA 树为空时自动转视觉模式发送，仍然可用。
- Windows：中文消息、多接收者、图片、文件、表情符号混合文本。Ubuntu v1：读取本地库消息、文本发送、X11 截图（已实现，真机 M0 待验证）。
- 多账号数据目录自动发现；微信换账号后密钥自动更新。

**明确不做的**

- 不加好友、不拉群、不自动回复消息流——这是自动化工具，不是营销机器人。
- 不逆向通信协议、不伪造客户端、不改微信原库。
- 不做 macOS。Ubuntu 后端只覆盖 v1 范围，不提供 Windows 的视觉 / OCR、图片 / 文件发送、monitor 等能力。
- 不承诺绕过风控。发送频率过高一样会被微信限制，`message_interval` 就是给你调这个的。

## 命令速查

> 下表为 Windows 全量命令。Ubuntu v1 可用子命令为 `serve`、`send`（仅文本）、`mcp`、`screenshot`（仅 X11，支持 `--region`）、`doctor`、`keys`、`init`、`version`；`monitor` / `ocr` / `bundle` 仅 Windows。差异见 [Linux 指南](docs/guide/linux.md)。

| 命令 | 作用 |
| --- | --- |
| `serve` | HTTP 服务 + 发送队列（默认子命令） |
| `send` | 发文本 / 图片 / 文件，可 `--dry-run` |
| `mcp` | 以 stdio MCP Server 运行，供 Agent 调用 |
| `monitor` | 守护微信掉线，走 WPush 告警 |
| `screenshot` | 截微信窗口，`--grid` 附带 50px 坐标网格 |
| `doctor` | 环境自检：窗口、UIA 后代数、OCR 引擎 |
| `ocr` | 对窗口截图做 OCR，输出带坐标的文本行 |
| `bundle` | 生成微信 OCR 离线包 |
| `keys` | 提取/查看本地库密钥（可选，读库时自动做） |
| `init` | 生成带随机 token 的配置文件 |
| `version` | 版本号 |

完整参数：[docs/guide/cli.md](docs/guide/cli.md)。

## 配置

最小配置就够用：

```json
{
  "token": "一串随机字符",
  "host": "127.0.0.1",
  "port": 8808
}
```

其余都有默认值：发送间隔、日志、OCR 引擎、发送后端、歧义决策用的 LLM 网关、守护告警……全部键与默认值见 [docs/guide/config.md](docs/guide/config.md)。

## 文档

| 文档 | 内容 | 读它的时机 |
| --- | --- | --- |
| [docs/README.md](docs/README.md) | 文档索引与阅读顺序 | 第一次来 |
| [docs/guide/skill.md](docs/guide/skill.md) | 技能安装、目录结构、升级 | 用技能 |
| [docs/guide/mcp.md](docs/guide/mcp.md) | MCP 客户端配置、工具参数、字段含义 | 接 Agent |
| [docs/guide/cli.md](docs/guide/cli.md) | 全部子命令与参数 | 手工调试 |
| [docs/guide/http-api.md](docs/guide/http-api.md) | HTTP 接口、响应格式、示例 | 接后台系统 |
| [docs/guide/config.md](docs/guide/config.md) | 配置键、环境变量、数据目录 | 调行为 |
| [docs/guide/troubleshooting.md](docs/guide/troubleshooting.md) | 错误码全表、症状处置、版本兼容 | 出问题 |
| [docs/architecture.md](docs/architecture.md) | 分层、模块地图、关键取舍 | 想改代码 |
| [docs/design/send-pipeline.md](docs/design/send-pipeline.md) | 写链路：UIA / 视觉、三重核验、锁 | 关心可靠性 |
| [docs/design/read-pipeline.md](docs/design/read-pipeline.md) | 读链路：密钥、SQLCipher、消息解码、附件 | 关心数据来源 |
| [docs/design/visual-and-ocr.md](docs/design/visual-and-ocr.md) | 视觉后端、OCR 引擎与回退、截图交接 | 视觉发送不准 |
| [docs/design/mcp-server.md](docs/design/mcp-server.md) | MCP 设计原始记录与取舍 | 想扩展工具 |
| [docs/guide/linux.md](docs/guide/linux.md) | Ubuntu v1：能力范围、安装、AT-SPI/X11、取钥与排障 | 在 Ubuntu 上使用或验证 |
| [docs/design/linux-support.md](docs/design/linux-support.md) | Ubuntu 支持的设计与 M0 验证清单 | 评审 Linux 实现 |
| [docs/porting.md](docs/porting.md) | 与 Python 原版的逐项对照 | 从旧版迁移 |

## 安全与隐私

- **不出本机**：读的是本地库副本，发的是本地客户端，没有任何中间服务器。配置里的 LLM 网关只在「搜索结果有多种解释」时才会被调用，且只发送候选会话的名称。
- **密钥只在本机**：`db_keys.json` 位于 `%LOCALAPPDATA%\wechat-automation\`（Windows）或 `$XDG_STATE_HOME/wechat-automation/`（Ubuntu，默认 `~/.local/state/wechat-automation/`），仅当前用户可读；工具不返回密钥内容（连 MCP 也不返回）。
- **服务默认只听本机**：HTTP API 默认 `127.0.0.1:8808`，token 是唯一防线，没有限流。改 `0.0.0.0` 前请自行加反代与鉴权。
- **只读原库**：解密副本在 `db_cache\`（Ubuntu：`$XDG_STATE_HOME/wechat-automation/db_cache/`），随时可删；微信自己的库文件从不被写入。

## 项目结构

```
src/
  app.rs / queue.rs         HTTP 装配、发送队列（sticky 会话优化）
  send/                     UIA 与视觉两条发送后端、错误码
  wcdb/                     本地库：密钥提取、SQLCipher 解密、SQLite 查询、附件解码
  mcp/                      stdio JSON-RPC：协议、工具面、发送锁、视图渲染
  platform/linux/           Ubuntu 后端：AT-SPI、X11/XTest、OpenSSL、SQLite、HTTP 与 CLI
  uia*.rs / visual.rs       Windows UI 自动化与视觉截图驱动
  ocr.rs / wxocr.rs         OCR：微信内置引擎 + Windows 系统回退
  monitor.rs / llm.rs       掉线守护、歧义决策
skills/wechat-automation/   Agent 技能（SKILL.md + 预编译二进制 + 脚本）
docs/                       文档（指南 / 设计 / 架构 / 移植对照）
```

分层与依赖方向见 [docs/architecture.md](docs/architecture.md)。

## 开发

Windows：

```powershell
cargo build --release --offline   # 构建
cargo test --offline              # 测试（部分集成测试需要真微信 + 本机登录态）
cargo clippy --all-targets
```

Ubuntu（Linux 条件编译与无 GUI 测试）：

```bash
cargo build --release --offline --locked
cargo test --offline --locked
cargo fmt --check
```

提交前请确认：`cargo test` 全绿、`cargo fmt` 无 diff、不提交 `config.json` 与 `db_keys.json`。

> 除 vendored 的 `vendor/ruzstd`（微信 4.x 消息正文用 zstd 压缩）外，本项目不引入第三方 crate：`Cargo.toml` 的 `[dependencies]` 只有它一个。Windows 使用系统 DLL（`bcrypt.dll`、`winsqlite3.dll`）与 Windows API；Ubuntu 运行时通过 `dlopen` 加载 `libcrypto.so.3`、`libsqlite3.so.0`、`libatspi.so.0`、`libX11.so.6`、`libXtst.so.6`，外部命令是 `xclip`（可选 `ffmpeg`）。这是刻意的取舍，理由见 [docs/architecture.md](docs/architecture.md) 的「零依赖」一节。

## 致谢

Python 原版：[LAVARONG/wechat-automation-api](https://github.com/LAVARONG/wechat-automation-api)。本仓库是它的 Rust 重写，接口与语义尽量保持一致。

## License

[MIT](LICENSE)
