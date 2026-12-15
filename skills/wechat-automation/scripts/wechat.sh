#!/usr/bin/env bash
# Linux/Ubuntu one-shot caller for the wechat-automation MCP tools.
# Usage: bash scripts/wechat.sh --help
set -euo pipefail

SCRIPT_DIR="$(CDPATH= cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)"
export WECHAT_SH_DIR="${SCRIPT_DIR}"
export PYTHONUTF8=1

if ! command -v python3 >/dev/null 2>&1; then
  printf '%s\n' 'wechat.sh: 需要 python3（Ubuntu 可执行: sudo apt install python3）' >&2
  exit 2
fi

exec python3 - "$@" <<'PY'
"""Linux one-shot JSON-RPC helper for wechat-automation's stdio MCP server."""

import json
import os
import re
import shutil
import subprocess
import sys
from pathlib import Path

PROG = "wechat.sh"
DEFAULT_TIMEOUT = 180


def usage() -> str:
    return """用法: bash scripts/wechat.sh [--exe PATH] [--timeout-sec N] <命令> [参数...]

Linux/Ubuntu v1：读取本地库、取附件、发送文本、X11 截图。脚本始终输出 JSON，
退出码 0 = ok:true，1 = 工具失败/MCP 错误，2 = 用法或本机环境错误。

命令:
  status
  unread [--limit N] [--max-messages N]
  sessions [query] [--limit N] [--unread-only] [--groups-only]
  read <chat> [--limit N] [--offset N]
  attach <chat> [--id N] [--out-dir DIR]
  contacts <query> [--limit N]
  send <to> <content> [--dry-run] [--mode auto|ax]
  screenshot [search] [--region x,y,w,h]
  keys [--out PATH]
  version
  raw <toolName> [--json JSON_OBJECT]

选项:
  --exe PATH          指定 wechat-automation 二进制（也可用 WECHAT_AUTOMATION_EXE）
  --timeout-sec N     MCP 调用超时，默认 180 秒
  --json JSON_OBJECT  只用于 raw 命令的工具参数
  -h, --help          显示本帮助

发送默认 auto（在 Linux 等于 ax）。发图片/文件、视觉、OCR、monitor 在 Ubuntu v1
不支持；screenshot 仅支持 X11 且暂时不支持 search。发送前先 --dry-run。
发送需 Xorg/XWayland 桌面、AT-SPI、XTest、xclip，且不要用 sudo 运行本脚本。
详见 docs/guide/linux.md。
"""


def die(message: str, code: int = 2) -> "None":
    sys.stderr.write(f"{PROG}: {message}\n")
    raise SystemExit(code)


def int_value(raw: str, name: str) -> int:
    try:
        value = int(raw)
    except (TypeError, ValueError):
        die(f"选项 {name} 需要整数: {raw!r}")
    return value


def build_spec(pos: list[str], opts: dict[str, object]) -> dict[str, object]:
    if not pos:
        pos = ["status"]
    command = pos[0].lower()
    rest = pos[1:]

    def no_extra() -> None:
        if rest:
            die(f"{command} 不接受的参数: {' '.join(rest)}")

    def need(count: int, usage_text: str) -> None:
        if len(rest) != count:
            die(f"用法: {usage_text}")

    if command == "status":
        no_extra()
        return {"tool": "wechat_status", "args": {}}

    if command == "unread":
        no_extra()
        limit = int(opts.get("limit") or 10)
        max_messages = int(opts.get("max_messages", 20))
        if limit <= 0 or max_messages < 0:
            die("unread 的 --limit 必须 > 0，--max-messages 不能小于 0")
        return {"tool": "wechat_get_unread", "args": {
            "limit": min(limit, 100),
            "max_messages_per_chat": min(max_messages, 100),
        }}

    if command == "sessions":
        if len(rest) > 1:
            die("用法: sessions [query] [--limit N] [--unread-only] [--groups-only]")
        limit = int(opts.get("limit") or 30)
        if limit <= 0:
            die("sessions 的 --limit 必须 > 0")
        args: dict[str, object] = {"limit": min(limit, 200)}
        if rest and rest[0]:
            args["query"] = rest[0]
        if opts.get("unread_only"):
            args["unread_only"] = True
        if opts.get("groups_only"):
            args["groups_only"] = True
        return {"tool": "wechat_list_sessions", "args": args}

    if command == "read":
        if not rest:
            die("用法: read <chat> [--limit N] [--offset N]")
        if len(rest) > 1:
            die(f"read 只接受一个 chat，多余参数: {' '.join(rest[1:])}")
        limit = int(opts.get("limit") or 50)
        offset = int(opts.get("offset") or 0)
        if limit <= 0 or offset < 0:
            die("read 的 --limit 必须 > 0，--offset 不能小于 0")
        return {"tool": "wechat_get_messages", "args": {
            "chat": rest[0], "limit": min(limit, 300), "offset": offset,
        }}

    if command == "attach":
        if not rest:
            die("用法: attach <chat> [--id N] [--out-dir DIR]")
        if len(rest) > 1:
            die(f"attach 只接受一个 chat，多余参数: {' '.join(rest[1:])}")
        args = {"chat": rest[0]}
        local_id = int(opts.get("id") or 0)
        if local_id > 0:
            args["local_id"] = local_id
        if opts.get("out_dir"):
            args["out_dir"] = str(opts["out_dir"])
        return {"tool": "wechat_get_attachment", "args": args}

    if command == "contacts":
        need(1, "contacts <query> [--limit N]")
        limit = int(opts.get("limit") or 20)
        if limit <= 0:
            die("contacts 的 --limit 必须 > 0")
        return {"tool": "wechat_search_contacts", "args": {
            "query": rest[0], "limit": min(limit, 200),
        }}

    if command == "send":
        need(2, "send <to> <content> [--dry-run] [--mode auto|ax]")
        to, content = rest
        if not to or content == "":
            die("send 的 to 不能为空，content 不能为空字符串")
        args = {"to": to, "content": content}
        if opts.get("dry_run"):
            args["dry_run"] = True
        if opts.get("mode"):
            args["mode"] = str(opts["mode"])
        return {"tool": "wechat_send_text", "args": args}

    if command == "screenshot":
        if len(rest) > 1:
            die("用法: screenshot [search] [--region x,y,w,h]")
        args = {}
        if rest and rest[0]:
            args["search"] = rest[0]
        if opts.get("region"):
            parts = str(opts["region"]).split(",")
            if len(parts) != 4:
                die("--region 需要 x,y,width,height 四个整数")
            values = [int_value(part.strip(), "--region") for part in parts]
            if values[2] <= 0 or values[3] <= 0:
                die("--region 的 width/height 必须 > 0")
            args["region"] = {
                "x": values[0], "y": values[1],
                "width": values[2], "height": values[3],
            }
        return {"tool": "wechat_screenshot", "args": args}

    if command == "keys":
        no_extra()
        args = {}
        if opts.get("out"):
            args["out_path"] = str(opts["out"])
        return {"tool": "wechat_extract_keys", "args": args}

    if command == "raw":
        if not rest:
            die("用法: raw <toolName> [--json JSON_OBJECT]")
        if len(rest) > 1:
            die(f"raw 只接受一个 toolName，多余参数: {' '.join(rest[1:])}")
        if opts.get("json"):
            try:
                args = json.loads(str(opts["json"]))
            except json.JSONDecodeError as exc:
                die(f"--json 不是合法 JSON: {exc}")
            if not isinstance(args, dict):
                die("--json 必须是一个 JSON 对象")
        else:
            args = {}
        return {"tool": rest[0], "args": args}

    die(f"未知命令 {command!r}（Linux v1 仅支持文本发送；发图片/文件在 Ubuntu 不可用）")


def supports_mcp(path: str) -> bool:
    try:
        result = subprocess.run(
            [path, "--help"], stdout=subprocess.PIPE, stderr=subprocess.PIPE,
            timeout=15, check=False,
        )
        return re.search(rb"(?m)^\s*mcp\b", result.stdout or b"") is not None
    except (OSError, subprocess.SubprocessError):
        return False


def resolve_exe(hint: str | None) -> str:
    raw_hint = hint or os.environ.get("WECHAT_AUTOMATION_EXE")
    if raw_hint:
        path = os.path.expanduser(raw_hint)
        if not os.path.isfile(path) or not os.access(path, os.X_OK):
            die(f"wechat-automation 不存在或不可执行: {path}")
        if not supports_mcp(path):
            die(f"不是支持 mcp 的 wechat-automation: {path}")
        return os.path.abspath(path)

    script_dir = Path(os.environ.get("WECHAT_SH_DIR", Path.cwd()))
    home = Path.home()
    candidates = [
        script_dir.parent / "bin" / "wechat-automation-linux-x64",
        script_dir.parent / "bin" / "wechat-automation",
        script_dir.parent.parent.parent / "target" / "release" / "wechat-automation",
        script_dir.parent.parent / "target" / "release" / "wechat-automation",
        script_dir.parent.parent.parent / "target" / "debug" / "wechat-automation",
        home / ".local" / "bin" / "wechat-automation",
    ]
    path_exe = shutil.which("wechat-automation")
    if path_exe:
        candidates.append(Path(path_exe))

    tried: list[str] = []
    for candidate in candidates:
        text = str(candidate)
        if text in tried:
            continue
        tried.append(text)
        if os.path.isfile(text) and os.access(text, os.X_OK) and supports_mcp(text):
            return text
    die(
        "没有找到支持 mcp 的 wechat-automation。已尝试: " + "; ".join(tried)
        + "。请安装 Release 的 wechat-automation-linux-x64，或用 --exe PATH。"
    )


def parse_args(argv: list[str]):
    if any(arg in ("-h", "--help") for arg in argv):
        sys.stdout.buffer.write(usage().encode("utf-8"))
        raise SystemExit(0)
    value_opts = {
        "--limit": "limit", "--max-messages": "max_messages", "--offset": "offset",
        "--id": "id", "--out-dir": "out_dir", "--mode": "mode", "--out": "out",
        "--region": "region", "--json": "json", "--exe": "exe",
        "--timeout-sec": "timeout_sec",
    }
    flag_opts = {
        "--dry-run": "dry_run", "--unread-only": "unread_only",
        "--groups-only": "groups_only",
    }
    opts: dict[str, object] = {}
    pos: list[str] = []
    i = 0
    while i < len(argv):
        arg = argv[i]
        if arg == "--":
            pos.extend(argv[i + 1:])
            break
        name, eq, value = arg.partition("=")
        if arg.startswith("--") and name in value_opts:
            if eq:
                opts[value_opts[name]] = value
            else:
                i += 1
                if i >= len(argv):
                    die(f"选项 {name} 缺少取值")
                opts[value_opts[name]] = argv[i]
        elif arg in flag_opts:
            opts[flag_opts[arg]] = True
        elif arg.startswith("-"):
            die(f"无法识别的参数: {arg}（运行 --help 查看用法）")
        else:
            pos.append(arg)
        i += 1
    if "timeout_sec" in opts:
        timeout = int_value(str(opts["timeout_sec"]), "--timeout-sec")
        if timeout <= 0:
            die("--timeout-sec 必须 > 0")
    return pos, opts


def main() -> int:
    pos, opts = parse_args(sys.argv[1:])
    if pos and pos[0].lower() == "version":
        if len(pos) > 1:
            die("version 不接受参数")
        exe = resolve_exe(str(opts["exe"]) if opts.get("exe") else None)
        result = subprocess.run([exe, "version"], check=False)
        return result.returncode

    spec = build_spec(pos, opts)
    exe = resolve_exe(str(opts["exe"]) if opts.get("exe") else None)
    timeout = int(opts.get("timeout_sec") or DEFAULT_TIMEOUT)

    messages = [
        {
            "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": {
                "protocolVersion": "2024-11-05", "capabilities": {},
                "clientInfo": {"name": "wechat-sh", "version": "1"},
            },
        },
        {"jsonrpc": "2.0", "method": "notifications/initialized"},
        {
            "jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": {"name": spec["tool"], "arguments": spec["args"]},
        },
    ]
    request = b"".join(
        (json.dumps(message, ensure_ascii=False, separators=(",", ":")) + "\n").encode("utf-8")
        for message in messages
    )
    try:
        proc = subprocess.run(
            [exe, "mcp"], input=request, stdout=subprocess.PIPE,
            stderr=subprocess.PIPE, timeout=timeout, check=False,
        )
    except subprocess.TimeoutExpired:
        sys.stderr.write(f"{PROG}: wechat-automation mcp 在 {timeout} 秒内未完成，已中止\n")
        return 1
    except OSError as exc:
        sys.stderr.write(f"{PROG}: 无法启动 {exe}: {exc}\n")
        return 1

    stdout = (proc.stdout or b"").decode("utf-8", "replace")
    stderr = (proc.stderr or b"").decode("utf-8", "replace").strip()
    reply = None
    for line in stdout.splitlines():
        line = line.strip()
        if not line:
            continue
        try:
            obj = json.loads(line)
        except json.JSONDecodeError:
            continue
        if isinstance(obj, dict) and obj.get("id") == 2:
            reply = obj

    if reply is None:
        tail = stderr[-2000:]
        sys.stderr.write(
            f"{PROG}: 没收到 tools/call 响应（MCP 退出码 {proc.returncode}）。"
            + (f" server stderr:\n{tail}\n" if tail else "\n")
        )
        return 1
    if "error" in reply:
        err = reply.get("error") or {}
        if isinstance(err, dict):
            sys.stderr.write(f"MCP error {err.get('code', '')}: {err.get('message', '')}\n")
        else:
            sys.stderr.write(f"MCP error: {err}\n")
        return 1

    result = reply.get("result") or {}
    payload = result.get("structuredContent") if "structuredContent" in result else result
    text = json.dumps(payload, ensure_ascii=False, indent=2) + "\n"
    sys.stdout.buffer.write(text.encode("utf-8"))

    if result.get("isError"):
        return 1
    if isinstance(payload, dict) and payload.get("ok") is False:
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
PY
