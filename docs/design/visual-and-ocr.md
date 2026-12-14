# 视觉后端与 OCR

发送有两条后端：**UIA**（直接操作控件）与**视觉**（截图 + OCR + 坐标点击）。这条链路是微信 4.x 上还能用的原因，也是「看」这条能力的基础。

## 1. 什么时候走视觉

| 触发 | 说明 |
| --- | --- |
| UIA 树为空 | 微信 4.x Qt 客户端常见：每个顶层窗口只报 1–2 个后代 |
| `uia_elements <= 5` | 判定「不可用」的阈值，避免对着一个空树瞎点 |
| 显式指定 | `send --visual`、配置 `visual: true`、`mcp.send.mode: "visual"` |
| `auto` 默认 | 先探测 UIA；能用就走 UIA，不能用自动转视觉 |

判定逻辑在 `send/dispatch.rs`，探测在 `send/visual/detect.rs`。`doctor counts` 打印的就是这个数字，可以人工核对。

## 2. 视觉发送的形状

不重复展开（见 [send-pipeline.md](send-pipeline.md#4-视觉后端)），要点：

1. `ShowWindow(SW_RESTORE)` + `SetForegroundWindow`，拿窗口矩形；
2. 截图 → OCR → 找到 `搜索` 输入框（OCR 文本 + 几何位置兜底）；
3. 点击、粘贴、回车，等结果；
4. 对搜索结果列表 OCR，取候选行文本；
5. 名称匹配 + 分区过滤（会话 / 联系人 / 群聊 / 公众号）；
6. 点击目标，核验顶部标题，再粘贴正文、回车。

**文本框定位和候选识别都靠 OCR**，所以 OCR 质量直接决定成功率。

## 3. OCR 引擎抽象

```rust
trait OcrEngine {
    fn recognize(&self, img: &Image) -> Result<Vec<OcrLine>>;
}
struct OcrLine { text: String, x: i32, y: i32, width: i32, height: i32 }
```

统一输出「带坐标的文本行」，上层不关心引擎。三种取值（配置 `ocr_engine`）：

| 值 | 行为 |
| --- | --- |
| `auto`（默认） | 优先进程内微信内置引擎；初始化失败回退系统 OCR |
| `wechat` | 只用微信内置引擎；失败即报 `OCR_UNAVAILABLE` |
| `system` | 只用 Windows 系统 OCR |

`ocr_scale` 控制识别前放大倍数：不配置时微信引擎 1、系统引擎 4；配置后对所有引擎统一生效。放大对小字号帮助明显，代价是耗时。

## 4. 微信内置 OCR

- 复用微信自带的离线识别模型（Q8 量化），**不联网、不需要语言包**；
- 进程内加载（`wxocr.rs`），首次调用有几百毫秒初始化开销，之后复用；
- 单张图约 1–2 秒，输入最大边按 960 处理；
- 调用协议是私有 protobuf，编码/解码在 `pb.rs`；加载与推理全部手工绑定，没有引入 crate。

因为模型文件本来就在微信安装目录里，这条路在「只装了微信、没装任何运行时」的机器上也能跑——这正是选择它的理由。

## 5. 系统 OCR 回退

Windows 10/11 自带 `Windows.Media.Ocr`：

- 需要安装「中文(简体)」语言包，否则识别不出中文（通常也已装，因为微信要显示中文）；
- 通过 `winrt.rs` 手工投影 WinRT ABI，不依赖 `windows` crate；
- 明显慢于微信内置引擎，作为兜底而不是主力；
- 坐标以截图像素为准，上层按同一坐标系做点击换算。

## 6. 离线包（`bundle`）

`wechat-automation bundle` 把 OCR 模型文件复制成一份独立的离线包（约 55 MB），放到 `%LOCALAPPDATA%\wechat-automation\wechat-ocr-bundle`。

用它的场景：微信安装目录被清理/移动、想固定版本、或者机器上装了多个微信。查找顺序是 `WECHAT_AUTOMATION_OCR_BUNDLE` → 本地离线包 → 微信安装目录。

## 7. 截图与「看」

三种用法，目的不同：

| 用法 | 命令 / 工具 | 输出 |
| --- | --- | --- |
| 调试用截图 | `screenshot --window` | PNG 路径（保留最近 20 张） |
| 带坐标辅助 | `screenshot --window --grid` | PNG + 50px 网格，量坐标用 |
| 带识别结果 | `ocr --window --lines` | 文本行 + 坐标 |
| Agent 看界面 | `wechat_screenshot` | **只截图不识别**，交给宿主多模态模型 |

最后一条是刻意的：让 Agent 自己「看」图，比我们硬编码一套规则鲁棒得多。工具只负责把窗口截清楚、给对区域，识别归模型。

## 8. wxgf 图片

微信 4.x 用私有容器 `.wxgf` 存部分图片。解码依赖 `ffmpeg`（`WECHAT_FFMPEG` 可指定路径）；没装时该图片会返回可读原因而不是崩掉。这条不影响文本消息读取。

## 相关

- [send-pipeline.md](send-pipeline.md) — 视觉发送的完整步骤与核验
- [read-pipeline.md](read-pipeline.md) — 从本地库直接取图片，通常比解码 wxgf 更省事
- [../guide/troubleshooting.md](../guide/troubleshooting.md) — `OCR_UNAVAILABLE`、`SEARCH_BOX_NOT_FOUND` 等处置