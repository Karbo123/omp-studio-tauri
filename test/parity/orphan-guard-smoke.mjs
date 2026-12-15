#!/usr/bin/env node
// orphan guard 冒烟（仅测试隔离模式）：未打包 + STUDIO_USER_DATA 时，启动应用的进程一退出，应用要在
// 2s 轮询 + 正常收尾内退出，并带走它起的 omp 子进程。参考版 src/main/window/orphan-guard.ts。
//
// 流程：本脚本起一个 launcher（自己的子进程），launcher 再 detached 起应用、经 CDP 建一个任务
// （让应用真的起一个 omp 子进程），打印 PID 后退出；launcher 一退出应用就成了孤儿，之后本脚本断言
// 应用在期限内退出、日志含固定文案、那个 omp 子进程也没了。
//
// 需要未打包的构建（debug_assertions）：cargo build --features custom-protocol
// 用法：node test/parity/orphan-guard-smoke.mjs [--exe <path>] [--keep]
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { spawn, spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import { smokeDaemonEnv } from "./daemon-env.mjs";

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");
const args = process.argv.slice(2);
const keep = args.includes("--keep");
const exeArg = args.indexOf("--exe");
const exe =
  exeArg >= 0
    ? path.resolve(args[exeArg + 1])
    : path.join(repoRoot, "src-tauri/target/debug/omp-studio.exe");

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

function alive(pid) {
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    return error.code === "EPERM";
  }
}

function childrenOf(pid) {
  if (process.platform === "win32") {
    const script = `Get-CimInstance Win32_Process -Filter "ParentProcessId=${pid}" | ForEach-Object { "$($_.ProcessId) $($_.Name)" }`;
    const output = spawnSync("powershell", ["-NoProfile", "-Command", script], {
      encoding: "utf8",
    });
    return (output.stdout ?? "")
      .split("\n")
      .map((line) => line.trim().split(/\s+/))
      .filter((row) => row.length === 2)
      .map(([id, name]) => ({ pid: Number(id), name }))
      .filter((row) => Number.isFinite(row.pid));
  }
  const output = spawnSync("ps", ["-eo", "pid=,ppid=,comm="], { encoding: "utf8" });
  return (output.stdout ?? "")
    .split("\n")
    .map((line) => line.trim().split(/\s+/))
    .filter((row) => Number(row[1]) === pid)
    .map(([id, , name]) => ({ pid: Number(id), name }))
    .filter((row) => Number.isFinite(row.pid));
}

async function connectCdp(port) {
  const deadline = Date.now() + 90_000;
  let page;
  while (Date.now() < deadline) {
    try {
      const targets = await (await fetch(`http://127.0.0.1:${port}/json/list`)).json();
      page = targets.find((target) => target.type === "page" && target.webSocketDebuggerUrl);
      if (page?.url?.includes("localhost")) break;
      page = undefined;
    } catch {
      // WebView2 还没起来
    }
    await sleep(300);
  }
  if (!page) throw new Error(`no CDP page on port ${port}`);
  const ws = new WebSocket(page.webSocketDebuggerUrl);
  await new Promise((resolve, reject) => {
    ws.addEventListener("open", resolve);
    ws.addEventListener("error", () => reject(new Error("CDP websocket failed")));
  });
  let seq = 0;
  const pending = new Map();
  ws.addEventListener("message", (event) => {
    const message = JSON.parse(event.data);
    const entry = pending.get(message.id);
    if (!entry) return;
    pending.delete(message.id);
    message.error ? entry.reject(new Error(message.error.message)) : entry.resolve(message.result ?? {});
  });
  const send = (method, params = {}) =>
    new Promise((resolve, reject) => {
      const id = ++seq;
      pending.set(id, { resolve, reject });
      ws.send(JSON.stringify({ id, method, params }));
    });
  await send("Runtime.enable");
  const ready = Date.now() + 60_000;
  while (Date.now() < ready) {
    const reply = await send("Runtime.evaluate", {
      expression: "typeof window.studio === 'object' && !!window.studio",
      returnByValue: true,
    }).catch(() => null);
    if (reply?.result?.value === true) return ws;
    await sleep(250);
  }
  throw new Error("window.studio never appeared");
}

if (args.includes("--launcher")) {
  const { SMOKE_USER_DATA, SMOKE_AGENT_DIR, SMOKE_PORT } = process.env;
  const child = spawn(exe, [], {
    env: {
      ...process.env,
      STUDIO_USER_DATA: SMOKE_USER_DATA,
      PI_CODING_AGENT_DIR: SMOKE_AGENT_DIR,
      ...smokeDaemonEnv(),
      WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${SMOKE_PORT}`,
      STUDIO_E2E_NO_PET: "1",
      STUDIO_E2E_BACKGROUND: "1",
    },
    detached: true,
    stdio: "ignore",
    windowsHide: true,
  });
  child.unref();
  const ws = await connectCdp(Number(SMOKE_PORT));
  let seq = 0;
  const pending = new Map();
  ws.addEventListener("message", (event) => {
    const message = JSON.parse(event.data);
    const entry = pending.get(message.id);
    if (!entry) return;
    pending.delete(message.id);
    message.error ? entry.reject(new Error(message.error.message)) : entry.resolve(message.result ?? {});
  });
  const evaluate = (expression) =>
    new Promise((resolve, reject) => {
      const id = ++seq;
      pending.set(id, { resolve, reject });
      ws.send(
        JSON.stringify({
          id,
          method: "Runtime.evaluate",
          params: { expression, awaitPromise: true, returnByValue: true },
        }),
      );
    });
  const created = await evaluate(
    `(async () => { const s = window.studio; const p = await s.ensureChatsProject(); const t = await s.createTask({ projectId: p.id }); return t.id; })()`,
  );
  if (created.exceptionDetails) throw new Error(created.exceptionDetails.text);
  // 等应用真的起一个 omp 子进程：这样"退出时带走子进程"才有东西可验。
  let ompPid = null;
  const deadline = Date.now() + 60_000;
  while (Date.now() < deadline) {
    const children = childrenOf(child.pid);
    const omp = children.find((entry) => entry.name.toLowerCase().startsWith("omp"));
    if (omp) {
      // 探针类 omp 可能 1 秒内就退出；等一会还活着才算任务的常驻子进程。
      await sleep(1000);
      if (alive(omp.pid)) {
        ompPid = omp.pid;
        break;
      }
    }
    await sleep(500);
  }
  console.log(JSON.stringify({ appPid: child.pid, ompPid, taskId: created.result?.value }));
  process.exit(0);
}

// ---- 外层：起 launcher，等它退出（应用变孤儿），再断言应用和它的 omp 子进程都退出 ----
const USER_DATA = fs.mkdtempSync(path.join(os.tmpdir(), "omp-studio-orphan-user-"));
const AGENT_DIR = fs.mkdtempSync(path.join(os.tmpdir(), "omp-studio-orphan-agent-"));
const PORT = 9800 + Math.floor(Math.random() * 400);
const failures = [];
let appPid = null;
const check = (ok, message, detail) => {
  if (ok) console.log(`  ok: ${message}`);
  else {
    failures.push(message);
    console.error(`  FAIL: ${message}${detail === undefined ? "" : ` (${JSON.stringify(detail)})`}`);
  }
};

try {
  if (!fs.existsSync(exe)) throw new Error(`missing binary: ${exe}（先 cargo build --features custom-protocol）`);
  console.log(`[orphan] launching ${exe}`);
  const launcher = spawn(process.execPath, [fileURLToPath(import.meta.url), "--launcher"], {
    env: {
      ...process.env,
      SMOKE_USER_DATA: USER_DATA,
      SMOKE_AGENT_DIR: AGENT_DIR,
      SMOKE_PORT: String(PORT),
    },
    stdio: ["ignore", "pipe", "pipe"],
  });
  let output = "";
  let errors = "";
  launcher.stdout.on("data", (chunk) => (output += chunk));
  launcher.stderr.on("data", (chunk) => (errors += chunk));
  const exitCode = await new Promise((resolve) => launcher.on("exit", resolve));
  check(exitCode === 0, "launcher 正常退出（应用变孤儿）", { exitCode, errors: errors.slice(-500) });
  const line = output.split("\n").find((entry) => entry.trim().startsWith("{"));
  if (!line) throw new Error(`launcher printed no pids: ${output} ${errors}`);
  const parsed = JSON.parse(line);
  appPid = parsed.appPid;
  const { ompPid, taskId } = parsed;
  console.log(`[orphan] app ${appPid}, omp child ${ompPid}, task ${taskId}`);
  check(Number.isFinite(ompPid), "应用起了 omp 子进程", { ompPid });

  const deadline = Date.now() + 25_000;
  while (Date.now() < deadline && alive(appPid)) await sleep(200);
  check(!alive(appPid), "父进程退出后应用自己退出", { appPid, waitedMs: 25_000 - (deadline - Date.now()) });
  if (Number.isFinite(ompPid)) {
    const ompDeadline = Date.now() + 10_000;
    while (Date.now() < ompDeadline && alive(ompPid)) await sleep(200);
    check(!alive(ompPid), "omp 子进程跟着退出，没有孤儿", { ompPid });
  }

  const logsDir = path.join(USER_DATA, "logs");
  const logs = fs.existsSync(logsDir)
    ? fs
        .readdirSync(logsDir)
        .filter((name) => name.endsWith(".log"))
        .map((name) => fs.readFileSync(path.join(logsDir, name), "utf8"))
        .join("\n")
    : "";
  check(
    logs.includes("the launching process exited; quitting (test isolation mode)"),
    "日志含固定退出文案",
  );
} catch (error) {
  failures.push(error.message);
  console.error(`[orphan] error: ${error.message}`);
} finally {
  await sleep(2500);
  // 断言失败时应用可能还活着：收掉，别留后台进程。
  if (Number.isFinite(appPid) && alive(appPid)) {
    if (process.platform === "win32") spawnSync("taskkill", ["/PID", String(appPid), "/T", "/F"]);
    else {
      try { process.kill(-appPid, "SIGKILL"); } catch { try { process.kill(appPid, "SIGKILL"); } catch {} }
    }
  }
  if (!keep) {
    for (const dir of [USER_DATA, AGENT_DIR]) {
      try {
        fs.rmSync(dir, { recursive: true, force: true, maxRetries: 5, retryDelay: 300 });
      } catch (error) {
        console.error(`[orphan] could not remove ${dir}: ${error.message}`);
      }
    }
  } else {
    console.log(`[orphan] kept ${USER_DATA} ${AGENT_DIR}`);
  }
}

if (failures.length) {
  console.error(`[orphan] ${failures.length} failure(s)`);
  process.exit(1);
}
console.log("[orphan] all checks passed");
