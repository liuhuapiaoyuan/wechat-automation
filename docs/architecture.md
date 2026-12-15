# 系统架构

> 写给要改这个仓库的人。只想用的话看 [README](../README.md)。

> 平台范围：Windows 10/11 x64 继续是完整后端（UIA、视觉 OCR、HTTP 服务与队列、monitor、bundle 等）；Ubuntu 22.04/24.04 x64 是 v1 新后端，支持只读本地库、文本发送（AT-SPI + X11/XTest + xclip）、`serve` HTTP 与 X11 截图。Linux 暂不支持图片/文件发送、视觉/OCR 发送、monitor 与 bundle。M0 真机验证仍未完成，见 [design/linux-support.md](design/linux-support.md) 与 [guide/linux.md](guide/linux.md)。

## 1. 设计目标与由此产生的约束

| 目标 | 落进代码里的硬约束 |
| --- | --- |
| **单文件、免安装** | 除 vendored 的 `ruzstd`（纯 Rust、无 C、无 build.rs）外没有第三方 crate；`.cargo/config.toml` 开 `+crt-static`，拷到没装 VC++ 运行库的机器也能跑 |
| **一条命令跑起来** | `serve` 缺配置时自动生成并打印 token；`run.bat` = 构建 + 启动；不要求先 `init` |
| **读不打扰** | 读消息只碰**解密副本**，不驱动微信窗口、不标记已读、不打开聊天 |
| **写不发错** | 发送前至少两道核验（进入的会话 = 目标会话），任一道不过就中止，宁可不发 |
| **微信 4.x 也要能用** | UIA 树为空时自动降级「截图 + OCR」；实在认不出会话名，就把截图交给宿主的多模态模型 |
| **聊天内容不出本机** | 无云服务；截图与 OCR 全在本机；可选的大模型只用于「多个候选里挑一个」，且默认关闭 |

最后一条不是口号，是接口设计的前提：本项目**没有**上传、同步、遥测、崩溃上报，也没有任何默认外连（只有你显式配置的 `llm` 与 `wpush`）。

## 2. 全景

```text
              ┌────────────┐  stdio / JSON-RPC 2.0   ┌──────────────────────────┐
 Agent  ─────▶│ MCP Client │────────────────────────▶│                          │
              └────────────┘                         │   wechat-automation.exe  │
 脚本   ─────▶ HTTP  :8808  ────────────────────────▶│                          │
 终端   ─────▶ CLI  send / doctor / ocr / screenshot │  mcp · serve · send · …  │
              └──────────────────────────────────────┴────────────┬─────────────┘
                                                                  │
                        ┌─────────────────────────────────────────┴───────────────────────┐
                        ▼                                                                 ▼
        ┌───────────────────────────────┐                        ┌──────────────────────────────┐
        │ 写：驱动官方 UI               │                        │ 读：SQLCipher 副本           │
        │ Controller(UIA) ─┐            │                        │ memsniff(密钥)               │
        │                  ├─ 失败 →    │                        │  → bcrypt 解密 → db_cache    │
        │ Visual(截图+OCR) ┘            │                        │  → winsqlite3 → 解码         │
        └───────────────┬───────────────┘                        └──────────────┬───────────────┘
                        │                                                       │
                微信客户端窗口                                         xwechat_files/…/db_storage
```

两条链路**不共享状态**，唯一的交集是跨进程发送锁 `Local\wechat-automation-send`：同一时刻只有一个进程能操作鼠标键盘。

## 3. 三条链路

### 3.1 写：发送消息

入口有三个（MCP `wechat_send_*`、CLI `send`、HTTP `POST /`），最后都落到 `src/send/dispatch.rs`，按 `mode` 选择后端：

| 后端 | 何时用 | 代价 | 精度 |
| --- | --- | --- | --- |
| `uia` | 微信 3.x，或 4.x 里 UIA 树正常 | 2–4 s | 依赖控件树 |
| `visual` | UIA 不可用（4.x 常见）、或强制指定 | 7–10 s | 依赖 OCR |
| 带 `point` 的 `visual` | OCR 也认不出名字（特殊字体/缩放/皮肤） | 7–10 s | 依赖宿主的多模态看图 |

`auto` 会先 `probe_uia()` 探一次再选路，不会白跑一遍必然失败的 UIA。
`probe_uia()` 先用 Win32 `EnumWindows` 找到微信 HWND，再 `ElementFromHandle` 只绑定该窗口；不再用桌面根元素 `FindFirst` 遍历所有顶层窗口（某些机器上会阻塞 `wechat_status`）。

无论走哪条，发送前都会核对「当前会话标题 == 目标名称」，不一致就 `TARGET_VERIFY_FAILED` / `TARGET_MISMATCH_ABORT`。细节见 [design/send-pipeline.md](design/send-pipeline.md)。

### 3.2 读：本地库

```text
调用读工具
  → KeyStore::ensure()   首次：扫 Weixin.exe 内存拿 passphrase（约 3–4 s，26/26 库）
  → Cache::get(rel)      命中且源库 mtime/size 未变 → 直接用；否则增量解密
  → Db::open(副本, ro)   winsqlite3.dll（系统自带，SQLite 3.43.2）
  → SQL 查询              session / message 分片 / contact / biz_message
  → Decode               zstd 解压 → XML/类型分派 → 消息对象
```

惰性：`status` 不解密；列会话只解 `session.db`；拉某个会话才解对应分片。细节见 [design/read-pipeline.md](design/read-pipeline.md)。

### 3.3 看：截图交接

`wechat_screenshot` 只做两件事：把微信窗口拍成 PNG、返回路径与窗口矩形。识别交给**宿主**的多模态模型，模型把目标行的**窗口内坐标**用 `point:{x,y}` 传回发送工具。

这样做的理由：不需要给工具配任何视觉 API Key，聊天内容也不会为了「定位一个会话」而发给第三方；坐标在窗口内，窗口被拖动也不影响（点击前重新取窗口矩形）。见 [design/visual-and-ocr.md](design/visual-and-ocr.md)。

### 3.4 Ubuntu/Linux 后端（v1）

Linux 与 Windows 共用配置、JSON、MCP 路由、`wcdb` 查询/解码/附件层和 `SendResult`，平台差异由 `#[cfg]` 与 `src/platform/linux/` 隔离；Windows 逻辑保持原样。范围与取舍详见 [design/linux-support.md](design/linux-support.md)。

- **只读链路**：`wcdb/memsniff/scan_linux.rs` 读 `/proc/<pid>/maps` 与 `/proc/<pid>/mem`（`pread`），不 attach、不用 ptrace；受 Yama `ptrace_scope` 限制，取钥需要 euid 0 或 `CAP_SYS_PTRACE`。`wcdb/crypto/linux.rs` 通过运行时 `dlopen` 的 `libcrypto.so.3` 调 OpenSSL EVP 做 PBKDF2 / HMAC / AES，`wcdb/sqlite_linux.rs` 动态加载 `libsqlite3.so.0`，继续只操作解密副本。账号目录、密钥文件与缓存遵循 XDG 路径。
- **文本写入链路**：Linux 的 `mode=auto` 只映射为 `ax`；`uia` / `visual` / Windows 的 `point` 收到 `SEND_MODE_UNSUPPORTED`，图片与文件在操作 UI 前返回 `SEND_KIND_UNSUPPORTED`。`platform/linux/send/` 用只读 AT-SPI 快照、X11 窗口几何与 XTest 输入、`xclip`（CLIPBOARD 选区，`Ctrl+V` 粘贴）。发送前必须同时满足「AT-SPI chat frame 名 == 目标」和「主窗口会话列表对应项 SELECTED」，并核对前台窗口、几何映射、无模态对话框、输入框回读与焦点；回车后绝不自动重试，无法确认则返回 `SEND_UNCONFIRMED`。AT-SPI 的 Action / EditableText setter 不调用（第三方实测会令 Qt 微信 SIGSEGV）。
- **截图**：`platform/linux/screen.rs` 只对 X11 窗口截图并编码 PNG，支持整窗与 region；不支持 `--search`。不支持视觉/OCR 发送、monitor、bundle 与 `ocr` 子命令。
- **互斥**：Linux 的 `mcp/send/lock.rs` 用 `flock(LOCK_EX|LOCK_NB)`，锁文件位于 `XDG_RUNTIME_DIR`（不可用则 state 目录），等价于 Windows 的跨进程发送锁。
- **验证边界**：Linux 构建、单测与纯函数测试已可在无 GUI 环境运行；AT-SPI/XTest/真实微信库的 M0 真机验证未完成。详见 [guide/linux.md](guide/linux.md) 的「已验证 / 待验证」。

## 4. 进程与线程模型

| 入口 | 进程/线程 | 说明 |
| --- | --- | --- |
| `serve` | 主线程 + 每连接一线程 + 1 个队列 worker | HTTP 线程只入队，worker 串行执行；`message_interval` 控制节奏 |
| `serve`（开启守护） | 再 fork 自身 `monitor` 子进程 | 子进程加入 Job Object，父进程异常退出时一并结束 |
| `mcp` | 单线程读 stdin，逐条处理 | 发送工具串行化在发送锁后；读工具各自打开只读句柄 |
| `send` | 单线程 | 一条命令一次操作，结束即退出 |
| 任意入口 | 进程内 `SendLock` + 跨进程命名互斥量 | 防「两个 Agent 同时点微信」 |

`serve` 的 HTTP 层有明确上限：请求行 8 KiB、头 64 KiB、体 8 MiB、30 s socket 超时、最多 128 并发连接。

## 5. 模块地图

```text
src/
├─ main.rs          子命令分发（serve/send/mcp/doctor/ocr/screenshot/bundle/keys/monitor/init/version）
├─ app.rs           HTTP 服务装配：配置 → 日志 → 队列 → 守护 → 监听（对应 scripts/app.py）
├─ queue.rs         消息队列：Mutex+Condvar、后台 worker、sticky 会话、间隔限速
├─ cli.rs           send 子命令：参数、API/直连自动选路、JSON 输出、退出码
├─ monitor.rs       掉线守护：探窗口 → 连续失败 → WPush 告警
├─ config.rs        配置结构、默认值、五段查找顺序（含 %LOCALAPPDATA% 用户级配置）
├─ bootstrap.rs     init 子命令 / 首次启动自动生成配置（随机 token）
│
├─ send/            发送领域层
│  ├─ dispatch.rs     后端选择（uia / visual / point）、probe_uia
│  ├─ paths.rs        本地文件校验（绝对路径、存在、非目录）
│  └─ result.rs       SendResult / 结果码
├─ wechat.rs        微信控制器（UIA）：找窗口、搜索、点会话、粘贴、核验
├─ visual.rs        视觉后端：截图 → OCR → 点击/粘贴 → 核验
├─ visual/          文字匹配、OCR CLI、转账等子流程
│
├─ mcp/             MCP Server（stdio）
│  ├─ protocol.rs     握手、方法分发、结果封装
│  ├─ tools.rs        11 个工具的定义与路由
│  ├─ send/           发送工具：确认、锁（Windows 命名互斥量 / Linux flock）、状态
│  ├─ read/           读工具：库打开、参数校验
│  └─ view/           消息/会话/附件的视图对象
│
├─ platform/linux/   Ubuntu 平台层（cfg 隔离）
│  ├─ paths.rs / sys.rs / fs.rs / time.rs / dl.rs   XDG 路径、sudo chown、0600 文件、localtime、dlopen
│  ├─ atspi.rs / x11.rs / screen.rs / png.rs        只读无障碍快照、窗口几何与 XTest、X11 截图与 PNG
│  ├─ send/            ax 文本发送：选择器、几何校验、剪贴板、编排
│  └─ app.rs / http.rs / cli.rs / doctor.rs / status.rs   serve/队列、std HTTP、CLI、诊断、状态
│
├─ wcdb/            本地库访问（只读）
│  ├─ memsniff/       扫内存取密钥（Windows Toolhelp32；Linux /proc maps + mem pread）
│  ├─ crypto/         SQLCipher 4：PBKDF2 / AES-256-CBC / HMAC-SHA512（Windows bcrypt.dll / Linux OpenSSL EVP）
│  ├─ cache.rs        解密副本、源库变更检测、WAL 增量、LRU 上限
│  ├─ sqlite.rs / sqlite_linux.rs   winsqlite3.dll / libsqlite3.so.0 动态绑定
│  ├─ decode.rs       消息解码（zstd、XML、群聊前缀）
│  ├─ attach/         附件：.dat V1/V2、wxgf(HEIF)、预览图回退
│  └─ store/          查询层：会话、消息、联系人、未读、状态
│
├─ uia.rs / uia_gen.rs   手写 IUIAutomation COM 绑定（按 UIAutomationClient.h 布局）
├─ ocr.rs / wxocr.rs / pb.rs / winrt.rs / win/,  OCR：微信内置优先，系统 WinRT 回退
├─ capture.rs        BitBlt 截图（BGRA）
├─ image.rs          GDI+ 解码 + 纯 Rust PNG 编码
├─ clipboard.rs      CF_UNICODETEXT / CF_DIB / CF_HDROP
├─ input.rs          SendKeys 记号 + SendInput（含 UNICODE 按键）
├─ shot/             screenshot 子命令与截图历史
├─ http_server.rs    Winsock HTTP 服务端（Content-Length + chunked）
├─ http_client.rs    WinHTTP 客户端（图片下载、WPush）
├─ json.rs           手写 JSON（Flask jsonify 兼容的转义与键序）
├─ llm.rs            OpenAI 兼容接口：只在候选歧义时挑一个
├─ bundle.rs         生成微信 OCR 离线包（16 个文件、约 55 MB）
├─ doctor.rs         只读诊断：窗口句柄、UIA 后代数、控件子树
├─ log.rs / util.rs / md5.rs / win.rs / winrt.rs
```

## 6. 「零依赖」到底是什么意思

`Cargo.toml` 里唯一的依赖是 `vendor/ruzstd`（path 依赖，源码在仓库内）：

```toml
[dependencies]
ruzstd = { path = "vendor/ruzstd", default-features = true }
```

原因是微信 4.x 对约 40% 的文本消息正文做 zstd 压缩（`WCDB_CT_message_content = 4`），不解压就等于读不到正文；而 FSE/Huffman 解码器自己写风险太高。选 vendored 而不用 crates.io，是为了保住 `cargo build --offline`。

其余全部手写：

| 能力 | 位置 | 说明 |
| --- | --- | --- |
| Win32 调用 | `src/win.rs` | 手写 `extern "system"`，链接 user32 / kernel32 / ole32 / oleaut32 / ws2_32 / winhttp / gdiplus |
| UI Automation | `src/uia.rs`、`uia_gen.rs` | 手写 COM vtable，常量与接口布局对照 `UIAutomationClient.h` |
| JSON | `src/json.rs` | 解析 + 序列化，键序与分隔符对齐 Flask `jsonify` |
| HTTP 服务端 | `src/http_server.rs` | Winsock，一连接一线程 |
| HTTP 客户端 | `src/http_client.rs` | WinHTTP |
| 图片 | `src/image.rs` | GDI+ 解码、stored-deflate PNG 编码 |
| 截图 | `src/capture.rs` | `BitBlt` + `GetDIBits` |
| 中文 OCR | `src/ocr.rs`、`wxocr.rs`、`pb.rs`、`winrt.rs` | 微信 mmmojo IPC（手写 protobuf）+ WinRT ABI |
| SQLite | `src/wcdb/sqlite.rs` | 动态加载系统 `winsqlite3.dll` |
| 加密 | `src/wcdb/crypto.rs` | `bcrypt.dll` 的 PBKDF2 / AES / HMAC |
| 剪贴板 | `src/clipboard.rs` | 文本 / DIB / HDROP |
| 键鼠 | `src/input.rs` | SendKeys 记号解释器 + `SendInput` |
| MD5 | `src/md5.rs` | 附件缓存文件名 |

Linux 不引入新的 crate、build.rs 或 vendored C 代码。系统库经 `src/platform/linux/dl.rs` 在运行时 `dlopen`：`libcrypto.so.3`（OpenSSL EVP）、`libsqlite3.so.0`、`libatspi.so.0`、`libX11.so.6`、`libXtst.so.6`；调用 libatspi 前先用外部 `gdbus` 查询 `org.a11y.Bus.GetAddress`，因为总线缺失时 libatspi 会经 `g_error` 中止整个进程；剪贴板还调用外部 `xclip`。缺库时诊断会给出 Ubuntu apt 包名。发布基线是 Ubuntu 22.04（glibc 2.35），Ubuntu 24.04 只做构建/测试。

## 7. 关键取舍

**1. 为什么手写 COM 而不是用 `uiautomation` crate**
要复刻 Python 原版的行为（遍历顺序、`searchDepth` 语义、每个结果码与中文提示），需要一个能精确控制的薄封装；顺带满足「零第三方依赖」。

**2. 为什么粘贴而不是逐字输入**
中文长文本逐字 `SendInput` 会丢字且慢。写剪贴板 + `Ctrl+V` 后回读长度校验，不一致重试；纯 ASCII 才允许退化成逐字输入（有丢字风险，日志会提示）。

**3. 为什么读库要自己解密**
微信 4.x 的 `db_storage` 是 SQLCipher 4 加密的。读 UI 拿不到历史消息，读库才有「谁找我」「往前翻 50 条」这类能力。代价是密钥提取依赖微信内存结构（微信改结构就失效），因此单独兜底：`keys` 失败不影响发送。

**4. 为什么 UIA 失败不报错而是走视觉**
实测微信 4.2 某些账号的 UIA 树只有 2 个壳节点（`MMUIRenderSubWindowHW`，Qt 自绘），原版直接报错不可用。加一条「截图 + OCR」路径后同一台机器可以端到端发送，只是慢 3–7 秒。

**5. 为什么截图交给宿主而不是内置视觉模型**
内置要配 Key、要外发聊天截图、要维护一套多模态调用；交给宿主则是零配置、零外连，且宿主的模型通常更强。

**6. 为什么 `serve` 的 HTTP 语义要和 Flask 逐字节一致**
这个项目是原版的重写，已有调用方按原版响应写了解析代码。保持 `jsonify` 的转义、键序、分隔符，是为了让升级不破坏调用方。

**7. 为什么 Ubuntu v1 只发文本，而且不调用 AT-SPI 的 Action / EditableText setter**
官方 Linux 微信是 Qt 应用：AT-SPI 只读 getter 可用来确认窗口标题、会话是否 SELECTED、输入框内容与焦点，但第三方实测通过 AT-SPI 调 Action 或 EditableText setter 会让微信进程 SIGSEGV。因此写路径坚持只读 AT-SPI + X11 几何 + XTest 真实输入 + xclip 粘贴，且先用「标题 + SELECTED」两道独立信号核验；回车后的结果不确定时只报告 `SEND_UNCONFIRMED`，不会自动重试，避免重复发送。v1 先用最保守的写入面换取可验证的安全边界，图片/文件与视觉等后续能力不阻塞读和文本发送。

## 8. 扩展指南

**加一个 MCP 工具**：在 `src/mcp/tools.rs` 加定义与路由，实现放 `src/mcp/send/` 或 `src/mcp/read/`，返回值统一走 `src/mcp/outcome.rs`（`ok/code/message` + `structuredContent`）。注意标注 `readOnlyHint` / `destructiveHint`，客户端据此决定是否弹确认。

**加一个子命令**：`src/main.rs` 里加分支 + 一个 `pub fn run(&[String]) -> i32`；在 `usage()` 与 README 的命令表里补一行。

**加一个配置项**：`src/config.rs` 的 `Config` 结构 + `opt_*` 访问器 + 默认值，同时更新 [guide/config.md](guide/config.md) 与 `config.json.example`。未知键会被忽略，所以旧配置不会因为新增键而报错。

**新增结果码**：优先复用现有码；确实要加时，同时更新 [guide/troubleshooting.md](guide/troubleshooting.md) 的错误码表，并在 `SKILL.md` 的处置表里给出「Agent 该做什么」。

## 9. 相关文档

- [design/send-pipeline.md](design/send-pipeline.md) — 发送链路的核验与候选决策
- [design/read-pipeline.md](design/read-pipeline.md) — 密钥、解密、缓存、未读语义
- [design/visual-and-ocr.md](design/visual-and-ocr.md) — 截图、OCR、离线包、坐标
- [design/mcp-server.md](design/mcp-server.md) — MCP 协议与工具面设计
- [porting.md](porting.md) — 与 Python 原版的逐项对照
- [guide/linux.md](guide/linux.md) — Ubuntu 安装、使用与验证边界
- [design/linux-support.md](design/linux-support.md) — Linux 后端的范围、约束与 M0 调研清单
