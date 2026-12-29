# Tinydroid Multi-Instance Manager

Lightweight zero-dependency web dashboard (`http://127.0.0.1:8090`) showing live previews of running Tinydroid instances started with `--mcp` (and optionally `--tray`).

## Start
```powershell
$env:TINYDROID_BIN = "C:\path\to\tinydroid-v0.11.6.exe"
node tools/manager/server.mjs
```
Or double-click `Start-Manager.cmd` after setting `TINYDROID_BIN`.

## Features
- Auto-discovers running instances listening on MCP ports `8088–8099`.
- Launches new instances in background mode (`--tray --mcp <port> --adb <port> --data <dir>`).
- Live PNG previews refreshed every ~1.5 s (pauses when tab is hidden).
- Click any preview (or **Pokaż / Ukryj / Stop**) to bring its window out of the shared system tray icon.
