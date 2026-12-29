@echo off
setlocal
cd /d "%~dp0"
echo Starting BDS Player on this computer only...
echo Address: http://127.0.0.1:5173/player.html
echo Keep this window open while using the player.
echo.
powershell.exe -NoLogo -NoProfile -ExecutionPolicy Bypass -File "%~dp0LocalServer.ps1"
if errorlevel 1 (
  echo.
  echo The local server stopped because of an error.
  pause
)
