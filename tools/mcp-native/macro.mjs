#!/usr/bin/env node
/**
 * Simple macro bot script for Tinydroid's native MCP server (`--mcp [PORT]`).
 * Zero external dependencies (requires Node.js >= 18).
 *
 * Usage:
 *   node tools/mcp-native/macro.mjs --file tools/mcp-native/example.macro
 *   node tools/mcp-native/macro.mjs --url http://127.0.0.1:8088/mcp --loop 2 --file my.macro
 *   node tools/mcp-native/macro.mjs "tap 300 95; wait 500; text https://example.com; key 66; wait 1500; shot out.png"
 *
 * Supported commands:
 *   info                       print screen size, fps, RAM, active package
 *   tap <x> <y> [holdMs]       touch down -> wait -> touch up (default holdMs=80)
 *   swipe <x1> <y1> <x2> <y2> [steps]
 *   text <string...>           type text into focused field
 *   key <code>                 press Android key code (3=HOME, 4=BACK, 66=ENTER)
 *   home | back                shortcut buttons
 *   scroll <x> <y> <dx> <dy>
 *   rotate [orientation]
 *   fps <n>
 *   game <on|off|auto>
 *   wait <ms>
 *   shot [out.png]             2-step screenshot (handles async Grab::Wanted -> Done)
 */
import fs from "node:fs";
import path from "node:path";

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

let url = process.env.TINYDROID_MCP_URL || "http://127.0.0.1:8088/mcp";
let file = null;
let loops = 1;
let inlineCmds = [];
let nextId = 1;

const args = process.argv.slice(2);
for (let i = 0; i < args.length; i++) {
  const a = args[i];
  if (a === "--url" && args[i + 1]) url = args[++i];
  else if (a === "--file" && args[i + 1]) file = args[++i];
  else if (a === "--loop" && args[i + 1]) loops = Math.max(1, parseInt(args[++i], 10) || 1);
  else inlineCmds.push(a);
}

async function mcpCall(name, toolArgs = {}) {
  const res = await fetch(url, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({
      jsonrpc: "2.0",
      id: nextId++,
      method: "tools/call",
      params: { name, arguments: toolArgs },
    }),
  });
  const json = await res.json();
  if (json.error) throw new Error(json.error.message || JSON.stringify(json.error));
  if (json.result?.isError) {
    throw new Error(json.result.content?.[0]?.text || `tool ${name} failed`);
  }
  return json.result?.content ?? [];
}

async function takeScreenshot(outPath) {
  // First call queues Grab::Wanted on the compositor; retry until Grab::Done arrives.
  for (let attempt = 0; attempt < 6; attempt++) {
    try {
      const content = await mcpCall("screenshot");
      const img = content.find((c) => c.type === "image");
      if (img?.data) {
        const buf = Buffer.from(img.data, "base64");
        fs.mkdirSync(path.dirname(path.resolve(outPath)), { recursive: true });
        fs.writeFileSync(outPath, buf);
        console.log(`shot -> ${outPath} (${buf.length} bytes)`);
        return;
      }
    } catch (err) {
      if (!String(err.message).includes("nothing drawn yet")) throw err;
    }
    await sleep(250);
  }
  throw new Error("screenshot timed out (nothing drawn yet)");
}

function loadCommands() {
  if (file) {
    const raw = fs.readFileSync(file, "utf8");
    return raw
      .split(/\r?\n/)
      .map((l) => l.trim())
      .filter((l) => l && !l.startsWith("#"));
  }
  return inlineCmds
    .join(";")
    .split(";")
    .map((l) => l.trim())
    .filter(Boolean);
}

async function runCommand(line, loopIdx) {
  const m = line.match(/^(\S+)(?:\s+(.*))?$/);
  if (!m) return;
  const cmd = m[1].toLowerCase();
  const rest = (m[2] || "").trim();
  const parts = rest ? rest.split(/\s+/) : [];

  switch (cmd) {
    case "wait": {
      const ms = parseInt(parts[0] || "500", 10);
      await sleep(ms);
      break;
    }
    case "info": {
      const c = await mcpCall("get_screen_info");
      console.log(c[0]?.text ?? "");
      break;
    }
    case "tap": {
      const x = parseFloat(parts[0]);
      const y = parseFloat(parts[1]);
      const hold = parseInt(parts[2] || "80", 10);
      await mcpCall("touch", { action: 0, x, y });
      await sleep(hold);
      await mcpCall("touch", { action: 1, x, y });
      console.log(`tap (${x}, ${y}) hold=${hold}ms`);
      break;
    }
    case "swipe": {
      const [x1, y1, x2, y2] = parts.slice(0, 4).map(parseFloat);
      const steps = parseInt(parts[4] || "12", 10);
      const c = await mcpCall("swipe", { x1, y1, x2, y2, steps });
      console.log(c[0]?.text ?? "swiped");
      break;
    }
    case "text": {
      const unquoted = rest.replace(/^"(.*)"$/, "$1");
      const c = await mcpCall("text", { text: unquoted });
      console.log(c[0]?.text ?? `typed`);
      break;
    }
    case "key": {
      const code = parseInt(parts[0], 10);
      const c = await mcpCall("press_key", { code });
      console.log(c[0]?.text ?? `key ${code}`);
      break;
    }
    case "home": {
      await mcpCall("home");
      console.log("home");
      break;
    }
    case "back": {
      await mcpCall("back");
      console.log("back");
      break;
    }
    case "scroll": {
      const [x, y, dx, dy] = parts.slice(0, 4).map(parseFloat);
      await mcpCall("scroll", { x, y, dx, dy });
      console.log(`scroll (${x},${y}) dx=${dx} dy=${dy}`);
      break;
    }
    case "rotate": {
      await mcpCall("rotate", { orientation: parts[0] || "" });
      console.log("rotate");
      break;
    }
    case "fps": {
      await mcpCall("set_fps", { fps: parseInt(parts[0], 10) });
      console.log(`fps ${parts[0]}`);
      break;
    }
    case "game": {
      await mcpCall("set_game_mode", { mode: parts[0] || "auto" });
      console.log(`game ${parts[0] || "auto"}`);
      break;
    }
    case "shot": {
      const name = (parts[0] || `shot-${Date.now()}.png`).replace("{i}", String(loopIdx + 1));
      await takeScreenshot(name);
      break;
    }
    default:
      throw new Error(`unknown macro command: ${cmd}`);
  }
}

async function main() {
  const cmds = loadCommands();
  if (!cmds.length) {
    console.error("No commands given. Pass --file <path> or inline commands.");
    process.exit(1);
  }
  console.log(`MCP target: ${url} | commands: ${cmds.length} | loops: ${loops}`);
  for (let i = 0; i < loops; i++) {
    if (loops > 1) console.log(`--- loop ${i + 1}/${loops} ---`);
    for (const line of cmds) {
      await runCommand(line, i);
    }
  }
  console.log("Macro finished.");
}

main().catch((err) => {
  console.error("Macro error:", err.message || err);
  process.exit(1);
});
