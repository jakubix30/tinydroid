# Tinydroid Macro Runner (`tinydroid-macro.exe`)

Native, zero-dependency Rust runner for Tinydroid `.macro` scripts against one or more native MCP instances (`--mcp [PORT]`).

## GUI mode (default on Windows)
Double-click `tinydroid-macro.exe`:
- Automatically scans and lists running Tinydroid MCP instances (`18100–18130` and `8088–8099`).
- Lists `.macro` files located next to the executable (or in `tools/mcp-native/`).
- Click an instance to select it (or run on **all** detected instances), choose loop count (`1` / `3` / `5`), and click **Uruchom**.
- DPI-scaled dark Win32 interface with live execution log.

## CLI mode
```powershell
tinydroid-macro.exe --url http://127.0.0.1:18100/mcp --file settings.macro
tinydroid-macro.exe --url http://127.0.0.1:18100/mcp --file settings.macro --loop 3
```

## Supported `.macro` commands
| Command | Description |
|---|---|
| `info` | Fetch screen info (`width`, `height`, `fps`, `rss_kb`, `package`) |
| `tap <x> <y> [holdMs]` | Touch down, wait `holdMs` (default `80`), touch up |
| `swipe <x1> <y1> <x2> <y2> [steps]` | Swipe between two points |
| `text <string>` | Type text into the focused field |
| `key <code>` | Press Android key code (`3`=HOME, `4`=BACK, `66`=ENTER) |
| `home` / `back` | Shortcut buttons |
| `scroll <x> <y> <dx> <dy>` | Send wheel/scroll event |
| `rotate [orientation]` | Rotate device screen |
| `fps <n>` | Set FPS limit |
| `game <on\|off\|auto>` | Set game mode |
| `wait <ms>` | Sleep for `ms` milliseconds |
| `shot [file.png]` | Save PNG screenshot (`{i}` is replaced with loop number) |

Lines starting with `#` and empty lines are ignored.
