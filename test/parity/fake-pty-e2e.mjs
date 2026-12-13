#!/usr/bin/env node
// 伪终端端到端:release exe + 假 omp(TSP 回放 fixture) + 隔离 userData/agent 目录。
// 验证 渲染进程 → bridge → Rust TspSession → PTY → omp 的入站事件(发送的 prompt 真的到达 omp),
// 以及 omp → PTY → Rust → 渲染进程的出站文档(回放出来的 fixture 文档出现在 getTspSnapshot 里)。
//
// 必须用 debug 构建:release 不认 STUDIO_TEST_OMP(见 src-tauri/src/omp.rs)。
// 用法:node test/parity/fake-pty-e2e.mjs [--exe <path>] [--fixture <name>]
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { spawn, spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";
const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");
const args = process.argv.slice(2);
const value = (name) => {
  const at = args.indexOf(name);
  return at >= 0 ? path.resolve(args[at + 1]) : undefined;
};
const exe = value("--exe") ?? path.join(repoRoot, "src-tauri/target/debug/omp-studio.exe");
const fixture = value("--fixture") ?? "composer-modes";
const USER_DATA = fs.mkdtempSync(path.join(os.tmpdir(), "omp-studio-fake-pty-user-"));
const AGENT_DIR = fs.mkdtempSync(path.join(os.tmpdir(), "omp-studio-fake-pty-agent-"));
const LOG_FILE = path.join(USER_DATA, "fake-omp.log");
const START_FILE = path.join(USER_DATA, "fake-omp-start.log");
const PORT = 9980 + Math.floor(Math.random() * 9);
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const failures = [];
const check = (ok, message, detail) => {
  if (ok) console.log(` ok: ${message}`);
  else {
    failures.push(message);
    console.error(` FAIL: ${message}${detail === undefined ? "" : ` (${JSON.stringify(detail)})`}`);
  }
};
let child;
let ws;
async function evaluate(expression) {
  const id = ++evaluate.seq;
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error("CDP evaluate timed out")), 30_000);
    const listener = (event) => {
      const message = JSON.parse(event.data);
      if (message.id !== id) return;
      clearTimeout(timer);
      ws.removeEventListener("message", listener);
      if (message.error) return reject(new Error(message.error.message));
      if (message.result?.exceptionDetails) {
        return reject(new Error(message.result.exceptionDetails.exception?.description ?? "evaluate failed"));
      }
      resolve(message.result?.result?.value);
    };
    ws.addEventListener("message", listener);
    ws.send(
      JSON.stringify({
        id,
        method: "Runtime.evaluate",
        params: { expression, awaitPromise: true, returnByValue: true },
      }),
    );
  });
}
evaluate.seq = 0;

try {
  if (!fs.existsSync(exe)) throw new Error(`missing binary: ${exe}`);
  const fakeOmp = {
    command: process.execPath,
    args: [
      path.join(repoRoot, "test/fake-omp/fake-entry.ts"),
      fixture,
      "--speed=1000",
      `--log=${LOG_FILE}`,
    ],
  };
  console.log(`[fake-pty] launching ${exe} with ${fixture}`);
  child = spawn(exe, [], {
    env: {
      ...process.env,
      STUDIO_USER_DATA: USER_DATA,
      PI_CODING_AGENT_DIR: AGENT_DIR,
      STUDIO_E2E_NO_PET: "1",
      STUDIO_TEST_OMP: JSON.stringify(fakeOmp),
      FAKE_TSP_START_FILE: START_FILE,
      // 提权 runner 上 WebView2 会丢环境变量；测试构建经 WebView2 API 拿端口。
      STUDIO_E2E_WEBVIEW_CDP_PORT: String(PORT),
      WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${PORT}`,
    },
    detached: process.platform !== "win32",
    stdio: ["ignore", "pipe", "pipe"],
  });
  child.stdout.on("data", () => {});
  child.stderr.on("data", () => {});

  let page;
  const deadline = Date.now() + 90_000;
  while (Date.now() < deadline) {
    try {
      const targets = await (await fetch(`http://127.0.0.1:${PORT}/json/list`)).json();
      page = targets.find((target) => target.type === "page" && target.webSocketDebuggerUrl && target.url.includes("localhost"));
      if (page) break;
    } catch {
      // not up yet
    }
    await sleep(300);
  }
  if (!page) throw new Error("no CDP page");
  ws = new WebSocket(page.webSocketDebuggerUrl);
  await new Promise((resolve, reject) => {
    ws.addEventListener("open", resolve);
    ws.addEventListener("error", () => reject(new Error("CDP websocket failed")));
  });
  const ready = Date.now() + 60_000;
  while (Date.now() < ready) {
    if ((await evaluate("typeof window.studio === 'object'")) === true) break;
    await sleep(250);
  }
  check(true, "renderer + bridge 就绪");

  const created = await evaluate(`(async () => {
    const studio = window.studio;
    const project = await studio.ensureChatsProject();
    const task = await studio.createTask({ projectId: project.id, model: { provider: "fake", modelId: "fake-model" } });
    return { projectId: project.id, taskId: task.id };
  })()`);
  console.log(`[fake-pty] task ${created.taskId}`);
  check(Boolean(created.taskId), "createTask 返回任务");

  // 假 omp 只有在 debug 构建里才会被启用：等它收到 hello（日志里的 r/hello）。
  const logHas = (predicate) => {
    if (!fs.existsSync(LOG_FILE)) return undefined;
    for (const line of fs.readFileSync(LOG_FILE, "utf8").split("\n")) {
      try {
        const record = JSON.parse(line);
        if (predicate(record)) return record;
      } catch {
        // partial line
      }
    }
    return undefined;
  };
  const helloDeadline = Date.now() + 60_000;
  while (Date.now() < helloDeadline && !logHas((record) => record?.kind === "tsp" && record?.verb === "r")) {
    await sleep(300);
  }
  const helloSeen = Boolean(logHas((record) => record?.kind === "tsp" && record?.verb === "r"));
  check(helloSeen, "假 omp 在 debug 构建里启动并回复 hello");
  if (!helloSeen) {
    console.error(`[fake-pty] fake log exists=${fs.existsSync(LOG_FILE)} path=${LOG_FILE}`);
    console.error(`[fake-pty] start marker exists=${fs.existsSync(START_FILE)}: ${fs.existsSync(START_FILE) ? fs.readFileSync(START_FILE, "utf8").slice(-2000) : ""}`);
    try {
      const logDir = path.join(USER_DATA, "logs");
      for (const name of fs.readdirSync(logDir).slice(-2)) {
        console.error(`[fake-pty] own ${name}:\n${fs.readFileSync(path.join(logDir, name), "utf8").slice(-6000)}`);
      }
    } catch (logError) {
      console.error(`[fake-pty] no own logs: ${logError.message}`);
    }
    try {
      const tasks = await evaluate("window.studio.listTasks()");
      console.error(`[fake-pty] tasks: ${JSON.stringify(tasks)}`);
    } catch (taskError) {
      console.error(`[fake-pty] tasks unavailable: ${taskError.message}`);
    }
    const nodes = spawnSync("tasklist", ["/FI", "IMAGENAME eq node.exe", "/FO", "CSV"], { encoding: "utf8" });
    console.error(`[fake-pty] node processes:\n${(nodes.stdout || "").trim()}`);
  }

  // 等回放的 fixture 文档到达渲染进程（不要求具体节点，只证明 PTY 出站方向有内容）。
  const snapshotDeadline = Date.now() + 60_000;
  let snapshot;
  while (Date.now() < snapshotDeadline) {
    snapshot = await evaluate(`window.studio.getTspSnapshot(${JSON.stringify(created.taskId)})`);
    if (snapshot?.document && JSON.stringify(snapshot.document).length > 100) break;
    await sleep(300);
  }
  check(JSON.stringify(snapshot?.document ?? "").length > 100, "fixture 文档经 PTY 到达渲染进程");

  const text = `fake pty e2e ${Date.now()}`;
  await evaluate(
    `window.studio.sendPrompt(${JSON.stringify(created.taskId)}, ${JSON.stringify({ text, whenBusy: "steer" })})`,
  );
  const sendDeadline = Date.now() + 30_000;
  const isSend = (record) =>
    (record?.kind === "tsp" && record?.verb === "e" && record?.body?.ev === "send" && record?.body?.text === text) ||
    (record?.kind === "keys" && typeof record?.data === "string" && record.data.includes(text));
  let sent = false;
  while (Date.now() < sendDeadline) {
    if (logHas(isSend)) {
      sent = true;
      break;
    }
    await sleep(250);
  }
  check(sent, "prompt 经 PTY 到达假 omp");

  await evaluate(`window.studio.deleteTask(${JSON.stringify(created.taskId)})`);
  const tasks = await evaluate("window.studio.listTasks()");
  check(!tasks.some((task) => task.id === created.taskId), "deleteTask 移除了任务");
} catch (error) {
  failures.push(error.message);
  console.error(`[fake-pty] error: ${error.message}`);
} finally {
  try {
    ws?.close();
  } catch {
    // ignore
  }
  if (child?.pid) {
    if (process.platform === "win32") {
      spawnSync("taskkill", ["/PID", String(child.pid), "/T", "/F"], { stdio: "ignore" });
    } else {
      try {
        process.kill(-child.pid, "SIGKILL");
      } catch {
        try {
          process.kill(child.pid, "SIGKILL");
        } catch {
          // gone
        }
      }
    }
  }
  for (const dir of [USER_DATA, AGENT_DIR]) {
    try {
      fs.rmSync(dir, { recursive: true, force: true, maxRetries: 20, retryDelay: 250 });
    } catch {
      // 应用还没完全退出时 WebView2 会占着目录；留给系统临时目录清理。
    }
  }
  if (failures.length > 0) {
    console.error(`[fake-pty] ${failures.length} failure(s)`);
    process.exitCode = 1;
  } else {
    console.log("[fake-pty] all checks passed");
  }
}
