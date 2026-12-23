@echo off
title Open in Roblox Studio
if not exist "%~dp0nexa\studio.ps1" goto unpack
echo Copies the files of this place into Roblox Studio's folder content\nexa, then opens the place.
"%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe" -NoLogo -NoProfile -ExecutionPolicy Bypass -File "%~dp0nexa\studio.ps1"
if errorlevel 1 pause
exit /b
:unpack
echo Unpack the whole ZIP first: right-click it, choose "Extract All", then open this from the new folder.
pause
