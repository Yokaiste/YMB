@echo off
setlocal
cd /d "%~dp0"
cargo run --locked --target-dir .ymb/dev-target --package xtask -- dev %*
set "CODE=%errorlevel%"
if not "%CODE%"=="0" if "%~1"=="" pause
exit /b %CODE%
