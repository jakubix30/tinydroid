@echo off
setlocal
if "%TINYDROID_BIN%"=="" (
  if exist "%~dp0..\..\tinydroid-v0.11.6.exe" set "TINYDROID_BIN=%~dp0..\..\tinydroid-v0.11.6.exe"
)
start "" "http://127.0.0.1:8090"
node "%~dp0server.mjs"
