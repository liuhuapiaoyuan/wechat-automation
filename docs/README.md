# 文档

[README](../README.md) 只回答三件事：**这是什么、能干什么、怎么装上**。
本目录放它的下半场：完整手册、参考表，以及系统设计与架构。

> 默认示例以 Windows 为主；Ubuntu v1 的能力范围、安装与真机验证状态以 [guide/linux.md](guide/linux.md) 为准。

## 我该读哪篇

| 我想…… | 读这篇 |
| --- | --- |
| 在 Ubuntu 上安装、使用或验证 v1 | [guide/linux.md](guide/linux.md) |
| 把微信装进 AI Agent（Claude / Codex / DSH / Cursor） | [guide/skill.md](guide/skill.md) |
| 注册成 MCP 服务器，让 Agent 直接调工具 | [guide/mcp.md](guide/mcp.md) |
| 用 HTTP 接口做自己的服务 / 脚本 | [guide/http-api.md](guide/http-api.md) |
| 用命令行发消息、截图、排障 | [guide/cli.md](guide/cli.md) |
| 改 `config.json`（端口、token、OCR、模型、守护） | [guide/config.md](guide/config.md) |
| 报错了、找不到控件、发不出去 | [guide/troubleshooting.md](guide/troubleshooting.md) |
| 看懂代码怎么分层、为什么这么写 | [architecture.md](architecture.md) |
| 看懂「发送」到底做了哪些核验 | [design/send-pipeline.md](design/send-pipeline.md) |
| 看懂「读消息」怎么绕开微信 UI | [design/read-pipeline.md](design/read-pipeline.md) |
| 看懂截图、OCR 与多模态定位 | [design/visual-and-ocr.md](design/visual-and-ocr.md) |
| 看懂 MCP 为什么是 11 个工具、为什么没有确认弹窗 | [design/mcp-server.md](design/mcp-server.md) |
| 从 Python 原版迁移 / 对照 | [porting.md](porting.md) |
| 看 Ubuntu 支持的设计与 M0 验证清单 | [design/linux-support.md](design/linux-support.md) |

## 目录

```text
docs/
├─ README.md                  # 本文件：导航
├─ architecture.md            # 系统架构：目标、分层、进程模型、模块地图、取舍
├─ porting.md                 # Python → Rust 移植对照（等价性保证、有意偏差）
├─ design/                    # 设计文档（为什么这么做）
│  ├─ send-pipeline.md        #   发送链路：三种后端、防串群、候选决策、锁
│  ├─ read-pipeline.md        #   读取链路：密钥、解密、缓存、未读语义、附件
│  ├─ visual-and-ocr.md       #   视觉与 OCR：截图、wxocr、离线包、坐标系
│  ├─ mcp-server.md           #   MCP Server 设计（协议、工具面、分期）
│  └─ linux-support.md        #   Ubuntu 支持设计、边界与 M0 验证清单
└─ guide/                     # 使用手册（怎么做）
   ├─ skill.md                #   Agent 技能安装与调用
   ├─ mcp.md                  #   MCP 接入参考：工具字段、错误码
   ├─ http-api.md             #   HTTP API 参考
   ├─ cli.md                  #   子命令参考
   ├─ config.md               #   配置参考
   ├─ troubleshooting.md      #   排障与错误码总表
   └─ linux.md                #   Ubuntu v1：安装、Xorg/AT-SPI、诊断
```

## 阅读顺序建议

- **只想用**：`../README.md` → [guide/skill.md](guide/skill.md) → [guide/troubleshooting.md](guide/troubleshooting.md)（遇到问题再翻）。
- **要集成**：`../README.md` → [guide/mcp.md](guide/mcp.md) 或 [guide/http-api.md](guide/http-api.md) → [guide/config.md](guide/config.md)。
- **要改代码**：[architecture.md](architecture.md) → 对应的 `design/*.md` → [porting.md](porting.md)（如果你熟悉 Python 原版）。
- **在 Ubuntu 上**：[guide/linux.md](guide/linux.md) → [guide/config.md](guide/config.md) → [guide/troubleshooting.md](guide/troubleshooting.md)。

## 约定

- 文档里的路径以 Windows 形式（`%LOCALAPPDATA%\wechat-automation\`）为默认；涉及 Ubuntu 时写 XDG / `~` 形式，见 [guide/linux.md](guide/linux.md)。
- 「实验性 / 未实现」的能力会显式标注，不写在能力清单里冒充已支持。
- 设计文档记录**当时的判断和理由**；实现变了请顺手改，别让它变成考古资料。
