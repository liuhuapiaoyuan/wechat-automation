# Ubuntu 支持落地方案

> 状态：设计稿，2026-12-15。写给要实现或评审这件事的人。当前只做了调研与 WSL 库级验证，**还没有改任何产品代码**。
> 关联：[架构](../architecture.md)、[读链路](read-pipeline.md)、[发送链路](send-pipeline.md)、[视觉与 OCR](visual-and-ocr.md)。

## 0. 结论

**能做，但要做成「同一个工具的两个平台后端」，不是把现有代码拿到 Ubuntu 上 `cargo build`。**

Windows 绑定是结构性的：`src/` 中几乎所有关键模块都直接调用 Win32 / COM / bcrypt / winsqlite3，而且整个 `src/` 没有一个 `cfg(windows)` 或 `cfg(target_os)` 的平台分支。把两万七千行 Rust 编译到 Linux 不是一个起点，而是拆开平台耦合之后的结果。

建议按「先读、后写、先小、后全」落地：

1. **M0（真机 Go/No-Go，1–2 天）**：在一台能跑官方微信的 Ubuntu 桌面上证明四件事：AT-SPI 树可见且结构可用；XTest 能输入；`/proc` 能读出可校验的库密钥；库能解出与 Windows 相同语义的消息。M0 没过，不进入实现。
2. **M1（可移植地基）**：`cfg` 平台分流、XDG 路径、锁、CI 的 Ubuntu job。
3. **M2（读链路）**：`keys` → OpenSSL 解密 → 系统 libsqlite3 → 复用现有解码 / 查询层 → `list_sessions` / `get_unread` / `get_messages` / `search_contacts` 等只读工具。
4. **M3（文本发送）**：AT-SPI 只读树 + X11/XTest 输入 + `xclip` 剪贴板 + 两道核验；给 `mode=auto` 加 Linux 分支。
5. **M4（补齐接口和发布）**：HTTP `serve`、`screenshot`（能过测试才承诺）、打包、文档、`doctor linux`。

**v1 的范围：** Ubuntu 22.04 / 24.04 x86_64、官方微信 Linux 4.1.x、X11（或 XWayland）会话；库读取 + 文本发送 + 截图；MCP / CLI / HTTP 三个入口；Windows 行为不变。
**v1 明确不做：** 发图片 / 文件、OCR / visual 后端、`wxocr` / `bundle`、`wxgf`、monitor / 守护、LLM 候选、WPush / HTTP 客户端、纯 Wayland、ARM64。

粗估：M0 通过后，M1–M4 各阶段范围相加约 14–23 人日，对外按 **15–25 人日** 的量级留一点缓冲；最大的不确定性在内存取钥，而不是 UI（见 §9）。这只是排期量级，不是承诺。

## 1. 现状：Windows 绑定在哪

| 能力 | 现有位置 | 现在依赖 | Linux 对应 |
| --- | --- | --- | --- |
| 无障碍 UI 树 | `uia.rs`、`uia_gen.rs`、`wechat.rs` | COM / IUIAutomation | AT-SPI2（**只读**） |
| 键鼠输入 | `input.rs` | SendInput | XTest（libXtst） |
| 窗口查找 / 前台 / 几何 | `win.rs`、`wechat.rs`、`visual.rs` | EnumWindows 等 | Xlib + EWMH |
| 截图 | `capture.rs` | BitBlt / GDI | XGetImage |
| 剪贴板 | `clipboard.rs` | Win32 clipboard 的 `CF_UNICODETEXT` / `CF_DIB` / `CF_HDROP` | `xclip`（CLIPBOARD 文本） |
| OCR / 视觉 | `ocr.rs`、`wxocr.rs`、`winrt.rs`、`visual/` | WinRT OCR、微信 DLL | v1 没有 |
| 解密原语 | `wcdb/crypto.rs` | bcrypt.dll | libcrypto.so.3 |
| SQLite | `wcdb/sqlite.rs` | winsqlite3.dll | libsqlite3.so.0 |
| 内存取密钥 | `wcdb/memsniff/` | Toolhelp32 + VirtualQueryEx | `/proc/<pid>/maps` + `mem` |
| 发送锁 | `mcp/send/lock.rs` | CreateMutexW | `flock(2)` |
| HTTP 服务端 | `http_server.rs` | Winsock | `std::net` |
| HTTP 客户端 | `http_client.rs` | WinHTTP | v1 不做（后置可考虑 curl） |
| 路径与配置 | `config.rs`、`wcdb/keys.rs` | LOCALAPPDATA、注册表、盘符 | XDG、候选根 |
| 子进程守护 | `app.rs` | Job Object | v1 不做 |
| 控制台 / DPI | `win.rs`、`main.rs` | 控制台代码页、DPI awareness | 无操作 |

两个容易低估的点：

- **Windows 的 memsniff 不是通用字符串搜索。** 它复刻 WCDB `com.Tencent.WCDB.Config.Cipher` 的两趟扫描：先找配置字符串，再顺 `node+0x28 → cfg+0x88` 的指针链读 blob，并与 16 字节循环 XOR。这些都是 Windows 二进制对象布局，不能假设 Linux 版偏移相同。Linux 版要先验证有没有同形态的结构；用 `x'<64 位 hex><32 位 hex>'` 字面量做候选、再用 page 1 的 HMAC 校验，是可先试的路线（见 §4.2）。
- **Linux 的读取权限门槛不同。** Windows 版同用户会话即可用 `PROCESS_VM_READ` 扫描；Linux 上 Yama 的 `ptrace_scope=1`（Ubuntu 默认，WSL 中实测也是 1）会阻止同用户读别的进程内存。所以取钥需要 root 或 `CAP_SYS_PTRACE`。这是有意的安全边界，不是 bug。

### 1.1 不能破坏的约束

- 不引入第三方 Rust crate；`cargo build --offline --locked` 仍是唯一构建方式（系统 C 库用 `dlopen` 运行时加载，不算 crate）。
- 读只碰解密副本，不改原库、不驱动微信窗口；写入前至少两道独立核验，认不准就中止；跨进程发送锁仍然只有一条临界区。
- 不增加任何默认外连、上传或遥测。Linux 版不因为「顺便」引入在线模型或代理。
- Windows 的现有路径与结果码不改语义；Linux 新后端是增量的。
- 免安装（不装常驻服务、不改系统）：一个二进制 + 少量系统库与 `xclip` 命令；缺依赖会给出 `apt install` 包名，构建不要求 `-dev` 头文件包。

### 1.2 为什么不选别的路

| 路线 | 为什么不作为主线 |
| --- | --- |
| 直接在 Ubuntu 上编译现有源码 | 没有平台分支，UI / 输入 / 加密 / SQLite / 网络都直连 Windows，编译错误本身就是整个移植量。 |
| 另写一个 Python / Go / Electron 版 | 快速验证可以，但会分叉语义、工具协议和发布链；与「同一个工具」的目标冲突。可作为 M0 的临时验证脚本，不进入产品。 |
| 在 Wine 里跑 Windows 微信 | 依赖重、和官方 Linux 客户端无关、维护风险高，不能算 Ubuntu 支持。 |
| 走非官方协议 / hook 微信进程 | 违背「只驱动官方 UI + 只读数据库副本」的边界，脆弱且有账号风险；不做。 |
| 用 AT-SPI 的 Action 接口写 UI | 第三方实测：微信 Qt 自绘控件上调用 `Action.DoAction` 会让微信 SIGSEGV。AT-SPI 只读，写走 XTest。 |
| 直接上第三方 Rust crate（atspi / zbus / openssl） | 破坏零第三方 crate 与离线构建的硬约束；手写 FFI 的代码量更可控，也与仓库现有风格一致。 |
| 只做发送、不做读 | 读才是这个工具的主要价值（不打扰、可检索），且官方 UI 树比读库不稳定。优先级应是读先于写。 |

## 2. v1 的能力边界

| 能力 | v1 | 说明 |
| --- | --- | --- |
| 读：会话 / 未读 / 消息 / 搜索联系人 | 目标 | 复用现有查询和解码；前提是 Linux 4.1.x 的 schema 经 M0 验证一致。 |
| 读附件：`wechat_get_attachment` | 目标（可裁剪） | 文件 / 视频路径与 `.dat` 图片可复用；wxgf 转 JPEG 后置，失败要退回缩略图 / 明确错误。 |
| `wechat_extract_keys` / `keys` | 目标 | 首次需要一次 sudo 或 `CAP_SYS_PTRACE`；之后读库不再碰微信进程。 |
| `wechat_status` / `doctor` | 目标 | 增加平台、显示、无障碍总线、窗口、数据库位置等诊断。 |
| `wechat_send_text` / `send` | 目标 | Linux 后端叫 `ax`，`auto` 在 Linux 上选它。 |
| `wechat_screenshot` | M4 | 用 XGetImage。Wayland/`XWayland` 下能否截到要实测，不过关就只支持 X11。 |
| HTTP `serve` | M4 | 用 `std::net` 补 Linux socket 层；MCP 是 stdio，不依赖它。 |
| `wechat_send_image` / `wechat_send_file` | ❌ 后置 | 需要剪贴板多格式（`CF_DIB` / `CF_HDROP` 的对应物）或文件选择框；不在 v1 冒险。 |
| `mode=visual` / OCR / `wxocr` / `bundle` | ❌ 后置 | 没有 OCR 引擎前不假装支持；传 `visual` 要明确报错，不能静默换路。 |
| `wxgf`、附件预览 | ❌ 后置 | 继续依赖 ffmpeg；文本类读取本身不依赖它。 |
| `monitor` / 守护 / WPush / LLM / HTTP 客户端 | ❌ 后置 | 都没有 v1 必需的功能；也避免首版碰 TLS。 |
| 原生 Wayland | ❌ | Wayland 没有全局输入 / 截图；官方微信在 Ubuntu 走 XWayland。v1 只承诺 X11/XWayland。 |
| ARM64 / 其它发行版 | ❌ | 官方有 ARM64 客户端，但无测试环境；先在一个架构、两个 LTS 上做扎实。 |
| Windows 行为 | 不变 | CI 继续跑 Windows；相同的 MCP / HTTP / CLI 语义。 |

范围上的一条硬原则：**Linux 版任何功能跑不通，要返回明确的「不支持」错误；不能退回盲发或用一个看起来成功的文案。**

## 3. 目标结构与分层

```text
src/
  ...现有共用部分：json / log / mcp protocol / wcdb decode / queue / 业务编排...
  platform/
    mod.rs            按 target_os 选择实现，只暴露很小的能力面
    linux/
      paths.rs        XDG、候选目录
      procfs.rs       /proc 进程发现、maps、mem 读取
      openssl.rs      dlopen(libcrypto.so.3) + EVP/PBKDF2/HMAC
      sqlite.rs       dlopen(libsqlite3.so.0)
      atspi.rs        AT-SPI2 快照（只读）
      x11.rs          窗口枚举 / 几何 / 前台 / 截图
      xtest.rs        鼠标、键盘输入
      clipboard.rs    xclip 文本剪贴板
      net.rs          以后：std::net 的 HTTP 层
  send/
    dispatch.rs       共用分派；新增 Mode::Ax
    ax_linux.rs       Linux 文本发送流程 + 核验（只放 Linux 实现）
  wcdb/memsniff/linux.rs  Linux 取钥扫描
```

具体文件名可调整，原则更重要：

- **编译期选择，不用 trait object 堆一层通用 OS 抽象。** 现有代码是编译期直接调用，继续用 `#[cfg(target_os = "linux")]` 在模块边界选择实现，最贴近仓库风格、也最容易让 Windows 路径原样通过。
- 共用领域层（MCP 工具协议、消息解码、查询语义、结果码、配置语义）不出现 Linux 条件分支；Linux 只做「能力后端」。
- 现有 Windows 模块可以不动，只在 `platform` 内做薄包装 / 重新导出。不要做一次无收益的大搬迁。
- 不引入 async / 新的运行时；沿用线程 + 阻塞 I/O。AT-SPI 快照可能需要固定线程，详见 §5.1。

### 3.1 系统库：运行时 `dlopen`，编译期不链接

Linux 后端调用五个系统库：`libcrypto.so.3`、`libsqlite3.so.0`、`libatspi.so.0`、`libX11.so.6`、`libXtst.so.6`。全部用 Rust 的 `extern "C"` 声明 + `dlopen` / `dlsym` 加载，不写 `#[link(name = ...)]`：

- 这样构建不需要 `libssl-dev` / `libsqlite3-dev` 等头文件包；Ubuntu 桌面默认装有的运行时库即可。
- 缺少哪个库在运行时报一条可执行的错误（带 `apt install` 的包名），不让进程在 loader 阶段直接消失。
- 只依赖 glibc（Ubuntu 22.04 是 2.35），这与官方客户端的最低系统要求不冲突。不要在 24.04 runner 上产出一个只能在 24.04 上跑的二进制；release job 用 `ubuntu-22.04`，24.04 只做测试。
- 用到的包名（Ubuntu 22.04 已核实）：`libssl3`（OpenSSL 3.0.2，`libcrypto.so.3`）、`libsqlite3-0`（SQLite 3.37.2，`libsqlite3.so.0`）、`libatspi2.0-0`（2.44.0）、`libx11-6`、`libxtst6`、`at-spi2-core`、`xclip`。`xdotool`、`ffmpeg`、`xvfb` 只是 M0 测试用，不是运行时依赖。
- 实施补充：libatspi 在无障碍总线缺失时经 GLib 的 `g_error` 直接终止进程。因此调用它之前先用 `gdbus` 查询 `org.a11y.Bus.GetAddress`，失败就返回正常的 `ATSPI_UNAVAILABLE` 诊断。运行依赖因此另含 `libglib2.0-bin`（提供 `gdbus`），`doctor` 也增加了 `gdbus` 检查。

### 3.2 路径、权限与锁

| 用途 | Linux 路径 |
| --- | --- |
| 配置文件 | `WECHAT_AUTOMATION_CONFIG` → exe 目录及最多三级父目录的 `config.json` → `$XDG_CONFIG_HOME/wechat-automation/config.json`（默认 `~/.config/wechat-automation/config.json`）→ `./config.json` |
| 用户级状态 | `$XDG_STATE_HOME/wechat-automation`（默认 `~/.local/state/wechat-automation`）：`db_keys.json`、解密副本缓存、日志、失败截图 |
| 跨进程发送锁 | `$XDG_RUNTIME_DIR/wechat-automation-send.lock`；目录不可用时退回 state 目录 |
| 数据库候选根 | `WECHAT_ACCOUNT_DIR` / `mcp.account_dir` → `user-dirs.dirs` 中的文档目录 + `/xwechat_files` → `~/Documents/xwechat_files` → `~/xwechat_files` → 从 `~/.config/{wechat,weixin}`、`~/.xwechat` 读到的自定义保存路径（具体以 M0 实测为准） |

- 沿用现有 `state_dir` 的调用点逐项映射；Windows 仍用 `%LOCALAPPDATA%/wechat-automation`。环境变量为空或不是绝对路径时按 XDG 规范忽略并退回默认，不把相对路径当当前目录。
- 新建的 state 目录用 0700，密钥文件 / 配置里带 token 的文件用 0600。现在 Windows 没设 `db_keys.json` 的权限，Linux 版必须设。
- 用 `flock(LOCK_EX | LOCK_NB)` 保持一个打开的 fd 到发送结束，遇 `EWOULDBLOCK` 返回现有的 `BUSY`。进程崩了内核自动释放，比锁文件 + 清理更可靠。发送锁之外，发送期间的操作仍遵守现有串行化与超时配置。
- **sudo 取钥的落点**：`sudo wechat-automation keys` 不能把密钥写到 `/root/.local/state`。当 euid=0 且存在 `SUDO_UID` / `SUDO_USER` 时，按调用者的 home 解析默认 state 目录，写完后 `chown` 给调用者；显式 `--out` 照写。密钥文件绝不打日志。
- 可选：给二进制 `setcap cap_sys_ptrace=ep` 后，普通用户也能取钥；这等价于让这个可信二进制能读任意进程内存，文档要写清风险，提供「每次 sudo」为首选。

## 4. 读链路：算法和查询复用，只换字节来源

[read-pipeline.md](read-pipeline.md) 里的 SQLCipher 4 参数、WAL 重放、增量缓存、消息解码与未读语义都是平台无关的资产。Linux 版不复制这些规则，只替换三个后端：取密钥、密码原语、SQLite。其余代码走同一条 `KeyStore → Cache → Db → Decode → 视图` 路径。

### 4.1 账号与数据目录

第三方证据给出的默认落盘路径是 `~/Documents/xwechat_files/<wxid>/db_storage`。Linux 上的自动发现按下面的顺序，但**显式配置无效即报错、不回退**（沿用现有规则）：

- `WECHAT_ACCOUNT_DIR` / `mcp.account_dir`：沿用现有语义，可指账号目录或上一级 `xwechat_files`。
- 读 `$XDG_CONFIG_HOME/user-dirs.dirs` 的 `XDG_DOCUMENTS_DIR`，加 `/xwechat_files`。这是 XDG 的文档目录定义，不能假设存在同名环境变量。
- `~/Documents/xwechat_files`、`~/xwechat_files`（AppImage / bwrap 会落到后者；具体以 M0 为准）。
- 在 `~/.config/{wechat,weixin}`、`~/.xwechat` 里读到的显式保存目录。

账号判定沿用 `db_storage/message/message_0.db` 是否为普通文件；多账号仍按 `db_storage/message` 最新文件 mtime 选活跃账号；`wechat_status.local_db.searched_roots` 要返回 Linux 真正找过的路径（不打印 token / 密钥）。Linux 官方 4.1.x 之外的旧版目录（`WeChat Files` 等）不在 v1 尝试范围。

附件的 `.dat` 解密（V1 / V2）只依赖算法和文件名，M2 可复用；文件与视频本来就直接给 `msg/file`、`msg/video` 路径。`wxgf → JPEG` 要调 `ffmpeg`，放后面：没有 ffmpeg 或转换失败时要给缩略图 / 明确错误，不能返回坏图。v1 不承诺 wxgf 原图转换。

### 4.2 取密钥：唯一需要额外权限的一步

Linux 版不能照搬 Windows 的内存偏移，但 `keys` 的契约保留：扫描正在运行的微信 → 验证候选 → 写 keys 文件 → 只回数量与 pid，密钥绝不进入 MCP 返回值，也不进日志。

1. **找进程**：遍历 `/proc/<pid>/{comm,exe,cmdline}`，用实测的安装路径、可执行文件名与 cmdline 组合识别微信（官方 Linux 包常见 `/opt/wechat/wechat`）；不写死 pid，也不把任何名叫 wechat 的进程都算进来。确认目标与当前用户身份符合权限模型。
2. **读内存**：解析 `/proc/<pid>/maps`，只碰可读区域；用 `/proc/<pid>/mem` 的 `pread` 分块读。不调用 `ptrace(PTRACE_ATTACH)`，不写内存、不注入、不暂停微信。读失败的区域跳过并累计原因；对单块和总扫描量都设上限，不把全部内存读进一个 buffer。
3. **候选**：优先在可读的匿名 / 私有区域里找 `x'<64 位 hex>'` 或 `x'<96 位 hex>'` 形式的字面量；后 32 位 hex 当 salt。分块扫，块间保留足够重叠，避免把跨块候选切断。Windows 的 `Config.Cipher` + 指针链 + 32 字节 XOR 结构只作为 M0 的候选方向，**未实测前不写任何偏移**。
4. **验证**：每个候选都用与 Windows 相同的 `verify_candidate` 方法，校验 page 1 的 HMAC-SHA512；通过才写 `db_keys.json`，沿用现有 JSON 形状，不新增格式。快校验走 `verify_file_key` 的 HMAC 路径，不跑 256000 次 PBKDF2 做全量筛选。
5. **权限**：Ubuntu 默认 Yama `ptrace_scope=1`。euid=0 或有 `CAP_SYS_PTRACE` 才能读别的进程的 mem；权限不够要在尝试前返回可操作错误：先试 `sudo wechat-automation keys`，第二选择是解释 setcap 的等价风险。sudo 产物写回 SUDO_UID 的 state 目录并 chown（§3.2）。

**M0 的 Go/No-Go**：如果字面量扫描一无所获，只允许在临时探针里找 `Config.Cipher` 一类结构；必须拿到实测出的结构才写进产品。几条路都不通就停下来重新决定范围，不在没有证明取钥可行时承诺「Ubuntu 能读」。发送本身可独立做（UI 搜索不依赖数据库），但那是另一个取舍，不是 M2 的替代品。

### 4.3 OpenSSL 后端：只替换 bcrypt 原语

`wcdb/crypto.rs` 的页面布局、派生参数、WAL 帧格式与 HMAC 范围是协议，不是 Windows 细节，应保留为共用常量和共用代码。把 BCrypt 调用收敛成三个原语：PBKDF2-HMAC-SHA512、HMAC-SHA512、AES-256-CBC / ECB；Linux 用 `libcrypto.so.3` 的 EVP 实现。

| 现在通过 bcrypt 做 | Linux `libcrypto` 对应 |
| --- | --- |
| `BCryptDeriveKeyPBKDF2` | `PKCS5_PBKDF2_HMAC(..., EVP_sha512())` |
| `BCryptCreateHash` / HMAC | `HMAC(EVP_sha512(), ...)` 或 EVP_MAC |
| `BCryptDecrypt` 的 CBC / ECB | `EVP_aes_256_cbc()` / `EVP_aes_256_ecb()` + `EVP_Cipher*` |
| 比较 MAC | `CRYPTO_memcmp`（常量时间） |

- 页解密要显式 `EVP_CIPHER_CTX_set_padding(ctx, 0)`；每次调用都检查返回值，不能只看最后一步。
- 密钥与明文 buffer 用后 `OPENSSL_cleanse` 清零，不打印。
- Windows 的 bcrypt 实现原样保留；两边共用现有 Python `hashlib` / `hmac` 向量测试。再补：错误返回、空密钥、错误长度、错误 padding 的边界用例。
- `aes_ecb_decrypt` 的附件解密也走这里，但 M0/M1 只跑密文向量，不依赖附件下载。

### 4.4 SQLite：系统 libsqlite3，用 `dlopen`

Ubuntu 22.04 已确认有 `libsqlite3.so.0`（SQLite 3.37.2）；24.04 更新。Linux 复用同一个 sqlite3 函数面（`open_v2` / `prepare_v2` / `bind_*` / `step` / `column_*` / `errmsg` / `close`），打开的是解密后的**明文副本**，所以完全不涉及 SQLCipher 扩展或 `sqlite3_key`。

- 查询 SQL 原样复用（`Msg_<md5(chat_id)>` 分片、`sqlite_master` 探测、排序、过滤都不改），只用 `dlopen` 绑定换掉 `winsqlite3.dll` 的导入。
- 先核对现有查询没有用 SQLite 3.43 才有、3.37 没有的语法；M0 用真实 Linux 库跑完主要查询。若确实用到，优先改写 SQL，不引入捆绑 C。
- 缺库的报错要带 `apt install libsqlite3-0`；读能力不可用不应拖垮文本发送。`wechat_status` 仍应成功返回，并说明缺什么。

### 4.5 解密副本、刷新与权限

缓存与增量逻辑沿用 [read-pipeline.md](read-pipeline.md) §5，不另造一套：

- 位置：`$XDG_STATE_HOME/wechat-automation/db_cache/<账号>/<库名>_<8 位 hash>.db`，旁有 `.meta.json`。state / 缓存目录 0700，明文副本 0600；文件先写 `.tmp.<pid>` 再 rename。
- 新鲜度用源库 `mtime + size`；主库变大只解新增页；WAL 从上次 `(salt, last_frame_offset)` 重放；salt 变或 mtime 变小就整库重建。原库始终只读打开，**永不写回**。
- 复制源库 / WAL 时要用现有快照和重试策略；微信正在写时遇到半帧或重试仍失败，返回可重试错误，不把半截 WAL 当成功。
- 清理沿用 LRU 和上限；保留 `session.db` 与最近用过的分片。
- 密钥过期 / 换账号后，`KeyStore::ensure` 的失败要提示重新 `keys`，不要把旧密钥反复重试到超时。

### 4.6 读工具验收口径

- MCP / CLI 同名同结构：`wechat_list_sessions`、`wechat_get_unread`、`wechat_get_messages`、`wechat_search_contacts`、`wechat_status`、`wechat_extract_keys`；`wechat_get_attachment` 在基础读链路通后接入，先支持文件 / 视频路径与 `.dat` 图片解密。
- 相同的未读语义：读库不标已读、不改原库。用同一份数据比较 Windows / Linux 的 session 数与 message 字段、顺序（schema 一致时应完全一致）。
- 平台相关路径返回 Linux 路径；`wechat_status` 加 `platform: linux` 及 `ax_usable`、`atspi`、`x11` 状态。旧字段 `uia_usable` 可保留但为 false，并说明不适用。
- `wechat_status` 在没 keys / 没库 / 缺系统库时也必须成功返回，说明读能力缺什么；不能整个工具报错退出。

## 5. 写链路：AT-SPI 只读，XTest 写

### 5.1 AT-SPI2：只读树是观察手段，不是写入 API

- 通过 `libatspi.so.0` 的**只读**接口拿 desktop → 应用 → frame → 子节点。对象只使用 `role`（数值，不比较本地化 role 名）、`name`、state 集合、extents、child 索引；每次操作后重新取快照，不复用过期的 accessible 指针。
- 进程归属用 PID 与 `/proc` 的微信进程对应，不只靠标题「微信」；M0 要验证 `atspi_accessible_get_process_id` 可用。AT-SPI 没有 `class_name` / automation id，所以选择器只能靠 role + name + 结构 + 几何。
- **符号白名单**：只导入 `get_child_count` / `get_child_at_index` / `get_name` / `get_role` / `get_state_set` / `contains` / `get_extents` 等 getter；绝不调用或链接 `atspi_action_do_action`、任何 `editable_text_set_*` / selection setter。第三方实测对微信 Qt 自绘控件调 `Action.DoAction` 会 SIGSEGV。原生崩溃不可 catch，要靠代码里没有写入路径来保证。
- 快照设上限：深度、节点数、超时。第三方实测全树约 0.3–0.5 s；发送一次会取多次快照，留出 5–10 s 的节奏预算，不要额外每步重扫整个 desktop。
- `SHOWING` 是必要过滤：第三方实测模态弹窗出现时，其它节点可能全部丢 SHOWING。流程开始时先确认没有模态弹窗；发现就中止并返回原因，不凭坐标猜按钮去关弹窗。
- 聊天输入框的 AT-SPI `name` 不稳定（可能是会话名或占位符「输入」）。按当前 chat frame 下的 TEXT 角色，结合下半屏、面积、可编辑 / Text 接口选；多个满足就报 `CHAT_INPUT_NOT_FOUND`，不点第一个。
- 无障碍总线不一定是 session bus，`libatspi` 会处理发现；拿不到就返回 `ATSPI_UNAVAILABLE`，并提示：要登录桌面会话；`gsettings set org.gnome.desktop.interface toolkit-accessibility true` 或启动微信前设 `QT_LINUX_ACCESSIBILITY_ALWAYS_ON=1`；不要用 sudo 跑发送。`doctor` 给提示，不自动改系统设置。

### 5.2 X11：窗口、前台与几何

- `XOpenDisplay(NULL)`（DISPLAY 必须属于同一用户）。通过 `_NET_CLIENT_LIST` / `_NET_WM_PID` / `_NET_WM_NAME` 找微信的主窗口，与 `/proc` 的 PID 交叉；老式 WM 读不到时可退回 `XQueryTree` + `WM_NAME`。不靠「标题等于微信」这一条猜。
- 激活窗口：向 root 发 `_NET_ACTIVE_WINDOW` ClientMessage；随后用 `_NET_ACTIVE_WINDOW` 属性与 `XGetInputFocus` 确认当前前台确实是该窗口（或其子窗口）。确认不了 → `WECHAT_WINDOW_NOT_FOREGROUND`，不输入。
- X11 的窗口几何（`XGetWindowAttributes` + `XTranslateCoordinates` 到 root）是屏幕坐标的真源。AT-SPI 的一个 chat frame 不一定是独立 X11 窗口；别把两者的拓扑等同。
- Xvfb 测试常没有窗口管理器，EWMH 不存在。生产必须有 WM；测试可用轻量 WM（如 openbox），或单独写只给测试用的 `XSetInputFocus` 分支。

### 5.3 XTest：输入的最后一段

用 `libXtst.so.6` 的 `XTestFakeMotionEvent` / `XTestFakeButtonEvent` / `XTestFakeKeyEvent` + `XFlush`。键盘用 `XStringToKeysym` / `XKeysymToKeycode` 查 keycode，不写死数字（不同键盘布局的 keycode 不同）。

- 只做需要的键：Ctrl+V、Ctrl+A（清空选择）、Backspace、Return。按修饰键必须用 down / up 事件包围，异常路径也要释放；用完后用 `XSync` 确认队列送完。
- `XTestQueryExtension` 缺失时返回 `XTEST_UNAVAILABLE`。XTest 事件只会送到当前 focus；所以上面的前台确认与每次发送前复核不能省。
- 同一用户同时在用桌面时可能抢焦点。没有「内核级独占输入」；用短临界区 + 每次操作前的新鲜快照和前台检查把风险降到最低，失败就返回，不重放已发出的输入。

### 5.4 剪贴板：`xclip` 是外部进程，不能挂着管道等 EOF

中文必须走 CLIPBOARD 文本 + Ctrl+V；`xdotool type` 对 Unicode 不可靠（第三方证据），v1 **不做逐字兜底（ASCII 也不做）**，失败就 `CLIPBOARD_TEXT_FAILED`，不冒发出半句话的风险。

- 用 `xclip -selection clipboard -in`，stdin 写 UTF-8。第三方实测它会 fork 出常驻子进程持有 selection，且继承 stdout / stderr：如果一边捕获这两根管道一边 `wait`，会永久挂起。实现的 stdout / stderr 要指向 null，stdin 写完关闭，**不要**等待一个没关管道的子进程。
- M0 实测 `-loops 1`（服务一次粘贴后退出）和子进程回收方式；若不能用，保留 xclip 子进程到粘贴完成再终止。别制造僵尸进程。
- 只设 CLIPBOARD，不动 PRIMARY；发送后尽力恢复原文本剪贴板（失败只记日志）；v1 不处理图片剪贴板。
- 写入输入框后，从 AT-SPI 的 Text 接口回读内容和长度，与待发送文本完全相等才继续。M0 必须先确认能读；读不到就不把 M3 标为完成，也不能用「我设置过剪贴板」冒充成功。
- 用中文、多行、emoji 测；长度按 UTF-8 字节与字符都能对上（以微信回读的文本为准，不只看字节数）。

### 5.5 一次文本发送的闸门

沿用四条不变量（同目标、宁可不发、单操作者、失败有稳定码）；不沿用 UIA 的字段语义。Linux 用两个不同控件的信号：**(A) 当前顶层会话 frame 的 name 等于目标显示名；(B) 主窗口「会话」列表里对应项是 SELECTED 状态。** 两个必须同时成立。M0 若发现官方微信 4.1.x 实际没暴露其中某个，就找第三个独立信号补上；凑不齐就不发。

1. 拿 `flock`；超时返回 `BUSY`。确认 `DISPLAY` 可用、当前用户会话的 AT-SPI 可用、微信在运行。
2. 解析目标：优先按 M2 的会话 / 联系人库把 `to` 解析成聊天 id 与显示名；同名多个就 `TARGET_AMBIGUOUS`，不点。只给显示名时要求**唯一精确匹配**，v1 不做前缀 / 模糊 / 拼音匹配。
3. 找主窗口（AT-SPI 以 PID 对，X11 以 PID 对），确认没有模态弹窗、`SHOWING` 正常；激活并用 5.2 的方式确认在前台。
4. 找主窗口的「会话」列表和搜索框（role + 结构 + 位置，不靠固定 name）。用剪贴板 + Ctrl+V 输入目标名，等列表稳定。候选只取**唯一精确匹配**的那一行，否则 `SEARCH_RESULT_AMBIGUOUS`。
5. XTest 点击该候选。重新取快照，要求 (A)(B) **同时**成立；同名别的 frame、选中的是另一项、或找不到任一信号都返回 `TARGET_VERIFY_FAILED`。
6. 再次确认前台没被抢、没有弹窗。在当前 chat frame 里找输入框（§5.1），点击聚焦。写内容前再确认一次 (A)(B)。
7. 剪贴板 + Ctrl+V。通过 AT-SPI Text 回读，内容 / 长度不一致就清掉重试（沿用现有重试次数），仍失败就中止。**按回车前最后核验** (A)(B)、输入框内容与前台窗口，再用 XTest 按 Return。
8. 等 UI 稳定，至少确认输入框已清空、仍是同一 chat frame、没有错误弹窗；若能从消息列表读到刚发的正文，再比一次。否则返回 `SEND_UNCONFIRMED` / 对应错误，不谎报成功。
9. 释放锁，尽力恢复剪贴板。

`dry_run` / 人工确认沿用既有语义：走完定位和核验，但不写内容、不按回车。

回车后如果超时或界面没确认，**不能自动再按一次回车**；返回 `SEND_UNCONFIRMED` 让用户核对，避免重复发送。

### 5.6 模式和失败语义

`Mode::{Auto,Uia,Visual}` 增加 `Ax`；配置和 CLI 的 `mcp.send.mode` / `--mode` 都要能解析 `ax`。

| 请求 | auto | uia | visual | ax |
| --- | --- | --- | --- | --- |
| Windows | 原样：probe UIA → 必要时 visual | 原样 | 原样 | `SEND_MODE_UNSUPPORTED` |
| Linux | 只走 ax，失败不 fallback | `SEND_MODE_UNSUPPORTED` | `SEND_MODE_UNSUPPORTED` | ax |

Linux 的 `auto` 不做 `probe_uia`，ax 不可用也不落到未实现的 visual；`should_fallback` 只保留 Windows 语义，平台分派放在它之前。Linux 上 `send_image` / `send_file` 要在任何 UI 操作前返回 `SEND_KIND_UNSUPPORTED`。

`wechat_status.wechat` 保留旧字段并新增 `ax_usable` / `atspi` / `x11` 状态；`uia_usable` 为 false 并说明不适用。错误文案要带中文原因和下一步；下面用到的 `SEND_MODE_UNSUPPORTED`、`TARGET_AMBIGUOUS`、`SEARCH_RESULT_AMBIGUOUS`、`SEND_UNCONFIRMED` 是建议名，实现时统一编入现有错误表。

### 5.7 坐标与 HiDPI：以 X11 窗口几何为真源

第三方实测的 Xvfb 坑：物理窗口 `(200,150)`、`292×396`，AT-SPI extents 报 `(192,144)`、`280×380`，按 AT-SPI 直接点会偏左上；根因是 100 DPI 的 Xvfb 与 96 DPI 逻辑像素之间约 1.0417 的换算。**不要把这个数字写成常量。**

1. 找窗口用 X11 根坐标；AT-SPI extents 只作同一快照里的相对参照。
2. 用 X 窗口几何与 AT-SPI 顶层 frame extents 算当前缩放 / 偏移，误差超过阈值（M0 后固定，先按 2 px 试）返回 `GEOMETRY_MISMATCH`，不点。
3. 点击屏幕坐标 = X11 窗口根原点 + 用已验证比例换算后的相对点。每次点击前重新查窗口位置（用户可能移过窗口）。测试覆盖 1× / 1.25× / 1.5×。
4. 能走快捷键的地方（Ctrl+V、Return）就不点小按钮；按回车前做最终核验。

### 5.8 Wayland：兼容 XWayland，但不是原生 Wayland

Ubuntu 22.04 / 24.04 默认是 Wayland 会话。官方微信是 Qt 应用；如果它走 XWayland 的 X11 窗口，AT-SPI（独立 D-Bus）仍可能可读，XTest 也可能可用。但是否成立要看实际环境，M0 必须分别测「Ubuntu on Xorg」与「默认 Wayland」。

- 文档的完整支持条件是登录 `Ubuntu on Xorg`（没有该会话时不得虚构）。Wayland 会话下只有在 `DISPLAY` 可用且微信确实有 X11 窗口时才走 XWayland 路径；可用 `QT_QPA_PLATFORM=xcb` 与 `QT_LINUX_ACCESSIBILITY_ALWAYS_ON=1` 启动。
- 如果微信是原生 Wayland 窗口（没有 X11 窗口 / 测试失败），返回 `WAYLAND_UNSUPPORTED`，不尝试 portal 全局输入。截图在 XWayland 上只算实验性；X11 才承诺。
- 只改微信进程的环境（用户命令）而不是悄悄改 `~/.profile` / gsettings；`doctor` 只报告建议。

## 6. 接口、网络与截图

### 6.1 MCP / CLI / HTTP 的统一语义

- 11 个 MCP 工具不要因为平台不同而悄悄消失：只读在 M2 接入，文本发送在 M3，截图在 M4；未接入的调用返回像 `LINUX_NOT_IMPLEMENTED` / `SEND_KIND_UNSUPPORTED` 这样的稳定错误，并说明可用的替代路径。
- CLI 保留现有子命令与参数；`--mode ax` 是新增值。`wechat_send_text` / `send` 的输入输出字段除了平台路径与新增状态，不改已有名称。
- `wechat_status` 是排障入口：应列出平台、微信窗口 / AT-SPI / X11、keys、db_cache、`ax_usable` 和依赖库状态。它必须在不依赖数据库的情况下也能成功回答。

### 6.2 HTTP `serve`：用 `std::net` 补一个 socket 后端

`http_server.rs` 现在走 Winsock。M4 的 Linux 适配只需把监听 socket 的 accept / read / write 换成 `std::net::TcpListener` / `TcpStream`（std 自带，不加 crate）；请求解析、路由、鉴权 token、入队和错误结构尽量复用现有纯逻辑。Windows 的 Winsock 路径可以原样保留，避免没有必要的回归。

- 默认仍然只绑 localhost（保持现有 host 默认值）；非环回监听必须要求 token，日志不打印 token 和正文。
- 端口占用 / bind 失败的文案要带配置键；MCP 是 stdio，不应受 HTTP 端口冲突影响。
- MCP 和 CLI 是 v1 的第一入口，HTTP 是 M4。如果部署场景必须有 HTTP，它应该算到 v1 的必须项里。

### 6.3 不做的网络路径

`http_client.rs` 走 WinHTTP，`llm` 和其它候选依赖它。Linux v1 不做 TLS 客户端（零第三方 crate，不可能从 std 拿到）；`llm.enabled` 或任何需要出站的配置要明确报禁用，不能悄悄跳过。WPush、monitor 同理。以后若真需要，宁可 `curl` 子进程 + 明确的依赖检查，也不把 TLS 手写进这版。

### 6.4 `wechat_screenshot`

用 X11 的 `XGetImage` 截微信窗口，复用现有 PNG 编码 / 返回结构；仅在 X11 下承诺，XWayland 的结果按 M0 实测决定（被遮挡 / 合成器下可能拿不到，失败了就 `SCREENSHOT_UNAVAILABLE`，不要返回黑图）。截图不依赖 OCR，可单独在 M4 验收；宿主看到的图仍可自行判断坐标，但 v1 的自动发送不使用截图。

### 6.5 打包和文档

- release 用 `ubuntu-22.04` 生成 `wechat-automation-linux-x64`（或 tar.gz + sha256），利用 glibc 2.35 基线；24.04 只做测试。不要用 24.04 runner 产出「只能在 24.04 跑」的二进制。
- 更新 `README.md` 的「不做 macOS / Linux」、`docs/architecture.md`、`docs/porting.md`、`docs/guide/troubleshooting.md` 与 `docs/guide/config.md`；新增 `docs/guide/linux.md`（安装、apt 依赖、`sudo keys`、Xorg/Wayland、`mode=ax`、诊断）。
- `SKILL.md` / 脚本补 Linux 分支：按 OS 选 `bin/wechat-automation-linux-x64` 或 `.exe`；`wechat.ps1` 不适用于 Linux，给等价的简单 shell 入口或不改协议的直接调用。
- 所有发布检查仍保留现有 CI 守卫（只能有一个 `skills/wechat-automation/SKILL.md`）。

## 7. 里程碑、产出与验收

每个里程碑都能独立停下。M1–M4 各阶段范围相加 14–23 人日，对外按 15–25 人日量级留缓冲；M0 另算 1–2 天。假设实现者熟悉 Rust 与 Linux 桌面 API，不含等测试机。M2 / M3 在接口上可并行；单人按顺序。

### M0 — 真机验证（1–2 天，Go/No-Go）

要求一台跑官方微信 4.1.x 的真实 Ubuntu 桌面（不是 WSL），能登录一个测试账号。分别用 Xorg 与默认 Wayland 会话；至少准备一个正常单聊、一个群聊、一组同名联系人和一条中文多行内容。

- 记录环境：Ubuntu 版本、内核、桌面、微信版本 / 安装路径、`XDG_SESSION_TYPE`、`DISPLAY` / `WAYLAND_DISPLAY`、glibc、OpenSSL、SQLite、AT-SPI。
- 抓一次完整 AT-SPI 快照：主窗口 / 应用 PID / 「会话」list / 当前 chat frame / 搜索框 / 聊天输入框 / 消息列表的 role、name、state、extents。验证 (A) frame name 与 (B) SELECTED 是否都存在、是否稳定，输入框 Text 能否回读。测量一次快照耗时。
- 在 Xorg 和默认 Wayland 下各试一次 X11 窗口枚举、前台确认、XTest 点击 / Ctrl+V / Return；确认 AT-SPI 的坐标和 X11 根坐标如何换算。
- 用 `sudo`（或临时 cap）读 `/proc/<pid>/mem`，找可读的 `x'<hex>'` 候选，用 page 1 HMAC 校验；若没有，记录 Windows 式 Config.Cipher 结构是否存在。确认 Linux 的 `wechat` 进程识别办法。
- 解一个真实 `db_storage` 的 `session.db` / message，确认表结构、字段和现有 Windows 查询的兼容性；不需要在这时写产品代码。
- 产出一页 `docs/design/linux-m0-result.md`：只写脱敏结论、版本、命令输出摘要和 role/state 名字，绝不写密钥、聊天正文或原始截图。

**过线条件（必须全满足）：** 至少一套受支持会话里能拿到两个独立于同一控件的目标核验信号；能从 AT-SPI 读回输入框文本；XTest 能完成点击、粘贴、回车；能读到并 HMAC 验证真实库密钥；SQLite 能读出真实消息。任何一条不过，就停在这里记录结果、重新决定范围，不进入 M1–M3。

### M1 — 可移植地基（2–4 天）

- 用 `cfg(target_os = ...)` 把现有 Windows 模块和 Linux 新模块分隔开；Windows 侧尽量只是薄包装，不搬动业务代码。
- XDG 配置 / 状态目录、配置文件搜索顺序、state 权限、`flock` 发送锁；`keys` 的 sudo 归属规则。
- CI 增加 Ubuntu 22.04 / 24.04 的 build + test；明确哪些单元测试只在 Windows 跑，哪些是跨平台共用。
- 验收：两个 Ubuntu 上 `cargo build --release --offline --locked` 成功；`cargo test --offline --locked` 通过；`--version` / `--help` 可运行；路径与锁测试覆盖；Windows 的 build 和现有测试仍通过。

### M2 — 读链路（4–6 天）

- `/proc` 取钥、libcrypto 后端、libsqlite3 绑定、XDG 账号发现与缓存；接上只读 MCP / CLI。
- 验收：`keys` 能用 sudo 成功并写 0600、owner 正确的 keys；返回只有数量 / pid，不出密钥；权限不足有可操作错误；`wechat_list_sessions` / `get_unread` / `get_messages` / `search_contacts` 在真实账号上可用；读前读后原库 hash 不变；WAL 刷新、缓存命中 / 重建、缺库 / 缺 key 的报错都有实测。
- 附件：先保证文件 / 视频路径与 `.dat` 图片解密；wxgf 转换可留到后面。

### M3 — 文本发送（5–8 天）

- AT-SPI 快照、X11 窗口、XTest 输入、xclip、新的 `ax` 后端和模式分派。
- 验收至少覆盖：中文 / 多行 / emoji 发给「文件传输助手」；群聊；唯一精确名；同名多个拒绝；名字不存在拒绝；非前台能激活或失败；中途焦点被抢中止；输入框回读不一致中止；回车前最终核验失败中止；第二进程拿锁返回 `BUSY`；`dry_run` 不写入；`mode=uia/visual` 明确拒绝；`send_image/file` 不执行 UI 动作。
- 回车的输入一旦发出，超时/不确定时**不能自动重试**，返回 `SEND_UNCONFIRMED` 让用户核对，避免重复发送。
- 验收：至少一条消息能被另一个客户端 / 手机看到；从读取链路看到刚发的消息；`wechat_status` 的 `ax_usable` 正确。

### M4 — 接口补齐与发布（3–5 天）

- HTTP `serve`、`wechat_screenshot`（条件：X11 测试过）、`doctor linux`、release 资产和所有文档。
- 验收：HTTP 的鉴权、错误结构、token 与原 API 一致；截图能拿到完整窗口；在一个干净 Ubuntu 22.04 / 24.04 上按文档从 release 二进制开始能走完「装依赖 → doctor → keys → 读 → 发文本」；文档里的限制与实现一致。

## 8. 测试矩阵

| 层 | Ubuntu 22.04 | Ubuntu 24.04 | Windows |
| --- | --- | --- | --- |
| build / unit / contract（CI） | 必跑，release 产物在这里 | 必跑 | 必跑，不回归 |
| crypto 向量（Python hashlib/hmac） | 必跑 | 必跑 | 已有 |
| 路径 / 锁 / 模式解析 / snapshot parser 单测 | 必跑 | 必跑 | 已有，共用 |
| 真实微信端到端 | 人工 / 自托管机必跑 | 必跑 | 已有回归 |
| 干净 VM 安装文档 | 必跑 | 必跑 | 已有 |

- GitHub 托管的 Ubuntu runner 没有微信和桌面会话，**不能**拿它证明 AT-SPI / XTest 可用。CI 只证明编译、单元、契约；真实端到端是发布门禁的一部分，由真实桌面或自托管 runner 跑，结果记录版本。
- 真机端到端环境至少四格：22.04 + Xorg、22.04 + 默认 Wayland（XWayland）、24.04 + Xorg、24.04 + 默认 Wayland。每格记录会话类型、微信版本、是否通过；XWayland 不过就标为支持边界，不假装一样。
- 可保存脱敏后的 AT-SPI snapshot 作为选择器回归数据；不提交真实账号、聊天内容、完整密钥或截图。测试脚本不能依赖固定 pid 或当前用户名。
- 性能基线：记录 `xtree` 一次耗时、一次发送总时长。第三方在全树上 0.3–0.5 s，目标不应明显超过；没有达标先找原因，不无限加 sleep。
- Windows 回归：改 `dispatch`、`platform` 边界后必须跑 Windows build / test，并在真实微信上发一条文本；防止 Linux 改动让 UIA 分支行为漂移。

## 9. 风险与止损线

| 风险 | 依据 / 触发 | 影响 | 缓解与停止线 |
| --- | --- | --- | --- |
| Linux 内存取钥不可行 | 偏移与 Windows 不同；Yama 挡读 | 全部读能力 | M0 先试字面量 + HMAC 验证；不猜偏移；不通过就停读链路，重新决定范围 |
| AT-SPI 信号不够 | 无 class_name / auto_id；SELECTED 或 frame name 可能缺失 | 无法保证发给正确的人 | M0 实测；至少两个不同控件的独立目标信号；凑不齐就不做发送 |
| AT-SPI 写接口导致微信崩溃 | 第三方实测 DoAction 在 Qt 自绘控件 SIGSEGV | 进程崩 / 数据风险 | 只导入只读 getter，不导入 action / editable_text 写符号；代码评审检查 |
| 输入框 Text 无法回读 | AT-SPI 对不同控件的 Text 支持不同 | 无法证明内容正确 | M0 验证；读不到就不完成 M3，不拿「剪贴板设过」充数 |
| 焦点竞争 / 用户同时操作 | XTest 是全局输入；窗口随时可被抢 | 发错人或内容丢失 | 锁 + 每步新鲜核验 + 回车前终验；不确定中止；回车后不自动重试 |
| Wayland 限制 | portal 不提供全局输入；XWayland 行为不同 | 默认会话不工作 | 完整支持以 Xorg 为基线；XWayland 仅 M0 实测后声明；原生 Wayland 返回 `WAYLAND_UNSUPPORTED` |
| DPI / 坐标换算错 | Xvfb 100 DPI 与 96 逻辑像素 → 1.0417 偏移 | 点到别处 | 用 X11 窗口几何作真源并核对 AT-SPI extents，误差超阈值拒绝点击；测试多缩放 |
| 微信更新改变 schema / UI | 官方客户端更新；Linux 4.1.x 仍在演进 | 读错、发送失败 | `doctor` 报版本；schema 和选择器回归；失败返回清楚错误；不静默降级 |
| 缺系统库 / xclip / ffmpeg | 非完整桌面安装；精简系统 | 功能不可用 | 运行时 dlopen；doctor 给 apt 包名；读 / 发文本可各自降级但不能谎报；ffmpeg 仅附件转换 |
| 权限和隐私 | sudo 能读任意内存；缓存是明文副本；剪贴板带内容 | 本机数据暴露 | 密钥 0600、目录 0700；不写日志；最小读取范围；默认 sudo 一次；文档写明 setcap 风险；不用 sudo 跑发送 |
| sudo 后密钥写错目录 | `/root/.local/state` 用户读不到 | 取钥「成功」却读库失败 | 用 `SUDO_UID` / `SUDO_USER` 解析调用者 home、写后 chown；实测验证 |
| 第三方实测和本机不同 | 外部证据版本 4.1.13.29 / Xvfb；我们的版本可能不同 | 设计假设失效 | 每条外部结论列入 M0 复核；文档标「待复核」；不把 px、role 名写死成唯一真相 |
| 没有真实测试机 / 只靠 WSL | WSL 无 Display、无微信、无 rust | 无法证明 UI / 取钥 | 这是 M0 的前提；在拿到真实桌面之前只做方案，不声称支持 |

## 10. 证据与参考

### 10.1 本机已在 WSL 验证的数量级事实（2026-12-15）

| 项 | 结果 |
| --- | --- |
| 系统 | Ubuntu 22.04.5 LTS，WSL2，kernel 6.18.58.1-microsoft-standard-WSL2 |
| glibc | 2.35-0ubuntu3.18 |
| OpenSSL | 3.0.2 15 Mar 2022，libssl3 3.0.2-0ubuntu1.31 |
| SQLite | 3.37.2，libsqlite3-0 3.37.2-2ubuntu0.10 |
| AT-SPI | libatspi2.0-0 2.44.0-3；at-spi2-core 2.44.0-3 |
| X11 | libx11-6 1:7.5-1ubuntu0.4；libxtst6 1.2.3-1build4 |
| Yama | `/proc/sys/kernel/yama/ptrace_scope` = 1 |
| dlopen 探针 | `libcrypto.so.3` / `libsqlite3.so.0` / `libX11.so.6` / `libXtst.so.6` / `libatspi.so.0` 均加载成功；dlsym 到 PBKDF2、sqlite3_open_v2 / prepare_v2、atspi_get_desktop、XOpenDisplay / XGetWindowProperty、XTestFakeKeyEvent / ButtonEvent 等符号 |
| 未验证 | 没有 cargo / rustc、无 DISPLAY / Wayland、无 xclip、无微信；**WSL 不能验证 UI、窗口、取钥或真实库** |

探测代码是 WSL 的临时 C 程序（不进入仓库）；只证明运行时动态加载和符号存在，不代表行为测试通过。

### 10.2 外部证据（必须 M0 复核）

- [微信 4.1.13 for Linux 全新发布](https://weixin.qq.com/updates/linux/4113)（官方，发布页日期 2026-09-04；下载站 [linux.weixin.qq.com](https://linux.weixin.qq.com/)）。页面上有 x86 / ARM / LoongArch 的官方下载；本方案只先承诺 x86_64。
- [pywechat docs/LINUX.md](https://github.com/hello-mr-crab/pywechat/blob/57f480794ee857302346c55dc49235145b9c2b05/docs/LINUX.md)（固定到 commit 57f4807）。本文关于 AT-SPI 只有只读、Action.DoAction 导致 SIGSEGV、每个会话是独立 frame、输入框 name 不稳定、xclip 管道挂起、中文要剪贴板、Xvfb DPI 1.0417 等的说法来自这里。**这是第三方的实测文档，不是我们对当前官方版本的验证**。
- [wechat-decrypt README](https://github.com/Bryan-Cyf/WeChatDaily/blob/master/tools/wechat-decrypt/README.md)：4.x SQLCipher 4 跨平台、Linux 默认库在 `~/Documents/xwechat_files/<wxid>/db_storage`、Linux 取钥要 root 或 CAP_SYS_PTRACE、需要微信运行。具体路径仍需 M0 在真实安装确认。
- 仓库内：[architecture.md](../architecture.md)、[read-pipeline.md](read-pipeline.md)、[send-pipeline.md](send-pipeline.md) 的现有不变量与算法是本方案的约束来源，不重新定义。

## 11. 需要你确认的选择

如果下面都按「建议」走，这份设计就是可开工的默认方案；有不同意见，先改范围再排期。

| 问题 | 建议 / 默认 | 为什么现在要定 |
| --- | --- | --- |
| 1. 是否接受分阶段：v1 先做读 + 文本发送 + 基础截图，发图 / 文件、OCR / visual、monitor 放后面？ | 接受分阶段 | 如果发图 / 文件也是 v1 必须，要先加剪贴板多格式与文件选择框的原型，时间要另算 |
| 2. 有没有真实 Ubuntu 桌面测试机（22.04 / 24.04，可装官方微信并登录）？ | 需要；没有就没有 M0 | WSL 只能编译 / 验库，不能验 UI / 取钥；没有它只能写文档，不能承诺交付 |
| 3. 能否接受 `keys` 时一次 `sudo` 或授予 CAP_SYS_PTRACE？ | 接受 sudo 一次，不默认 setcap | Yama 下这是读取进程内存的硬条件；不接受就只剩 UI 发送，读链不能做 |
| 4. 验收的系统 / 会话：Ubuntu 22.04 + 24.04 x86_64、至少 Xorg，默认 Wayland 看 M0？ | 两个 LTS；Xorg 必须；XWayland 测过才承诺 | 如果默认 Wayland 也必须开箱即用，方案要加 Wayland 后端 / portal 范围，成本更高；不能先承诺 |
| 5. 是否接受依赖系统 `libssl3` / `libsqlite3-0` / `libatspi2.0-0` / `libx11-6` / `libxtst6` / `at-spi2-core` / `xclip`？ | 接受，apt 安装，二进制仍单文件 | 不引入 crate，也不捆绑 C 库；如果要求零外部命令，xclip 那部分要先另做原型 |
| 6. HTTP `serve` 对 Ubuntu 部署是必需项吗？MCP / CLI 先行的顺序可以吗？ | MCP / CLI 先，HTTP M4 | 若必须有 HTTP 才能交付，把 M4 的 socket 工作前移并计入 v1 时间 |

**下一步：** 这份文档没有修改产品代码。方向确认后，第一件事是拿到真实 Ubuntu 桌面跑 M0，产出 `linux-m0-result.md` 的过 / 不过结论；M0 通过后再进 M1，不先花几天改出一个没有验证过 UI 和取钥的 `cfg(linux)` 骨架上。

## 12. 相关

- [架构](../architecture.md)
- [读取链路](read-pipeline.md)
- [发送链路](send-pipeline.md)
- [视觉与 OCR](visual-and-ocr.md)
