# HTTP API 参考

`serve` 子命令提供的一组极简接口，语义与 Python 原版（Flask）**逐字节一致**，已有调用方无需改动。

## 鉴权

所有业务请求在 body 里带 `token`，必须与 `config.json` 的 `token` 完全一致。默认只监听 `127.0.0.1`。

## POST `/`

发送消息。请求体是 JSON 对象：

```json
{
  "token": "your-token",
  "action": "sendtext",
  "to": ["文件传输助手"],
  "content": "hello"
}
```

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `token` | string | 必填，配置里的 token |
| `action` | string | `sendtext` / `sendpic` / `sendfile` |
| `to` | string[] | **非空字符串数组**；可以一次写多个人，每个名字单独入队 |
| `content` | string | 文本内容；`sendpic` / `sendfile` 时为本地路径或 URL |

### 响应

成功（200）—— 注意语义是「已入队」，不是「已送达」：

```json
{"message": "消息已加入队列", "queued_count": 1, "queue_size": 1, "success": true}
```

参数校验失败（400）。校验顺序：先参数、后 token。文案与原版逐字一致：

```json
{"error": "...", "success": false}
```

token 不匹配（401）：

```json
{"error": "无效的 token", "success": false}
```

未预期异常（500）：

```json
{"error": "服务器内部错误: ...", "success": false}
```

## GET `/status`

```json
{"queue_size": 0, "status": "running"}
```

## GET `/health`

不需要 token，用于探活（`send` 的自动选路也用它）：

```json
{"status": "healthy"}
```

## 调用示例

Git Bash / WSL：

```bash
curl -s -X POST http://127.0.0.1:8808/ \
  -H "Content-Type: application/json" \
  -d '{"token":"your-token","action":"sendtext","to":["文件传输助手"],"content":"hello"}'
```

Windows PowerShell 5.1（中文必须按 UTF-8 发送，否则乱码）：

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

> PowerShell 里 `curl` 是 `Invoke-WebRequest` 的别名，别用 `-d`；用 `curl.exe`，或者把请求体存成 `payload.json` 后 `curl.exe -X POST … -d @payload.json`。

## 响应约定

- 每个响应都带 `Connection: close`，一次请求一条连接。
- 响应体与 Flask `jsonify` 逐字节一致：中文转义成 `\uXXXX`，键名按字典序，分隔符 `", "` / `": "`。
- 请求体不是 `application/json` 时返回 500（原版 Flask 3 的 `get_json()` 抛 415，被 `app.py` 的 `except` 捕获成 500），本实现保持同样行为。
- 服务端限制：请求行 8 KiB / 头 64 KiB / 体 8 MiB，30 秒 socket 超时，最多 128 并发连接。

## 批量发送

`to` 是数组，一次提交最稳：

```json
{"token":"…","action":"sendtext","to":["张三","李四","项目群"],"content":"今天 18:00 上线"}
```

N 个接收者 → `queued_count: N`，后台按 `message_interval` 秒逐条发送。循环调用 CLI 也能发，但更慢、更容易被限速打断。

## 什么时候别用 HTTP

- 需要**确认真的发出去了** → 用 MCP / 脚本 / `send --no-api`；HTTP 只能告诉你「入队了」。
- 需要看未读、读记录 → HTTP 没有读接口，用 MCP 的 `wechat_get_*`（或考虑直接内嵌 MCP）。
- 需要加固 → 改成 `0.0.0.0` 前先想清楚：接口**没有限流**，token 是唯一防线。

## 相关

- [config.md](config.md) — `host` / `port` / `token` / `message_interval`
- [cli.md](cli.md) — `send --api` 走的就是这个接口