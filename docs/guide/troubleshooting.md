# 排障与错误码

## 1. 先跑这三条

```bat
wechat-automation.exe doctor            :: 窗口 + UIA 概况 + OCR 引擎
wechat-automation.exe doctor counts     :: 微信候选窗口的原生后代数量
wechat-automation.exe doctor windows    :: 顶层窗口列表（确认微信到底在不在）
```

`doctor` 只读，随时可以跑，不会打断微信。

`doctor` 和 `wechat_status` 的 UIA 探测都先用 Win32 `EnumWindows` 找到微信 HWND，再 `ElementFromHandle` 只绑定这个窗口；不会从桌面根元素遍历（旧版在部分机器上会阻塞，`status` 表现为卡死）。

判读：

| 现象 | 结论 |
| --- | --- |
| `counts` 里微信窗口只有 1–2 个后代 | 空 UIA 树（微信 4.x 常见）→ 发送会自动走视觉，无需处理 |
| 有几十到几百个后代 | UIA 可用，走 UIA 发送 |
| 找不到微信窗口 | 没启动 / 没登录 / 类名变了 |
| 窗口坐标是 `-32000` 之类 | 窗口最小化或在托盘；新版会直接提示，不会打印占位坐标 |

## 2. 微信版本与控件特征

优先适配 **微信 4.x（Qt 客户端）**：

| 目标 | 特征 |
| --- | --- |
| 主窗口 | ClassName `mmui::MainWindow` |
| 聊天输入框 | EditControl，AutomationId `chat_input_field`，ClassName `mmui::ChatInputField` |
| 会话列表项 | `mmui::ChatSessionCell`，AutomationId `session_item_<name>` |
| 搜索框 | `mmui::XValidatorTextEdit`，Name `搜索` |
| 搜索浮层 | `mmui::SearchContentPopover`，列表 `search_list` |

微信 3.x 回退路径：ClassName `WeChatMainWndForPC`、窗口 Name `微信`、输入框 Name `输入`、搜索回车确认。查找顺序：先试 `mmui::MainWindow` 与 `WeChatMainWndForPC`，再用窗口 Name `微信` 兜住类名不同的版本。

**实测记录**：某台装有微信 4.2.0.53 的机器上，每个顶层微信窗口只报告 2 个后代（1×1 的 Pane `Weixin` + Pane `MMUIRenderSubWindowHW`），同机其它应用 UIA 树有几百个节点。该环境下 UIA 路径不可用，Python 原版会以同样方式失败（找不到搜索框）。解决方式是视觉模式——在那台机器上已完成端到端发送验证。

升级/降级微信后，重跑 `doctor wx 6 800` 对照上表确认特征没变。

## 3. 症状 → 处理

| 症状 | 处理 |
| --- | --- |
| `uia_usable=false`、`counts` 只有 2 个节点 | 微信 4.x 空 UIA 树：设置 → 辅助功能 → 讲述人，开一下再关，激活辅助功能；或直接用视觉模式（默认自动） |
| `wechat_status` 很慢 / 卡住 | 旧版 UIA 探测会从桌面根元素遍历所有顶层窗口，在别的机器上实测会阻塞；已改为 HWND 直达。升级到最新 exe 即可；还慢就用 `doctor windows` 看窗口状态 |
| 微信在托盘 / 最小化 | 视觉模式会自动 `ShowWindow(SW_RESTORE)`；UIA 模式建议先手动还原 |
| 首次读很慢（~10 s） | 正常：提取密钥 + 解密。之后走缓存；`keys` 可手动刷新 |
| 发送总在「切换前台」失败 | 有程序抢焦点（全屏游戏、输入法候选框）；关掉再试 |
| 视觉发送报 `CONTACT_NOT_FOUND`，候选全是当前会话列表 | 搜索面板没展开，候选是从会话列表里读的。新版会先确认面板真的展开（三态判据）再粘贴、并重试 3 次；连续失败说明窗口被拖得太窄（顶部那行文字识别不到），把窗口拉到 900 px 以上再试 |
| 视觉模式报 `CONTACT_NOT_FOUND`，候选为空或只剩网页 | 微信 4.2 把「搜索网络结果」放在结果列表顶部；旧版把它当终止边界，后面的本地目标行会被全部过滤，内置 OCR 逐字加空格也会造成噪声过滤误判。新版按分区出现顺序动态解析，并对标题/噪声/打分统一去空白归一化；升级 exe 后重试 |
| 视觉发送报 `SEARCH_BOX_NOT_FOUND` | 两种情况：窗口尺寸拿不到（还原窗口后重试）；或顶部 OCR 找不到搜索框文字 / 点了搜索框但面板 3 次都没进入 `Home`/`Results`（日志里有每轮 OCR 到的文字）。**新版绝不会在面板没确认时粘贴**，所以这个错误意味着「名字没被粘进聊天输入框」，可以放心重试。常见于窗口刚被切到前台、界面还在重绘 |
| 明明有搜索词，OCR 却只看到灰色「搜索」 | 正常现象：微信 4.x 的搜索框回显时有时无（同一个窗口时好时坏）。判断关键词有没有进去要看结果面板（`最常用`/`查看全部`/`没有找到`/带冒号的 `包含:`），不要看输入框——用输入框判会在「目标恰好是当前聊天」时因为标题栏混进来而假通过 |
| 真发偶发 `INPUT_NOT_CONFIRMED`，重跑就好 | 粘贴偶发落空（窗口刚切前台、点输入框那一下被系统吞掉），不是配置问题：新版会自己重新聚焦再粘，最多 3 次才报错。频繁出现时先查有没有别的自动化在抢微信焦点（例如 `state\watch.log` 里的常驻 watcher），并让微信保持在前台 |
| 视觉发送报 `OCR_UNAVAILABLE` | 微信内置 OCR 起不来且系统 OCR 也不可用：`bundle` 生成离线包，或安装「中文(简体)」的 OCR 可选功能 |
| OCR 慢 | `bundle` 生成离线包（微信内置 OCR 约 1–2 s/次）；系统 OCR 回退更慢 |
| 中文乱码 | 终端用 UTF-8；PowerShell 5.1 下脚本无 BOM、可执行部分纯 ASCII |
| `keys` 提取失败 | 微信未登录 / 被安全软件拦截 / 微信改了内存结构；发送能力不依赖它，可先只发消息 |
| `db_keys.json` 存在但仍报 `DB_KEYS_MISSING` | 微信换过账号，密钥过期；删掉 `db_keys.json` 重试 |
| 读到的消息正文为空 | 可能是 zstd 解压失败，结果里带 `text_error`；不要据此编造内容 |
| 图片取不到，报 `ATTACHMENT_MISSING` | 本机没下载过该附件，在微信里点开一次即可 |
| 图片取不到，报 `IMAGE_KEY_UNAVAILABLE` | 推不出该账号图片密钥；在微信里点开一次图片，或设 `WECHAT_IMAGE_CODE` |
| 配置改了没生效 | 检查是否读的另一份配置：查找顺序 `WECHAT_AUTOMATION_CONFIG` → exe 目录 → 上三级 → `%LOCALAPPDATA%\wechat-automation\config.json` → cwd；`wechat_status.config.path` 显示实际命中的文件 |

## 4. 发送错误码

`send --json` 的输出、队列日志、MCP 的 `code` 字段都用这套码。

| 代码 | 含义 | 常见原因与处理 |
| --- | --- | --- |
| `OK` | 成功 | — |
| `WECHAT_WINDOW_NOT_FOUND` | 找不到微信主窗口 | 未启动/未登录；类名变化；UIA 不可用。会先 `Ctrl+Alt+W` 唤醒再报错 |
| `SEARCH_BOX_NOT_FOUND` | 点不开搜索面板 / 关键词没进搜索框 | 窗口刚切前台还在重绘、被别的窗口抢焦点、UI 结构变化。错误信息里带每轮 OCR 到的面板文字。此错误保证**没有向聊天输入框粘贴过任何内容** |
| `CONTACT_NOT_FOUND` | 搜索结果里没有匹配的会话 | 名称与微信显示不一致；不在最近会话；结果未加载 |
| `AMBIGUOUS_CONTACT` | 多个相近会话，无法确定 | 名称不完整且有多条相近结果；用完整名称，或配 `llm` 段。JSON 里 `candidates` 列候选 |
| `LLM_DECISION_FAILED` | 有歧义且大模型调用失败 | 网关不可达 / key 不对 / 返回格式异常；`candidates` 可用于人工判断 |
| `TARGET_VERIFY_FAILED` | 搜索后核验目标失败 | 点开的会话与目标不一致，出于安全放弃，**未发送任何内容** |
| `TARGET_MISMATCH_ABORT` | 防串群终极拦截 | 已进入的会话与目标不一致，紧急终止。检查是否有人同时在操作微信 |
| `CHAT_INPUT_NOT_FOUND` | 找不到聊天输入框 | 没真正进入会话，或输入框结构变化 |
| `VISUAL_UNAVAILABLE` | 视觉模式不可用 | 无法绑定窗口（最小化/切前台失败）或 OCR 初始化失败；先 `doctor` |
| `WINDOW_NOT_FOREGROUND` | 微信不在前台 | 有人同时操作或被抢焦点；视觉模式宁可不发 |
| `OCR_UNAVAILABLE` | OCR 不可用 | 微信 OCR 失败且系统 OCR 不可用；见上面症状表 |
| `INPUT_NOT_CONFIRMED` | 输入框内容核验失败 | 粘贴 3 次都没落地（窗口刚切前台、点输入框被吞、输入法抢焦点），或输入框里是残留草稿。全程未按回车、未发送；错误信息里带最后一次 OCR 到的输入区文字 |
| `CLIPBOARD_TEXT_FAILED` | 写剪贴板失败 | 剪贴板被占用；中文无法退化成逐字输入，只能失败 |
| `IMAGE_DOWNLOAD_FAILED` | 图片下载或解码失败 | URL 失效、返回不是图片、网络问题 |
| `IMAGE_URL_NOT_IMAGE` | URL 不是图片 | 改发本地文件 |
| `IMAGE_CLIPBOARD_FAILED` | 图片写剪贴板失败 | 格式不支持 / 剪贴板被占用 |
| `LOCAL_FILE_NOT_FOUND` / `FILE_NOT_FOUND` | 本地文件不存在 | 路径写错或已删除 |
| `FILE_CLIPBOARD_FAILED` | 文件写剪贴板失败 | 权限不足、文件被独占 |
| `POINT_OUT_OF_WINDOW` | `point` 坐标越界 | 重新截图量坐标；窗口大小变了 |
| `BUSY` | 上一次操作未结束 | 等 1–2 秒再试，不要并发 |
| `SEND_TEXT_ERROR` / `SEND_IMAGE_ERROR` / `SEND_FILE_ERROR` | 底层操作失败 | 看 `message`，`doctor` 后重试一次 |
| `CONTACT_SEARCH_ERROR` / `SESSION_ACTIVATE_ERROR` | 搜索/进入会话异常 | 同上看 `message` |
| `IMAGE_DOWNLOAD_ERROR` / `LOCAL_FILE_PATH_ERROR` | 下载/路径解析异常 | 检查网络与路径 |
| `API_ERROR` | 调用 HTTP API 失败 | `--api` 模式下服务没起、token 不对、接口返回非成功 |
| `NO_CONFIG` | 找不到配置文件 | 见 [config.md](config.md) 的查找顺序；可用 `WECHAT_AUTOMATION_CONFIG` |
| `NO_TOKEN` | 配置里没有 token | API 模式需要；CLI 直连模式不需要 |
| `INVALID_ARGUMENT` | 参数组合不合法 | 如 `--dry-run` 没配 `--visual`，或 `--api` 与 `--visual` 同时用 |

特例：`CLIPBOARD_TEXT_FAILED` 时，**纯 ASCII** 内容会退化成 SendKeys 逐字输入（有丢字风险，日志会提示）；中文内容直接失败。

## 5. 读取错误码

| 代码 | 含义 | 处理 |
| --- | --- | --- |
| `DB_KEYS_MISSING` | 还没有本地库密钥 | 首次读会自动提取；反复失败说明微信未登录或被拦截，跑 `keys` 看报错 |
| `DB_NOT_FOUND` / `DB_UNAVAILABLE` | 找不到 / 打不开微信 4.x 数据目录 | 确认是微信 4.x、已登录；`status` 看 `local_db.account_dir`；找不到目录时 `local_db.searched_roots` 列出找过的所有位置。新版自动找 `%USERPROFILE%\xwechat_files`（旧版漏了这里）、Documents、注册表 `FileSavePath`、各逻辑盘根；也可在 config 设 `mcp.account_dir` 或环境变量 `WECHAT_ACCOUNT_DIR`（账号目录本身或上级 `xwechat_files` 都行）。显式指向无效目录会直接报错，不会回退去读另一个账号 |
| `SQLITE_DLL_MISSING` | 系统缺 `winsqlite3.dll` | 极老/精简系统；读能力不可用，发送不受影响 |
| `KEYS_EXTRACT_FAILED` | 密钥提取失败 | 微信改结构或被拦截；可手动指定密钥文件 |
| `ATTACHMENT_MISSING` | 附件没下载到本机 | 在微信里点开一次 |
| `IMAGE_KEY_UNAVAILABLE` | 推不出图片密钥 | 点开一次图片，或设 `WECHAT_IMAGE_CODE` |
| `INVALID_ARGUMENT` | 参数越界 | 对照工具 schema 修 `limit` / `offset` |
| `UNKNOWN_TOOL` | 工具名不存在 | 检查客户端配置的 server 版本 |

## 6. 通用原则

- **失败就如实报**，不要静默重试三次以上，也不要用「绕过检查」的参数——本项目没有这类参数。
- 会话核验类失败（`TARGET_VERIFY_FAILED` / `TARGET_MISMATCH_ABORT`）**不要自动重试**，先确认没人在同时操作微信。
- 需要看「名字会解析到谁」时用 `send --dry-run` 或 `wechat_screenshot`，不要靠猜。

## 7. 提 issue 请附上

```text
wechat-automation version
wechat-automation.exe doctor          （可以贴，只含窗口标题与控件统计）
微信版本（设置 → 关于）
复现命令 + 结果码（--json 输出，注意先打码聊天内容）
```

不要贴 `db_keys.json`、token、聊天正文。
