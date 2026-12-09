@echo off
REM 单命令入口：检查工具链、构建（如需）并启动微信自动化 HTTP 服务。
REM 首次运行会自动生成 config.json（含随机 API token）。
REM 没装 Rust 时会退回技能目录自带的预编译 exe（skills\wechat-automation\bin）。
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

set "EXE=target\release\wechat-automation.exe"
if exist "%EXE%" goto :have_exe

where cargo >nul 2>nul
if errorlevel 1 goto :no_cargo

echo [build] cargo build --release --offline
cargo build --release --offline
if errorlevel 1 (
  echo [error] 构建失败，请检查上面的编译输出。
  goto :fail
)
goto :have_exe

:no_cargo
if exist "skills\wechat-automation\bin\wechat-automation.exe" (
  set "EXE=skills\wechat-automation\bin\wechat-automation.exe"
  echo [warn] 未检测到 cargo，改用技能目录自带的预编译 exe
  goto :have_exe
)
echo [error] 未检测到 cargo，也没有预编译 exe。请安装 Rust 工具链: https://rustup.rs
goto :fail

:have_exe
echo [run] 启动 HTTP 服务，按 Ctrl+C 可停止。
echo.
"%EXE%" serve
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
