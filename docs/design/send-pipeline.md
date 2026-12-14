# 发送链路设计

> 发送是唯一有副作用的动作。这篇文档解释：**它凭什么敢按回车**。

## 1. 不变量

四条，任何改动都不能破坏：

1. **同一个目标**：写进去的会话，必须就是名字解析出来的那个会话。
2. **宁可不发**：任何一步核验不过就中止，返回结果码，不做「差不多就这样吧」。
3. **同一时刻只有一个操作者**：跨进程互斥，避免两个 Agent 同时点微信。
4. **失败有原因**：每个失败都有稳定结果码 + 中文说明 + 可执行的下一步。

## 2. 入口与分派

```text
wechat_send_text / _image / _file   （MCP）
send --to … --content …             （CLI）
POST /  {action, to[], content}     （HTTP，只入队）
                │
                ▼
        send::dispatch(kind, mode)
                │
   ┌────────────┼───────────────┐
   ▼            ▼               ▼
  uia         visual        visual + point
```

`mode: "auto"`（默认）先探测 UIA 是否可用：

- 微信 3.x → `uia`（2–4 s）
- 微信 4.x 空 UIA 树 → `visual`（7–10 s）
- 宿主给了 `point` → 直接 `visual` 并点该坐标

`probe_uia()` 的结果会体现在 `wechat_status` 的 `wechat.uia_usable` / `uia_elements` 上，排障时先看这两个字段。
`probe_uia()` 用 `wechat::main_window_element()` 直接绑定微信 HWND（`EnumWindows` → `ElementFromHandle`），不从桌面根元素 `FindFirst`；旧实现遍历桌面树在部分机器上会阻塞 `wechat_status`。

## 3. UIA 后端

### 3.1 步骤

```text
1. 找主窗口        Win32 EnumWindows 找微信 HWND → ElementFromHandle（mmui::MainWindow → WeChatMainWndForPC → Name=="微信"）
                   找不到先 Ctrl+Alt+W 唤醒一次，再找不到 → WECHAT_WINDOW_NOT_FOUND
2. 找搜索框        EditControl / AutomationId=search_field / Name=="搜索"
                   找不到 → SEARCH_BOX_NOT_FOUND
3. 输入目标名      Ctrl+A → Backspace → 粘贴（或逐字）→ 等结果列表出现
4. 选结果          候选按分区过滤后打分（见 §5），点开
5. 核验三重        (a) 聊天输入框 Name / (b) 聊天区顶部标题 / (c) 会话项 IsSelected
                   任一命中即视为进入正确会话；全不命中 → TARGET_VERIFY_FAILED
6. 写内容          点输入框 → 剪贴板 + Ctrl+V → 回读长度校验（不一致重试）
                   图片/文件走 CF_DIB / CF_HDROP
7. 发送前终极核验   再查一次标题，不符 → TARGET_MISMATCH_ABORT
8. 回车            等待界面确认，记录 OK
```

### 3.2 为什么是「三重核验」而不是「标题相等」

微信 4.x 的标题在不同布局下可能省略后缀、被 ellipsis 截断，或群名带未读数前缀。三个信号里任意一个成立就够——但它们必须**指向同一个会话**，而不是各自宽松。实际实现里：

- 输入框 `Name` 是微信自己写进去的目标名，最可信；
- 聊天区标题是渲染文本，用于兜底；
- 会话项 `SelectionItemPattern.IsSelected` 用于确认「点中的那一行」确实是当前会话。

### 3.3 文本写入

优先剪贴板：中文长文本逐字 `SendInput` 会丢字，且慢一个数量级。写完后回读剪贴板/输入框长度校验，不一致重试。

退化路径只在纯 ASCII 内容时启用（`CLIPBOARD_TEXT_FAILED` 时逐字输入，日志警告丢字风险）；中文不做退化，直接失败——这是刻意的取舍：**宁可报错，不要发出半句话**。

## 4. 视觉后端

```text
1. 绑定窗口          ShowWindow(SW_RESTORE) 还原最小化/托盘，切前台
                     切不到 → VISUAL_UNAVAILABLE / WINDOW_NOT_FOREGROUND
2. 打开搜索          Ctrl+F
                     点不到搜索框时重试 + 切前台，绝不按几何位置盲点（盲点会点到
                     头像/标题栏，甚至把后面的内容送进弹窗）；点击目标是 OCR 到
                     的左下那一小片文字，左侧窄栏的头像、窗口最顶上的标题条都
                     要先排除，否则会点到头像弹出个人资料面板
3. 输入目标名        粘贴
4. 截图 + OCR        BitBlt 窗口区域 → OCR
5. 候选分区过滤      §5.1
6. 打分与决策        §5.2
7. 点开候选          坐标 = 窗口内像素 + 窗口左上角
8. 标题核验          OCR 聊天区标题，与「选定候选的名字」比对（相似度 ≥ 0.7）
                     不符 → TARGET_VERIFY_FAILED，不粘贴、不回车
9. 写内容            点输入框 → 粘贴 → OCR 核验输入框里确有该文本
                     粘贴会偶发落空，落空就重新聚焦再粘，最多 3 次
                     每次粘贴前先读一次输入框当基线：粘贴后与基线一模一样，
                     说明这些字是粘贴之前就在的（上一条气泡/残留草稿），判未落地
                     3 次都不过 → INPUT_NOT_CONFIRMED，绝不回车
10. 回车
```

OCR 引擎默认 `auto`：先用微信 4.x 自带的 wxocr（原图识别，1–2 s/次），不可用时回退 Windows 系统 OCR（放大 4 倍）。详见 [visual-and-ocr.md](visual-and-ocr.md)。

### 4.1 `point` 覆盖：把「认字」这件事外包给宿主

当 OCR 认不出（自定义字体、缩放、皮肤）或同名太多时，工具不再猜：

```text
wechat_screenshot --search "王书达" --json
  → {"path":"…\\shots\\wechat-….png","width":726,"height":1083,"window":{"left":400,"top":148,…}}

宿主看图 → 量出目标行的窗口内坐标 (140,154)
  → wechat_send_text {to:"王书达", content:"收到", mode:"visual", point:{x:140,y:154}}
```

发送时仍会**重新搜索一遍**再点该坐标，并照旧核验标题；所以窗口被拖动不影响（坐标是窗口内的），但窗口尺寸/布局变了要重新截图。坐标越界返回 `POINT_OUT_OF_WINDOW`。

## 5. 候选决策：为什么不会「发给最像的人」

### 5.1 先过滤噪声

OCR 出来的搜索结果里混着很多不该点的行。按分区标题切分后只保留会话区：

| 分区 | 处理 |
| --- | --- |
| 最常用 / 群聊 / 联系人 | ✅ 保留 |
| 搜索框回显（就是输入的那行） | ❌ 排除 |
| 功能 / 聊天记录 / 收藏 | ❌ 排除（点了会进设置或消息搜索） |
| 搜索网络结果 / 网页建议 | ❌ 排除（点了会开浏览器） |

分区按**出现顺序**动态归属：微信 4.2 会把「搜索网络结果」放在顶部，看到它只切到 Web 分区，后面出现本地分区标题（最常用 / 联系人 / 群聊）仍要切回来——不能把它当成「后面全部无效」的终止边界。内置 OCR 可能逐字加空格（「王 书 达」），分区标题、噪声行、打分统一按 `ocr::normalize` 去空白/标点后再比较。

### 5.2 再决定

```text
逐字相同                    → 直接用
唯一强候选（候选 = 输入 + 后缀，或候选包含输入）
                            → 自动选用，日志写明「前缀/包含」
多个相近候选                → 配置了 llm？交给大模型从候选里挑一个
                              没配置 / 模型说不准 / 返回 0 → AMBIGUOUS_CONTACT
没有候选                    → CONTACT_NOT_FOUND
```

大模型只能**从候选里选**，返回格式固定为 `{"index": N}`；越界或调用失败按「无法确定」处理（`LLM_DECISION_FAILED`），不会退化成「随便点一个」。

### 5.3 点开之后仍然要核验

无论走了哪条决策路径，核验的目标都是**选定候选的名字**（不是用户输入的名字）。所以「输入 `双源-ERP` → 解析到 `双源-ERP/WMS开发`」这条路径，最终核验 `双源-ERP/WMS开发`，对得上才发。

## 6. 并发与锁

| 锁 | 范围 | 作用 |
| --- | --- | --- |
| `SendLock`（进程内 `Mutex`） | 单进程 | 序列化 MCP/CLI 的并发发送请求，超时 `mcp.send.lock_timeout_ms`（默认 30 s）→ `BUSY` |
| 命名互斥量 `Local\wechat-automation-send` | 跨进程 | `serve`、`mcp`、`send` 不会同时操作鼠标键盘 |
| `BlockInput`（可选） | 系统级 | `lock_mouse_during_send` 期间锁鼠标，减少误操作打断；unwind 时也会解除，不会把鼠标锁死 |

队列（`serve`）内部还有一层：消息按到达顺序串行执行，两条之间间隔 `message_interval` 秒。**sticky 优化**：上一条消息结束后仍停在同一个会话时，下一条跳过搜索直接写——这就是「连续发同一个人很快」的原因。

## 7. 失败兜底

- 每个入口（发送 / 搜索 / 下载 / 路径解析）都用 `catch_unwind` 包住，等价于 Python 的 `try/except`，分别返回 `SEND_TEXT_ERROR` / `SEND_IMAGE_ERROR` / `SEND_FILE_ERROR` / `CONTACT_SEARCH_ERROR` / `SESSION_ACTIVATE_ERROR` / `IMAGE_DOWNLOAD_ERROR` / `LOCAL_FILE_PATH_ERROR`；panic 不会带崩服务，也不会留在「鼠标被锁住」的状态。
- 队列 worker 的每个任务独立 catch，单条失败不影响后续消息。
- 重试只发生在**确定安全**的地方：剪贴板写入回读不一致、图片下载；会话核验失败**从不重试**。

## 8. 人工确认模式

`config.json`：

```json
{ "mcp": { "send": { "require_confirm": true } } }
```

开启后第一次调用发送工具**不发送**，返回 `need_confirm` 预览（目标、内容、后端），需再带 `confirm: true` 调用一次。适合把 Agent 交给非技术同事使用的场景。

## 9. 扩展点

- 新增发送类型（例如「发语音」）：在 `send::Kind` 加分支 → `dispatch` 分派 → 两个后端各实现一次 → MCP/CLI/HTTP 三个入口补参数。**不要只实现一个后端**，否则 `auto` 在 4.x 上会直接失败。
- 新增核验信号：加在 `wechat.rs` 的核验函数里，保持「任一命中即可，但必须指向同一会话」的语义。

## 10. 相关

- [../guide/cli.md](../guide/cli.md) — `send` 的全部参数与退出码
- [../guide/troubleshooting.md](../guide/troubleshooting.md) — 每个结果码的处理建议
- [visual-and-ocr.md](visual-and-ocr.md) — 截图与 OCR 细节
