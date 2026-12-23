@echo off
title Remove the Nexa files from Roblox Studio
if exist "%~dp0nexa\studio.ps1" "%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe" -NoLogo -NoProfile -ExecutionPolicy Bypass -File "%~dp0nexa\studio.ps1" -Remove
pause
