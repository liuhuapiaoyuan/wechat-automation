#Requires -Version 5.1
<#
.SYNOPSIS
  One-shot caller for the wechat-automation MCP tools (stdio JSON-RPC).

.DESCRIPTION
  Sends initialize + tools/call to `wechat-automation mcp` through a temp
  request file, then prints the structuredContent JSON of the tool result.
  Exit code 0 = ok:true; 1 = tool returned ok:false / isError; 2 = bad usage.

  Commands (default: status):
    status                                  wechat_status
    unread                [-MaxMessages N]  wechat_get_unread  (limit = -Limit)
    sessions [query]      [-UnreadOnly] [-GroupsOnly]
                                            wechat_list_sessions
    read <chat>           [-Offset N]       wechat_get_messages
    attach <chat>         [-Id N] [-OutDir D]  wechat_get_attachment（图片解密 .dat 后落盘，视频/文件给真实路径）
    contacts <query>                        wechat_search_contacts
    send <to> <content>   [-DryRun] [-Mode auto|uia|visual] [-Point x,y]
                                            wechat_send_text
    sendfile <to> <path>  [-DryRun] [-Mode ...] [-Point x,y]
                                            wechat_send_file
    sendimage <to> <url|path> [-DryRun] [-Mode ...] [-Point x,y]
                                            wechat_send_image
    screenshot [search]   [-Json '{"region":{...}}']
                                            wechat_screenshot（只截图，识图交给宿主）
    keys [-Out path]                        wechat_extract_keys
    version                                 print exe version (0.1.2+)
    raw <toolName> [-Json '{"k":v}']        any tool, raw arguments

.EXAMPLE
  .\scripts\wechat.ps1 unread -Limit 5

.EXAMPLE
  .\scripts\wechat.ps1 send "Alice" "review done at 3pm" -DryRun
#>
[CmdletBinding()]
param(
    [Parameter(Position = 0)][string]$Command = 'status',
    [Parameter(Position = 1)][string]$Target,
    [Parameter(Position = 2)][string]$Content,
    [switch]$DryRun,
    [string]$Mode,
    [string]$Point,
    [string]$Out,
    [string]$Json,
    [int]$Limit = 0,
    [int]$Offset = 0,
    [int]$Id = 0,
    [string]$OutDir,
    [int]$MaxMessages = 20,
    [switch]$UnreadOnly,
    [switch]$GroupsOnly,
    [int]$TimeoutSec = 180,
    [string]$Exe
)

$ErrorActionPreference = 'Stop'

function Test-McpSupport {
    param([string]$Path)
    try {
        $psi = New-Object System.Diagnostics.ProcessStartInfo
        $psi.FileName = $Path
        $psi.Arguments = '--help'
        $psi.RedirectStandardOutput = $true
        $psi.RedirectStandardError = $true
        $psi.UseShellExecute = $false
        $psi.CreateNoWindow = $true
        $pr = [System.Diagnostics.Process]::Start($psi)
        $text = $pr.StandardOutput.ReadToEnd()
        [void]$pr.WaitForExit(15000)
        return ($text -match '(?m)^\s*mcp\b')
    } catch {
        return $false
    }
}

function Resolve-WechatExe {
    param([string]$Hint)
    if ($Hint) {
        if (-not (Test-Path -LiteralPath $Hint)) { throw "exe not found: $Hint" }
        return (Resolve-Path -LiteralPath $Hint).Path
    }
    # 旧版 exe 可能裸在 PATH / LOCALAPPDATA 里（没有 mcp 子命令），按能力挑。
    $candidates = New-Object System.Collections.Generic.List[string]
    if ($PSScriptRoot) {
        # 技能目录自带的预编译 exe：npx skills add / install.ps1 装出来的目录里就有，无需 Rust
        $candidates.Add((Join-Path $PSScriptRoot '..\bin\wechat-automation.exe'))
        # 仓库内开发：skills\<name>\scripts → 仓库根 target\release（旧布局也保留）
        $candidates.Add((Join-Path $PSScriptRoot '..\..\..\target\release\wechat-automation.exe'))
        $candidates.Add((Join-Path $PSScriptRoot '..\target\release\wechat-automation.exe'))
    }
    if ($env:LOCALAPPDATA) {
        $candidates.Add((Join-Path $env:LOCALAPPDATA 'wechat-automation\wechat-automation.exe'))
    }
    $cmd = Get-Command 'wechat-automation.exe' -ErrorAction SilentlyContinue
    if ($cmd) { $candidates.Add($cmd.Source) }
    foreach ($c in $candidates) {
        if ($c -and (Test-Path -LiteralPath $c) -and (Test-McpSupport -Path $c)) {
            return (Resolve-Path -LiteralPath $c).Path
        }
    }
    throw "no wechat-automation.exe with 'mcp' support found (tried skill bin\, repository target\release, %LOCALAPPDATA%\wechat-automation, PATH). Pass -Exe <path>, or run install.ps1 -Global."
}

function New-PointArgument {
    param([string]$Text)
    if (-not $Text) { return $null }
    $xy = $Text -split ','
    if ($xy.Count -ne 2) { throw "-Point needs 'x,y' (window pixels, top-left is 0,0)" }
    return @{ x = [int]$xy[0].Trim(); y = [int]$xy[1].Trim() }
}

function New-ToolArguments {
    $a = @{}
    switch ($Command.ToLowerInvariant()) {
        'status'   { return @{ tool = 'wechat_status'; args = @{} } }
        'unread'   { $n = if ($Limit -gt 0) { [Math]::Min($Limit, 100) } else { 10 }
                     return @{ tool = 'wechat_get_unread'; args = @{ limit = $n; max_messages_per_chat = [Math]::Min($MaxMessages, 100) } } }
        'sessions' { $n = if ($Limit -gt 0) { [Math]::Min($Limit, 200) } else { 30 }
                     $a.limit = $n
                     if ($Target) { $a.query = $Target }
                     if ($UnreadOnly) { $a.unread_only = $true }
                     if ($GroupsOnly) { $a.groups_only = $true }
                     return @{ tool = 'wechat_list_sessions'; args = $a } }
        'read'     { if (-not $Target) { throw 'read needs <chat> (wxid / group id / remark / nickname)' }
                     $n = if ($Limit -gt 0) { [Math]::Min($Limit, 300) } else { 50 }
                     return @{ tool = 'wechat_get_messages'; args = @{ chat = $Target; limit = $n; offset = $Offset } } }
        'attach'   { if (-not $Target) { throw 'attach needs <chat> (wxid / group id / remark / nickname)' }
                     $a.chat = $Target
                     if ($Id -gt 0) { $a.local_id = $Id }
                     if ($OutDir) { $a.out_dir = $OutDir }
                     return @{ tool = 'wechat_get_attachment'; args = $a } }
        'contacts' { if (-not $Target) { throw 'contacts needs <query>' }
                     $n = if ($Limit -gt 0) { [Math]::Min($Limit, 200) } else { 20 }
                     return @{ tool = 'wechat_search_contacts'; args = @{ query = $Target; limit = $n } } }
        'send'     { if (-not $Target -or -not $Content) { throw 'send needs <to> <content>' }
                     $a.to = $Target; $a.content = $Content
                     if ($DryRun) { $a.dry_run = $true }
                     if ($Mode) { $a.mode = $Mode }
                     $p = New-PointArgument $Point
                     if ($p) { $a.point = $p }
                     return @{ tool = 'wechat_send_text'; args = $a } }
        'sendfile' { if (-not $Target -or -not $Content) { throw 'sendfile needs <to> <path>' }
                     $a.to = $Target; $a.path = (Resolve-Path -LiteralPath $Content).Path
                     if ($DryRun) { $a.dry_run = $true }
                     if ($Mode) { $a.mode = $Mode }
                     $p = New-PointArgument $Point
                     if ($p) { $a.point = $p }
                     return @{ tool = 'wechat_send_file'; args = $a } }
        'sendimage'{ if (-not $Target -or -not $Content) { throw 'sendimage needs <to> <url-or-path>' }
                     $a.to = $Target; $a.image = $Content
                     if ($DryRun) { $a.dry_run = $true }
                     if ($Mode) { $a.mode = $Mode }
                     $p = New-PointArgument $Point
                     if ($p) { $a.point = $p }
                     return @{ tool = 'wechat_send_image'; args = $a } }
        'screenshot'{ if ($Target) { $a.search = $Target }
                     if ($Json) {
                         $parsed = $Json | ConvertFrom-Json -AsHashtable
                         foreach ($k in $parsed.Keys) { $a[$k] = $parsed[$k] }
                     }
                     return @{ tool = 'wechat_screenshot'; args = $a } }
        'keys'     { if ($Out) { $a.out_path = $Out }
                     return @{ tool = 'wechat_extract_keys'; args = $a } }
        'raw'      { if (-not $Target) { throw 'raw needs <toolName>' }
                     $parsed = @{}
                     if ($Json) { $parsed = $Json | ConvertFrom-Json -AsHashtable }
                     return @{ tool = $Target; args = $parsed } }
        default    { throw "unknown command '$Command' (status unread sessions read attach contacts send sendfile sendimage screenshot keys version raw)" }
    }
}

if ($Command.ToLowerInvariant() -eq 'version') {
    $exePath = Resolve-WechatExe -Hint $Exe
    & $exePath version
    exit $LASTEXITCODE
}

$spec = New-ToolArguments
$exePath = Resolve-WechatExe -Hint $Exe

$initialize = @{
    jsonrpc = '2.0'; id = 1; method = 'initialize'
    params  = @{
        protocolVersion = '2024-11-05'
        capabilities    = @{}
        clientInfo      = @{ name = 'wechat-ps1'; version = '1' }
    }
} | ConvertTo-Json -Depth 10 -Compress

$initialized = '{"jsonrpc":"2.0","method":"notifications/initialized"}'

$call = @{
    jsonrpc = '2.0'; id = 2; method = 'tools/call'
    params  = @{ name = $spec.tool; arguments = $spec.args }
} | ConvertTo-Json -Depth 10 -Compress

$utf8 = New-Object System.Text.UTF8Encoding($false)
$work = Join-Path ([IO.Path]::GetTempPath()) ('wechat-mcp-' + [guid]::NewGuid().ToString('N'))
[IO.Directory]::CreateDirectory($work) | Out-Null
$reqPath = Join-Path $work 'request.jsonl'
$outPath = Join-Path $work 'response.jsonl'
$errPath = Join-Path $work 'server.err'
try {
    [IO.File]::WriteAllText($reqPath, "$initialize`n$initialized`n$call`n", $utf8)

    $p = Start-Process -FilePath $exePath -ArgumentList @('mcp') `
        -RedirectStandardInput $reqPath -RedirectStandardOutput $outPath `
        -RedirectStandardError $errPath -NoNewWindow -PassThru
    if (-not $p.WaitForExit($TimeoutSec * 1000)) {
        try { $p.Kill() } catch { }
        throw "wechat-automation mcp did not finish within $TimeoutSec s"
    }

    $lines = @()
    if (Test-Path -LiteralPath $outPath) {
        $lines = [IO.File]::ReadAllText($outPath, $utf8) -split "`r?`n" | Where-Object { $_.Trim() }
    }
    $reply = $null
    foreach ($line in $lines) {
        try { $obj = $line | ConvertFrom-Json } catch { continue }
        if ($obj.PSObject.Properties['id'] -and $obj.id -eq 2) { $reply = $obj }
    }
    if (-not $reply) {
        $errText = ''
        if (Test-Path -LiteralPath $errPath) {
            $errText = ([IO.File]::ReadAllText($errPath, $utf8)).Trim()
        }
        throw ("no tools/call response from MCP server. server stderr:" + [Environment]::NewLine + $errText)
    }
    if ($reply.PSObject.Properties['error']) {
        $e = $reply.error
        [Console]::Error.WriteLine(("MCP error " + $e.code + ": " + $e.message))
        exit 1
    }

    $result = $reply.result
    if ($result.PSObject.Properties['structuredContent']) {
        $payload = $result.structuredContent
    } else {
        $payload = $result
    }
    $jsonText = $payload | ConvertTo-Json -Depth 20
    Write-Output $jsonText

    if ($result.PSObject.Properties['isError'] -and $result.isError) { exit 1 }
    if ($payload.PSObject.Properties['ok'] -and -not $payload.ok) { exit 1 }
    exit 0
}
finally {
    Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
}
