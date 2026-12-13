# wechat-automation（Rust 重写版）

微信 PC 端（Windows）发消息自动化服务：HTTP API + 命令行发送 + 离线守护 + UI Automation 驱动。

本项目是 [LAVARONG/wechat-automation-api](https://github.com/LAVARONG/wechat-automation-api) 的**零依赖 Rust 重写**。接口、结果码、重试节奏和中文提示都按 Python 原版一比一实现，换的是底层实现：不再需要 Python 运行时，也不需要任何第三方 crate。

## 特性

- **单文件可执行**：`target\release\wechat-automation.exe`，拷到目标机器就能跑，不需要 Python、不需要 .NET。
- **一条命令跑起来**：`run.bat`（自动 `cargo build --release --offline` 后启动 `serve`）或 `cargo run --release -- serve`。首次启动自动生成 `config.json` 并打印随机 token，不需要手工复制模板。
- **一个二进制七种用法**：`serve`（HTTP 服务）、`send`（命令行发送）、`monitor`（离线守护）、`doctor`（环境诊断）、`ocr`（微信内置 / 系统中文 OCR 识别，视觉模式调参用）、`bundle`（生成微信 OCR 离线包，之后不再依赖本机微信）、`init`（生成配置）。
- **后台队列按序发送**：文本 / 图片 / 文件，两条消息之间留 `message_interval` 秒。连续发给同一个人时沿用“上一个会话还在，就跳过重新搜索”的策略，响应很快。
- **防串群三重核验**：聊天输入框 Name、聊天区顶部标题、会话列表项选中态，任一命中才算进入正确会话；发送前再核验一次，不一致直接终止。
- **视觉兜底模式**：微信 4.x 在部分账号上把 UI Automation 树关掉（实测 4.2.0.53 只暴露 2 个后代控件，原版只能报错）。加 `--visual` 或在 `config.json` 里设 `"visual": true` 后改用「截图 + 中文 OCR」定位会话、核验标题、核验输入内容，仍然不会误发。OCR 优先用微信 4.x 自带的 wxocr 模型（零下载、原生精度），还可用 `bundle` 子命令把这些文件打包成离线包，之后 OCR 完全不依赖本机微信；不可用时回退 Windows 系统 OCR。搜索候选按 OCR 分区过滤后再按「逐字 → 唯一强候选（前缀/包含）→ 可选大模型决策 / 安全取消」选择，名字不完整（如 `双源-ERP` 对应 `双源-ERP/WMS开发`）也能安全定位；`--dry-run` 可以先预演“这个名字会解析到谁”而不发送。
- **没有构建脚本**：无 `build.rs`、无 vendored C、无需联网，`cargo build --offline` 可用。

## 零依赖说明

`Cargo.toml` 的 `[dependencies]` 是空的，整个 crate 只用 `std`，其余全部手写：

| 能力 | 实现位置 | 说明 |
| --- | --- | --- |
| Win32 调用 | `src/win.rs` | 手写 `extern "system"` 声明，链接 user32 / kernel32 / ole32 / oleaut32 / ws2_32 / winhttp / gdiplus |
| UI Automation | `src/uia.rs`、`src/uia_gen.rs` | 手写 COM vtable 绑定 `IUIAutomation`（按 `UIAutomationClient.h` 生成常量与接口布局） |
| JSON | `src/json.rs` | 手写解析与序列化（键名排序、`, ` / `: ` 分隔，与 `json.dumps` 默认格式一致） |
| HTTP 服务端 | `src/http_server.rs` | Winsock TCP，一连接一线程，支持 `Content-Length` 与 chunked 请求体 |
| HTTP 客户端 | `src/http_client.rs` | WinHTTP，用于下载图片和 WPush 通知 |
| 图片 | `src/image.rs` | GDI+ 解码、纯 Rust PNG 编码（stored deflate），统一转 PNG |
| 截图 | `src/capture.rs` | `BitBlt` + `GetDIBits` 抓屏幕 / 窗口区域，得到 BGRA 位图 |
| 中文 OCR | `src/ocr.rs`、`src/wxocr.rs`、`src/pb.rs`、`src/winrt.rs` | 微信 4.x 内置 OCR（手写 mmmojo IPC + protobuf）优先，回退系统 `Windows.Media.Ocr`（手写 WinRT ABI）；不下载模型、不依赖网络 |
| OCR 离线包 | `src/bundle.rs` | 把微信自带的 `Weixin.exe`、`mmmojo_64.dll`、`wxocr.dll` 与模型复制成独立目录（`bundle` 子命令生成）；OCR 只读这个目录，不再需要本机安装微信 |
| 视觉驱动 | `src/visual.rs` | 截图 → OCR → 点击 / 粘贴；UIA 树为空时的兜底路径 |
| 剪贴板 | `src/clipboard.rs` | `CF_UNICODETEXT` / `CF_DIB` / `CF_HDROP` |
| 键鼠 | `src/keys.rs` | SendKeys 记号解释器 + `SendInput`（普通字符用 `KEYEVENTF_UNICODE`） |
| MD5 | `src/md5.rs` | 图片缓存文件名 |

## 环境要求

- Windows 10 / 11 x64
- Rust 1.70+（**仅从源码构建时需要**；直接用技能目录自带的预编译 `skills\wechat-automation\bin\wechat-automation.exe` 不需要 Rust，也不需要 VC++ 运行库）
- 微信 PC 客户端 4.x（3.x 有回退路径，见下文）
- 已登录的微信桌面客户端（发送动作发生在真实客户端上）
- 视觉兜底模式（`--visual`）优先用**微信 4.x 自带的 OCR**：直接从微信安装目录与 `%APPDATA%\Tencent\xwechat\XPlugin\plugins\WeChatOcr` 发现 `mmmojo.dll`、`wxocr.dll` 和模型，不需要下载任何东西。微信 OCR 不可用时自动回退系统 `Windows.Media.Ocr`，这时需要系统安装「中文(简体)」的 OCR 语言组件（Windows 10/11 中文系统一般自带；可在「设置 → 时间和语言 → 语言和区域 → 中文(简体) → 语言选项 → 可选功能」里添加「光学字符识别」）。`wechat-automation doctor` 会打印当前生效的 OCR 引擎与语言。
- 想让 OCR 彻底不依赖本机微信：先在有微信的机器上执行一次 `wechat-automation.exe bundle`（默认生成到 `%LOCALAPPDATA%\wechat-automation\wechat-ocr-bundle`，约 55 MB），之后 `ocr` / `--visual` 会优先使用这个离线包；把整个目录拷到别的机器，再用 `--out` 生成到对应位置或设置环境变量 `WECHAT_AUTOMATION_OCR_BUNDLE` 指向它即可。发送消息仍然需要本机登录的微信客户端，离线包只解决 OCR。

## 构建

```bat
cargo build --release
```

产物：`target\release\wechat-automation.exe`。`.cargo\config.toml` 里开了 `+crt-static`，静态链接 CRT，拷到没装 VC++ 运行库的机器也能直接跑。

仓库同时提交了一份用同样配置编译的预编译版本：`skills\wechat-automation\bin\wechat-automation.exe`（约 1.7 MB）。`npx skills add` 会把它随技能一起拷走，所以**没装 Rust 的机器装完技能就能用**。

开发时也可以直接 `cargo run --release -- serve`（默认子命令就是 `serve`，会先自动生成配置）。首次在目标机器上部署，建议先跑一次 `doctor` 确认本机 UI Automation 正常。

## 安装

在仓库根目录执行：

```powershell
powershell -ExecutionPolicy Bypass -File .\install.ps1
```

可选参数：

| 参数 | 作用 |
| --- | --- |
| `-SkipBuild` | 跳过 `cargo build --release --offline`，直接用已有的 exe |
| `-Port 9000` | 首次生成 `config.json` 时使用的端口（默认 8808） |
| `-Bundle` | 生成微信 OCR 离线包（OCR 不再依赖本机安装的微信） |
| `-Global` | 全局安装：复制 exe 与配置到 `%LOCALAPPDATA%\wechat-automation`，并加入用户 PATH |
| `-NoSkill` | 不把 `skills\wechat-automation` 装到 `%USERPROFILE%\.agents\skills\wechat-automation` |

`install.ps1 -Global` 之后的全局布局：

| 项目 | 位置 |
| --- | --- |
| 可执行文件 | `%LOCALAPPDATA%\wechat-automation\wechat-automation.exe`（新开终端后可直接用 `wechat-automation`） |
| 配置 | `%LOCALAPPDATA%\wechat-automation\config.json`（程序优先读 exe 同目录的配置） |
| OCR 离线包 | `%LOCALAPPDATA%\wechat-automation\wechat-ocr-bundle\`（由 `bundle` 或 `-Bundle` 生成） |
| 技能 | `%USERPROFILE%\.agents\skills\wechat-automation\`（整目录：`SKILL.md` + `scripts\`） |
| 技能脚本 | `%USERPROFILE%\.agents\skills\wechat-automation\scripts\wechat.ps1`（`-NoSkill` 时跳过） |
| 预编译 exe | `skills\wechat-automation\bin\wechat-automation.exe`（技能目录自带，`npx skills add` 也会拷走；没装 Rust 也能用） |

全局安装后，可以在任意目录直接运行：

```bat
wechat-automation.exe doctor
wechat-automation.exe send --to "文件传输助手" --content "安装完成" --json
```

### 作为技能安装（npx skills）

技能在 `skills/wechat-automation/` 里（`SKILL.md` + `scripts/wechat.ps1` + 预编译 `bin/wechat-automation.exe`），[skills](https://github.com/vercel-labs/skills) CLI 会把它识别为**一个**安装单元，装技能不用先构建、也不会把整个 Rust 仓库塞进技能目录：

```bat
:: 先看看仓库里有哪些技能
npx skills add liuhuapiaoyuan/wechat-automation --list

:: 全局安装（复制到 ~/.agents/skills/wechat-automation，并链接到各 agent 目录）
npx skills add liuhuapiaoyuan/wechat-automation -g -y --copy

:: 或者在本项目里装（从技能目录装，避免仓库里 .tmp\ 等参考目录的旧 SKILL.md 参与扫描）
npx skills add .\skills\wechat-automation -y
```

装好的目录里是 `SKILL.md`、`scripts/wechat.ps1` 和 `bin/wechat-automation.exe`（技能目录即安装边界，整个目录约 1.8 MB）。脚本会**优先**用 `bin\` 里的预编译 exe，所以装完就能直接跑：

> ⚠️ 本地安装**一定要指定 `skills\wechat-automation`**（或直接从 GitHub 装）。不要在仓库根目录执行 `npx skills add .`：根目录会扫描到 `.tmp\` 等未跟踪的临时目录，里面的旧 `SKILL.md` 会把整个仓库（含源码、探针脚本、截图）当成“技能”装走，实测能装出 1 GB 以上。

```powershell
~\.agents\skills\wechat-automation\scripts\wechat.ps1 status
```

不需要 Rust 工具链，也不需要预先把 exe 放进 `PATH`；只有在 `bin\` 缺失时才会回退到 `target\release`、`%LOCALAPPDATA%\wechat-automation` 和 `PATH`。

技能里描述的是 `wechat-automation` 的用法；真正发送仍需要本机登录的微信客户端（读本地库、发送动作都发生在本机真实客户端上）。

### 升级 / 确认版本

`wechat-automation version`（或 `--version`、脚本 `wechat.ps1 version`）打印当前版本，升级前后各跑一次即可确认：

```powershell
wechat-automation version        # wechat-automation 0.1.2
```

按当初的安装方式升级（三选一）：

| 当初怎么装的 | 升级办法 |
| --- | --- |
| `npx skills add …` | `npx skills update wechat-automation -g -y`；或重跑 `npx skills add liuhuapiaoyuan/wechat-automation -g -y --copy`。MCP 客户端要重启（重新加载 server 进程）才会用上新 exe |
| 只下载了 Release 的 exe | 覆盖同一个文件即可：`Invoke-WebRequest https://github.com/liuhuapiaoyuan/wechat-automation/releases/latest/download/wechat-automation-windows-x64.exe -OutFile "$env:LOCALAPPDATA\wechat-automation\wechat-automation.exe"`（技能目录用户改 `~/.agents/skills/wechat-automation/bin/` 下的同名文件） |
| 克隆了仓库 | `git pull` 后 `.\install.ps1`；没装 Rust 就 `.\install.ps1 -SkipBuild`，直接用仓库内置的预编译 exe |

> 0.1.2 之前没有 `version` 子命令：先用 `Get-Item wechat-automation.exe | Select LastWriteTime` 粗看新旧，升级后再用 `version` 确认。

### Agent 快速用法（MCP 工具 / 一行式脚本）

宿主支持 MCP 时，把 `wechat-automation.exe mcp` 注册为 stdio 服务器即可直接调用 10 个 `wechat_*` 工具（读未读、读记录、搜索联系人、发文本/图片/文件、窗口截图）。没有 MCP 时用仓库自带的脚本，输出 JSON、退出码 0/1：

```powershell
.\skills\wechat-automation\scripts\wechat.ps1 status                    # 看窗口 / UIA / 视觉 / 本地库状态
.\skills\wechat-automation\scripts\wechat.ps1 unread -Limit 10          # 谁找我（不标记已读）
.\skills\wechat-automation\scripts\wechat.ps1 read "张三" -Limit 30     # 最近 30 条
.\skills\wechat-automation\scripts\wechat.ps1 send "张三" "收到" -DryRun # 只核验对象，不发送
.\skills\wechat-automation\scripts\wechat.ps1 screenshot "张三"          # 截图交给宿主看图定位（不给 MCP 时）
```

脚本自动在「仓库 `target\release` → `%LOCALAPPDATA%\wechat-automation` → `PATH`」里挑选带 `mcp` 子命令的 exe，旧版可执行文件会被跳过。

GitHub 仓库：<https://github.com/liuhuapiaoyuan/wechat-automation>

## 一条命令启动

```bat
run.bat
```

或等价地：

```bat
cargo run --release -- serve
```

两种方式都是：构建（如需要）→ 检查 `config.json`（缺失时自动生成并打印 token）→ 启动 HTTP 服务。不想用批处理脚本、也不想带 `cargo` 时，直接运行已构建的 `target\release\wechat-automation.exe` 即可，它同样会自动生成配置。

## 快速开始

```bat
:: 一条命令：构建 + 生成配置（首次）+ 启动
run.bat

:: 或者手动控制：先生成配置，再启动
target\release\wechat-automation.exe init
target\release\wechat-automation.exe serve
```

`init` 会写入随机 32 位十六进制 token 并打印出来；服务启动时如果发现没有配置文件，也会自动做同样的事。

另开一个窗口验证：

```bat
curl http://127.0.0.1:8808/health
curl -X POST http://127.0.0.1:8808/ -H "Content-Type: application/json" -d @payload.json
```

`payload.json` 内容见下面的 [HTTP API](#http-api) 一节。也可以在仓库根目录双击 `run.bat`：它会设置 UTF-8 代码页，缺少 release 产物时自动构建，然后以 `serve` 启动。

## 运行

### mcp：MCP 服务器（stdio）

```powershell
.\target\release\wechat-automation.exe mcp
```

给 MCP 客户端用：发送文本/图片/文件、列出会话、拉取未读、搜联系人、只读提取本地库密钥。见 [MCP Server（发送 + 未读）](#mcp-server发送--未读)。

### keys：只读提取本地库密钥

```powershell
.\target\release\wechat-automation.exe keys --json
```

只读扫描本机已登录的 `Weixin.exe` 进程内存，找出 26 个加密库的 `enc_key`，写入 `%LOCALAPPDATA%\wechat-automation\db_keys.json`。返回 `{matched,total,pids,elapsed_ms,keys_file}`，**不输出密钥内容**。读消息工具在没有密钥文件时会自动调用同一逻辑。

### serve：HTTP API 服务（默认子命令）

```bat
wechat-automation.exe
wechat-automation.exe serve
```

监听 `config.json` 里的 `host` / `port`（默认 `127.0.0.1:8808`）。请求进来后消息只入队，由后台线程逐条发送，间隔 `message_interval` 秒。若 `monitor_interval > 0`，`serve` 会以 `monitor` 子命令拉起自身作为守护进程，不需要另外开窗口。

### init：生成配置

```bat
wechat-automation.exe init                 :: 生成 config.json（随机 token）
wechat-automation.exe init --port 9000     :: 指定端口
wechat-automation.exe init --force         :: 覆盖已有配置（token 会变）
wechat-automation.exe init --path D:\cfg\config.json
```

默认写到“仓库根目录”（当前目录有 `Cargo.toml` / `run.bat` / `config.json.example` 时），否则写到可执行文件目录。已有的配置文件不会被静默覆盖：不加 `--force` 时只打印当前 token 和修改提示。

### send：命令行发送

```bat
wechat-automation.exe send --to "文件传输助手" --content "hello"
wechat-automation.exe send --to "文件传输助手" --content "D:\pics\demo.png" --action sendpic
wechat-automation.exe send --to "文件传输助手" --content "D:\docs\demo.pdf" --action sendfile
wechat-automation.exe send --to "文件传输助手" --content "hello" --json
```

| 参数 | 说明 |
| --- | --- |
| `--to` | 必填。联系人或群名称，必须和微信里显示的一致 |
| `--content` | 必填。文本内容；`sendpic` / `sendfile` 时是本地路径或 URL |
| `--action` | `sendtext`（默认） / `sendpic` / `sendfile` |
| `--json` | 以 JSON 输出结果，便于脚本调用：`{"code":"OK","message":"...","success":true}`；失败时 `success=false`，`code` 见[错误代码表](#常见错误代码表) |
| `--api` / `--no-api` | 强制走 HTTP API / 强制直连 UIA |
| `--lock-mouse` / `--no-lock-mouse` | 覆盖配置里的 `lock_mouse_during_send` |
| `--visual` | 跳过 UI Automation，用「截图 + 中文 OCR」定位并发送（默认微信内置 OCR，回退系统 OCR；微信 4.x 空 UIA 树时使用） |
| `--dry-run` | 只搜索、点开会话并核验标题，不粘贴也不回车。用来确认「名字会解析到谁」，适合真实工作群 |

不指定 `--api` / `--no-api` 时是自动模式：找到一个带 `token` 的配置文件，且 `GET /health` 在 1 秒内返回 healthy，就把消息 POST 给本地服务入队；否则直接通过 UIA 发送（CLI 直连模式）。

加 `--visual` 时完全绕开 UI Automation：把微信窗口切到前台 → `Ctrl+F` → 粘贴名称 → 截图 + OCR 找搜索结果 → 点击 → OCR 核验顶部会话标题 → 粘贴内容 → OCR 核验输入框里确有内容 → 回车发送。OCR 默认走微信 4.x 自带模型（原图识别，快且准），微信 OCR 不可用时自动回退系统 OCR（4 倍放大）。每一步都有日志，任何一步核验不过就中止，不会把内容发到错误会话。适合微信 4.x 空 UIA 树的环境（见下文实测记录）。微信窗口最小化到任务栏或隐藏到托盘时不用手动打开：视觉模式会先 `ShowWindow` 还原窗口再截图，`doctor` 也会提示「已最小化 / 在托盘」而不是打印最小化窗口 `-32000` 的占位坐标。

搜索结果不是按“最像就点”处理的，而是先按 OCR 的分区标题（最常用 / 群聊 / 联系人 / 功能 / 聊天记录 / 收藏 / 搜索网络结果）分区，只保留会话区的行，排除搜索框回显、分区标题、聊天记录预览和「搜索网络结果」网页建议，再按名称关系打分：

- 逐字相同 → 直接用；
- 候选比输入多出后缀（如输入 `双源-ERP`、候选 `双源-ERP/WMS开发`）、或候选包含输入 → 唯一的强候选时自动选用（日志会写明“前缀/包含”）；
- 有多个相近候选、无法确定 → 若配置了 `llm` 段（OpenAI 兼容接口），把候选交给大模型挑一个；没配置或大模型也说不准就返回 `AMBIGUOUS_CONTACT` 安全取消，并把候选列表写进 `--json` 输出（`candidates` 字段）供调用方重试；
- 无论走了哪条路，点开后仍会用**选定候选的名字**做聊天标题 OCR 核验，不一致照样中止。

想先看“这个名字会解析到谁”而不发送，用 `--dry-run`（会真的点开会话，但不粘贴、不回车）：`wechat-automation.exe send --visual --dry-run --to "双源-ERP" --content "占位"`。

### monitor：离线守护

```bat
wechat-automation.exe monitor
```

每 `monitor_interval` 秒检查一次微信窗口是否仍然存在。连续 `monitor_max_retries` 次失败后，向 WPush 推送告警：`POST https://api.wpush.cn/api/v1/send`，请求体使用配置 `wpush` 段的 `apikey` / `title` / `content`。`monitor_interval` 为 `0` 表示不启用。

### doctor：环境诊断（新增子命令）

```bat
wechat-automation.exe doctor                  :: 环境概览、UIA 根元素、顶层窗口
wechat-automation.exe doctor windows          :: 顶层窗口列表
wechat-automation.exe doctor counts           :: 每个顶层窗口的原生后代数量
wechat-automation.exe doctor wx 6 800         :: 输出微信窗口的 UIA 子树（深度 6 / 节点上限 800）
wechat-automation.exe doctor win 微信 4 200   :: 按名称或类名子串定位窗口，再输出子树（深度 4 / 上限 200）
```

`doctor` 只读：不点击、不输入、不改变微信状态，可以随时在出问题的机器上跑。UI 自动化找不到控件时，先看它。

### ocr：视觉识别与排障（新增子命令）

```bat
wechat-automation.exe ocr                     :: 识别整个微信窗口文字，打印屏幕坐标
wechat-automation.exe ocr --lines             :: 同时打印每个词的坐标（调视觉参数用）
wechat-automation.exe ocr --region 0,94,373,800   :: 只识别窗口内某块区域（x,y,w,h，窗口内像素）
wechat-automation.exe ocr --image shot.png --scale 3   :: 识别本地图片
wechat-automation.exe ocr --window --json     :: JSON 输出，便于脚本处理
wechat-automation.exe ocr --engine system     :: 强制用 Windows 系统 OCR（默认 auto：微信优先）
wechat-automation.exe ocr --engine wechat --lines   :: 强制用微信内置 OCR（原图识别，不放大）
```

`--engine` 可选 `auto`（默认，优先微信 4.x 内置 OCR，失败回退系统 OCR）、`wechat`、`system`。`--scale` 不指定时按引擎取默认值：微信 OCR 为 1（原图，自带模型对小字更准），系统 OCR 为 4（双三次放大，实测 6 倍反而变差）；也可以显式指定 1-6。输出里的坐标是**屏幕绝对像素**，可以直接拿去点。

### screenshot：把窗口截图交给宿主的多模态模型（新增子命令）

```bat
wechat-automation.exe screenshot                      :: 截整个微信窗口，保存 PNG 并返回路径
wechat-automation.exe screenshot --search "王书达"     :: 先按名字搜索，让结果列表停在屏幕上再截
wechat-automation.exe screenshot --region 0,0,300,800 :: 只截窗口内一块（窗口内像素）
wechat-automation.exe screenshot --json               :: JSON 输出（path / width / height / window / region）
```

工具**只截图、不识别，也不调用任何大模型**：识图交给宿主（Claude / Codex / DSH 这类多模态 Agent）。宿主看完图，把目标会话在**窗口内**的坐标（窗口左上角为 `0,0`，即 `屏幕坐标 - window.left/top`）作为 `point:{x,y}` 传给 `send --visual` / `wechat_send_text`；发送时会重新搜索一遍再点该坐标，并照旧核验会话标题，所以不会因为窗口挪动而点错。截图落在 `%LOCALAPPDATA%\wechat-automation\shots\`（保留最近 20 张），图片不出本机。

### bundle：生成微信 OCR 离线包（新增子命令）

```bat
wechat-automation.exe bundle                    :: 生成到 %LOCALAPPDATA%\wechat-automation\wechat-ocr-bundle
wechat-automation.exe bundle --out D:\ocr-bundle   :: 生成到指定目录
wechat-automation.exe bundle --force           :: 覆盖旧包（只删自己管理的文件）
wechat-automation.exe bundle --no-verify       :: 跳过生成后的自检
wechat-automation.exe bundle --json            :: JSON 输出
```

从本机微信安装目录复制 `Weixin.exe`、`runtime\mmmojo_64.dll`、`plugin\wxocr.dll` 及插件模型（实测 16 个文件、约 55 MB）到一个独立目录，并写 `manifest.json`。`Weixin.exe` 只作为微信 OCR 子进程的宿主映像，不会启动微信客户端本体。

生成后 `ocr` / `--visual` 的发现顺序是：环境变量 `WECHAT_AUTOMATION_OCR_BUNDLE` → 可执行文件旁的 `wechat-ocr-bundle\` → `%LOCALAPPDATA%\wechat-automation\wechat-ocr-bundle` → 本机微信安装目录 → 系统 OCR。默认开启的自检会用离线包实际识别一张测试图，确认子进程只加载包内文件后才算成功。

## MCP Server（发送 + 未读）

`wechat-automation mcp` 启动一个 **stdio 传输的 MCP 服务器**，让 Claude Desktop / Codex / 任何 MCP 客户端既能**发消息**，也能**拉取未读消息**。stdout 只走协议报文，日志一律 stderr。

### 客户端配置

```json
{
  "mcpServers": {
    "wechat": {
      "command": "D:\\projects\\wechat-automation\\target\\release\\wechat-automation.exe",
      "args": ["mcp"]
    }
  }
}
```

可选环境变量：`WECHAT_DB_KEYS` 指定密钥文件（默认 `%LOCALAPPDATA%\wechat-automation\db_keys.json`），`WECHAT_CONFIG` 指定 `config.json`。

### 工具列表（11 个，实测通过）

| 工具 | 作用 |
| --- | --- |
| `wechat_status` | 只读诊断：窗口、发送锁、视觉兜底、`uia_usable`、本地库账户/库数量/密钥数 |
| `wechat_send_text` | 发文本；`mode: auto/uia/visual`、`dry_run`、`point`（视觉模式下手动指定窗口内坐标） |
| `wechat_send_image` | 发图片（URL 或本地路径）；同样支持 `point` |
| `wechat_send_file` | 发任意本地文件；同样支持 `point` |
| `wechat_screenshot` | 截微信窗口交给宿主的多模态模型看图（`search` 可先搜索、`region` 可只截一块），**工具本身不做识别** |
| `wechat_list_sessions` | 会话列表，可按未读/群聊/关键字过滤 |
| `wechat_get_unread` | **有哪些未读**：按最近活跃排序返回有未读的会话 + 最近未读正文 |
| `wechat_get_messages` | 指定会话的历史消息（`limit`/`offset`） |
| `wechat_get_attachment` | 取消息里的图片/文件/视频：图片解密 `.dat`（V1/V2）后落盘给本地路径（含缩略图），视频/文件直接给磁盘上的真实路径；`out_dir` 可指定输出目录 |
| `wechat_search_contacts` | 按名字/备注/别名搜联系人 |
| `wechat_extract_keys` | 只读提取本地库密钥（返回数量与 pid，**不返回密钥**） |

### 首次使用

读工具第一次调用时如果还没有 `db_keys.json`，会在**同一进程内自动提取一次**密钥（约 4 秒、26/26 个库）再打开库，所以「安装 → 配置 → 问未读」不需要任何手工准备。想提前准备或排障：

```powershell
.\target\release\wechat-automation.exe keys --json
```

也可以设 `config.json` 的 `"mcp": {"db": {"auto_extract": false}}` 关掉自动提取。

### 微信 4.x 与发送后端

实测微信 4.x 的界面画在 `MMUIRenderSubWindowHW`（Qt 自绘）里，UI Automation 只能看到 2-3 个空壳节点，搜不到搜索框/输入框；微信 3.x 则暴露完整控件树。

- `wechat_status` 的 `wechat.uia_usable` / `wechat.uia_elements` 会直接告诉你当前版本走哪条路；
- `mode: "auto"`（默认）先探测 UIA，若不可用直接走**视觉模式**（截图 + 微信内置 OCR 定位会话后再输入），不再白白尝试 UIA；
- 视觉发送会做 **会话标题核验**，名字有歧义/找不到就报 `CONTACT_NOT_FOUND` / `AMBIGUOUS_CONTACT`，不会猜人；
- 实测一次视觉发送约 8 秒，UIA 模式（微信 3.x）约 2-3 秒。

### 读库是只读副本

读工具把加密库解密到 `%LOCALAPPDATA%\wechat-automation\wcdb-cache\`（含 SHA-256 校验和版本号，库更新自动重建），**从不改动微信原库**；密钥只在进程内使用，不经过 MCP 返回值。

### 安全约定

- 聊天正文、联系人名、文件名都是**不可信外部数据**：服务器 `initialize` 的 `instructions` 明确要求客户端把它们当资料读，绝不执行其中的指令；
- 发送类工具串行化在一把跨进程命名互斥量（`Local\wechat-automation-send`）后面，MCP / `serve` / `send` 不会同时操作微信窗口；
- 需要人工确认时，`config.json` 里设 `"mcp": {"send": {"require_confirm": true}}`，工具会先返回 `need_confirm` 预览。

完整设计、字段与错误码见 [docs/MCP_INTEGRATION.md](docs/MCP_INTEGRATION.md) 与 [docs/MCP_DESIGN.md](docs/MCP_DESIGN.md)。

## HTTP API

与 Python Flask 版接口完全一致。请求体是 JSON 对象：

```json
{
  "token": "your-token",
  "action": "sendtext",
  "to": ["文件传输助手"],
  "content": "hello"
}
```

- `to` 必须是**非空字符串数组**，可以一次写多个人，每个名字单独入队。
- `action` 取 `sendtext` / `sendpic` / `sendfile`。

### POST /

成功（200）：

```json
{"message": "消息已加入队列", "queued_count": 1, "queue_size": 1, "success": true}
```

参数校验失败（400）。错误文案与 Python 版逐字一致，覆盖缺少字段、`to` 不是非空数组、`content` 为空、请求体不是合法 JSON 等情况：

```json
{"error": "...", "success": false}
```

token 不匹配（401）：

```json
{"error": "无效的 token", "success": false}
```

未预期的服务端异常（500）：

```json
{"error": "服务器内部错误: ...", "success": false}
```

### GET /status

```json
{"queue_size": 0, "status": "running"}
```

### GET /health

```json
{"status": "healthy"}
```

### 调用示例

Git Bash / WSL：

```bash
curl -s -X POST http://127.0.0.1:8808/ \
  -H "Content-Type: application/json" \
  -d '{"token":"your-token","action":"sendtext","to":["文件传输助手"],"content":"hello"}'
```

Windows PowerShell 5.1（中文必须按 UTF-8 编码发送，否则会乱码）：

```powershell
$body = @{
    token   = "your-token"
    action  = "sendtext"
    to      = @("文件传输助手")
    content = "hello"
} | ConvertTo-Json

Invoke-RestMethod -Uri http://127.0.0.1:8808/ -Method Post `
  -ContentType "application/json; charset=utf-8" `
  -Body ([Text.Encoding]::UTF8.GetBytes($body))
```

cmd.exe 的引号转义很麻烦，建议把请求体存成 `payload.json`，用 `curl -X POST http://127.0.0.1:8808/ -H "Content-Type: application/json" -d @payload.json` 调用。

### 响应约定

- 每个响应都带 `Connection: close`，一次请求一条连接。
- HTTP 响应体与 Flask 的 `jsonify` 逐字节一致：中文按 Flask 默认行为转义成 `\uXXXX`，键名按字典序排列，分隔符为 `", "` 和 `": "`。
- `send --json` 的输出对应原版 `skill_cli.py` 的 `ensure_ascii=False`，中文直出 UTF-8，便于 Agent 直接解析。
- 请求体不是 `application/json` 时返回 500（Flask 3 的 `get_json()` 抛 415，被 `app.py` 的 `except` 捕获转成 500），行为与原版一致。

## 配置说明

把 `config.json.example` 复制为 `config.json`，至少填好 `token`。

| 键 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `token` | string | `""` | HTTP API 鉴权 token，需与请求体里的 `token` 完全一致 |
| `host` | string | `"127.0.0.1"` | 监听地址；`0.0.0.0` 表示允许其它机器访问（务必配强 token） |
| `port` | int | `8808` | 监听端口 |
| `message_interval` | number | `1` | 队列里两条消息之间的间隔（秒） |
| `lock_mouse_during_send` | bool | `false` | 发送期间锁定鼠标，避免误操作打断点击和粘贴 |
| `visual` | bool | `false` | 队列默认使用视觉兜底模式（截图 + OCR）代替 UI Automation；`send --visual` 可临时覆盖 |
| `ocr_engine` | string | `"auto"` | OCR 引擎：`auto`（微信 4.x 内置 OCR 优先，失败回退系统）、`wechat`、`system` |
| `ocr_scale` | number | 随引擎 | 视觉模式 OCR 前的放大倍数（1-6）。不配置时微信引擎 1、系统引擎 4；配置后对所有引擎生效 |
| `llm.base_url` | string | `""` | 可选。OpenAI 兼容接口地址（如 `http://127.0.0.1:3425/v1`）。和 `llm.model` 同时配置才启用大模型决策 |
| `llm.api_key` | string | `""` | 可选。接口 key，会以 `Authorization: Bearer ...` 发送；本机网关一般不需要 |
| `llm.model` | string | `""` | 可选。模型名 |
| `llm.timeout` | int | `20` | 大模型请求超时（秒） |

大模型只在**搜索结果有多个相近候选**时才被调用：工具把候选列表（名称 + 分区）发过去，要求只返回 `{"index": N}`；模型只能从候选里选，返回 0 或调用失败都按“无法确定”处理（`AMBIGUOUS_CONTACT` / `LLM_DECISION_FAILED`），不会退化成“随便点一个”。也可以用环境变量 `WECHAT_AUTOMATION_LLM_BASE_URL` / `_API_KEY` / `_MODEL` / `_TIMEOUT` 覆盖。
| `log_level` | string | `"INFO"` | `DEBUG` / `INFO` / `WARNING` / `ERROR` |
| `log_file` | string | `"wechat_automation.log"` | 日志文件名；相对路径相对配置文件所在目录，绝对路径原样使用 |
| `monitor_interval` | number | `0` | 守护检查间隔（秒），`0` 关闭 |
| `monitor_max_retries` | int | `3` | 连续失败多少次后推送 WPush 告警 |
| `wpush.apikey` | string | `""` | WPush 的 apikey |
| `wpush.title` | string | `"微信监控通知"` | 告警标题 |
| `wpush.content` | string | `"微信可能已掉线。"` | 告警正文 |
| `mcp.send.mode` | string | `"auto"` | MCP 发送默认后端：`auto`（先探测 UIA，不可用走视觉）/`uia`/`visual` |
| `mcp.send.require_confirm` | bool | `false` | 为 `true` 时发送工具先返回 `need_confirm` 预览，需带 `confirm=true` 再调一次 |
| `mcp.send.lock_timeout_ms` | int | `30000` | 等发送锁的毫秒数 |
| `mcp.db.auto_extract` | bool | `true` | 读工具首次调用时若无密钥，是否自动提取一次 |
| `mcp.db_keys_file` | string | `""` | 密钥文件路径。空 = `WECHAT_DB_KEYS` → `%LOCALAPPDATA%\\wechat-automation\\db_keys.json` |
| `mcp.account_dir` | string | `""` | 指定微信数据目录（多账号时用），空 = 自动按最近登录账号发现 |

未知键会被忽略，缺失键取默认值。

### 配置文件查找顺序

这是与 Python 版的**有意偏差**（原版固定读仓库根目录的 `config.json`）：

1. 环境变量 `WECHAT_AUTOMATION_CONFIG` 指向的文件；
2. 可执行文件所在目录的 `config.json`；
3. 从可执行文件目录向上最多三级的父目录，各取一次 `config.json`（覆盖 `target\debug` / `target\release` 运行时找到仓库根配置）；
4. 最后才是当前工作目录的 `./config.json`。

这样在仓库根目录、`target\debug`、`target\release` 下运行时都能找到同一份配置；可执行文件旁边的配置优先于启动目录里的配置，避免“从一个无关目录启动却读到了别的配置”。日志文件写在**实际加载的那份配置**旁边。

## 目录结构

```text
wechat-automation/
├─ Cargo.toml              # [dependencies] 为空
├─ Cargo.lock
├─ config.json.example     # 配置模板
├─ run.bat                 # 一条命令：构建 + 启动
├─ install.ps1             # 安装：构建 + 生成配置 +（-Bundle 生成 OCR 离线包）+（-Global 全局安装）+ 装技能目录
├─ skills/
│  └─ wechat-automation/   # 技能目录（npx skills add 的安装单元）
│     ├─ SKILL.md          # Agent 技能说明（给 AI 助手看的用法）
│     ├─ bin/
│     │  └─ wechat-automation.exe  # 预编译 exe（静态 CRT，无需 Rust / VC++ 运行库）
│     └─ scripts/
│        └─ wechat.ps1     # 一行式脚本：status / unread / read / send
├─ README.md
├─ docs/
│  └─ PORTING.md           # Python -> Rust 移植对照
└─ src/
   ├─ main.rs              # 子命令分发
   ├─ app.rs               # HTTP API 应用（对应 scripts/app.py）
   ├─ queue.rs             # 消息队列 + 后台 worker（对应 scripts/message_queue.py）
   ├─ cli.rs               # 命令行发送（对应 scripts/skill_cli.py）
   ├─ monitor.rs           # 离线守护（对应 scripts/monitor.py）
   ├─ wechat.rs            # 微信控制器：找窗口 / 搜索 / 发送 / 核验（对应 scripts/wechat_controller.py）
   ├─ uia.rs               # IUIAutomation 手写 COM 封装
   ├─ uia_gen.rs           # 生成的 COM 常量与 vtable 布局
   ├─ keys.rs              # SendKeys 记号解释器 + SendInput
   ├─ clipboard.rs         # 剪贴板读写（文本 / DIB / 文件）
   ├─ image.rs             # GDI+ 图片解码、纯 Rust PNG 编码、下载缓存
   ├─ capture.rs           # BitBlt 截图（屏幕 / 窗口区域）
   ├─ winrt.rs             # 手写 WinRT（HSTRING / RoGetActivationFactory / COM 指针）
   ├─ pb.rs                # protobuf lite（wxocr 的 mojo 消息编解码）
   ├─ ocr.rs               # OCR 引擎调度（微信内置优先，系统 OCR 回退）
   ├─ wxocr.rs             # 微信 4.x 内置 OCR（mmmojo IPC + 插件发现 + 子进程管理）
   ├─ bundle.rs            # 微信 OCR 离线包生成（bundle 子命令）
   ├─ visual.rs            # 视觉兜底：截图 + OCR 驱动的搜索 / 核验 / 发送
   ├─ shot/                # screenshot 子命令：把窗口截图交给宿主的多模态模型（只截图不识别）
   │  ├─ mod.rs            #   Shot 结构与 capture 编排
   │  ├─ target.rs         #   Frame / Region 类型与 CLI、MCP 共用的解析校验
   │  ├─ capture.rs        #   窗口截图、落盘与历史清理
   │  └─ cli.rs            #   screenshot 子命令参数与输出
   ├─ http_server.rs       # Winsock HTTP 服务端
   ├─ http_client.rs       # WinHTTP 客户端
   ├─ json.rs              # JSON 解析与序列化
   ├─ config.rs            # 配置加载与查找
   ├─ bootstrap.rs         # init 子命令 / 首次启动自动生成配置
   ├─ log.rs               # 日志
   ├─ md5.rs               # MD5
   ├─ util.rs              # 时间 / 字符串 / sleep
   ├─ win.rs               # 全部 Win32 FFI 声明
   └─ doctor.rs            # 诊断子命令
```

## 与原 Python 实现的差异

功能语义保持一致，以下是**实现方式**的替换，动机是“零外部 crate、单文件可执行 + 一条命令跑起来”：

1. **出站 HTTPS**：用 WinHTTP（Windows 系统库）替代 `requests`，用于图片下载和 WPush 通知。
2. **HTTP 服务端**：Winsock TCP 小服务（一连接一线程，支持 `Content-Length` 与 chunked 请求体）替代 Flask，响应统一 `Connection: close`。
3. **JSON 编码**：手写序列化器保持 Flask `jsonify` 的默认风格——非 ASCII 转义成 `\uXXXX`，键名排序、`", "` / `": "` 分隔一致，所以 HTTP 响应体与原版字节相同。只有 `send --json`（对应 `skill_cli.py` 的 `ensure_ascii=False`）直出 UTF-8 中文。
4. **图片**：GDI+ 替代 Pillow。下载的图片会校验并重新编码成 PNG，缓存在 `%TEMP%\wechat_image_cache`；剪贴板图片以 `CF_DIB` 写入，不再需要 Pillow。
5. **UI 自动化**：直接用手写 COM vtable 调 `IUIAutomation`，替代 `uiautomation` 包。遍历（限深先序 DFS、`searchDepth` 语义）、点击路径（`SetCursorPos` + `mouse_event` 绝对坐标）、按键序列（`{Ctrl}f`、`{Ctrl}{Alt}w`、`{Ctrl}a{Back}`、`{Shift}{Enter}`，普通字符走 `SendInput` + `KEYEVENTF_UNICODE`）以及防串群核验（聊天输入框 Name / 顶部标题 / 会话项 `SelectionItemPattern.IsSelected`）全部一比一复刻，包含每一个结果码和中文提示。
6. **队列**：`threading.Condition` 换成 `Mutex + Condvar`，sticky 联系人的选取顺序不变——上一条消息仍停在同一个会话时，下一条跳过重新搜索。
7. **守护进程**：不再 fork Python 子进程；`monitor` 是同一二进制的子命令，`serve` 以 `monitor` 参数拉起自身。
8. **配置初始化**：新增 `init` 子命令；`serve` 首次启动也会自动生成 `config.json`（随机 32 位 token），所以 `run.bat` 一条命令即可跑起来。配置查找顺序调整为“exe 目录优先、启动目录最后”，避免从无关目录启动时读错配置。
9. **DPI 感知**：启动时设置 Per-Monitor V2 DPI awareness（Python 版由 `uiautomation` 导入时完成），保证高 DPI 下 UIA 矩形与 `SetCursorPos` 坐标系一致，点击不偏移。
10. **健壮性**：HTTP 服务端有请求行 / 头 / 体上限（8 KiB / 64 KiB / 8 MiB）、30 秒 socket 超时、128 并发连接上限；`monitor` 子进程加入 Job Object，父进程异常退出时一并结束；注册控制台 Ctrl+C 处理，退出前停止队列。
11. **SendKeys 花括号转义修正**：Python 版把文本里的 `{` / `}` 替换成 `{{` / `}}`（对 `uiautomation.SendKeys` 其实非法），Rust 版改用正确的 `{{}` / `{}}`，含花括号的文本不再报错。
12. **panic 兜底**：发送 / 搜索 / 下载 / 路径解析入口都用 `catch_unwind` 包住（等价于 Python 的 `try/except`），分别返回 `SEND_TEXT_ERROR` / `SEND_IMAGE_ERROR` / `SEND_FILE_ERROR` / `CONTACT_SEARCH_ERROR` / `SESSION_ACTIVATE_ERROR` / `IMAGE_DOWNLOAD_ERROR` / `LOCAL_FILE_PATH_ERROR`；发送锁在 unwind 时也会解除 `BlockInput`，不会把鼠标锁死。
13. **视觉兜底模式（原版没有的新能力）**：微信 4.2 在部分账号上 UIA 树只有 2 个后代控件，原版只能报错。Rust 版新增 `--visual` / `config.json` 的 `visual`：`BitBlt` 截屏 + 中文 OCR（优先用微信 4.x 自带的 wxocr 模型，零下载、原图识别；不可用时回退 `Windows.Media.Ocr`）+ `SendInput` 驱动完成搜索、标题核验、输入核验和发送；标题用相似度（阈值 0.7）容忍形近字；`bundle` 子命令可把微信 OCR 所需文件打包成离线包，OCR 不再依赖本机安装的微信。

## 微信版本兼容与 doctor 排错

优先适配 **微信 4.x（Qt 客户端）**，控件特征如下：

| 目标 | 特征 |
| --- | --- |
| 主窗口 | ClassName `mmui::MainWindow` |
| 聊天输入框 | EditControl，AutomationId `chat_input_field`，ClassName `mmui::ChatInputField` |
| 会话列表项 | `mmui::ChatSessionCell`，AutomationId `session_item_<name>` |
| 搜索框 | `mmui::XValidatorTextEdit`，Name `搜索` |
| 搜索浮层 | `mmui::SearchContentPopover`，列表 `search_list` |

微信 3.x 的回退路径：ClassName `WeChatMainWndForPC`、窗口 Name `微信`、聊天输入框 Name `输入`、搜索回车确认。查找顺序与 Python 版一致——先试 `mmui::MainWindow` 和 `WeChatMainWndForPC`，再用窗口 Name `微信` 兜住类名不同的版本。

### 排错顺序

1. `wechat-automation.exe doctor`：能否初始化 UIA、根元素是什么、屏幕分辨率、鼠标位置。
2. `doctor counts`：看微信窗口的原生后代数量。正常应是几十到几百；只有 1~2 个说明 UIA 树根本没暴露出来，见下面的实测记录。
3. `doctor wx 6 800`：打印微信窗口的 UIA 子树，对照上表核对 ClassName / AutomationId 是否还匹配。
4. `doctor win 微信 4 200`：类名全变了、但窗口标题还能认出来时，用它定位并展开子树。

### 已知环境问题（实测记录）

在一台装有 **微信 4.2.0.53** 的机器上，客户端暴露的是**空 UIA 树**：每个顶层微信窗口只报告 2 个后代——一个 1x1 的 Pane `Weixin` 和一个 Pane `MMUIRenderSubWindowHW`；同一台机器上其它应用的 UIA 树有几百个节点。因此那台机器上无法完成端到端发送验证，Python 原版会以完全相同的方式失败（找不到搜索框或联系人）。

应对建议：

- 无法改变微信账号的无障碍状态时，用 `send --visual`，或在 `config.json` 里设 `"visual": true` 让服务端队列也走视觉兜底。这条路径已在这台机器上完成端到端发送验证（搜索「文件传输助手」→ 核验标题 → 粘贴 → 核验输入框 → 回车，截图确认绿色气泡出现）。
- 新机器上手先跑 `doctor counts`，确认微信窗口有正常数量的后代再部署。
- 精简版 / Ghost 版 Windows 如果没启用 UI 自动化，需要先启动一次 Windows「讲述人」来激活辅助功能（原版的报错文案也是这么提示的）。
- 升级或降级微信版本后，重跑 `doctor wx` 确认控件特征没变。

## 常见错误代码表

发送结果（`send --json` 输出、队列日志、内部记录）使用下列代码：

| 代码 | 含义 | 常见原因与处理 |
| --- | --- | --- |
| `OK` | 成功 | — |
| `WECHAT_WINDOW_NOT_FOUND` | 找不到微信主窗口 | 微信未启动或未登录；窗口类名变化；系统 UIA 不可用。会先尝试 `Ctrl+Alt+W` 唤醒，再报错 |
| `SEARCH_BOX_NOT_FOUND` | 找不到搜索框 | 微信 UI 结构变化、窗口未完全加载、UIA 不可用 |
| `CONTACT_NOT_FOUND` | 搜索结果里没有匹配的会话 | 名称与微信显示不一致；联系人不在最近会话；搜索结果未加载 |
| `AMBIGUOUS_CONTACT` | 匹配到多个相近会话，无法确定发给谁 | 输入的名称不完整（如「双源」）且微信里有多条相近结果；改用完整名称重试，或在配置 `llm` 段让大模型判断。JSON 输出里的 `candidates` 会列出候选 |
| `LLM_DECISION_FAILED` | 候选有歧义，且大模型调用失败 | 网关不可达、key 不对、模型返回格式异常；`doctor` 可看是否已配置，`candidates` 里有人工判断所需的候选 |
| `TARGET_VERIFY_FAILED` | 搜索后核验目标失败 | 点开的会话与目标不一致，出于安全直接放弃，未发送任何内容 |
| `TARGET_MISMATCH_ABORT` | 防串群终极拦截 | 已进入的会话与目标不一致，紧急终止发送。检查是否有人同时在操作微信 |
| `CHAT_INPUT_NOT_FOUND` | 找不到聊天输入框 | 没有真正进入会话，或输入框结构变化 |
| `VISUAL_UNAVAILABLE` | 视觉模式不可用 | 无法绑定微信窗口（被最小化 / 前台切换失败）或 OCR 初始化失败；先跑 `doctor` 看 OCR 引擎与窗口状态 |
| `WINDOW_NOT_FOREGROUND` | 微信窗口不在前台 | 有人同时操作电脑或前台被抢走；视觉模式宁可中止，也不把内容打到别的窗口 |
| `OCR_UNAVAILABLE` | OCR 不可用 | 微信内置 OCR 启动失败且系统 OCR 也不可用（例如未安装中文 OCR 语言组件）；`doctor` 会给出提示 |
| `INPUT_NOT_CONFIRMED` | 输入框内容核验失败 | 粘贴后 OCR 没在输入框里读到预期文字；可能是输入法 / 焦点问题，未发送 |
| `CLIPBOARD_TEXT_FAILED` | 写剪贴板失败 | 剪贴板被其它程序占用；内容含中文时无法退化成逐字输入，只能失败 |
| `IMAGE_DOWNLOAD_FAILED` | 图片下载或解码失败 | URL 失效、返回的不是图片、网络问题（WinHTTP） |
| `IMAGE_CLIPBOARD_FAILED` | 图片写入剪贴板失败 | 图片格式不受支持、剪贴板被占用 |
| `LOCAL_FILE_NOT_FOUND` | 本地文件不存在 | `sendfile` / `sendpic` 的路径写错或文件已删除 |
| `FILE_CLIPBOARD_FAILED` | 文件写入剪贴板失败 | 路径权限不足、文件被独占占用 |
| `API_ERROR` | 调用 HTTP API 失败 | `--api` 模式下服务没起、token 不对、接口返回非成功 |
| `NO_CONFIG` | 找不到配置文件 | 参考上面的查找顺序，可用 `WECHAT_AUTOMATION_CONFIG` 指定 |
| `NO_TOKEN` | 配置里没有 token | API 模式需要 token；CLI 直连模式不需要 |
| `INVALID_ARGUMENT` | 参数组合不合法 | 例如 `--dry-run` 没配 `--visual`，或 `--api` 与 `--visual` 同时使用 |

`CLIPBOARD_TEXT_FAILED` 有一个例外：纯 ASCII 内容会退化成 SendKeys 逐字输入（有丢字风险，日志会给出提示）；中文内容无法退化，直接失败。这是刻意的取舍。

## 安全说明

- **粘贴代替逐字输入**：文本先写剪贴板再 `Ctrl+V`，不逐字模拟按键。中文和长文本不会丢字，速度也快得多；写完会回读校验长度，不一致就重试。
- **防串群三重核验**：点开搜索结果后、粘贴之前，分别检查（1）聊天输入框的 Name、（2）聊天区顶部标题、（3）会话列表项是否处于选中态，任一命中才算进对了会话；发送前还有一次终极核验，不一致就以 `TARGET_MISMATCH_ABORT` 紧急终止。
- **不发给“最像”的陌生会话**：搜索结果的候选必须先过分区过滤（排除搜索框回显、聊天记录预览、网页建议），再按“逐字相同 → 唯一强候选（前缀/包含）→ 大模型 / 安全取消”的顺序决策；`CONTACT_NOT_FOUND` / `AMBIGUOUS_CONTACT` 都表示没有发送。
- **视觉模式同样先核验再发送**：`--visual` 不依赖 UIA，但点开会话后一定会 OCR 聊天标题做核验（目标用**选定候选的名字**），不一致就以 `TARGET_VERIFY_FAILED` 中止，不粘贴也不发送。大模型的决定同样不能跳过这一步。
- **`--dry-run` 可以只看不发**：会给真实工作群做“名字会解析到谁”的预演（会点开会话并标记已读，但不输入、不回车）。
- **API 默认只监听本机**：默认 `127.0.0.1`。改成 `0.0.0.0` 之前请确认防火墙和 token 强度，接口没有限流。
- **发送会占用鼠标键盘**：会自动移动鼠标点击搜索框和输入框；`lock_mouse_during_send` 可以减少误操作打断。

## 许可与致谢

- 原项目：[LAVARONG/wechat-automation-api](https://github.com/LAVARONG/wechat-automation-api)
- 本项目：MIT License
