@echo off
setlocal EnableExtensions
>&2 echo Starting YMB development...
set "YMB_PS=%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe"
if not exist "%YMB_PS%" set "YMB_PS=powershell.exe"
"%YMB_PS%" -NoLogo -NoProfile -ExecutionPolicy Bypass -File "%~dp0.github\scripts\dev-launch.ps1" %*
exit /b %errorlevel%
