@echo off
REM 单命令入口：检查工具链、构建（如需）并启动微信自动化 HTTP 服务。
REM 首次运行会自动生成 config.json（含随机 API token）。
REM NOTE: 本文件必须保持 CRLF 换行；cmd.exe 对含中文的 LF 批处理会解析错误。
setlocal
chcp 65001 >nul
cd /d "%~dp0"
set "NO_PAUSE="
if /I "%~1"=="--no-pause" ( set "NO_PAUSE=1" & shift )

echo ==========================================
echo   wechat-automation - 微信自动发送服务
echo ==========================================
echo.

where cargo >nul 2>nul
if errorlevel 1 (
  echo [error] 未检测到 cargo，请先安装 Rust 工具链: https://rustup.rs
  goto :fail
)

echo [build] cargo build --release --offline
cargo build --release --offline
if errorlevel 1 (
  echo [error] 构建失败，请检查上面的编译输出。
  goto :fail
)

echo [run] 启动 HTTP 服务，按 Ctrl+C 可停止。
echo.
"target\release\wechat-automation.exe" serve
set "CODE=%ERRORLEVEL%"
echo.
if not "%CODE%"=="0" echo [exit] 服务异常退出，退出码: %CODE%
if defined NO_PAUSE exit /b %CODE%
pause
exit /b %CODE%

:fail
if defined NO_PAUSE exit /b 1
pause
exit /b 1
