#!/usr/bin/env node
/**
 * Standalone MCP (stdio) server wrapping `adb` + Tinydroid multi-instance management.
 * Zero external dependencies — requires only Node.js >= 18 and `adb` in PATH.
 *
 * NOTE: On Tinydroid, `adb_input` and `adb_uiautomator_dump` work only on
 * apps built with `android:debuggable="true"`. For full control over release
 * apps, use Tinydroid's native MCP server (`--mcp [PORT]`).
 */
import { spawn, execFile } from "node:child_process";
import { promisify } from "node:util";
import readline from "node:readline";
import path from "node:path";

const execFileAsync = promisify(execFile);
const ADB_BIN = process.env.ADB_BIN || "adb";
const TINYDROID_BIN = process.env.TINYDROID_BIN || "tinydroid";
const DEFAULT_DATA_ROOT = process.env.TINYDROID_DATA_ROOT || path.resolve("./tinydroid-instances");

/** @type {Map<string, { id: string, port: number, dataDir: string, proc: import("node:child_process").ChildProcess, startedAt: string }>} */
const instances = new Map();

function nextFreePort(start = 5555) {
  const used = new Set([...instances.values()].map((i) => i.port));
  let p = start;
  while (used.has(p)) p += 2;
  return p;
}

async function runAdb(args, timeoutMs = 30000) {
  try {
    const { stdout, stderr } = await execFileAsync(ADB_BIN, args, {
      timeout: timeoutMs,
      maxBuffer: 16 * 1024 * 1024,
      encoding: "utf8",
    });
    return { ok: true, stdout, stderr };
  } catch (err) {
    return {
      ok: false,
      stdout: err.stdout?.toString?.() ?? "",
      stderr: err.stderr?.toString?.() ?? err.message ?? String(err),
    };
  }
}

async function runAdbBinary(args, timeoutMs = 30000) {
  return new Promise((resolve, reject) => {
    const proc = spawn(ADB_BIN, args);
    const chunks = [];
    const errChunks = [];
    const timer = setTimeout(() => {
      proc.kill("SIGKILL");
      reject(new Error(`adb timed out after ${timeoutMs}ms`));
    }, timeoutMs);
    proc.stdout.on("data", (d) => chunks.push(d));
    proc.stderr.on("data", (d) => errChunks.push(d));
    proc.on("error", (e) => {
      clearTimeout(timer);
      reject(e);
    });
    proc.on("close", (code) => {
      clearTimeout(timer);
      if (code !== 0) {
        reject(new Error(Buffer.concat(errChunks).toString("utf8") || `adb exited with ${code}`));
      } else {
        resolve(Buffer.concat(chunks));
      }
    });
  });
}

function withSerial(serial, args) {
  return serial ? ["-s", serial, ...args] : args;
}

const TOOLS = [
  {
    name: "start_instance",
    description: "Launch a new Tinydroid instance with an isolated data directory and ADB port.",
    inputSchema: {
      type: "object",
      properties: {
        id: { type: "string", description: "Logical instance ID (default: inst-<port>)." },
        port: { type: "integer", description: "ADB port (default: next free odd port from 5555)." },
        data_dir: { type: "string", description: "Data directory for this instance." },
        extra_args: { type: "array", items: { type: "string" }, description: "Additional CLI args for tinydroid." },
      },
    },
  },
  {
    name: "stop_instance",
    description: "Stop a managed Tinydroid instance by id.",
    inputSchema: {
      type: "object",
      properties: { id: { type: "string" } },
      required: ["id"],
    },
  },
  {
    name: "list_instances",
    description: "List Tinydroid instances started by this MCP server.",
    inputSchema: { type: "object", properties: {} },
  },
  {
    name: "adb_connect",
    description: "Connect adb to a Tinydroid instance (e.g. 127.0.0.1:5555).",
    inputSchema: {
      type: "object",
      properties: { address: { type: "string" } },
      required: ["address"],
    },
  },
  {
    name: "adb_devices",
    description: "List connected adb devices.",
    inputSchema: { type: "object", properties: {} },
  },
  {
    name: "adb_install",
    description: "Install an APK on the target instance.",
    inputSchema: {
      type: "object",
      properties: {
        apk_path: { type: "string" },
        serial: { type: "string" },
        replace: { type: "boolean" },
      },
      required: ["apk_path"],
    },
  },
  {
    name: "adb_uninstall",
    description: "Uninstall a package from the target instance.",
    inputSchema: {
      type: "object",
      properties: { package: { type: "string" }, serial: { type: "string" } },
      required: ["package"],
    },
  },
  {
    name: "adb_shell",
    description: "Run an adb shell command on the target instance.",
    inputSchema: {
      type: "object",
      properties: { command: { type: "string" }, serial: { type: "string" } },
      required: ["command"],
    },
  },
  {
    name: "adb_am_start",
    description: "Start an Android activity (e.g. org.example.app/.MainActivity).",
    inputSchema: {
      type: "object",
      properties: { component: { type: "string" }, serial: { type: "string" } },
      required: ["component"],
    },
  },
  {
    name: "adb_pm_list",
    description: "List installed packages (optionally third-party only).",
    inputSchema: {
      type: "object",
      properties: { third_party_only: { type: "boolean" }, serial: { type: "string" } },
    },
  },
  {
    name: "adb_logcat",
    description: "Dump recent logcat lines.",
    inputSchema: {
      type: "object",
      properties: { lines: { type: "integer" }, serial: { type: "string" } },
    },
  },
  {
    name: "adb_screencap",
    description: "Capture a PNG screenshot via adb exec-out screencap -p (works on all apps).",
    inputSchema: {
      type: "object",
      properties: { serial: { type: "string" } },
    },
  },
  {
    name: "adb_input",
    description: "Send adb input command (tap/swipe/text/keyevent). NOTE: on Tinydroid this only works for android:debuggable apps.",
    inputSchema: {
      type: "object",
      properties: { args: { type: "string", description: "e.g. 'tap 360 640' or 'keyevent 4'" }, serial: { type: "string" } },
      required: ["args"],
    },
  },
  {
    name: "adb_uiautomator_dump",
    description: "Dump UI hierarchy XML via uiautomator. NOTE: on Tinydroid this only works for android:debuggable apps.",
    inputSchema: {
      type: "object",
      properties: { serial: { type: "string" } },
    },
  },
  {
    name: "adb_push",
    description: "Push a local file to the device.",
    inputSchema: {
      type: "object",
      properties: { local: { type: "string" }, remote: { type: "string" }, serial: { type: "string" } },
      required: ["local", "remote"],
    },
  },
  {
    name: "adb_pull",
    description: "Pull a file from the device to the host.",
    inputSchema: {
      type: "object",
      properties: { remote: { type: "string" }, local: { type: "string" }, serial: { type: "string" } },
      required: ["remote", "local"],
    },
  },
];

function text(s) {
  return [{ type: "text", text: s }];
}

async function callTool(name, args = {}) {
  switch (name) {
    case "start_instance": {
      const port = Number.isInteger(args.port) ? args.port : nextFreePort();
      const id = args.id || `inst-${port}`;
      if (instances.has(id)) throw new Error(`instance '${id}' already exists`);
      const dataDir = args.data_dir || path.join(DEFAULT_DATA_ROOT, id);
      const cli = ["--data", dataDir, "--adb", String(port), ...(Array.isArray(args.extra_args) ? args.extra_args : [])];
      const proc = spawn(TINYDROID_BIN, cli, { stdio: "ignore", detached: false });
      const info = { id, port, dataDir, proc, startedAt: new Date().toISOString() };
      instances.set(id, info);
      proc.on("exit", () => instances.delete(id));
      return text(JSON.stringify({ id, port, dataDir, pid: proc.pid, adbAddress: `127.0.0.1:${port}` }));
    }
    case "stop_instance": {
      const info = instances.get(args.id);
      if (!info) throw new Error(`unknown instance '${args.id}'`);
      info.proc.kill();
      instances.delete(args.id);
      return text(`stopped ${args.id}`);
    }
    case "list_instances": {
      const list = [...instances.values()].map(({ id, port, dataDir, proc, startedAt }) => ({
        id,
        port,
        dataDir,
        pid: proc.pid,
        adbAddress: `127.0.0.1:${port}`,
        startedAt,
      }));
      return text(JSON.stringify(list, null, 2));
    }
    case "adb_connect": {
      const r = await runAdb(["connect", args.address]);
      return text((r.stdout + r.stderr).trim());
    }
    case "adb_devices": {
      const r = await runAdb(["devices", "-l"]);
      return text((r.stdout + r.stderr).trim());
    }
    case "adb_install": {
      const cmd = ["install", ...(args.replace === false ? [] : ["-r"]), args.apk_path];
      const r = await runAdb(withSerial(args.serial, cmd), 120000);
      return text((r.stdout + r.stderr).trim());
    }
    case "adb_uninstall": {
      const r = await runAdb(withSerial(args.serial, ["uninstall", args.package]));
      return text((r.stdout + r.stderr).trim());
    }
    case "adb_shell": {
      const r = await runAdb(withSerial(args.serial, ["shell", args.command]));
      return text((r.stdout + r.stderr).trim());
    }
    case "adb_am_start": {
      const r = await runAdb(withSerial(args.serial, ["shell", "am", "start", "-n", args.component]));
      return text((r.stdout + r.stderr).trim());
    }
    case "adb_pm_list": {
      const cmd = ["shell", "pm", "list", "packages", ...(args.third_party_only ? ["-3"] : [])];
      const r = await runAdb(withSerial(args.serial, cmd));
      return text((r.stdout + r.stderr).trim());
    }
    case "adb_logcat": {
      const n = Number.isInteger(args.lines) ? Math.min(Math.max(args.lines, 1), 5000) : 200;
      const r = await runAdb(withSerial(args.serial, ["logcat", "-d", "-t", String(n)]));
      return text((r.stdout + r.stderr).trim());
    }
    case "adb_screencap": {
      const png = await runAdbBinary(withSerial(args.serial, ["exec-out", "screencap", "-p"]));
      return [{ type: "image", data: png.toString("base64"), mimeType: "image/png" }];
    }
    case "adb_input": {
      const r = await runAdb(withSerial(args.serial, ["shell", `input ${args.args}`]));
      return text((r.stdout + r.stderr).trim());
    }
    case "adb_uiautomator_dump": {
      const r = await runAdb(withSerial(args.serial, ["shell", "uiautomator dump /dev/tty"]));
      return text((r.stdout + r.stderr).trim());
    }
    case "adb_push": {
      const r = await runAdb(withSerial(args.serial, ["push", args.local, args.remote]), 120000);
      return text((r.stdout + r.stderr).trim());
    }
    case "adb_pull": {
      const r = await runAdb(withSerial(args.serial, ["pull", args.remote, args.local]), 120000);
      return text((r.stdout + r.stderr).trim());
    }
    default:
      throw new Error(`unknown tool: ${name}`);
  }
}

function send(msg) {
  process.stdout.write(`${JSON.stringify(msg)}\n`);
}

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
  const { id, method, params } = req;
  if (method === "notifications/initialized") return;

  try {
    let result;
    if (method === "initialize") {
      result = {
        protocolVersion: "2024-11-05",
        capabilities: { tools: {} },
        serverInfo: { name: "tinydroid-adb-mcp", version: "0.1.0" },
      };
    } else if (method === "ping") {
      result = {};
    } else if (method === "tools/list") {
      result = { tools: TOOLS };
    } else if (method === "tools/call") {
      try {
        const content = await callTool(params?.name, params?.arguments);
        result = { content, isError: false };
      } catch (err) {
        result = { content: text(err?.message ?? String(err)), isError: true };
      }
    } else if (id !== undefined && id !== null) {
      send({ jsonrpc: "2.0", id, error: { code: -32601, message: `Method not found: ${method}` } });
      return;
    } else {
      return;
    }
    if (id !== undefined && id !== null) {
      send({ jsonrpc: "2.0", id, result });
    }
  } catch (err) {
    if (id !== undefined && id !== null) {
      send({ jsonrpc: "2.0", id, error: { code: -32603, message: err?.message ?? String(err) } });
    }
  }
});
