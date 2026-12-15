# 移植对照：Python → Rust

本文记录 `wechat-automation-api`（Python）到本仓库（Rust）的映射关系：哪个文件对应哪个模块、每个第三方依赖被什么替换、以及哪些行为必须逐字保持。

Windows 移植目标只有一句话：**去掉一切外部依赖，但发送行为、接口语义、结果码和中文提示保持不变。** Ubuntu 支持不是 Python 版的 1:1 移植，而是后来新增的平台后端（见 §4）。

## 1. 模块映射

| Python | Rust | 职责 |
| --- | --- | --- |
| `scripts/app.py` | `src/app.rs` | HTTP API 应用：路由、token 校验、参数校验、入队、`/status`、`/health` |
| `scripts/message_queue.py` | `src/queue.rs` | 消息队列、后台 worker、sticky 联系人选取、`message_interval` 节流 |
| `scripts/monitor.py` | `src/monitor.rs` | 窗口存活检查、失败计数、WPush 告警 |
| `scripts/skill_cli.py` | `src/cli.rs` | `send` 子命令：参数解析、自动/API/直连三种模式、`--json` 输出 |
| `scripts/wechat_controller.py` | `src/wechat.rs` + `src/uia.rs` + `src/keys.rs` + `src/clipboard.rs` + `src/image.rs` | 窗口查找、搜索联系人、发送文本/图片/文件、防串群核验 |
| —（Python 侧由 pywin32 / ctypes 承担） | `src/win.rs` | 全部 Win32 FFI 声明：窗口、消息、剪贴板、GDI+、WinHTTP、Winsock、ole32 |
| —（Flask 承担） | `src/http_server.rs` | HTTP 服务端：请求行/头解析、`Content-Length` 与 chunked 请求体、响应写出 |
| —（requests 承担） | `src/http_client.rs` | HTTP 客户端：图片下载、WPush POST |
| —（json 模块承担） | `src/json.rs` | JSON 解析与序列化 |
| —（hashlib 承担） | `src/md5.rs` | MD5，用于图片缓存文件名 |
| —（logging 承担） | `src/log.rs` | 控制台 + 文件日志，级别过滤 |
| —（config 读取散落在各脚本） | `src/config.rs` | 配置加载、查找顺序、默认值 |
| —（零散工具函数） | `src/util.rs` | sleep、时间戳、屏幕换算、字符串处理 |
| — | `src/doctor.rs` | **新增**：只读环境诊断，不改变微信状态 |
| — | `src/uia_gen.rs` | **新增**：按 `UIAutomationClient.h` 生成的 COM 常量与 vtable 布局 |
| —（原版无此能力） | `src/capture.rs` | **新增**：`BitBlt` 截图（整屏 / 窗口区域），产出 top-down BGRA |
| —（原版无此能力） | `src/winrt.rs` | **新增**：手写 WinRT ABI：`HSTRING`、`RoGetActivationFactory`、`IInspectable` 对象包装 |
| —（原版无此能力） | `src/pb.rs` | **新增**：protobuf lite，编解码 wxocr 的 mojo 请求/响应 |
| —（原版无此能力） | `src/ocr.rs` | **新增**：OCR 引擎调度（微信内置优先、系统 `Windows.Media.Ocr` 回退）、文本行归一化与相似度 |
| —（原版无此能力） | `src/wxocr.rs` | **新增**：微信 4.x 内置 OCR（发现 `mmmojo.dll` 与 WeChatOcr 插件、拉起 `--type=wxocr` 子进程、mojo 握手与识别） |
| —（原版无此能力） | `src/visual.rs` | **新增**：视觉兜底发送（截图 + OCR 定位/核验），`send --visual` 与 `ocr` 子命令的实现 |
| —（原版无此能力） | `src/bundle.rs` | **新增**：微信 OCR 离线包生成（复制 `Weixin.exe` / `mmmojo_64.dll` / `wxocr.dll` 与模型，写 manifest 并自检），`bundle` 子命令的实现 |
| —（原版无此能力） | `src/llm.rs` | **新增**：可选的大模型候选决策（OpenAI 兼容 `/chat/completions`，只允许从候选里返回 `{"index":N}`），视觉模式搜索有歧义时调用 |
| —（原版无 Linux 支持） | `src/platform/linux/`、`src/wcdb/sqlite_linux.rs`、`src/wcdb/memsniff/scan_linux.rs`、`src/wcdb/crypto/linux.rs` | **新增**：Ubuntu 22.04/24.04 x64 后端。复用配置、JSON、MCP、`wcdb` 查询/解码/附件和结果结构；用 AT-SPI 只读快照 + X11/XTest + xclip 发送文本，用 `/proc` 取钥、OpenSSL EVP 解密、`libsqlite3.so.0` 查询，`std::net` 提供 HTTP |

`src/wechat.rs` 是最重的一块（约 49 KB），它合并了 Python 版 `wechat_controller.py` 的完整流程；拆出来的 `uia.rs` / `keys.rs` / `clipboard.rs` / `image.rs` 只是把「怎么调 UIA」「怎么按键」「怎么放剪贴板」「怎么处理图片」四种底层能力分开，业务流程仍然集中在 `wechat.rs`，方便逐段对照原实现。

`src/visual.rs` 是原版完全没有的第二条发送通道：微信 4.x 在部分账号上不暴露 UI Automation 树（主窗口只有 2 个后代控件），此时 `wechat.rs` 的整条 UIA 路径必然失败，视觉模式改走「截图 → 中文 OCR（微信内置优先）定位 → 鼠标点击 → OCR 核验 → 剪贴板粘贴 → 回车」。两条通道共用 `SendResult`、结果码风格和发送锁，但互不依赖；`send --visual` 与 `config.json` 的 `visual: true` 决定走哪条。
### 1.1 Ubuntu 后端不是 Python 1:1 移植

Python 原版没有 Linux 实现，上面的模块表以 Windows 为准。Ubuntu 后端的边界是 `#[cfg(target_os = "linux")]` 下的 `src/platform/linux/`（路径/权限、AT-SPI、X11/XTEST、屏幕截图、HTTP、CLI、doctor、状态）以及 `wcdb` 的 `crypto/linux.rs`、`sqlite_linux.rs`、`memsniff/scan_linux.rs`。它沿用同一批 MCP 工具名、CLI 子命令、`mode=ax` 和 `SendResult` 结果码；没有复刻 Python 的 Windows UIA/OCR/HTTP 客户端路径。范围、取舍和 M0 待确认项见 [design/linux-support.md](design/linux-support.md)。


## 2. 第三方依赖替换

| Python 依赖 | 用途 | Rust 替代 | 保证点 |
| --- | --- | --- | --- |
| **Flask** | HTTP 服务 | `src/http_server.rs`：Winsock TCP，一连接一线程，支持 `Content-Length` 与 chunked 请求体 | 状态码（200/400/401/500）与错误语义一致；响应带 `Connection: close` |
| **requests** | 下载图片、调 WPush | `src/http_client.rs`：WinHTTP | 超时、User-Agent、重试次数（3 次 / 间隔 1.0 秒）一致 |
| **Pillow** | 图片解码/编码 | `src/image.rs`：GDI+ 解码 + 纯 Rust PNG 编码（stored deflate） | 下载图先校验再重编码为 PNG，缓存 `%TEMP%\wechat_image_cache`；剪贴板图片写 `CF_DIB` |
| **pyperclip** | 剪贴板文本 | `src/clipboard.rs`：`CF_UNICODETEXT` | 写入后回读比对，3 次重试 |
| **pywin32** | 窗口/消息/剪贴板/DIB/HDROP | `src/win.rs` + `src/clipboard.rs`：手写 `extern "system"` | 同一批 Win32 API，同一套调用顺序 |
| **uiautomation** | UIA 驱动 | `src/uia.rs` + `src/uia_gen.rs`：手写 COM vtable 调 `IUIAutomation` | 限深先序 DFS、`searchDepth` 语义、控件匹配顺序一致 |
| **Appium / selenium** | 原项目里的可选自动化通道 | 未移植 | 统一走 UIA；发送流程不依赖任何浏览器/移动端驱动 |
| **pytest** | 测试 | `cargo test`（`#[cfg(test)]` 模块） | 覆盖 JSON、配置默认值、SendKeys 记号、MD5 等纯逻辑；端到端发送需真实微信，不写成自动化测试 |
| —（视觉模式用） | 截图 | `src/capture.rs`：`GetDC` / `BitBlt` / `GetDIBits` | 32bpp top-down BGRA，与 OCR 的 `SoftwareBitmap(Bgra8)` 直接对接 |
| —（视觉模式用） | 中文 OCR | `src/ocr.rs` + `src/wxocr.rs` + `src/pb.rs` + `src/winrt.rs`：优先微信 4.x 自带 wxocr（手写 mmmojo IPC + protobuf），回退系统 `Windows.Media.Ocr` | 不下载模型、不引入 crate；微信 OCR 默认复用本机已安装的 WeChatOcr 插件与模型；`src/bundle.rs` 可把微信这些文件复制成离线包，之后 OCR 不再需要本机微信安装目录 |

除此之外没有别的依赖。`Cargo.toml` 的 `[dependencies]` 保持为空，没有 `build.rs`，没有 vendored C 代码。

## 3. 等价性保证

下面这些不是“差不多”，而是移植时必须守住的契约。

### 3.1 结果码与中文提示

`SendResult { success, code, message }` 与 Python 版的返回结构一一对应，成功固定为 `code = "OK"`。失败码见下表，出现位置与原版一致：

| 代码 | 触发点 |
| --- | --- |
| `WECHAT_WINDOW_NOT_FOUND` | 主窗口查找失败（含 `Ctrl+Alt+W` 唤醒尝试之后仍失败） |
| `SEARCH_BOX_NOT_FOUND` | `Ctrl+F` 与焦点/类名探测都没拿到搜索框 |
| `CONTACT_NOT_FOUND` | 搜索结果里没有目标名称 |
| `TARGET_VERIFY_FAILED` | 点开结果后核验目标失败，未进入发送阶段 |
| `TARGET_MISMATCH_ABORT` | 发送前的终极核验发现会话不一致，紧急终止 |
| `CHAT_INPUT_NOT_FOUND` | 找不到聊天输入框 |
| `CLIPBOARD_TEXT_FAILED` | 文本写剪贴板 3 次仍失败 |
| `IMAGE_DOWNLOAD_FAILED` | 图片下载或解码失败 |
| `IMAGE_CLIPBOARD_FAILED` | 图片写剪贴板失败 |
| `LOCAL_FILE_NOT_FOUND` | `sendfile` / `sendpic` 的本地路径不存在 |
| `LOCAL_FILE_INVALID` | 路径存在但不是文件（例如目录） |
| `LOCAL_FILE_PATH_ERROR` | 路径解析过程抛出异常 |
| `FILE_CLIPBOARD_FAILED` | 文件写剪贴板（`CF_HDROP`）失败 |
| `SESSION_ACTIVATE_ERROR` | 从会话列表激活联系人时抛出异常 |
| `CONTACT_SEARCH_ERROR` | 搜索联系人流程抛出异常 |
| `SEND_TEXT_ERROR` / `SEND_IMAGE_ERROR` / `SEND_FILE_ERROR` | 发送文本 / 图片 / 文件过程抛出异常 |
| `IMAGE_DOWNLOAD_ERROR` | 图片下载流程抛出异常（区别于重试耗尽的 `IMAGE_DOWNLOAD_FAILED`） |
| `API_ERROR` | CLI 以 API 模式调用时接口返回失败或网络错误 |
| `NO_CONFIG` / `NO_TOKEN` | CLI 侧配置缺失 / 缺 token |

视觉兜底模式（`--visual` / `visual: true`）使用自己的一组结果码，与 UIA 路径互不重叠：

| 代码 | 触发点 |
| --- | --- |
| `VISUAL_UNAVAILABLE` | `Visual::from_config()` 失败（找不到窗口 / 无法切前台 / OCR 初始化失败） |
| `WINDOW_NOT_FOREGROUND` | 关键步骤前微信不在前台，主动中止 |
| `SEARCH_BOX_NOT_FOUND` | `Ctrl+F` 后 OCR 在搜索区读不到任何结果行 |
| `CONTACT_NOT_FOUND` | 分区过滤后没有任何及格的候选（含“最接近的候选”提示） |
| `AMBIGUOUS_CONTACT` | 多个相近候选、无法确定目标，且未配置大模型或大模型也说不准 |
| `LLM_DECISION_FAILED` | 候选有歧义且大模型调用失败（网络 / HTTP / 返回格式） |
| `TARGET_VERIFY_FAILED` | 点击后 OCR 读到的顶部标题与目标不符 |
| `OCR_UNAVAILABLE` | 截图或 OCR 调用失败 |
| `INPUT_NOT_CONFIRMED` | 粘贴 3 次后 OCR 在输入区仍读不到预期文字（或读到的与粘贴前基线完全一样，说明粘贴没落地） |
| `EMPTY_CONTENT` / `INVALID_CONTACT` | 内容为空 / 联系人名为空 |
| `CLIPBOARD_TEXT_FAILED` / `IMAGE_CLIPBOARD_FAILED` / `FILE_CLIPBOARD_FAILED` | 剪贴板写入失败，与 UIA 路径同名同义 |
| `IMAGE_URL_NOT_IMAGE` / `IMAGE_DOWNLOAD_FAILED` | 图片 URL 不是图片 / 下载失败 |
| `SEND_TEXT_ERROR` / `SEND_IMAGE_ERROR` / `SEND_FILE_ERROR` | 视觉发送流程内部异常 |

视觉模式的原则与 UIA 路径一致：**任何一次核验不过都中止**（唯一的例外是「粘贴没落地」——那是焦点问题不是内容问题，会重新聚焦再粘，最多 3 次，仍不过就中止，绝不回车）。它比 UIA 多两次 OCR 核验（标题、输入框），因为看不到控件树就只剩「肉眼」这一道保险。输入框核验每次要读两遍：粘贴前一遍当基线，粘贴后一遍比对，否则重复发送同一条文案时上一条气泡会让核验假通过。

中文提示文本沿用原版，例如：

- `未找到微信窗口，请确认微信 PC 客户端已启动并登录；如使用精简版或 Ghost 系统，请先开启一次 Windows“讲述人”以激活辅助功能。`
- `未找到微信搜索框，可能是微信版本 UI 结构变化、窗口未完全加载或系统 UI 自动化不可用。`
- `未找到聊天输入框，可能未成功进入目标会话或微信 UI 结构已变化。`
- `防串群终极拦截: {原因}，已紧急终止发送！`（图片/文件版分别是“已紧急终止图片发送！”与“已紧急终止文件发送！”）

### 3.2 重试次数与等待时长

| 动作 | 次数 | 等待 |
| --- | --- | --- |
| 激活窗口后等待 | — | 0.2 秒 |
| `Ctrl+F` 后等待搜索框 | — | 0.3 秒 |
| 聊天输入框查找 | 3（可参数化） | 每次间隔 0.15 秒 |
| 剪贴板写入 + 回读校验 | 3 | 写后 0.05 秒回读；失败后 0.1 秒再试 |
| 目标核验 `verify_active_chat` | 3 | 每次间隔 0.2 秒 |
| 图片下载 | 3 | 每次间隔 1.0 秒 |
| 图片/文件写剪贴板 | 3 | 与原版一致 |
| 输入框粘贴后等待 | — | 与原版一致（先 `Ctrl+A` 清空再粘贴） |

### 3.3 搜索、点击与输入顺序

1. 查找主窗口：先用 Win32 `EnumWindows` 拿到微信 HWND，再 `Element::from_handle` 绑定 UIA（`mmui::MainWindow` → `WeChatMainWndForPC` → 窗口 Name `微信` 的候选顺序由 `win::wechat_window_candidates` 决定）。不再从桌面根元素 `FindFirst` 遍历，避免部分机器上 `wechat_status` 卡死。
2. 激活搜索：先发 `{Ctrl}f`，读焦点元素；拿不到就按 ClassName / AutomationId 逐层探测；3.x 回退为回车确认。
3. 搜索词入框：优先写剪贴板 + `Ctrl+V`；剪贴板失败且内容是纯 ASCII 时退化为 SendKeys 逐字输入（日志告警“仅推荐英文”）。
4. 点击搜索结果：`SetCursorPos` + `mouse_event` 绝对坐标（归一化到屏幕范围），走的是 UI 元素的实际矩形中心。
5. 核验会话：输入框 Name → 顶部标题 `CHAT_TITLE_AUTOMATION_ID` → 会话项 `mmui::ChatSessionCell` / `session_item_<name>` 的 `SelectionItemPattern.IsSelected`。
6. 输入内容：`Ctrl+A` 清空 → 写剪贴板 → `Ctrl+V`；换行用 `{Shift}{Enter}`，最后 `Enter` 发送。
7. 发送前再核验一次，不一致就 `TARGET_MISMATCH_ABORT`。

视觉模式（`--visual`）的顺序完全不同，因为它拿不到控件：

1. `EnumWindows` 找微信主窗口（`Qt*` 类名 + 标题「微信」，或 `WeChatMainWndForPC`），必要时回退到 UIA 元素的 `NativeWindowHandle`；窗口被最小化到托盘时句柄仍在，允许隐藏窗口。
2. `ShowWindow` + `SetForegroundWindow` 最多 4 次；仍不在前台就 `WINDOW_NOT_FOREGROUND` / `VISUAL_UNAVAILABLE` 中止，绝不把按键发给别的程序。
3. 先发 `Esc` 收掉残留面板 → OCR 顶部区域找一条文字并**点它**当作搜索框（`Ctrl+F` 在 4.x 上经常不生效，只作第二手段）；**没识别到文字这一轮就不点击、更不粘贴**（焦点还在聊天输入框时发 `Ctrl+V` 会把名字打进聊天框）→ OCR 判面板三态（`Closed` / `Home` / `Results`，最多 3 次，失败即 `SEARCH_BOX_NOT_FOUND`）→ `Ctrl+A` `Back` → 剪贴板写入名称 → `Ctrl+V` → 截屏 → OCR 再判三态：`Results` 通过；`Home` 时要求面板里已出现目标名字；`Closed` 立刻失败重来，不空转。微信内置引擎按原图识别（默认 1x），系统引擎默认 4 倍双三次放大；`config.json` 的 `ocr_engine` / `ocr_scale` 可改。注意 4.x 的搜索框**回显时有时无**（可能永远只有灰色「搜索」占位符），所以判据只能是面板内容，不能是输入框。
4. 候选抽取不是“全图找最像”，而是先按 OCR 分区标题（最常用 / 群聊 / 联系人 / 功能 / 聊天记录 / 收藏 / 搜索网络结果）分区：只保留会话区的行，要求行首 x 落在 `[0.145W, 0.30W]`（可一次排除搜索框回显、分区标题与全部网页建议），并剔除「查看全部」、时间戳、「共 N 条」、`【…】` 预览摘要与省略号截断行；分区按出现顺序动态切换——微信 4.2 会把「搜索网络结果」放在顶部，见到它只把后续行归到 Web 分区，不能当作终止边界，后面出现本地分区标题仍要切回来。OCR 逐字加空格时标题识别/噪声/打分统一用 `normalize()` 去空白后比较。
5. 打分顺序：归一化逐字相等 = 1.0 → 候选以输入开头（输入是候选前缀，如 `双源-ERP` → `双源-ERP/WMS开发`）0.88~0.98 → 候选包含输入 0.86 → 相似度 ≥ 0.8 → 其余 0。唯一强候选（≥ 0.88）直接选用；多个候选时若配置了 `llm` 段则调用大模型（`src/llm.rs`，只返回 candidate index），否则 `AMBIGUOUS_CONTACT` 安全取消。候选池优先排除「聊天记录」分区，避免点开「搜索聊天记录」窗口。
6. 点击候选行中心 → 等 0.7 秒 → OCR 顶部标题区（从 0.28W 起，避免切掉第一个字）→ 与**选定候选的名字**比对（相等 / 包含 / 相似度 ≥ 0.7）；大模型的决议同样不能跳过这一步。
7. 粘贴内容 → OCR 输入区（窗口底部往上 195px 到 40px）确认读到预期文字 → `Enter` → 成功。`--dry-run` 在第 6 步之后返回，不粘贴不回车（会真的点开会话）。

OCR 在汉字之间会插空格、偶尔认成形近字（如系统 OCR 把「输」→「蝓」；微信 OCR 在实测中直接给出「文件传输助手」原文），所以比较前先 `normalize()`（去空格标点、常见繁简形归一），再允许相似度容错。容错分两层：候选打分允许「前缀/包含」与相似度，但只接受**唯一**强候选，多个相近候选必须由大模型裁决或直接失败；点击后的标题核验仍然独立生效，两道关都不放过歧义。

`ocr_engine=auto` 时优先微信内置 OCR：从注册表 `HKCU\Software\Tencent\Weixin`（或 `WeChat`）的 `InstallPath`、`mmmojo.dll` 所在版本目录、`%APPDATA%\Tencent\xwechat\XPlugin\plugins\WeChatOcr\<ver>\extracted` 发现依赖，调用 mmmojo 的 `StartMMMojoEnvironment`，由它按 `EXE_PATH` / `app-path` / `type=wxocr` 参数拉起 `Weixin.exe` 子进程，经共享内存握手后发 protobuf 识别请求；识别完回收子进程。微信 OCR 不可用时自动回退 `Windows.Media.Ocr`。离线包（`bundle` 生成）优先于本机安装：发现顺序是环境变量 `WECHAT_AUTOMATION_OCR_BUNDLE` → exe 旁的 `wechat-ocr-bundle\` → `%LOCALAPPDATA%\wechat-automation\wechat-ocr-bundle` → 本机微信安装目录；包内同样是 `Weixin.exe` + `runtime\mmmojo_64.dll` + `plugin\wxocr.dll`，所有传给子进程的路径都必须是绝对路径（mmmojo 子进程的工作目录与本进程不同，相对路径会导致子进程立即退出、握手超时）。注意视觉线程不能调用 `SetThreadDesktop`（`win::attach_to_default_desktop()`）：先切到 `default` 桌面再初始化 mmmojo 会以 `0x80000003`（STATUS_BREAKPOINT）终止进程，`Visual::attach` 已刻意不调用它。

按键全部经过 `keys::send_keys` 的记号解释器，支持的记号与原版相同：`{Ctrl}f`、`{Ctrl}{Alt}w`、`{Ctrl}a{Back}`、`{Shift}{Enter}`；普通字符用 `SendInput` + `KEYEVENTF_UNICODE`，避免输入法状态影响。

### 3.4 队列语义

- 队列是 FIFO，`Mutex + Condvar` 实现，对应原版的 `threading.Condition`。
- 后台 worker 一次取一条，发送完成后等待 `message_interval` 秒再取下一条。
- **sticky 联系人**：如果上一条消息的目标仍是当前微信会话，下一条跳过“搜索联系人”整段流程，直接回到输入框。这是连续发给同一个人时很快的原因，也是移植里最容易漏掉的优化。
- 单条消息失败只记录日志并返回结果，worker 继续处理后续消息。

### 3.5 配置与日志

- 配置键、类型、默认值与 Python 版完全相同（见 [guide/config.md](guide/config.md) 的配置表）。
- 日志级别名（`DEBUG` / `INFO` / `WARNING` / `ERROR`）、模块标签（如 `TARGET`）与原版一致，便于直接对照两边日志。
- 唯一的语义差异是**配置文件查找顺序**：Rust 版会依次尝试 `$WECHAT_AUTOMATION_CONFIG`、可执行文件目录、最多三级父目录、`%LOCALAPPDATA%\wechat-automation\config.json`、最后才是当前工作目录 `./config.json`，而不是固定读仓库根目录（exe 目录优先，避免从无关目录启动时读错配置）。这样从 `target\debug` / `target\release`、技能目录或任意目录运行都能找到同一份配置。日志文件跟随实际加载的配置。
- 新增 `init` 子命令，`serve` 在缺少配置时也会自动生成（随机 32 位 hex token）并打印，等价于原版 `copy config.json.example config.json` + 手工填 token。

### 3.6 有意偏差（全部有理由）

| 偏差 | 原因 |
| --- | --- |
| 出站 HTTPS 用 WinHTTP | 保持零 crate；`requests` 不可用 |
| HTTP 服务端是手写 Winsock TCP 服务 | 保持零 crate；不用 Flask / hyper |
| JSON 转义保持 Flask 风格 | HTTP 响应仍把非 ASCII 转义成 `\uXXXX`，键序与分隔符一致；仅 `send --json`（对应 `ensure_ascii=False`）直出 UTF-8 |
| 图片走 GDI+，统一转 PNG | 保持零 crate，替代 Pillow |
| UIA 走手写 COM vtable | 保持零 crate，替代 `uiautomation` |
| 队列用 `Mutex + Condvar` | Rust 没有 `threading.Condition`，语义等价 |
| `monitor` 是同一二进制的子命令 | 不再需要 Python 子进程与解释器路径 |
| `monitor` 子进程加入 Job Object | 父进程崩溃/被杀时不会残留孤儿监控进程（Python 版靠 atexit，异常退出会漏） |
| 启动时设置 Per-Monitor V2 DPI awareness | Python 版由 `uiautomation` 导入时设置，Rust 必须自己设置，否则高 DPI 下点击偏移 |
| HTTP 服务端加上限（8 KiB 请求行 / 64 KiB 头 / 8 MiB 体 / 128 连接 / 30 秒超时） | 手写 TCP 服务不能像 Flask 那样依赖成熟框架，必须有边界防护 |
| 发送入口 `catch_unwind` / 发送锁 unwind 时解锁 | Rust panic 不能穿透到队列线程；`BlockInput` 必须保证释放 |
| SendKeys 花括号转义用 `{{}` / `{}}` | Python 版的 `{{` / `}}` 对 `uiautomation.SendKeys` 非法，属于原版 bug 修正 |
| 新增视觉兜底通道（截图 + 中文 OCR） | Python 版只走 UIA；微信 4.x 空树时原版直接失效，视觉通道是能力补充而非替代 |
| 视觉模式优先用微信 4.x 自带 OCR，回退系统 OCR | 保持零依赖、零模型下载；微信 OCR 复用本机已安装的 WeChatOcr 插件与模型，系统 OCR 仅在微信 OCR 不可用时启用 |
| 新增 `bundle` 子命令（微信 OCR 离线包） | 让 OCR 脱离本机微信安装目录：把 `Weixin.exe` / `mmmojo_64.dll` / `wxocr.dll` 与模型复制到独立目录，默认自检，之后可整目录拷到别的机器 |
| 视觉模式接受「唯一强候选」（前缀/包含）而不再要求逐字相等 | 真实场景里群名常带后缀（`双源-ERP` → `双源-ERP/WMS开发`）；仍强制用选定名字做标题核验，核验不过就中止，风险与逐字匹配相同 |
| 新增可选 `llm` 段做候选决策 | 名称有歧义时让模型从工具给出的候选里挑一个，比“猜一个”安全；模型不能编造候选，返回 0 或调用失败都按失败处理，选定后仍过标题核验 |
| 新增 `--dry-run` | 真实工作群不适合试发；dry-run 只做搜索 + 点击 + 标题核验，返回解析结果，不粘贴不回车 |

## 4. 未移植内容

- **Appium / selenium 通道**：原项目里属于可选/历史路径，本项目只保留 UIA 一条主线。
- **Flask 的开发服务器特性**：自动重载、Werkzeug 调试页、表单编码解析都不复制；错误一律返回 JSON。
- **macOS 支持**：仍不支持；当前只有 Windows 全功能后端和 Ubuntu v1 后端。
- **Ubuntu v1 尚未支持**：图片/文件发送（`SEND_KIND_UNSUPPORTED`）、视觉/OCR 发送与 `ocr`、`monitor`、`bundle`、HTTP 客户端、`--search` 截图、纯 Wayland/ARM64。Windows 的 `uia`/`visual` 模式在 Linux 返回 `SEND_MODE_UNSUPPORTED`；Linux 文本发送仅 `ax`（`auto` 解析为 `ax`）。
- **Python 版的 CLI 输出装饰**（如果有颜色/表格）：`send` 只保证语义与 `--json` 结构，控制台排版不逐字复刻。

## 5. 验证清单

在目标机器上完成一次移植验收，建议按顺序：

1. `cargo build --release`：确认无警告级别的依赖问题，产物在 `target\release`。
2. `cargo test`：JSON、配置默认值、SendKeys、MD5 等纯逻辑用例全绿。
3. `wechat-automation.exe doctor counts`：微信窗口后代数量正常（几十到几百），否则先解决 UIA 环境问题。
4. `wechat-automation.exe doctor wx 6 800`：确认 `chat_input_field`、`mmui::ChatSessionCell`、搜索框仍在树里。
5. `send --to 文件传输助手 --content test --json`：确认返回 `{"code":"OK",...,"success":true}`。
6. `send` 发图片与文件各一次，确认 `%TEMP%\wechat_image_cache` 有缓存、微信侧收到的是可预览的图片。
7. `serve` 起服务，用 curl 打 `/health`、`/status`、`POST /`，比对状态码与响应体（尤其是 401 的 `无效的 token`）。
8. 故意把 `--to` 写成一个不存在的名字：应当得到 `CONTACT_NOT_FOUND` 而不是发错人。
9. `wechat-automation.exe doctor`：确认「视觉兜底」段打印 OCR 引擎配置、`OCR 可用，识别语言: zh-Hans-CN`、默认放大倍数与微信窗口位置。
10. `wechat-automation.exe ocr --window --lines`：确认能读到微信界面文字与屏幕坐标（这是视觉模式的排障入口）；再跑一次 `ocr --window --engine system --lines` 对比系统 OCR 结果。
11. `wechat-automation.exe bundle`：确认生成离线包并通过自检，`doctor` 的微信 OCR 来源变为「离线包」；随后 `ocr --image ... --engine wechat` 仍能识别。
12. `send --visual --to 文件传输助手 --content 视觉模式测试 --json`：确认日志依次出现「视觉搜索命中」「聊天标题核验通过」「输入框内容核验通过」与 `{"code":"OK","success":true}`。
13. 视觉模式下故意把前台切走（Alt+Tab）：应当得到 `WINDOW_NOT_FOREGROUND` 而不是发到别的窗口。
14. `send --visual --dry-run --to 双源-ERP --content 占位 --json`：确认日志出现「唯一的强候选」或大模型选定，标题核验通过，JSON 带 `resolved_by`，且**没有发送任何消息**。
15. 构造歧义输入（多个相近候选且未配置 `llm`）：应当得到 `AMBIGUOUS_CONTACT`，JSON 的 `candidates` 列出候选；配置 `llm` 后同一输入应能选中或返回 0，且选中后仍出现「聊天标题核验通过」。

### 5.1 Ubuntu 验证清单（M0，尚未在真机执行）

以下清单面向 **Ubuntu 22.04/24.04 x86_64、官方 Linux 微信 4.1.x、Xorg 会话**。CI 托管 runner 没有微信、显示会话、AT-SPI/XTest 目标，只能做构建与无 GUI 单测，不能替代本清单。执行前按 [guide/linux.md](guide/linux.md) 安装依赖、开启 desktop accessibility、登录官方微信（不要用 sudo 跑工具；取钥时才用 sudo `keys`）。

1. `wechat-automation --help`、`version`、`doctor --json`：确认平台是 Linux，X11、XTEST、AT-SPI、`libcrypto/libsqlite3`、`xclip` 检查有明确结果；缺项给出可执行的安装/设置建议。
2. `sudo wechat-automation keys`（或授予 `CAP_SYS_PTRACE` 后普通用户运行）：确认能扫到官方微信 PID、取到密钥；输出/权限符合 `SUDO_UID` 回写、state 目录 0700、密钥文件 0600，且不打印密钥值。
3. 用只读工具验证真实库 schema：`status` → `list_sessions` → `get_unread` → 对一个会话 `get_messages`。核对库路径、解密副本、WAL 增量、中文正文和未读语义。
4. 发送前 `send --to <自己/测试联系人> --content 测试 --dry-run --json`：确认首行是精确目标、AT-SPI 能读到 chat frame 名与会话列表 SELECTED；dry-run 不点击输入框、不写内容、不回车。故意输错标题应中止。
5. `send --to <测试联系人> --content 中文测试 --json`：确认 `backend=ax`、输入框回读一致、回车前两道信号与前台/几何/无模态检查通过、返回成功。切到别的窗口或用不存在联系人时不能发送。
6. 回车后模拟无法确认的场景：应返回 `SEND_UNCONFIRMED` 而不是自动重试；人工检查聊天记录只收到一条。确认 `Busy` / 并发发送时第二个进程得到 `BUSY`。
7. 用 HTTP `serve` 验证 `GET /health`、`GET /status`、`POST /` 的 token、参数校验、`sendpic/sendfile` 的 `SEND_KIND_UNSUPPORTED`，以及非环回地址缺 token 的拒绝；MCP stdio 启动且 11 个工具 schema 可列出。
8. `screenshot --json` 与 `screenshot --region x,y,w,h --json`：X11 下生成 PNG 且路径可读；无 DISPLAY/Wayland 不显示窗口时有清晰错误；`--search` 明确提示不支持。
9. 以干净 Ubuntu 按 [guide/linux.md](guide/linux.md) 从头走一遍；记录微信版本、桌面会话、缩放与结果。M0 的四项外部证据（安装路径、AT-SPI 树、XTest/窗口几何、真实库 schema）仍未在真机核实。
