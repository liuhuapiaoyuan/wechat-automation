# 命令行参考

Windows 的 `wechat-automation.exe` 共 11 个子命令；Ubuntu 的 `wechat-automation` 是它的子集。两者不带子命令时都默认 `serve`。

> 本文示例默认是 Windows（`.exe`、PowerShell / bat）。Ubuntu v1 只有 `serve`、`send`（仅文本）、`mcp`、`screenshot`（仅 X11）、`doctor`、`keys`、`init`、`version`；差异集中列在文末 [Ubuntu / Linux 子集](#ubuntu--linux-子集)，完整 Linux 指南见 [linux.md](linux.md)。

```text
serve      启动 HTTP API 服务（默认）
send       命令行发送（文本 / 图片 / 文件）
mcp        以 MCP 服务器运行（stdio）
screenshot 截取微信窗口存 PNG，交给宿主的多模态模型定位
doctor     只读诊断：窗口句柄、UIA 后代数、控件树
ocr        OCR 识别微信窗口 / 图片文字（调参与排障）
bundle     生成微信 OCR 离线包
keys       从微信进程只读提取本地库密钥
monitor    微信掉线监控
init       生成 config.json
version    打印版本号
```

---

## serve

```bat
wechat-automation.exe            :: 默认子命令
wechat-automation.exe serve
```

监听 `config.json` 里的 `host` / `port`（默认 `127.0.0.1:8808`）。请求进来后消息只**入队**，由后台线程逐条发送，间隔 `message_interval` 秒。

- 缺配置时自动生成并打印 token（等价于 `init`）。
- `monitor_interval > 0` 时，`serve` 会以 `monitor` 子命令拉起自身作为守护进程，不需要另开窗口；该子进程加入 Job Object，父进程退出时一起结束。
- 接口语义见 [http-api.md](http-api.md)。

## send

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
| `--action` | `sendtext`（默认）/ `sendpic` / `sendfile` |
| `--json` | JSON 输出：`{"code":"OK","message":"…","success":true}`；失败时 `success=false` |
| `--api` / `--no-api` | 强制走 HTTP API / 强制直连 UIA |
| `--lock-mouse` / `--no-lock-mouse` | 覆盖配置里的 `lock_mouse_during_send` |
| `--visual` | 跳过 UIA，用「截图 + OCR」定位并发送 |
| `--dry-run` | 只搜索、点开会话、核验标题；不粘贴、不回车。用来确认「这个名字会解析到谁」 |
| `--point x,y` | 视觉模式下**窗口内**坐标（配合 `--visual`，见 [screenshot](#screenshot)） |

不指定 `--api` / `--no-api` 时是自动模式：找到带 `token` 的配置、且 `GET /health` 在 1 秒内 healthy，就把消息 POST 给本地服务入队；否则直接走 UIA 发送。

**退出码**：`0` 成功；`1` 失败；`2` 用法错误。

**语义差异**：HTTP 模式 `success:true` 只表示「已入队」（后台异步）；直连/MCP 返回的是本次操作的真实结果。要确认真发出去了，用 `--no-api` 或 MCP/脚本。

### `--dry-run` 推荐用法

真实工作群里，先用它预演解析：

```bat
wechat-automation.exe send --visual --dry-run --to "双源-ERP" --content "占位"
```

会真的点开会话（可能标记已读），但不输入、不回车。输出里带 `candidates` 时说明名字有歧义。

## mcp

```powershell
.\wechat-automation.exe mcp
```

stdio 传输的 MCP 服务器，stdout 只走协议报文，日志一律 stderr。客户端配置与工具清单见 [mcp.md](mcp.md)。

## screenshot

```bat
wechat-automation.exe screenshot                      :: 截整个微信窗口
wechat-automation.exe screenshot --search "王书达"     :: 先搜索，让结果列表停在屏幕上再截
wechat-automation.exe screenshot --region 0,0,300,800 :: 只截窗口内一块（窗口内像素）
wechat-automation.exe screenshot --json               :: JSON：path / width / height / window / region
```

工具**只截图、不识别、不调用任何大模型**。宿主看完图，把目标会话在**窗口内**的坐标（窗口左上角为 `0,0`，即 `屏幕坐标 - window.left/top`）用 `--point` 传给 `send --visual`。

- 图片落在 `%LOCALAPPDATA%\wechat-automation\shots\`，保留最近 20 张，不出本机。
- 发送时会**重新搜索**再点该坐标，并照旧核验会话标题，所以窗口被拖动不受影响；窗口大小/布局变了要重新截图。
- 坐标越界返回 `POINT_OUT_OF_WINDOW`。

## doctor

```bat
wechat-automation.exe doctor                  :: 环境概览、窗口句柄、UIA 后代数
wechat-automation.exe doctor windows          :: 顶层窗口列表
wechat-automation.exe doctor counts           :: 微信候选窗口的原生后代数量
wechat-automation.exe doctor wx 6 800         :: 输出微信窗口的 UIA 子树（深度 6 / 节点上限 800）
wechat-automation.exe doctor win 微信 4 200   :: 按名称或类名子串定位窗口，再输出子树
```

`doctor` **只读**：不点击、不输入、不改变微信状态，可以随时在出问题的机器上跑。找不到控件时先看它。`doctor` 与 `wechat_status` 的 UIA 探测都先用 Win32 `EnumWindows` 找窗口句柄，再 `ElementFromHandle` 绑定（不从桌面根元素遍历，旧版在部分机器上会阻塞）。

判读要点：

- `counts` 里微信窗口只有 1–2 个后代 → 空 UIA 树，走视觉模式。
- 正常应是几十到几百个。
- 窗口最小化/在托盘时不会打印 `-32000` 占位坐标，而是明确提示。

## ocr

```bat
wechat-automation.exe ocr                       :: 识别整个微信窗口文字，打印屏幕坐标
wechat-automation.exe ocr --lines               :: 同时打印每个词的坐标（调视觉参数用）
wechat-automation.exe ocr --region 0,94,373,800 :: 只识别窗口内某块区域（x,y,w,h）
wechat-automation.exe ocr --image shot.png --scale 3
wechat-automation.exe ocr --window --json
wechat-automation.exe ocr --engine system       :: 强制系统 OCR（默认 auto：微信优先）
wechat-automation.exe ocr --engine wechat --lines
```

- `--engine`：`auto`（默认）/ `wechat` / `system`。
- `--scale`：不指定时微信引擎为 1（原图，自带模型对小字更准），系统 OCR 为 4（双三次放大，实测 6 倍反而变差）；可显式指定 1–6。
- 输出坐标是**屏幕绝对像素**，可以直接拿去点。

## bundle

```bat
wechat-automation.exe bundle                   :: 生成到 %LOCALAPPDATA%\wechat-automation\wechat-ocr-bundle
wechat-automation.exe bundle --out D:\ocr-bundle
wechat-automation.exe bundle --force           :: 覆盖旧包（只删自己管理的文件）
wechat-automation.exe bundle --no-verify       :: 跳过生成后自检
wechat-automation.exe bundle --json
```

从本机微信安装目录复制 `Weixin.exe`、`runtime\mmmojo_64.dll`、`plugin\wxocr.dll` 与模型（实测 16 个文件、约 55 MB）到独立目录，写 `manifest.json`。`Weixin.exe` 只作为 OCR 子进程的宿主映像，**不会启动微信客户端本体**。

之后的发现顺序：`WECHAT_AUTOMATION_OCR_BUNDLE` → exe 旁的 `wechat-ocr-bundle\` → `%LOCALAPPDATA%\wechat-automation\wechat-ocr-bundle` → 本机微信安装目录 → 系统 OCR。

## keys

```powershell
.\wechat-automation.exe keys --json
```

只读扫描本机已登录的 `Weixin.exe` 进程内存，找出 26 个加密库的 `enc_key`，写入 `%LOCALAPPDATA%\wechat-automation\db_keys.json`。

返回 `{matched,total,pids,elapsed_ms,keys_file}`，**不输出密钥内容**。读工具在没有密钥文件时会自动调用同一逻辑，所以这一步通常不需要手动执行。

## monitor

```bat
wechat-automation.exe monitor
```

每 `monitor_interval` 秒检查微信窗口是否还在。连续 `monitor_max_retries` 次失败后向 WPush 推送告警（`POST https://api.wpush.cn/api/v1/send`，用配置 `wpush` 段的 `apikey` / `title` / `content`）。`monitor_interval = 0` 表示不启用。

## init

```bat
wechat-automation.exe init                 :: 生成 config.json（随机 32 位十六进制 token）
wechat-automation.exe init --port 9000
wechat-automation.exe init --force         :: 覆盖（token 会变）
wechat-automation.exe init --path D:\cfg\config.json
```

默认写到「仓库根目录」（当前目录有 `Cargo.toml` / `run.bat` / `config.json.example` 时）；否则写到 `%LOCALAPPDATA%\wechat-automation\config.json`，无法确定该目录时才退回 exe 目录。已有配置不会被静默覆盖：不加 `--force` 只打印当前 token 和修改提示。

## version

```powershell
wechat-automation version      # wechat-automation 0.1.2
```

升级前后各跑一次即可确认。也支持 `--version` / `-V`。

---

## Ubuntu / Linux 子集

Ubuntu 22.04 / 24.04 x86_64 的 v1 已实现下列子命令。Xorg 为支持基线（XWayland 尽力）；**真机 M0 尚未验收**，先读 [linux.md](linux.md) 的范围与验证状态。

| 子命令 | Ubuntu v1 行为 |
| --- | --- |
| `serve` | HTTP 服务 + 串行发送队列；无 `monitor` 自动守护 |
| `send` | 只支持文本 `sendtext`；默认 `--mode auto` → `ax`；不接受 Windows 的 `--visual` / `--api` 等选项 |
| `mcp` | 同样 11 个工具和 schema；`mode` 接受 `auto` / `ax`，`uia` / `visual` 返回 `SEND_MODE_UNSUPPORTED`，图片 / 文件返回 `SEND_KIND_UNSUPPORTED` |
| `screenshot` | 仅 X11 整窗或 `--region x,y,w,h`，支持 `--json`；不支持 `--search` |
| `doctor` | 只读自检 X11 / XTEST、AT-SPI、运行库、`gdbus`、xclip、微信进程与窗口等；支持 `--json` |
| `keys` | 通过 `/proc` 只读取钥；通常需 euid 0 或 `CAP_SYS_PTRACE`（Yama）。`sudo keys` 会写回原用户的 state 目录 |
| `init` | 生成 XDG 配置（0600）；`--port` / `--force` / `--path` 可用 |
| `version` | 版本号 |

Linux 示例：

```bash
wechat-automation doctor --json
wechat-automation init --port 8808
wechat-automation send --to '文件传输助手' --content 'hello' --dry-run --json
wechat-automation send --to '文件传输助手' --content 'hello' --json
wechat-automation screenshot --region 0,0,900,600 --json
```

- `send` 参数：`--to`（精确显示名或 chat_id）、`--content`、`--action sendtext`（其它值在操作 UI 前返回 `SEND_KIND_UNSUPPORTED`）、`--mode auto|ax`、`--dry-run`（搜索、点开会话、双信号核验并找到输入框，但不写正文、不回车）、`--json`、`--help`。也可写 `--to=...` / `--content=...`。
- 退出码：`0` 成功，`1` 失败，`2` 用法错误。
- 运行前提：普通桌面用户、Xorg、官方 Linux 微信 4.1.x、已启用 AT-SPI、`gdbus` 与 `xclip` 在 PATH；不要用 `sudo` 运行 `send` / `serve` / `mcp`。
- `monitor` / `ocr` / `bundle` 在 Ubuntu 直接报「仅 Windows」并退出 2；Linux 没有 `--api` / `--no-api` / `--visual` / `--lock-mouse` / `--point`，自动模式只走 `ax` 直连，不调用 HTTP。
- 配置在 `$XDG_CONFIG_HOME/wechat-automation/config.json`（默认 `~/.config/wechat-automation/config.json`），state（密钥、解密缓存）在 `$XDG_STATE_HOME/wechat-automation/`。

完整安装、桌面准备、错误码与安全边界见 [linux.md](linux.md)。

## 一键启动（Windows）

```bat
run.bat
```

等价于「缺少 release 产物就 `cargo build --release --offline`，然后 `serve`」。也可以在任意目录直接跑已构建的 exe，它同样会自动生成配置。

```bat
curl http://127.0.0.1:8808/health
```

## 相关

- [http-api.md](http-api.md) — HTTP 接口
- [config.md](config.md) — 配置项
- [linux.md](linux.md) — Ubuntu v1 安装、配置与诊断
- [troubleshooting.md](troubleshooting.md) — 出错怎么办
