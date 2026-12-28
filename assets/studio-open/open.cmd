@echo off
setlocal DisableDelayedExpansion
title Open in Roblox Studio
if not exist "%~dp0nexa\studio.ps1" goto unpack
echo Verifying the kit and installing its files in Roblox Studio's content\nexa folder.
echo Leave this window open. Studio may show Home before the place opens.
"%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe" -NoLogo -NoProfile -ExecutionPolicy Bypass -File "%~dp0nexa\studio.ps1"
set "result=%errorlevel%"
if not "%result%"=="0" echo Studio setup stopped with code %result%. See the message above.
pause
exit /b %result%
:unpack
echo Right-click the ZIP and choose "Extract All". Run this from beside the nexa folder.
pause
exit /b 2
