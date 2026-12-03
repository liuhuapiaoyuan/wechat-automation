---
name: wechat-automation
description: "通过本机已登录的 Windows 微信 PC 客户端（4.x 优先，兼容 3.x）向指定联系人或群发送文本、图片 URL、本地图片或任意本地文件；提供本地 HTTP 服务和命令行两种用法，走 UI Automation 操作真实微信界面，发送前精确核验会话，绝不误发。触发词：给[某人]发微信、通知[某人]、用微信发图片、把本地文件发给[某人]、微信发文件、wechat send。"
---

# 微信自动化（wechat-automation）

让 Agent 把一段文字、一张图片或一个文件，**准确地**发到指定的微信联系人或群。

本技能是一个零依赖的 Rust 单文件程序（`wechat-automation.exe`），同时提供 HTTP 服务、命令行发送与掉线监控三种用法。所有发送动作都通过 Windows UI Automation 操作**已登录的真实微信客户端**：不注入进程、不读聊天数据库、不实现聊天协议。

## 功能概述

- 三种内容：文本消息、图片（网络 URL 或本地图片文件）、任意本地文件。
- 两条通道：
  - HTTP 服务（`serve`）：`POST /` 把消息**加入队列**后立即返回，后台线程按 `message_interval` 逐条发送。适合批量、异步、跨进程调用。
  - 命令行（`send`）：一次发送一条，自动判断走 HTTP 还是直连 UI Automation，并打印真实结果（加 `--json` 输出结构化 JSON）。
- 一条命令启动：`run.bat` 自动构建 release 并启动服务；首次运行自动生成 `config.json` 并打印随机 token。
- 安全：只按**精确名称**匹配联系人与群；每次发送前核验当前会话标题；任何一步对不上就中止，绝不"猜一个最像的"发出去。
- **视觉兜底（可选）**：当微信 4.x 的 UI Automation 树为空（某些账号 / 版本只暴露 2 个后代控件）时，用 `--visual`（或配置 `visual: true`）切换到「截图 + 中文 OCR」：OCR 定位搜索结果 → 点击 → OCR 核验会话标题 → 粘贴 → OCR 核验输入框 → 回车。不依赖 UIA，也不下载模型：优先用微信 4.x 自带的 wxocr 模型，不可用时回退 Windows 自带 OCR。`bundle` 子命令可把微信 OCR 需要的文件打包成离线包，之后 OCR 不再依赖本机安装的微信。
- **名字不完整也能安全定位**：视觉模式按 OCR 分区过滤候选，逐字相同直接用；唯一强候选（如 `双源-ERP` → `双源-ERP/WMS开发`）自动选用；多个相近候选时可选交给大模型决策（`llm` 段），否则安全取消并返回候选列表（`AMBIGUOUS_CONTACT`）。`--dry-run` 可先预演“名字会解析到谁”而不发送。
- 守护：`monitor` 定时检测微信窗口，掉线时通过 WPush 推送到手机。
- 诊断：`doctor` 只读地列出微信窗口与控件树，用于排查 UI Automation 环境。

## 适用场景 / 触发词

| 用户可能会说 | 实际动作 |
| --- | --- |
| 给文件传输助手发条微信 / 通知张三 | `send --to 文件传输助手 --content "..."`（sendtext） |
| 用微信把这张图发给我 | `send --action sendpic --content <图片URL或本地路径>` |
| 把本地文件发给某某 | `send --action sendfile --content <绝对路径>` |
| 服务器要推送告警到微信 | `POST /` 到本地 HTTP 服务，或 `send --api` |
| 微信是不是掉线了 / 掉线通知我 | `monitor` + `config.json` 的 `wpush` 段 |
| wechat send | 同上，英文触发词 |

触发短语：给[某人]发微信、通知[某人]、用微信发图片、把本地文件发给[某人]、微信发文件、wechat send。

## 前置条件

- Windows 10 / 11（x64）。
- 微信 PC 客户端已启动并**已登录**。优先支持 4.x（主窗口类名 `mmui::MainWindow`），同时回退支持 3.x（`WeChatMainWndForPC`）。
- Rust 工具链（`cargo`）只在需要从源码构建时需要；如果 `target\release\wechat-automation.exe` 已存在，可以跳过构建。
- 控制台需要 UTF-8，否则中文会显示成乱码：`run.bat` 已内置 `chcp 65001`；手动打开 PowerShell 时请先执行 `chcp 65001`。
- UI Automation 可用：精简系统 / Ghost 系统需要先开启一次 Windows「讲述人」以激活辅助功能。发送过程依赖真实的鼠标点击与键盘输入，远程桌面断开或锁屏时可能失败。
- 视觉兜底模式（`--visual`）优先用微信 4.x 自带 OCR（自动从微信安装目录与 `%APPDATA%\Tencent\xwechat\XPlugin\plugins\WeChatOcr` 发现，无需安装）；微信 OCR 不可用时回退系统 OCR，这时需要系统安装「中文(简体)」OCR 语言组件（Windows 10/11 中文系统一般自带）。`doctor` 会打印当前可用的 OCR 引擎、语言与默认放大倍数。发现顺序：环境变量 `WECHAT_AUTOMATION_OCR_BUNDLE` → exe 旁的 `wechat-ocr-bundle\` → `%LOCALAPPDATA%\wechat-automation\wechat-ocr-bundle` → 本机微信安装目录；执行过一次 `bundle` 后，离线包优先。
- 一个 token 只跑一个服务实例：同一台机器重复启动同一 token 的服务会互相抢队列，请先停掉旧实例。
- 测试建议一律先发给 `文件传输助手`（这是自己给自己的会话，不会打扰别人）。

### 找不到项目根目录时

执行过 `install.ps1 -Global` 的话不需要仓库：直接运行 `wechat-automation`（已在 PATH），配置在 `%LOCALAPPDATA%\wechat-automation\config.json`。

只装技能（没做全局安装）时，技能安装只复制 `SKILL.md`，仓库本身仍在原位置。若不确定仓库在哪：

1. 看 `install.ps1` 结束时的输出（会打印仓库根目录）；
2. 在磁盘上搜索 `wechat-automation.exe` 或 `config.json`；
3. 或者用环境变量 `WECHAT_AUTOMATION_CONFIG` 直接指定配置文件。

下文用 `REPO` 指代项目根目录（下文的 `%REPO%` 在 cmd 里表示同一个目录）。

## 全局安装（推荐）

装一次，之后在任意目录、任意终端都能直接用 `wechat-automation`：

```powershell
cd %REPO%
powershell -ExecutionPolicy Bypass -File .\install.ps1 -Global
```

`-Global` 在常规安装的基础上多做三件事：

1. 把 `wechat-automation.exe` 复制到 `%LOCALAPPDATA%\wechat-automation\wechat-automation.exe`；
2. 把 `config.json` 复制到同一目录（已有则保留；程序优先读 exe 同目录的配置，所以从任意目录运行都会用这份全局配置）；
3. 把该目录追加到**用户 PATH**（不覆盖已有 PATH，新开终端生效）。

全局安装后的位置：

| 项目 | 位置 |
| --- | --- |
| 可执行文件 | `%LOCALAPPDATA%\wechat-automation\wechat-automation.exe`（在 PATH 上，可直接写 `wechat-automation`） |
| 配置 | `%LOCALAPPDATA%\wechat-automation\config.json` |
| OCR 离线包 | `%LOCALAPPDATA%\wechat-automation\wechat-ocr-bundle\`（由 `bundle` 或 `install.ps1 -Bundle` 生成） |
| 日志 | 配置同目录（`log_file` 相对配置文件所在目录） |

因此下文所有 `%REPO%\target\release\wechat-automation.exe` 都可以直接换成 `wechat-automation`，并且不需要再 `cd %REPO%`。只有没做全局安装时，才需要下面的仓库路径写法。

全局安装只复制 exe + 配置，不复制仓库源码；`run.bat`、`cargo run` 等仍只在仓库里使用。升级时重新执行 `install.ps1 -Global` 即可。

也可以直接用 [skills](https://github.com/vercel-labs/skills) CLI 安装这个仓库（仓库根目录就是 `SKILL.md`）：

```bat
npx skills add liuhuapiaoyuan/wechat-automation -g -y --copy
```

技能安装只复制 `SKILL.md`，不含 exe；发送仍需要上面的全局安装（或把 exe 放进 `PATH`）。

## 快速开始（一条命令）

```bat
%REPO%\run.bat
```

`run.bat` 依次做四件事：`chcp 65001` → 切换到脚本所在目录 → 如果 `target\release\wechat-automation.exe` 不存在就执行 `cargo build --release` → 执行 `wechat-automation.exe serve`。

`serve` 首次运行且没有 `config.json` 时会**自动生成配置**（随机 32 位十六进制 token、`127.0.0.1:8808`、`message_interval` 1、`lock_mouse_during_send` false、`visual` false、`ocr_engine` auto、`log_level` INFO、`monitor_interval` 0），并把生成的 token 打印到控制台。

等价方式：

```bat
%REPO%\target\release\wechat-automation.exe serve
cd /d %REPO% && cargo run --release -- serve
```

显式生成配置（`--force` 会覆盖已有配置）：

```bat
%REPO%\target\release\wechat-automation.exe init --port 8808
%REPO%\target\release\wechat-automation.exe init --force --port 9000
%REPO%\target\release\wechat-automation.exe init --path D:\wechat\config.json
```

不加 `--force` 且配置已存在时，`init` 只打印现有配置位置和当前 token，然后退出 0（不会覆盖）。默认生成位置：当前目录里若有 `Cargo.toml` / `run.bat` / `config.json.example` 就生成在当前目录，否则生成在 exe 所在目录；想固定位置就用 `--path`。

验证服务是否在跑：

```bat
curl http://127.0.0.1:8808/health
curl http://127.0.0.1:8808/status
```

发一条测试消息（发给文件传输助手）：

```bat
%REPO%\target\release\wechat-automation.exe send --to "文件传输助手" --content "这是一条来自 Agent 的测试消息" --json
```

## 安装为技能（install.ps1）

```powershell
cd %REPO%
powershell -ExecutionPolicy Bypass -File .\install.ps1
```

可选参数：

| 参数 | 作用 |
| --- | --- |
| `-SkipBuild` | 跳过 `cargo build --release --offline`，直接使用已有的 exe |
| `-Port 9000` | 首次生成 `config.json` 时使用的端口（默认 8808） |
| `-NoSkill` | 只构建 / 准备配置，不把 `SKILL.md` 安装到技能目录 |
| `-Bundle` | 生成微信 OCR 离线包，让 OCR 不再依赖本机安装的微信 |
| `-Global` | 全局安装：复制 exe 与配置到 `%LOCALAPPDATA%\wechat-automation`，加入用户 PATH |

脚本依次做这些事：

1. 检查 `cargo`（缺失时给出中文错误并退出）；
2. 在仓库根目录执行 `cargo build --release --offline`；
3. `config.json` 不存在时执行 `wechat-automation.exe init --port <端口>`；
4. （`-Bundle`）生成微信 OCR 离线包；
5. （`-Global`）复制 exe 与配置到 `%LOCALAPPDATA%\wechat-automation`，并把该目录加入用户 PATH；
6. 把 `SKILL.md` 复制到 `%USERPROFILE%\.agents\skills\wechat-automation\SKILL.md`；
7. 打印启动方式、API 地址与发送测试消息的命令。

脚本以 UTF-8（无 BOM）保存，兼容 Windows PowerShell 5.1 与 PowerShell 7：可执行部分全部是 ASCII，中文提示写成文件内的 `#@msg` 注释行，运行时按 UTF-8 读回本文件再显示，避免 5.1 按系统 ANSI 代码页误解码无 BOM 脚本。

## 命令行用法

```text
wechat-automation send --to <联系人/群名> --content <文本|图片URL|本地文件路径> [选项]
```

| 选项 | 说明 |
| --- | --- |
| `--to <名称>` | 联系人昵称、备注名或群名，**必须精确匹配**；也支持 `--to=名称` 写法 |
| `--content <内容>` | 文本内容 / 图片 URL 或本地图片路径 / 本地文件路径 |
| `--action <动作>` | `sendtext`（默认）、`sendpic`、`sendfile` |
| `--json` | 输出 JSON 结果（字段 `action`、`code`、`message`、`success`、`to`，中文直出） |
| `--api` | 强制走 HTTP 服务（要求 `config.json` 里有 token；失败不回退直连） |
| `--no-api` | 强制直连（UI Automation，或 `--visual` 的截图 + OCR 路径），不走 HTTP |
| `--lock-mouse` / `--no-lock-mouse` | 覆盖配置里的鼠标锁定开关 |
| `--visual` | 跳过 UI Automation，用截图 + 中文 OCR 定位并发送（默认微信内置 OCR，回退系统 OCR；微信 4.x 空 UIA 树时使用） |
| `--dry-run` | 只搜索、点开会话并核验标题，不粘贴不回车（需配合 `--visual`）。用于确认名字会解析到谁 |
| `-h` / `--help` | 打印用法 |

### 执行模式：自动 / API / 直连

不指定 `--api` / `--no-api` 时是**自动模式**：如果 `config.json` 存在且 token 非空，并且 `GET /health` 在 1 秒内返回 `healthy`，就走 HTTP；否则直连 UI Automation。

两种模式的**语义不同**，调用方必须知道：

- HTTP 模式：`success: true` 只表示**消息已加入队列**，后台异步发送，不代表已经送达；
- 直连模式：同步执行完整的界面操作，返回的是**本次发送动作的真实结果**。

需要"确认真的发出去了"时，请加 `--no-api`。

### 视觉兜底模式（`--visual`）

微信 4.x 在部分账号上把 UI Automation 树关掉了（实测 4.2.0.53 主窗口只有 2 个后代控件，任何 UIA 方案都会 `WECHAT_WINDOW_NOT_FOUND` / `SEARCH_BOX_NOT_FOUND`）。这时加 `--visual`：

```bat
wechat-automation.exe send --to "文件传输助手" --content "视觉模式测试" --visual --json
```

流程完全绕开 UIA：激活窗口 → `Ctrl+F` → 粘贴名称 → 截屏 + 中文 OCR 找到搜索结果 → 点击 → OCR 核验顶部会话标题 → 粘贴内容 → OCR 核验输入框里确有内容 → 回车。OCR 默认走微信 4.x 自带模型（原图识别，约 1 秒一次），微信 OCR 不可用时回退系统 OCR（4 倍放大）。任何一步核验不过都会中止（`CONTACT_NOT_FOUND` / `AMBIGUOUS_CONTACT` / `TARGET_VERIFY_FAILED` / `INPUT_NOT_CONFIRMED`），不会误发。微信最小化到任务栏或隐藏到托盘也不需要手动还原：视觉模式激活窗口时会自动 `ShowWindow(SW_RESTORE)`，`doctor` 会把这种状态显示为「已最小化 / 在托盘」。

候选的挑选顺序（不是“最像就点”）：

1. 先按 OCR 识别到的分区标题（最常用 / 群聊 / 联系人 / 功能 / 聊天记录 / 收藏 / 搜索网络结果）过滤，只保留会话区的行，排除搜索框回显、分区标题、聊天记录预览摘要和「搜索网络结果」下的网页建议；
2. 逐字相同的候选直接用；
3. 唯一的强候选（候选比输入多出后缀，如 `双源-ERP` → `双源-ERP/WMS开发`；或候选包含输入）自动选用；
4. 有多个相近候选时：配置了 `llm` 段就交给大模型从候选里挑一个，否则返回 `AMBIGUOUS_CONTACT`，JSON 里的 `candidates` 会列出候选；
5. 点开后用**选定候选的名字**做标题 OCR 核验，不一致就 `TARGET_VERIFY_FAILED`。

想先看“这个名字会解析到谁”而不发送：`send --visual --dry-run --to "双源-ERP" --content "占位"`（会点开会话并可能标记已读，不会粘贴或回车）。大模型决议是可选的，配置见「配置说明」的 `llm` 段；未配置时工具靠强候选与安全取消工作。

限制：

- 微信窗口必须能切到前台（被其他程序抢占时返回 `WINDOW_NOT_FOREGROUND`，中止而不是乱发）。
- 微信 OCR 不可用、只能回退系统 OCR 时，需要中文 OCR 语言组件；截图期间不要遮挡或最小化微信窗口。
- 视觉模式比 UIA 慢（每步都要截图 + OCR；微信 OCR 约 1-2 秒一条，系统 OCR 4 倍放大时通常 4-8 秒一条）。
- 想让它成为服务端队列的默认方式，在 `config.json` 里设 `"visual": true`。

### 微信 OCR 离线包（`bundle`）

让 OCR 彻底不依赖本机安装的微信：把微信自带的 `Weixin.exe`、`mmmojo_64.dll`、`wxocr.dll` 与模型复制成一个独立目录（约 55 MB）：

```bat
wechat-automation.exe bundle                    :: 默认生成到 %LOCALAPPDATA%\wechat-automation\wechat-ocr-bundle
wechat-automation.exe bundle --out D:\ocr-bundle   :: 指定目录
wechat-automation.exe bundle --force           :: 覆盖旧包
wechat-automation.exe bundle --json            :: JSON 输出
```

生成后 `ocr` 与 `--visual` 会优先用离线包；默认开启的自检会用离线包实际跑一次识别。`Weixin.exe` 只作为 OCR 子进程的宿主映像，不会启动微信本体；**发送消息仍然需要本机已登录的微信客户端**，离线包只消除 OCR 对微信安装目录的依赖。

### 三种动作的示例

```bat
:: 文本
wechat-automation.exe send --to "文件传输助手" --content "构建完成，耗时 42s" --json

:: 网络图片（由本机下载后以图片形式发送，本机需能访问该 URL）
wechat-automation.exe send --to "文件传输助手" --action sendpic --content "https://example.com/chart.png"

:: 本地图片
wechat-automation.exe send --to "文件传输助手" --action sendpic --content "D:\pics\chart.png"

:: 本地文件（建议一律用绝对路径）
wechat-automation.exe send --to "文件传输助手" --action sendfile --content "D:\reports\daily.xlsx"
```

### 输出示例

成功（`--json`，中文直出、不转义）：

```json
{"success": true, "code": "OK", "message": "消息已提交发送队列受理（当前排队 0 条），由后台异步发送", "to": "文件传输助手", "action": "sendtext"}
```

失败：

```json
{"success": false, "code": "WECHAT_WINDOW_NOT_FOUND", "message": "未找到微信窗口，请确认微信 PC 客户端已启动并登录；如使用精简版或 Ghost 系统，请先开启一次 Windows“讲述人”以激活辅助功能。", "to": "文件传输助手", "action": "sendtext"}
```

不加 `--json` 时：成功打印一行 `message`，失败打印 `发送失败: ...` 和 `错误代码: ...`。

### 退出码

| 退出码 | 含义 |
| --- | --- |
| 0 | 成功（HTTP 模式为已受理入队；直连模式为本次发送动作完成） |
| 1 | 发送失败：参数校验、目标不存在、会话核验失败、网络或 API 错误等 |
| 2 | 用法错误：缺少 `--to` / `--content`、动作非法、未知子命令 |

### 给 Agent 的使用要点

- 名称最好完整：视觉模式能自动接受「输入是候选前缀」的强候选（`双源-ERP` → `双源-ERP/WMS开发`），但仍会做标题核验；有多个相近候选时会返回 `AMBIGUOUS_CONTACT`，此时用 `--dry-run` 看候选、或改用完整名称，不要反复猜。UIA 直连模式仍然是精确匹配。
- 长文本自行分段（建议每段不超过 2000 字），并在每段前加 `【1/3】` 这类序号。
- `sendfile` 与本地 `sendpic` 一律传**绝对路径**。
- 失败的 `TARGET_VERIFY_FAILED` / `TARGET_MISMATCH_ABORT` 通常意味着界面状态不对（有弹窗、动画未结束、用户正在操作微信），先 `doctor` 再决定，不要写死重试循环。
- 群发用 HTTP 的 `to` 数组一次提交，由 `message_interval` 天然限速，比循环调用 CLI 更稳。

## HTTP API 用法

服务默认只监听 `127.0.0.1`，不对公网暴露。

### 端点

| 方法 | 路径 | 说明 |
| --- | --- | --- |
| POST | `/` | 提交一条或多条消息（加入发送队列） |
| GET | `/status` | 服务状态与队列长度 |
| GET | `/health` | 健康检查，正常时返回 `healthy` |

### POST /

请求体（JSON）：

```json
{
  "token": "config.json 里的 token",
  "action": "sendtext",
  "to": ["文件传输助手", "张三"],
  "content": "要发送的内容"
}
```

- `action`：`sendtext` | `sendpic` | `sendfile`；
- `to`：字符串数组，每个元素一条消息（N 个接收者 → `queued_count` 为 N）；
- `content`：非空字符串。

成功（200）：

```json
{"message": "消息已加入队列", "queued_count": 2, "queue_size": 2, "success": true}
```

参数错误（400）返回下列之一，校验顺序为：字段存在性 → `action` 合法性 → `to` 是数组 → `to` 非空 → `content` 非空：

| 情形 | error 文本 |
| --- | --- |
| 请求体为空或不是对象 | `请求体不能为空` |
| 缺少字段 | `缺少必需字段: <字段名>` |
| action 非法 | `不支持的操作: <给定值>` |
| to 不是数组 | `"to" 字段必须是数组` |
| to 是空数组 | `"to" 字段不能为空` |
| content 不是非空字符串 | `"content" 字段必须是非空字符串` |

token 不匹配（401）：

```json
{"error": "无效的 token", "success": false}
```

两点注意：

1. 参数校验发生在 token 校验**之前**，所以"请求体有错 + token 也错"时返回 400 而不是 401。
2. HTTP 响应里的中文会被转义成 `\uXXXX`（Flask 风格），JSON 解析后即是原文；只有 CLI 的 `--json` 才是中文直出。

### curl 示例（Git Bash / cmd）

```bash
# 健康检查
curl http://127.0.0.1:8808/health

# 读 token 并发送
TOKEN=$(grep -o '"token"[^,]*' config.json | cut -d'"' -f4)
curl -X POST http://127.0.0.1:8808/ \
  -H "Content-Type: application/json" \
  -d "{\"token\":\"$TOKEN\",\"action\":\"sendtext\",\"to\":[\"文件传输助手\"],\"content\":\"来自 HTTP 的测试\"}"
```

cmd 里引号很容易出错，建议把请求体写成文件：

```bat
echo {"token":"把token粘这里","action":"sendtext","to":["文件传输助手"],"content":"来自 HTTP 的测试"} > payload.json
curl -X POST http://127.0.0.1:8808/ -H "Content-Type: application/json" --data-binary @payload.json
```

注意 `payload.json` 必须是 UTF-8（无 BOM）：cmd 默认代码页不是 UTF-8，用 `echo` 写中文可能变成 `?`。稳妥做法是用 PowerShell 或 Python 发送。

### Windows PowerShell 的 curl 注意点

- Windows PowerShell 5.1 里的 `curl` 是 `Invoke-WebRequest` 的**别名**，不支持 `-d` / `-H` / `--data-binary`。要么显式写 `curl.exe`，要么改用原生的 `Invoke-RestMethod`。
- 用 `curl.exe -d` 把中文直接写在命令行里，会按控制台代码页编码，容易变成 `?`；用 `--data-binary @payload.json`（文件为 UTF-8 无 BOM）最稳。
- 用 `Invoke-RestMethod` 时注意编码与序列化深度：

```powershell
$token = (Get-Content .\config.json -Raw -Encoding UTF8 | ConvertFrom-Json).token
$body  = @{ token = $token; action = "sendtext"; to = @("文件传输助手"); content = "来自 PowerShell 的测试" } | ConvertTo-Json -Depth 5
$bytes = [System.Text.Encoding]::UTF8.GetBytes($body)
Invoke-RestMethod -Uri "http://127.0.0.1:8808/" -Method Post -ContentType "application/json; charset=utf-8" -Body $bytes
```

- `ConvertTo-Json` 默认 `-Depth 2`，嵌套对象或数组会被截断成字符串，请显式加 `-Depth 5`。

### /status 与 /health

```json
GET /status → {"queue_size": 0, "status": "running"}
GET /health → {"status": "healthy"}
```

## 配置说明

配置文件查找顺序（先找到的先用）：

1. 环境变量 `WECHAT_AUTOMATION_CONFIG` 指向的路径；
2. 可执行文件所在目录的 `config.json`；
3. 从可执行文件目录向上最多三级的父目录中的 `config.json`（正好覆盖 `target\release` → 仓库根目录）；
4. 当前工作目录的 `config.json`（最后兜底）。

`run.bat` 会先 `cd /d` 到仓库根再启动，所以首次自动生成的配置就在仓库根；从别处直接用 `target\release\wechat-automation.exe` 启动时，也会靠第 2、3 步找到仓库根的那份配置。日志文件写在**实际加载的那份配置**旁边。

| 键 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `token` | string | `""` | HTTP 鉴权 token；`serve` / `init` 首次生成时随机 32 位十六进制 |
| `host` | string | `127.0.0.1` | 监听地址，建议保持本机回环 |
| `port` | number | `8808` | 监听端口（越界会自动回落 8808） |
| `message_interval` | number | `1` | 队列中两条消息之间的间隔秒数，避免发送过快触发风控 |
| `lock_mouse_during_send` | bool | `false` | 发送期间锁定鼠标，避免人手移动导致点错 |
| `visual` | bool | `false` | 队列默认走视觉兜底（截图 + OCR）而不是 UI Automation；`send --visual` 可临时覆盖 |
| `ocr_engine` | string | `auto` | OCR 引擎：`auto`（微信 4.x 内置 OCR 优先，失败回退系统）、`wechat`、`system` |
| `llm.base_url` | string | `""` | 可选。OpenAI 兼容接口地址，例如 `http://127.0.0.1:3425/v1`；和 `llm.model` 同时配置才启用大模型决策 |
| `llm.api_key` | string | `""` | 可选。会以 `Authorization: Bearer ...` 发送；本机网关一般不需要 |
| `llm.model` | string | `""` | 可选。模型名 |
| `llm.timeout` | int | `20` | 大模型请求超时（秒） |
| `ocr_scale` | number | 随引擎 | 视觉模式 OCR 前的放大倍数（1-6）。不配置时微信引擎 1、系统引擎 4；配置后对所有引擎生效 |
| `log_level` | string | `INFO` | 日志级别 |
| `log_file` | string | `wechat_automation.log` | 日志文件名（相对路径相对配置文件所在目录） |
| `monitor_interval` | number | `0` | `monitor` 的检测间隔秒数；0 表示不启用 |
| `monitor_max_retries` | number | `3` | 连续检测失败达到该次数后推送通知 |
| `wpush.apikey` | string | `""` | WPush 手机推送的 apikey，留空则不推送 |
| `wpush.title` | string | `微信监控通知` | 推送标题 |
| `wpush.content` | string | `微信可能已掉线。` | 推送内容 |

完整示例（与 `config.json.example` 一致）：

```json
{
  "token": "your-token-here",
  "host": "127.0.0.1",
  "port": 8808,
  "message_interval": 1,
  "lock_mouse_during_send": false,
  "visual": false,
  "ocr_engine": "auto",
  "llm": {
    "base_url": "",
    "api_key": "",
    "model": "",
    "timeout": 20
  },
  "log_level": "INFO",
  "log_file": "wechat_automation.log",
  "monitor_interval": 0,
  "monitor_max_retries": 3,
  "wpush": {
    "apikey": "your-wpush-apikey",
    "title": "微信掉线告警",
    "content": "微信客户端窗口已丢失，请检查。"
  }
}
```

## 安全机制

- **按关系而非“最像”匹配**：UIA 直连模式只接受完全一致的昵称 / 备注名 / 群名；视觉模式先分区过滤再按「逐字 → 唯一强候选（前缀/包含）→ 大模型 / 安全取消」决策，搜索框回显、聊天记录预览和网页建议永远不作为候选。
- **三重核验**：定位会话 → 点击进入 → 读取当前会话标题并与目标比对，不一致立即 `TARGET_VERIFY_FAILED` / `TARGET_MISMATCH_ABORT`。
- **发送前复核**：粘贴内容与按回车之间会再确认一次当前会话，避免动画或异步加载导致发错群。
- **失败即中止**：任何一步失败都不会"尽力而为"，宁可这条消息没发出去。
- **鼠标锁定**：`lock_mouse_during_send` 打开后，发送期间把光标固定在目标位置，避免人手移动导致点错。
- **只监听回环**：默认 `127.0.0.1`，token 是唯一凭据；不要改成 `0.0.0.0` 除非你清楚风险。
- **不碰数据**：不注入进程、不读写微信数据库、不实现聊天协议，全部通过官方 UI 层操作。

## 错误代码表

| 代码 | 含义 | 排查方向 |
| --- | --- | --- |
| `OK` | 成功 | — |
| `WECHAT_WINDOW_NOT_FOUND` | 找不到微信主窗口 | 微信是否启动并登录；UI Automation 是否可用（`doctor counts`）；精简系统先开一次「讲述人」 |
| `SEARCH_BOX_NOT_FOUND` | 找不到搜索框 | 微信版本差异；用 `doctor` 查看控件树 |
| `CONTACT_NOT_FOUND` | 搜索结果里没有匹配的会话 | 名称与微信显示不一致；先手动搜索确认 |
| `AMBIGUOUS_CONTACT` | 匹配到多个相近会话，无法确定发给谁 | 输入补全成完整名称重试，或配置 `llm` 段让大模型判断；JSON 的 `candidates` 列出候选 |
| `LLM_DECISION_FAILED` | 候选有歧义，大模型调用失败 | 网关不可达 / key 不对 / 返回格式异常；可先用 `candidates` 人工判断 |
| `CONTACT_SEARCH_ERROR` | 搜索联系人时内部异常（面板崩溃等） | 重试一次；若反复出现，用 `doctor` 看控件树并查日志 |
| `SESSION_NOT_FOUND` | 当前可见的会话列表里没有该联系人 | 会自动回退到搜索框；也可先把目标会话留在列表首屏 |
| `SESSION_VERIFY_FAILED` | 从会话列表选中后核对失败 | 界面卡顿或存在同名会话，重试或手动确认 |
| `SESSION_ACTIVATE_ERROR` | 从会话列表激活时发生内部异常 | 重试；反复失败改用搜索方式（把列表滚走该会话） |
| `TARGET_VERIFY_FAILED` | 进入会话后标题与目标不一致 | 界面卡顿或存在同名会话，重试一次或手动确认 |
| `TARGET_MISMATCH_ABORT` | 发送前复核发现会话被切走 | 不要在发送期间操作微信；关闭聊天窗口动画后重试 |
| `CHAT_INPUT_NOT_FOUND` | 找不到输入框 | 会话未真正打开；微信版本差异 |
| `VISUAL_UNAVAILABLE` | 视觉模式不可用 | 无法绑定微信窗口（被最小化 / 前台切换失败）或 OCR 初始化失败；先跑 `doctor` 看 OCR 引擎与窗口状态 |
| `WINDOW_NOT_FOREGROUND` | 微信窗口不在前台 | 有人同时操作电脑或前台被抢走；视觉模式宁可中止 |
| `OCR_UNAVAILABLE` | OCR 不可用 | 微信内置 OCR 启动失败且系统 OCR 也不可用（例如未安装中文 OCR 语言组件） |
| `INPUT_NOT_CONFIRMED` | 输入框内容核验失败 | 粘贴后 OCR 没读到预期文字（输入法 / 焦点问题），未发送 |
| `CLIPBOARD_TEXT_FAILED` | 写剪贴板失败 | 剪贴板被其它程序占用，重试 |
| `IMAGE_DOWNLOAD_FAILED` | 图片 URL 下载失败 | 本机网络 / 代理问题；改发本地图片 |
| `IMAGE_URL_NOT_IMAGE` | URL 返回的不是图片（content-type 是 text/ 或 application/json） | 确认链接直链可访问、不是网页；改发本地图片 |
| `IMAGE_CLIPBOARD_FAILED` | 图片写入剪贴板失败 | 图片格式或体积问题；重试 |
| `LOCAL_FILE_NOT_FOUND` | 本地文件不存在 | 用绝对路径，确认路径与权限 |
| `LOCAL_FILE_INVALID` | 路径存在但不是文件（例如目录） | 改为具体文件；目录不支持发送 |
| `FILE_CLIPBOARD_FAILED` | 文件写入剪贴板失败 | 文件被占用或过大，重试 |
| `API_ERROR` | 服务返回 `success: false` | 看返回的 error 文本，按 400 / 401 排查 |
| `API_REQUEST_FAILED` | 连不上本地服务 | 服务是否启动；host / port 是否正确 |
| `NO_CONFIG` | 需要 API 模式但读不到配置 | 先执行 `init` 或用 `serve` 生成 `config.json` |
| `NO_TOKEN` | 配置里没有 token | 在 `config.json` 里填 token，或加 `--no-api` |
| `CLI_EXCEPTION` | CLI 内部异常 | 查日志 `wechat_automation.log`，反馈 issue |

## 常见问题排查

### 1. 找不到微信窗口 / 控件

```bat
wechat-automation.exe doctor
wechat-automation.exe doctor windows
wechat-automation.exe doctor counts
wechat-automation.exe doctor wx 4 400
wechat-automation.exe doctor win "微信" 4 200
```

`doctor` 是只读的，不会点任何东西。如果 `doctor counts` 显示每个微信窗口只有 2 个后代节点（`Weixin`、`MMUIRenderSubWindowHW`），说明该机器的微信（已知 4.2.0.53）暴露了空 UI Automation 树：先开启一次 Windows「讲述人」（设置 → 辅助功能 → 讲述人 → 打开再关闭）以激活辅助功能，再重试。

### 2. 微信版本差异

| 目标 | 微信 4.x | 微信 3.x（回退） |
| --- | --- | --- |
| 主窗口类名 | `mmui::MainWindow` | `WeChatMainWndForPC`（或窗口名「微信」） |
| 输入框 | `mmui::ChatInputField`，AutomationId `chat_input_field` | Name「输入」 |
| 会话项 | `mmui::ChatSessionCell` | — |
| 搜索框 | `mmui::XValidatorTextEdit`，Name「搜索」 | 输入后回车确认 |

程序按 `mmui::MainWindow` → `WeChatMainWndForPC` → 窗口名「微信」的顺序查找，4.x 优先。

### 3. 端口被占用

```bat
netstat -ano | findstr :8808
tasklist | findstr <上面的 PID>
```

换端口：改 `config.json` 的 `port`，或用 `wechat-automation.exe init --force --port 9000` 重新生成（注意会重置 token）。

### 4. token 错误（HTTP 401）

- 确认请求体里的 `token` 与**实际被加载的** `config.json` 一致。配置有 4 个查找位置，容易出现"改了一份、用的是另一份"。
- 用 `WECHAT_AUTOMATION_CONFIG` 显式指定配置路径，排除歧义。
- `serve` 首次启动会把 token 打印到控制台，也可以直接查看 `config.json`。

### 5. 监控掉线通知

`monitor` 需要 `monitor_interval > 0` 才会循环检测：

```json
{
  "monitor_interval": 30,
  "monitor_max_retries": 3,
  "wpush": { "apikey": "你的apikey", "title": "微信监控通知", "content": "微信可能已掉线。" }
}
```

连续失败超过 `monitor_max_retries` 次后会 POST `https://api.wpush.cn/api/v1/send`（10 秒超时）。`apikey` 留空或仍为示例值（`your-wpush-apikey` / `你的apikey`）时不推送，只写日志。

```bat
wechat-automation.exe monitor
```

### 6. 中文乱码

- 控制台：先执行 `chcp 65001`（`run.bat` 已内置）。
- `config.json` 建议保存为 UTF-8（带 BOM 也能解析，程序会自动剥离）；`payload.json` 等 HTTP 请求体请用 UTF-8 无 BOM。
- HTTP 响应里的中文是 `\uXXXX` 转义，属正常现象，JSON 解码后即为原文。

### 7. 发送期间不想被鼠标干扰

- `--lock-mouse` 在单次发送时强制锁定鼠标；配置里 `lock_mouse_during_send: true` 全局生效。
- 发送期间请不要操作微信窗口，否则可能触发 `TARGET_MISMATCH_ABORT`。

### 8. 微信 4.x 的 UIA 树为空（搜索不到任何控件）

先确认：

```bat
wechat-automation.exe doctor counts
wechat-automation.exe doctor
```

如果每个微信窗口只有 2 个后代（`Weixin`、`MMUIRenderSubWindowHW`），说明该账号拿不到 UIA 树，这是微信 4.x 的行为，不是本工具的问题。两条路：

1. 用视觉兜底：`send --visual ...`，或把 `config.json` 的 `visual` 设为 `true` 让服务端队列也走视觉模式；
2. 换一个曾经开启过无障碍 / 讲述人的微信号登录。

视觉模式排障用 `ocr --window --lines` 看 OCR 把每个字识别成了什么、坐标在哪；`ocr --engine system` 可对比系统 OCR 的结果，`ocr --engine wechat` 对比微信 OCR 的结果。`doctor` 会打印 OCR 引擎配置、默认识别语言与默认放大倍数。若想让 OCR 脱离本机微信，先跑一次 `bundle`，再用 `doctor` 确认「来源 离线包」。

## 目录结构

```text
wechat-automation/
├─ SKILL.md                  本技能文档
├─ install.ps1               一键安装脚本（构建 + 配置 + 安装技能）
├─ run.bat                   一条命令：构建（如需）+ 启动服务
├─ config.json               运行时配置（首次启动自动生成，勿提交）
├─ config.json.example       配置模板
├─ README.md                 项目说明
├─ docs/
│  └─ PORTING.md             Python -> Rust 移植对照与实现细节
├─ src/
│  ├─ main.rs                子命令分发
│  ├─ cli.rs                 命令行发送
│  ├─ app.rs                 HTTP API 应用与参数校验
│  ├─ http_server.rs         极简 HTTP 服务器
│  ├─ queue.rs               消息队列 + 后台 worker
│  ├─ config.rs              配置加载
│  ├─ monitor.rs             掉线监控
│  ├─ doctor.rs              只读诊断
│  ├─ wechat.rs              微信控制器：找窗口 / 搜索 / 发送 / 核验
│  ├─ uia.rs / uia_gen.rs    IUIAutomation COM 封装与生成常量
│  ├─ clipboard.rs           剪贴板读写（文本 / DIB / 文件）
│  ├─ image.rs               GDI+ 图片解码、纯 Rust PNG 编码、下载缓存
│  ├─ capture.rs             BitBlt 截图（屏幕 / 窗口区域）
│  ├─ winrt.rs               手写 WinRT ABI（HSTRING / RoGetActivationFactory）
│  ├─ pb.rs                  protobuf lite（wxocr 的 mojo 消息编解码）
│  ├─ ocr.rs                 OCR 引擎调度（微信内置优先，系统 OCR 回退）
│  ├─ wxocr.rs               微信 4.x 内置 OCR（mmmojo IPC + 插件发现）
│  ├─ bundle.rs              微信 OCR 离线包生成（bundle 子命令）
│  ├─ visual.rs              视觉兜底：截图 + OCR 的搜索 / 核验 / 发送
│  ├─ keys.rs                SendKeys 记号解释器 + SendInput
│  ├─ http_client.rs         HTTP 客户端（调本地 API / WPush）
│  ├─ json.rs                极简 JSON 序列化与解析
│  ├─ log.rs                 日志
│  └─ util.rs / win.rs / md5.rs / bootstrap.rs
└─ target/
   └─ release/
      └─ wechat-automation.exe
```
