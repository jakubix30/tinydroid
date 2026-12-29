#!/usr/bin/env node
/**
 * Optional stdio-to-HTTP bridge for Tinydroid's built-in native MCP server (`--mcp [PORT]`).
 * Usage: node tools/mcp-native/bridge.mjs [http://127.0.0.1:8088/mcp]
 */
import readline from "node:readline";

const ENDPOINT = process.argv[2] || process.env.TINYDROID_MCP_URL || "http://127.0.0.1:8088/mcp";

const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on("line", async (line) => {
  const trimmed = line.trim();
  if (!trimmed) return;
  let req;
  try {
    req = JSON.parse(trimmed);
  } catch {
    return;
  }
  try {
    const res = await fetch(ENDPOINT, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: trimmed,
    });
    if (res.status === 202) return;
    const text = await res.text();
    if (text.trim()) process.stdout.write(`${text.trim()}\n`);
  } catch (err) {
    if (req?.id !== undefined && req?.id !== null) {
      process.stdout.write(
        `${JSON.stringify({
          jsonrpc: "2.0",
          id: req.id,
          error: { code: -32603, message: `Native MCP unreachable at ${ENDPOINT}: ${err?.message ?? err}` },
        })}\n`
      );
    }
  }
});
