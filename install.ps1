# wechat-automation 一键安装脚本（Windows PowerShell 5.1+ / PowerShell 7+）
#
# 用法：
#   powershell -ExecutionPolicy Bypass -File .\install.ps1
#   .\install.ps1 -Port 9000
#   .\install.ps1 -SkipBuild -NoSkill
#
# 本文件以 UTF-8（无 BOM）保存。Windows PowerShell 5.1 会把无 BOM 的脚本按系统
# ANSI 代码页解码，直接写在代码里的中文会变成乱码、甚至导致整个脚本解析失败。
# 因此全部中文文案都写成 "#@msg 键=文案" 注释行，运行时按 UTF-8 读回本文件提取；
# 这样 5.1 与 7 都能正确显示中文，同时文件保持无 BOM。
#
# 步骤：检查 cargo → cargo build --release --offline → 缺少配置时执行 init
#       → 把 SKILL.md 安装到 %USERPROFILE%\.agents\skills\wechat-automation

[CmdletBinding()]
param(
    [switch]$SkipBuild,
    [int]$Port = 8808,
    [switch]$NoSkill,
    [switch]$Bundle
)

$ErrorActionPreference = "Stop"

# ---------------------------------------------------------------------------
# 中文文案表（只放在注释里，原因见文件头）
# ---------------------------------------------------------------------------
#@msg Banner=微信自动化服务 · 安装脚本
#@msg StepEnv=检查运行环境
#@msg CargoFound=已找到 cargo：
#@msg CargoMissing=未找到 cargo。请先安装 Rust 工具链（https://rustup.rs），重新打开终端后再运行本脚本。
#@msg PortInvalid=端口无效，必须是 1-65535 之间的整数：
#@msg StepBuild=编译 release 版本（cargo build --release --offline）
#@msg BuildHint=首次编译需要一两分钟，请稍候。
#@msg BuildDone=编译完成：
#@msg BuildSkipped=已按 -SkipBuild 跳过编译。
#@msg BuildFailed=编译失败。请检查上方 cargo 的输出；如果是因为离线索引缺失，去掉 --offline 手动重试。
#@msg ExeMissing=未找到可执行文件。请先执行 cargo build --release，或去掉 -SkipBuild 重新运行：
#@msg StepConfig=准备配置文件
#@msg ConfigExists=已存在 config.json，跳过生成：
#@msg ConfigCreating=未找到 config.json，正在生成配置（端口 {0}）……
#@msg ConfigDone=配置已生成，token 已随机生成：
#@msg ConfigFailed=生成 config.json 失败。可以直接运行 run.bat，服务首次启动时会自动创建配置。
#@msg ConfigReadFailed=config.json 读取失败：
#@msg StepBundle=生成微信 OCR 离线包（可选）
#@msg BundleExists=离线包已存在，跳过：
#@msg BundleCreating=正在复制微信 OCR 所需文件（约 55 MB）……
#@msg BundleDone=离线包已生成并通过自检：
#@msg BundleFailed=离线包生成失败（可稍后手动执行 bundle 重试）：
#@msg StepSkill=安装 Agent 技能
#@msg SkillDone=技能已安装：
#@msg SkillSkipped=已按 -NoSkill 跳过技能安装。
#@msg SkillSourceMissing=未找到 SKILL.md，跳过技能安装。
#@msg StepDone=安装完成
#@msg SummaryIntro=接下来：
#@msg SummaryStart=启动服务（构建并启动，Ctrl+C 停止）：
#@msg SummaryApi=API 地址：
#@msg SummaryToken=token 在 config.json 中，服务首次启动时也会打印到控制台。
#@msg SummaryTest=发送测试消息（发给“文件传输助手”）：
#@msg SummaryTip=更多用法见 SKILL.md 与 README.md。
#@msg TestCommand=send --to "文件传输助手" --content "安装完成" --json

# ---------------------------------------------------------------------------
# 读取文案表：以 UTF-8 读回本文件，抽取 "#@msg 键=文案" 行
# ---------------------------------------------------------------------------
$ScriptPath = $PSCommandPath
if (-not $ScriptPath) { $ScriptPath = $MyInvocation.MyCommand.Path }

$script:Messages = @{}
if ($ScriptPath) {
    $ScriptFullPath = (Resolve-Path -LiteralPath $ScriptPath).ProviderPath
    foreach ($Line in [System.IO.File]::ReadAllLines($ScriptFullPath, [System.Text.Encoding]::UTF8)) {
        if ($Line -match '^\s*#@msg\s+([A-Za-z0-9_]+)\s*=\s*(.*?)\s*$') {
            $script:Messages[$Matches[1]] = $Matches[2]
        }
    }
}

function Get-Text {
    param([string]$Key)
    if ($script:Messages.ContainsKey($Key)) { return $script:Messages[$Key] }
    return $Key
}

function Write-Step {
    param([string]$Text)
    Write-Host ""
    Write-Host ("==> " + $Text) -ForegroundColor Cyan
}

function Write-Ok {
    param([string]$Text)
    Write-Host ("[OK]   " + $Text) -ForegroundColor Green
}

function Write-Warn {
    param([string]$Text)
    Write-Host ("[WARN] " + $Text) -ForegroundColor Yellow
}

function Write-Fail {
    param([string]$Text)
    Write-Host ("[FAIL] " + $Text) -ForegroundColor Red
}

# ---------------------------------------------------------------------------
# 项目根目录
# ---------------------------------------------------------------------------
$Root = $PSScriptRoot
if (-not $Root) { $Root = Split-Path -Parent $ScriptPath }
if (-not $Root) { $Root = (Get-Location).ProviderPath }
$Root = (Resolve-Path -LiteralPath $Root).ProviderPath

Write-Host ""
Write-Host ("=" * 60) -ForegroundColor DarkGray
Write-Host ("  " + (Get-Text "Banner")) -ForegroundColor White
Write-Host ("=" * 60) -ForegroundColor DarkGray
Write-Host ("  " + $Root) -ForegroundColor DarkGray

# ---------------------------------------------------------------------------
# 1. 环境检查
# ---------------------------------------------------------------------------
Write-Step (Get-Text "StepEnv")

if ($Port -lt 1 -or $Port -gt 65535) {
    Write-Fail ((Get-Text "PortInvalid") + $Port)
    exit 2
}

$CargoPath = $null
if (-not $SkipBuild) {
    $CargoCommand = Get-Command cargo -ErrorAction SilentlyContinue
    if (-not $CargoCommand) {
        Write-Fail (Get-Text "CargoMissing")
        exit 1
    }
    $CargoPath = $CargoCommand.Source
    Write-Ok ((Get-Text "CargoFound") + " " + $CargoPath)
}

$ExePath = Join-Path $Root "target\release\wechat-automation.exe"

# ---------------------------------------------------------------------------
# 2. 编译
# ---------------------------------------------------------------------------
if (-not $SkipBuild) {
    Write-Step (Get-Text "StepBuild")
    Write-Host ("       " + (Get-Text "BuildHint")) -ForegroundColor DarkGray

    # cargo 把进度写到 stderr；5.1 在 Stop 模式下可能把原生 stderr 当成异常，
    # 所以编译期间临时放宽 ErrorActionPreference，结束后恢复。
    $BuildErrorAction = $ErrorActionPreference
    $ErrorActionPreference = "Continue"
    Push-Location -LiteralPath $Root
    try {
        & $CargoPath build --release --offline
        $BuildExit = $LASTEXITCODE
    }
    finally {
        Pop-Location
        $ErrorActionPreference = $BuildErrorAction
    }

    if ($BuildExit -ne 0) {
        Write-Fail (Get-Text "BuildFailed")
        exit 1
    }
    Write-Ok ((Get-Text "BuildDone") + " " + $ExePath)
}
else {
    Write-Warn (Get-Text "BuildSkipped")
}

if (-not (Test-Path -LiteralPath $ExePath)) {
    Write-Fail ((Get-Text "ExeMissing") + " " + $ExePath)
    exit 1
}

# ---------------------------------------------------------------------------
# 3. 配置文件（不存在则生成）
# ---------------------------------------------------------------------------
Write-Step (Get-Text "StepConfig")

$ConfigPath = Join-Path $Root "config.json"
if (Test-Path -LiteralPath $ConfigPath) {
    Write-Ok ((Get-Text "ConfigExists") + " " + $ConfigPath)
}
else {
    Write-Host ("       " + (Get-Text "ConfigCreating").Replace("{0}", [string]$Port))
    $InitErrorAction = $ErrorActionPreference
    $ErrorActionPreference = "Continue"
    # init 默认把 config.json 生成在“当前目录”；切到 $Root 可保证配置落在仓库根
    # （$Root 里有 Cargo.toml / run.bat，符合 init 的默认路径规则）。
    Push-Location -LiteralPath $Root
    try {
        & $ExePath init --port $Port
        $InitExit = $LASTEXITCODE
    }
    finally {
        Pop-Location
        $ErrorActionPreference = $InitErrorAction
    }
    if ($InitExit -eq 0 -and (Test-Path -LiteralPath $ConfigPath)) {
        Write-Ok ((Get-Text "ConfigDone") + " " + $ConfigPath)
    }
    else {
        Write-Warn (Get-Text "ConfigFailed")
    }
}

# ---------------------------------------------------------------------------
# 4. 微信 OCR 离线包（只有 -Bundle 时生成，让 OCR 不再依赖本机微信安装目录）
# ---------------------------------------------------------------------------
if ($Bundle) {
    Write-Step (Get-Text "StepBundle")
    $BundleDir = Join-Path $env:LOCALAPPDATA "wechat-automation\wechat-ocr-bundle"
    if (Test-Path -LiteralPath (Join-Path $BundleDir "Weixin.exe")) {
        Write-Ok ((Get-Text "BundleExists") + " " + $BundleDir)
    }
    else {
        Write-Host ("       " + (Get-Text "BundleCreating")) -ForegroundColor DarkGray
        $BundleErrorAction = $ErrorActionPreference
        $ErrorActionPreference = "Continue"
        try {
            & $ExePath bundle
            $BundleExit = $LASTEXITCODE
        }
        finally {
            $ErrorActionPreference = $BundleErrorAction
        }
        if ($BundleExit -eq 0) {
            Write-Ok ((Get-Text "BundleDone") + " " + $BundleDir)
        }
        else {
            Write-Warn ((Get-Text "BundleFailed") + " " + $ExePath + " bundle")
        }
    }
}

# ---------------------------------------------------------------------------
# 5. 安装 Agent 技能
# ---------------------------------------------------------------------------
Write-Step (Get-Text "StepSkill")

if ($NoSkill) {
    Write-Warn (Get-Text "SkillSkipped")
}
else {
    $SkillSource = Join-Path $Root "SKILL.md"
    if (-not (Test-Path -LiteralPath $SkillSource)) {
        Write-Warn (Get-Text "SkillSourceMissing")
    }
    else {
        $UserProfile = $env:USERPROFILE
        if (-not $UserProfile) { $UserProfile = [Environment]::GetFolderPath("UserProfile") }
        $SkillDir = Join-Path $UserProfile ".agents\skills\wechat-automation"
        $SkillTarget = Join-Path $SkillDir "SKILL.md"
        New-Item -ItemType Directory -Path $SkillDir -Force | Out-Null
        Copy-Item -LiteralPath $SkillSource -Destination $SkillTarget -Force
        Write-Ok ((Get-Text "SkillDone") + " " + $SkillTarget)
    }
}

# ---------------------------------------------------------------------------
# 6. 收尾
# ---------------------------------------------------------------------------
$ApiHost = "127.0.0.1"
$ApiPort = $Port
if (Test-Path -LiteralPath $ConfigPath) {
    try {
        $Config = Get-Content -LiteralPath $ConfigPath -Raw -Encoding UTF8 | ConvertFrom-Json
        if ($Config.host) { $ApiHost = [string]$Config.host }
        if ($Config.port) { $ApiPort = [int]$Config.port }
    }
    catch {
        Write-Warn ((Get-Text "ConfigReadFailed") + " " + $_.Exception.Message)
    }
}

Write-Step (Get-Text "StepDone")
Write-Host ("  " + (Get-Text "SummaryIntro"))
Write-Host ("  1) " + (Get-Text "SummaryStart") + " " + (Join-Path $Root "run.bat"))
Write-Host ("  2) " + (Get-Text "SummaryApi") + "    http://" + $ApiHost + ":" + $ApiPort + "/")
Write-Host ("  3) " + (Get-Text "SummaryToken"))
Write-Host ("  4) " + (Get-Text "SummaryTest"))
Write-Host ("     " + $ExePath + " " + (Get-Text "TestCommand"))
Write-Host ("  " + (Get-Text "SummaryTip"))
Write-Host ""

exit 0
