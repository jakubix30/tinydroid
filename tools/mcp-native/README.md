# Tinydroid Native MCP

Tinydroid includes a built-in, zero-dependency HTTP/JSON-RPC 2.0 MCP server (`--mcp [PORT]`, default port `8088`).

```powershell
tinydroid.exe --data D:\td\inst1 --adb 5555 --mcp 8088
```

- MCP endpoint: `POST http://127.0.0.1:8088/mcp`
- Health check: `GET http://127.0.0.1:8088/health`

## Optional stdio bridge (for stdio-only MCP clients)
```json
{
  "mcpServers": {
    "tinydroid-native": {
      "command": "node",
      "args": ["tools/mcp-native/bridge.mjs", "http://127.0.0.1:8088/mcp"]
    }
  }
}
```
