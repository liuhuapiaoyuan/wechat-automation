# wechat-automation 一键安装脚本（Windows PowerShell 5.1+ / PowerShell 7+）
#
# 用法：
#   powershell -ExecutionPolicy Bypass -File .\install.ps1
#   .\install.ps1 -Port 9000
#   .\install.ps1 -SkipBuild -NoSkill
#   .\install.ps1 -Global          # 全局安装：复制 exe/config 到 %LOCALAPPDATA%\wechat-automation 并加入用户 PATH
#   .\install.ps1 -Mode mouse      # 指定微信操作模式：dsh=DSH-电脑自动化（默认），mouse=鼠标控制
#
# 本文件以 UTF-8（带 BOM）保存。Windows PowerShell 5.1 对无 BOM 的脚本会按系统
# ANSI 代码页解码：中文注释也可能吞掉换行，导致整个脚本解析失败。BOM 让 5.1 与 7
# 都能按 UTF-8 正确解析。全部中文文案仍写成 "#@msg 键=文案" 注释行，运行时按
# UTF-8 读回本文件提取，这样 5.1 与 7 都能正确显示中文。
#
# 步骤：检查 cargo → cargo build --release --offline → 缺少配置时执行 init
#       →（-Bundle）生成微信 OCR 离线包 →（-Global）复制 exe/config 到
#       %LOCALAPPDATA%\wechat-automation 并加入用户 PATH
#       → 把 skills\wechat-automation 装到 %USERPROFILE%\.agents\skills\wechat-automation
#       → 首次安装询问微信操作模式（DSH-电脑自动化 默认 / 鼠标控制）并保存，之后沿用

[CmdletBinding()]
param(
    [switch]$SkipBuild,
    [int]$Port = 8808,
    [switch]$NoSkill,
    [switch]$Bundle,
    [switch]$Global,
    [string]$Mode = "",
    [switch]$NoPrompt
)

$ErrorActionPreference = "Stop"

# ---------------------------------------------------------------------------
# 中文文案表（只放在注释里，原因见文件头）
# ---------------------------------------------------------------------------
#@msg Banner=微信自动化服务 · 安装脚本
#@msg StepMode=微信操作模式（写操作：发文本/图片/文件）
#@msg ModeIntro=请选择微信操作模式（首次安装询问一次，之后沿用）：
#@msg ModeOptionDsh=  [1] DSH-电脑自动化（默认）— 用 DSH 的 cua 工具操作微信窗口（截图 / 点击 / 粘贴 / 回车）
#@msg ModeOptionMouse=  [2] 鼠标控制 — 用 wechat-automation.exe 原有的 UIA / 视觉定位 / 鼠标输入流程
#@msg ModePrompt=输入 1 或 2 后回车（直接回车 = 1，DSH-电脑自动化）：
#@msg ModeInvalid=输入无效，请输入 1 或 2（直接回车 = 1）：
#@msg ModeAskFailed=未能读取输入，使用默认的 DSH-电脑自动化。
#@msg ModeDefault=未指定 -Mode，使用默认的 DSH-电脑自动化。
#@msg ModeExisting=沿用已保存的微信操作模式：
#@msg ModeSaved=微信操作模式已保存：
#@msg ModeParam=已按 -Mode 保存微信操作模式：
#@msg ModeInvalidParam=-Mode 只能是 dsh（DSH-电脑自动化）或 mouse（鼠标控制）：
#@msg ModeNameDsh=DSH-电脑自动化
#@msg ModeNameMouse=鼠标控制
#@msg ModeFile=模式文件：
#@msg ModeWriteFailed=写入模式文件失败（选择不会保存）：
#@msg ModeDshHint=DSH-电脑自动化 走 DSH 的「自动电脑操作」；首次使用请按 DSH 提示授权，系统键鼠需在 DSH 设置中允许。
#@msg ModeMouseHint=鼠标控制 使用原 wechat-automation.exe 的 UIA / 视觉流程（--visual / point）。
#@msg ModeSummary=当前微信操作模式：
#@msg ModeChangeTip=改模式：install.ps1 -Mode dsh 或 install.ps1 -Mode mouse（也可直接改模式文件）
#@msg StepEnv=检查运行环境
#@msg CargoFound=已找到 cargo：
#@msg CargoMissing=未找到 cargo。请先安装 Rust 工具链（https://rustup.rs），重新打开终端后再运行本脚本。
#@msg CargoMissingBundled=未找到 cargo，改用技能自带的预编译 exe（不编译）。
#@msg UseBundled=使用预编译 exe：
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
#@msg StepGlobal=全局安装（exe + 配置 + PATH）
#@msg GlobalHome=全局安装目录：
#@msg GlobalExe=已复制可执行文件：
#@msg GlobalExeExists=可执行文件已是最新，跳过复制：
#@msg GlobalConfigCopied=已复制配置（保留原有 token）：
#@msg GlobalConfigExists=目标目录已有配置，保留不动：
#@msg GlobalConfigCreated=已生成默认配置：
#@msg GlobalConfigFailed=生成默认配置失败（首次运行时会自动生成）：
#@msg GlobalPathAdded=已把全局安装目录加入用户 PATH（新开终端后可直接用 wechat-automation）：
#@msg GlobalPathExists=用户 PATH 已包含该目录：
#@msg GlobalPathFailed=加入用户 PATH 失败（可直接用完整路径调用 exe）：
#@msg GlobalPathTooLong=用户 PATH 已超过 2000 字符，未自动追加。请手动把该目录加入 PATH：
#@msg StepSkill=安装 Agent 技能
#@msg SkillDone=技能已安装：
#@msg SkillSkipped=已按 -NoSkill 跳过技能安装。
#@msg SkillSourceMissing=未找到 skills\wechat-automation\SKILL.md，跳过技能安装。
#@msg StepDone=安装完成
#@msg SummaryIntro=接下来：
#@msg SummaryStart=启动服务（构建并启动，Ctrl+C 停止）：
#@msg SummaryApi=API 地址：
#@msg SummaryToken=token 在 config.json 中，服务首次启动时也会打印到控制台。
#@msg SummaryTest=发送测试消息（发给“文件传输助手”）：
#@msg SummaryTip=更多用法见 skills\wechat-automation\SKILL.md 与 README.md。
#@msg SummaryGlobal=全局命令（已在用户 PATH，新开终端后生效）：
#@msg SummaryGlobalCmd=wechat-automation.exe send --to "文件传输助手" --content "安装完成" --json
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

$BundledExe = Join-Path $Root "skills\wechat-automation\bin\wechat-automation.exe"

$CargoPath = $null
if (-not $SkipBuild) {
    $CargoCommand = Get-Command cargo -ErrorAction SilentlyContinue
    if (-not $CargoCommand) {
        # 没有 Rust 工具链也能装：技能目录里带着预编译 exe
        if (Test-Path -LiteralPath $BundledExe) {
            Write-Warn (Get-Text "CargoMissingBundled")
            $SkipBuild = $true
        }
        else {
            Write-Fail (Get-Text "CargoMissing")
            exit 1
        }
    }
    else {
        $CargoPath = $CargoCommand.Source
        Write-Ok ((Get-Text "CargoFound") + " " + $CargoPath)
    }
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
    if (Test-Path -LiteralPath $BundledExe) {
        $ExePath = $BundledExe
        Write-Ok ((Get-Text "UseBundled") + " " + $ExePath)
    }
    else {
        Write-Fail ((Get-Text "ExeMissing") + " " + $ExePath)
        exit 1
    }
}

# ---------------------------------------------------------------------------
# 2.5 微信操作模式：首次安装询问，之后沿用
#    dsh   = DSH-电脑自动化（默认，用 DSH 的 cua 工具操作微信窗口）
#    mouse = 鼠标控制（用 wechat-automation.exe 原有的 UIA / 视觉流程）
#    保存位置：%LOCALAPPDATA%\wechat-automation\automation-mode.txt
# ---------------------------------------------------------------------------
Write-Step (Get-Text "StepMode")

$ModeLocalAppData = $env:LOCALAPPDATA
if (-not $ModeLocalAppData) { $ModeLocalAppData = [Environment]::GetFolderPath("LocalApplicationData") }
if (-not $ModeLocalAppData) { $ModeLocalAppData = Join-Path $env:USERPROFILE "AppData\Local" }
$ModeStateDir = Join-Path $ModeLocalAppData "wechat-automation"
$ModeFile = Join-Path $ModeStateDir "automation-mode.txt"

function Get-ModeLabel {
    param([string]$Value)
    if ($Value -eq "mouse") { return (Get-Text "ModeNameMouse") }
    return (Get-Text "ModeNameDsh")
}

$ModeValue = ""
$ModeSource = ""

if ($Mode) {
    $RequestedMode = $Mode.Trim().ToLowerInvariant()
    if ($RequestedMode -eq "dsh" -or $RequestedMode -eq "mouse") {
        $ModeValue = $RequestedMode
        $ModeSource = "param"
    }
    else {
        Write-Fail ((Get-Text "ModeInvalidParam") + " " + $Mode)
        exit 2
    }
}
elseif (Test-Path -LiteralPath $ModeFile) {
    $SavedMode = ""
    try { $SavedMode = (Get-Content -LiteralPath $ModeFile -Raw -Encoding UTF8).Trim().ToLowerInvariant() }
    catch { $SavedMode = "" }
    if ($SavedMode -eq "dsh" -or $SavedMode -eq "mouse") {
        $ModeValue = $SavedMode
        $ModeSource = "existing"
    }
}

if (-not $ModeValue) {
    if ($NoPrompt) {
        $ModeValue = "dsh"
        $ModeSource = "default"
        Write-Host ("       " + (Get-Text "ModeDefault")) -ForegroundColor DarkGray
    }
    else {
        Write-Host ("  " + (Get-Text "ModeIntro")) -ForegroundColor White
        Write-Host ("  " + (Get-Text "ModeOptionDsh"))
        Write-Host ("  " + (Get-Text "ModeOptionMouse"))
        while (-not $ModeValue) {
            $ModeAnswer = ""
            try { $ModeAnswer = Read-Host (Get-Text "ModePrompt") }
            catch { Write-Warn (Get-Text "ModeAskFailed"); $ModeAnswer = "" }
            if ($null -eq $ModeAnswer) { $ModeAnswer = "" }
            $ModeAnswer = ([string]$ModeAnswer).Trim()
            if ($ModeAnswer -eq "" -or $ModeAnswer -eq "1") { $ModeValue = "dsh" }
            elseif ($ModeAnswer -eq "2") { $ModeValue = "mouse" }
            else { Write-Warn (Get-Text "ModeInvalid") }
        }
        $ModeSource = "new"
    }
}

try {
    New-Item -ItemType Directory -Path $ModeStateDir -Force | Out-Null
    Set-Content -LiteralPath $ModeFile -Value $ModeValue -Encoding ASCII -NoNewline
}
catch {
    Write-Warn ((Get-Text "ModeWriteFailed") + " " + $_.Exception.Message)
}

$ModeLabel = Get-ModeLabel $ModeValue
if ($ModeSource -eq "existing") { Write-Ok ((Get-Text "ModeExisting") + " " + $ModeLabel) }
elseif ($ModeSource -eq "param") { Write-Ok ((Get-Text "ModeParam") + " " + $ModeLabel) }
else { Write-Ok ((Get-Text "ModeSaved") + " " + $ModeLabel) }
Write-Host ("       " + (Get-Text "ModeFile") + " " + $ModeFile) -ForegroundColor DarkGray
if ($ModeValue -eq "dsh") { Write-Host ("       " + (Get-Text "ModeDshHint")) -ForegroundColor DarkGray }
else { Write-Host ("       " + (Get-Text "ModeMouseHint")) -ForegroundColor DarkGray }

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
# 5. 全局安装：把 exe 与配置复制到 %LOCALAPPDATA%\wechat-automation，
#    并把该目录追加到用户 PATH（新开终端后可直接用 wechat-automation）。
#    配置放在 exe 旁边，所以从任意目录运行都会加载这份全局配置。
# ---------------------------------------------------------------------------
$GlobalExe = $null
if ($Global) {
    Write-Step (Get-Text "StepGlobal")

    $LocalAppData = $env:LOCALAPPDATA
    if (-not $LocalAppData) { $LocalAppData = [Environment]::GetFolderPath("LocalApplicationData") }
    if (-not $LocalAppData) { $LocalAppData = Join-Path $env:USERPROFILE "AppData\Local" }
    $GlobalHome = Join-Path $LocalAppData "wechat-automation"
    New-Item -ItemType Directory -Path $GlobalHome -Force | Out-Null
    Write-Ok ((Get-Text "GlobalHome") + " " + $GlobalHome)

    $GlobalExe = Join-Path $GlobalHome "wechat-automation.exe"
    $NeedCopy = $true
    if (Test-Path -LiteralPath $GlobalExe) {
        $SourceItem = Get-Item -LiteralPath $ExePath
        $TargetItem = Get-Item -LiteralPath $GlobalExe
        if ($SourceItem.Length -eq $TargetItem.Length -and
            $SourceItem.LastWriteTimeUtc -eq $TargetItem.LastWriteTimeUtc) {
            $NeedCopy = $false
        }
    }
    if ($NeedCopy) {
        Copy-Item -LiteralPath $ExePath -Destination $GlobalExe -Force
        Write-Ok ((Get-Text "GlobalExe") + " " + $GlobalExe)
    }
    else {
        Write-Ok ((Get-Text "GlobalExeExists") + " " + $GlobalExe)
    }

    # 配置与 exe 同目录：config.rs 优先读 exe 所在目录的 config.json。
    $GlobalConfig = Join-Path $GlobalHome "config.json"
    if (Test-Path -LiteralPath $GlobalConfig) {
        Write-Ok ((Get-Text "GlobalConfigExists") + " " + $GlobalConfig)
    }
    elseif (Test-Path -LiteralPath $ConfigPath) {
        Copy-Item -LiteralPath $ConfigPath -Destination $GlobalConfig -Force
        Write-Ok ((Get-Text "GlobalConfigCopied") + " " + $GlobalConfig)
    }
    else {
        try {
            Push-Location -LiteralPath $GlobalHome
            try { & $GlobalExe init --port $Port | Out-Null }
            finally { Pop-Location }
            if (Test-Path -LiteralPath $GlobalConfig) {
                Write-Ok ((Get-Text "GlobalConfigCreated") + " " + $GlobalConfig)
            }
            else {
                Write-Warn (Get-Text "GlobalConfigFailed")
            }
        }
        catch {
            Write-Warn ((Get-Text "GlobalConfigFailed") + " " + $_.Exception.Message)
        }
    }

    # 追加到用户 PATH（不覆盖已有值，重复时跳过）。
    try {
        $UserPath = [Environment]::GetEnvironmentVariable("Path", "User")
        if (-not $UserPath) { $UserPath = "" }
        $AlreadyThere = $false
        foreach ($Entry in $UserPath.Split(';')) {
            $Trimmed = $Entry.Trim().TrimEnd('\')
            if ($Trimmed -and $Trimmed.Equals($GlobalHome.TrimEnd('\'), [StringComparison]::OrdinalIgnoreCase)) {
                $AlreadyThere = $true
                break
            }
        }
        if ($AlreadyThere) {
            Write-Ok ((Get-Text "GlobalPathExists") + " " + $GlobalHome)
        }
        elseif ($UserPath.Length -gt 2000) {
            Write-Warn ((Get-Text "GlobalPathTooLong") + " " + $GlobalHome)
        }
        else {
            $NewPath = if ($UserPath.Trim()) { $UserPath.TrimEnd(';') + ";" + $GlobalHome } else { $GlobalHome }
            [Environment]::SetEnvironmentVariable("Path", $NewPath, "User")
            Write-Ok ((Get-Text "GlobalPathAdded") + " " + $GlobalHome)
        }
    }
    catch {
        Write-Warn ((Get-Text "GlobalPathFailed") + " " + $_.Exception.Message)
    }
}

# ---------------------------------------------------------------------------
# 6. 安装 Agent 技能
# ---------------------------------------------------------------------------
Write-Step (Get-Text "StepSkill")

if ($NoSkill) {
    Write-Warn (Get-Text "SkillSkipped")
}
else {
    $SkillSource = Join-Path $Root "skills\wechat-automation"
    $SkillSourceManifest = Join-Path $SkillSource "SKILL.md"
    if (-not (Test-Path -LiteralPath $SkillSourceManifest)) {
        Write-Warn (Get-Text "SkillSourceMissing")
    }
    else {
        $UserProfile = $env:USERPROFILE
        if (-not $UserProfile) { $UserProfile = [Environment]::GetFolderPath("UserProfile") }
        $SkillDir = Join-Path $UserProfile ".agents\skills\wechat-automation"
        New-Item -ItemType Directory -Path $SkillDir -Force | Out-Null
        # 整个技能目录一起装：SKILL.md + scripts\wechat.ps1
        # （skills CLI 与各 Agent 都按目录装载，只拷 SKILL.md 会丢掉一行式脚本）
        Get-ChildItem -LiteralPath $SkillSource -Force | ForEach-Object {
            Copy-Item -LiteralPath $_.FullName -Destination $SkillDir -Recurse -Force
        }
        Write-Ok ((Get-Text "SkillDone") + " " + (Join-Path $SkillDir "SKILL.md"))
    }
}

# ---------------------------------------------------------------------------
# 7. 收尾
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
if ($GlobalExe) {
    Write-Host ("     " + $GlobalExe + " " + (Get-Text "TestCommand"))
    Write-Host ("  " + (Get-Text "SummaryGlobal"))
    Write-Host ("     " + (Get-Text "SummaryGlobalCmd"))
}
else {
    Write-Host ("     " + $ExePath + " " + (Get-Text "TestCommand"))
}
Write-Host ("  " + (Get-Text "SummaryTip"))
Write-Host ("  " + (Get-Text "ModeSummary") + " " + $ModeLabel)
Write-Host ("     " + (Get-Text "ModeChangeTip"))
Write-Host ""

exit 0
