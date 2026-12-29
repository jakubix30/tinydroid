# Tinydroid ADB MCP Server

Zero-dependency Node.js (stdio) MCP server that wraps `adb` and manages multiple Tinydroid instances (`--data` + `--adb`).

## Environment variables
- `ADB_BIN` (optional, default: `adb`)
- `TINYDROID_BIN` (optional, default: `tinydroid`)
- `TINYDROID_DATA_ROOT` (optional, default: `./tinydroid-instances`)

## MCP client config
```json
{
  "mcpServers": {
    "tinydroid-adb": {
      "command": "node",
      "args": ["tools/mcp-adb/server.mjs"],
      "env": {
        "TINYDROID_BIN": "D:\\path\\to\\tinydroid.exe",
        "ADB_BIN": "adb"
      }
    }
  }
}
```

> **Note:** On Tinydroid, `adb_input` and `adb_uiautomator_dump` only work on apps built with `android:debuggable="true"`. For full control over release apps, use the native MCP server (`--mcp [PORT]`).
