#!/usr/bin/env node
/**
 * Tinydroid Multi-Instance Manager (zero external dependencies, Node.js >= 18).
 * Serves a lightweight dashboard on http://127.0.0.1:8090 with live previews,
 * RAM/FPS stats, and one-click Show / Hide / Stop / New Instance controls.
 */
import http from "node:http";
import fs from "node:fs";
import path from "node:path";
import { spawn } from "node:child_process";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const PORT = parseInt(process.env.MANAGER_PORT || "8090", 10);
const TINYDROID_BIN = process.env.TINYDROID_BIN || "tinydroid.exe";
const DATA_ROOT = path.resolve(process.env.TINYDROID_DATA_ROOT || "./tinydroid-instances");
const HTML = fs.readFileSync(path.join(__dirname, "index.html"), "utf8");

/** @type {Map<string, { id: string, mcpPort: number, adbPort: number, dataDir: string, proc: import("node:child_process").ChildProcess | null, startedAt: string, external: boolean }>} */
const instances = new Map();
let rpcId = 1;

function nextFreePort(used, start, step) {
  let p = start;
  while (used.has(p)) p += step;
  return p;
}

async function mcpCall(mcpPort, name, args = {}, timeoutMs = 4000) {
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), timeoutMs);
  try {
    const res = await fetch(`http://127.0.0.1:${mcpPort}/mcp`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        jsonrpc: "2.0",
        id: rpcId++,
        method: "tools/call",
        params: { name, arguments: args },
      }),
      signal: controller.signal,
    });
    const json = await res.json();
    if (json.error) throw new Error(json.error.message || "RPC error");
    if (json.result?.isError) throw new Error(json.result.content?.[0]?.text || "tool error");
    return json.result?.content ?? [];
  } finally {
    clearTimeout(timer);
  }
}

async function getHealth(mcpPort) {
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), 1000);
  try {
    const res = await fetch(`http://127.0.0.1:${mcpPort}/health`, { signal: controller.signal });
    if (!res.ok) return null;
    return await res.json();
  } catch {
    return null;
  } finally {
    clearTimeout(timer);
  }
}

async function discoverExisting() {
  // Automatically attach any already-running instances listening on MCP ports 8088..8099 (skip MANAGER_PORT)
  const knownPorts = new Set([...instances.values()].map((i) => i.mcpPort));
  for (let p = 8088; p <= 8099; p++) {
    if (p === PORT || knownPorts.has(p)) continue;
    const h = await getHealth(p);
    if (h?.ok && h.server === "tinydroid-native-mcp") {
      const id = `mcp-${p}`;
      if (!instances.has(id)) {
        instances.set(id, {
          id,
          mcpPort: p,
          adbPort: 0,
          dataDir: "(external)",
          proc: null,
          startedAt: new Date().toISOString(),
          external: true,
        });
      }
    }
  }
}

function sendJson(res, code, data) {
  const body = JSON.stringify(data);
  res.writeHead(code, {
    "Content-Type": "application/json",
    "Cache-Control": "no-store",
  });
  res.end(body);
}

function readBody(req) {
  return new Promise((resolve) => {
    const chunks = [];
    req.on("data", (d) => chunks.push(d));
    req.on("end", () => {
      try {
        resolve(JSON.parse(Buffer.concat(chunks).toString("utf8") || "{}"));
      } catch {
        resolve({});
      }
    });
  });
}

const server = http.createServer(async (req, res) => {
  const u = new URL(req.url || "/", `http://127.0.0.1:${PORT}`);
  const p = u.pathname;

  try {
    if (req.method === "GET" && p === "/") {
      res.writeHead(200, { "Content-Type": "text/html; charset=utf-8", "Cache-Control": "no-store" });
      res.end(HTML);
      return;
    }

    if (req.method === "GET" && p === "/api/instances") {
      await discoverExisting();
      const out = [];
      for (const inst of instances.values()) {
        let info = null;
        let online = false;
        try {
          const c = await mcpCall(inst.mcpPort, "get_screen_info", {}, 1500);
          info = JSON.parse(c[0]?.text || "null");
          online = true;
        } catch {
          online = false;
        }
        out.push({
          id: inst.id,
          mcpPort: inst.mcpPort,
          adbPort: inst.adbPort,
          dataDir: inst.dataDir,
          external: inst.external,
          online,
          info,
        });
      }
      sendJson(res, 200, { instances: out, bin: TINYDROID_BIN, dataRoot: DATA_ROOT });
      return;
    }

    if (req.method === "POST" && p === "/api/instances") {
      const body = await readBody(req);
      if (body.attachPort) {
        const mcpPort = parseInt(body.attachPort, 10);
        const id = body.id || `mcp-${mcpPort}`;
        instances.set(id, {
          id,
          mcpPort,
          adbPort: parseInt(body.adbPort || "0", 10) || 0,
          dataDir: "(external)",
          proc: null,
          startedAt: new Date().toISOString(),
          external: true,
        });
        sendJson(res, 201, { id, mcpPort });
        return;
      }

      const usedMcp = new Set([...instances.values()].map((i) => i.mcpPort));
      const usedAdb = new Set([...instances.values()].map((i) => i.adbPort).filter(Boolean));
      const mcpPort = parseInt(body.mcpPort, 10) || nextFreePort(usedMcp, 8088, 1);
      const adbPort = parseInt(body.adbPort, 10) || nextFreePort(usedAdb, 5555, 2);
      const id = (body.id || `inst-${mcpPort}`).replace(/[^a-zA-Z0-9_-]/g, "_");
      if (instances.has(id)) {
        sendJson(res, 409, { error: `instance ${id} already exists` });
        return;
      }
      const dataDir = body.dataDir || path.join(DATA_ROOT, id);
      fs.mkdirSync(dataDir, { recursive: true });
      const cli = ["--data", dataDir, "--adb", String(adbPort), "--mcp", String(mcpPort), "--no-stats"];
      if (body.tray !== false) cli.push("--tray");
      if (body.apk) cli.push("--app", body.apk);
      const proc = spawn(TINYDROID_BIN, cli, { stdio: "ignore", detached: false });
      const inst = { id, mcpPort, adbPort, dataDir, proc, startedAt: new Date().toISOString(), external: false };
      instances.set(id, inst);
      proc.on("exit", () => instances.delete(id));
      sendJson(res, 201, { id, mcpPort, adbPort, dataDir, pid: proc.pid });
      return;
    }

    const match = p.match(/^\/api\/instances\/([^/]+)\/([^/]+)$/);
    if (match) {
      const id = decodeURIComponent(match[1]);
      const action = match[2];
      const inst = instances.get(id);
      if (!inst) {
        sendJson(res, 404, { error: "unknown instance" });
        return;
      }

      if (req.method === "GET" && action === "preview.png") {
        const content = await mcpCall(inst.mcpPort, "screenshot", {}, 4000);
        const img = content.find((c) => c.type === "image");
        if (!img?.data) {
          sendJson(res, 503, { error: "no frame" });
          return;
        }
        const buf = Buffer.from(img.data, "base64");
        res.writeHead(200, { "Content-Type": "image/png", "Cache-Control": "no-store" });
        res.end(buf);
        return;
      }

      if (req.method === "POST" && action === "show") {
        await mcpCall(inst.mcpPort, "show_window");
        sendJson(res, 200, { ok: true });
        return;
      }
      if (req.method === "POST" && action === "hide") {
        await mcpCall(inst.mcpPort, "hide_window");
        sendJson(res, 200, { ok: true });
        return;
      }
      if (req.method === "POST" && action === "toggle") {
        await mcpCall(inst.mcpPort, "toggle_window");
        sendJson(res, 200, { ok: true });
        return;
      }
      if (req.method === "POST" && action === "stop") {
        try {
          await mcpCall(inst.mcpPort, "quit", {}, 1500);
        } catch {
          inst.proc?.kill();
        }
        instances.delete(id);
        sendJson(res, 200, { ok: true });
        return;
      }
    }

    sendJson(res, 404, { error: "not found" });
  } catch (err) {
    sendJson(res, 500, { error: err?.message || String(err) });
  }
});

server.listen(PORT, "127.0.0.1", () => {
  console.log(`Tinydroid Manager listening on http://127.0.0.1:${PORT}`);
  console.log(`Binary: ${TINYDROID_BIN}`);
  console.log(`Data root: ${DATA_ROOT}`);
});
