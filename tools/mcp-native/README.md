# Tinydroid Native MCP & Macro Tools

Tinydroid includes a built-in, zero-dependency HTTP/JSON-RPC 2.0 MCP server (`--mcp [PORT]`, default port `8088`; Manager launches instances on `18100+`).

```powershell
tinydroid.exe --data D:\td\inst1 --adb 15555 --mcp 18100 --tray
```

- **MCP endpoint:** `POST http://127.0.0.1:18100/mcp`
- **Health check:** `GET http://127.0.0.1:18100/health`
- **Fast raw thumbnail (BGRA):** `GET http://127.0.0.1:18100/thumb`

## Available MCP tools
- Inspection: `get_screen_info`, `screenshot` (auto-waits for next frame)
- Input (works on **both debuggable and release** apps): `tap`, `touch`, `swipe`, `key`, `press_key`, `home`, `back`, `text`, `scroll`
- Control: `rotate`, `set_fps`, `set_game_mode`, `open_apk` (auto-copies host APKs into `<data>/data/app/`), `show_window`, `hide_window`, `toggle_window`, `quit`

## Native Macro Runner (`tinydroid-macro.exe`)
Double-click `tinydroid-macro.exe` for the DPI-scaled GUI, or run via CLI:
```powershell
tinydroid-macro.exe --url http://127.0.0.1:18100/mcp --file macros\settings.macro --loop 1
```
See `README-macro.txt` (or `macro/README.md` in the repository) for all `.macro` commands.

## Node.js helpers (optional)
- **Stdio bridge** for stdio-only MCP clients:
  ```json
  {
    "mcpServers": {
      "tinydroid-native": {
        "command": "node",
        "args": ["tools/mcp-native/bridge.mjs", "http://127.0.0.1:18100/mcp"]
      }
    }
  }
  ```
- **Scriptable macro runner:**
  ```powershell
  node tools/mcp-native/macro.mjs --url http://127.0.0.1:18100/mcp --file tools/mcp-native/settings.macro --loop 3
  ```
