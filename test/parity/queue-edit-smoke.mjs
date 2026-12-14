#!/usr/bin/env node
// 排队消息编辑回填验收（隔离 userData / agent + 假 provider 挂起回答 + 真实 omp + release exe + CDP）。
// 覆盖：运行中 follow-up 排队显示「稍后」且使用 Studio Badge / quiet Button；
// 点编辑后回到 studio 输入框的文字不带 omp 内部 `=> ` 前缀。
//
// 用法：node test/parity/queue-edit-smoke.mjs [--exe <path>] [--keep]
import fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import { spawn, spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");
const args = process.argv.slice(2);
const keep = args.includes("--keep");
const exeArg = args.indexOf("--exe");
const exe =
  exeArg >= 0
    ? path.resolve(args[exeArg + 1])
    : path.join(repoRoot, "src-tauri/target/release/omp-studio.exe");
if (!fs.existsSync(exe)) {
  console.error(`[smoke] missing binary: ${exe}（先 npm run tauri:build -- --no-bundle）`);
  process.exit(2);
}

const USER_DATA = fs.mkdtempSync(path.join(os.tmpdir(), "omp-studio-queue-edit-user-"));
const AGENT_DIR = fs.mkdtempSync(path.join(os.tmpdir(), "omp-studio-queue-edit-agent-"));
const SCREEN_DIR = path.join(USER_DATA, "screens");
fs.mkdirSync(SCREEN_DIR, { recursive: true });
const PORT = 9700 + Math.floor(Math.random() * 250);
const FOLLOW_UP_TEXT = "编辑后的待发送消息：为什么没有箭头";
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

const failures = [];
function check(ok, message, detail) {
  if (ok) {
    console.log(`  ok: ${message}`);
    return;
  }
  failures.push(message);
  console.error(`  FAIL: ${message}${detail === undefined ? "" : ` (${JSON.stringify(detail)})`}`);
}

function killTree(pid) {
  if (process.platform === "win32") {
    spawnSync(path.join(process.env.SystemRoot ?? "C:\\Windows", "System32", "taskkill.exe"), [
      "/PID",
      String(pid),
      "/T",
      "/F",
    ]);
  } else {
    try {
      process.kill(-pid, "SIGKILL");
    } catch {
      process.kill(pid, "SIGKILL");
    }
  }
}

let child;
let fakeModel;
const heldResponses = [];
let ws;
let seq = 0;
const pending = new Map();

function send(method, params = {}) {
  const id = ++seq;
  ws.send(JSON.stringify({ id, method, params }));
  return new Promise((resolve, reject) => pending.set(id, { resolve, reject }));
}

async function evaluate(expression) {
  const reply = await send("Runtime.evaluate", {
    expression,
    awaitPromise: true,
    returnByValue: true,
    userGesture: true,
  });
  if (reply.exceptionDetails) {
    const detail = reply.exceptionDetails.exception?.description ?? reply.exceptionDetails.text;
    throw new Error(`renderer evaluation failed: ${detail}`);
  }
  return reply.result?.value;
}

const run = (body) => evaluate(`(() => { ${body} })()`);

async function connectCdp() {
  const deadline = Date.now() + 90_000;
  let page;
  while (Date.now() < deadline) {
    try {
      const targets = await (await fetch(`http://127.0.0.1:${PORT}/json/list`)).json();
      page = targets.find(
        (target) => target.type === "page" && target.webSocketDebuggerUrl && target.url.includes("localhost"),
      );
      if (page) break;
    } catch {
      // WebView2 还没起来
    }
    await sleep(300);
  }
  if (!page) throw new Error(`no CDP page target on port ${PORT}`);
  ws = new WebSocket(page.webSocketDebuggerUrl);
  await new Promise((resolve, reject) => {
    ws.addEventListener("open", resolve);
    ws.addEventListener("error", () => reject(new Error("CDP websocket failed")));
  });
  ws.addEventListener("message", (event) => {
    const message = JSON.parse(event.data);
    const entry = pending.get(message.id);
    if (!entry) return;
    pending.delete(message.id);
    if (message.error) entry.reject(new Error(message.error.message));
    else entry.resolve(message.result ?? {});
  });
  await send("Runtime.enable");
  const ready = Date.now() + 60_000;
  while (Date.now() < ready) {
    const probe = await evaluate(
      "({ studio: typeof window.studio, internals: typeof window.__TAURI_INTERNALS__ })",
    ).catch((error) => ({ error: error.message }));
    if (probe?.studio === "object" && probe?.internals === "object") return;
    await sleep(250);
  }
  throw new Error("window.studio never appeared");
}

async function launchApp() {
  const appLog = fs.createWriteStream(path.join(USER_DATA, "app.log"), { flags: "a" });
  child = spawn(exe, [], {
    env: {
      ...process.env,
      STUDIO_USER_DATA: USER_DATA,
      PI_CODING_AGENT_DIR: AGENT_DIR,
      WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${PORT}`,
      STUDIO_E2E_NO_PET: "1",
    },
    detached: process.platform !== "win32",
    stdio: ["ignore", "pipe", "pipe"],
  });
  child.stdout.pipe(appLog);
  child.stderr.pipe(appLog);
  await connectCdp();
}

async function stopApp() {
  try {
    ws?.close();
  } catch {
    // ignore
  }
  pending.clear();
  if (child?.pid) killTree(child.pid);
  child = null;
  ws = null;
  for (const response of heldResponses) {
    try {
      response.destroy();
    } catch {
      // ignore
    }
  }
  await sleep(1500);
}

async function waitFor(condition, label, timeout = 20_000) {
  const deadline = Date.now() + timeout;
  let last;
  while (Date.now() < deadline) {
    try {
      last = await evaluate(`(${condition})()`);
      if (last) return last;
    } catch (error) {
      last = error.message;
    }
    await sleep(150);
  }
  throw new Error(`timeout waiting for ${label} (last=${JSON.stringify(last)})`);
}

async function startFakeProvider() {
  fakeModel = await new Promise((resolve, reject) => {
    const server = http.createServer((request, response) => {
      if (request.method === "POST" && request.url?.endsWith("/chat/completions")) {
        request.resume();
        request.on("end", () => {
          response.writeHead(200, {
            "Content-Type": "text/event-stream",
            "Cache-Control": "no-cache",
            Connection: "keep-alive",
          });
          response.write(
            `data: ${JSON.stringify({
              id: "chatcmpl-queue-smoke",
              object: "chat.completion.chunk",
              created: 0,
              model: "deepseek-v4.1-flash",
              choices: [{ index: 0, delta: { role: "assistant", content: "working " }, finish_reason: null }],
            })}\n\n`,
          );
          // Hold the stream open so omp stays running while we queue a follow-up message.
          heldResponses.push(response);
        });
        return;
      }
      if (request.method === "GET" && request.url?.endsWith("/models")) {
        response.writeHead(200, { "Content-Type": "application/json" });
        response.end(
          JSON.stringify({
            object: "list",
            data: [{ id: "deepseek-v4.1-flash", object: "model" }],
          }),
        );
        return;
      }
      response.writeHead(404).end();
    });
    server.listen(0, "127.0.0.1", () => resolve({ server, port: server.address().port }));
    server.on("error", reject);
  });
  fs.writeFileSync(
    path.join(AGENT_DIR, "models.yml"),
    `providers:
  local:
    baseUrl: http://127.0.0.1:${fakeModel.port}/v1
    api: openai-completions
    auth: none
    models:
      - id: deepseek-v4.1-flash
        name: DeepSeek V4.1 Flash
`,
  );
}

const taskExpr = (id) =>
  `window.studio.listTasks().then((tasks) => tasks.find((task) => task.id === ${JSON.stringify(id)}))`;

try {
  await startFakeProvider();
  console.log(`[smoke] launching ${exe}`);
  await launchApp();

  const created = await evaluate(`(async () => {
    const studio = window.studio;
    const project = await studio.ensureChatsProject();
    const task = await studio.createTask({ projectId: project.id, model: { provider: "local", modelId: "deepseek-v4.1-flash" } });
    return { projectId: project.id, taskId: task.id };
  })()`);
  check(Boolean(created.taskId), "createTask 返回任务", created);

  const startDeadline = Date.now() + 60_000;
  let state;
  while (Date.now() < startDeadline) {
    state = await evaluate(taskExpr(created.taskId));
    if (state?.status && state.status !== "starting") break;
    await sleep(300);
  }
  check(state?.status && state.status !== "error", "任务进程起来了", state?.status);

  // 选中侧栏任务行，让任务对话区（tsp-view / dock）真正挂载出来。
  const rowReady = await waitFor(
    `() => Boolean(document.querySelector('[data-testid="task-row"][data-flip-key=${JSON.stringify(created.taskId)}]'))`,
    "task row",
    30_000,
  );
  check(rowReady === true, "侧栏显示任务行");
  await run(`
    const row = document.querySelector('[data-testid="task-row"][data-flip-key=${JSON.stringify(created.taskId)}]');
    (row?.querySelector('.sb-row-main') ?? row)?.click();
  `);
  const composerReady = await waitFor(
    `() => Boolean(document.querySelector('[data-testid="composer-input"]') && document.querySelector('[data-testid="tsp-view"]'))`,
    "task view and composer",
    20_000,
  );
  check(composerReady === true, "任务对话区与输入框已挂载");
  await sleep(800);

  await evaluate(
    `window.studio.sendPrompt(${JSON.stringify(created.taskId)}, ${JSON.stringify({ text: "keep working", whenBusy: "steer" })})`,
  );
  const running = await waitFor(
    `() => window.studio.listTasks().then((tasks) => tasks.find((task) => task.id === ${JSON.stringify(created.taskId)})?.status === "running")`,
    "task running",
    30_000,
  );
  check(running === true, "任务进入运行中");

  await evaluate(
    `window.studio.sendPrompt(${JSON.stringify(created.taskId)}, ${JSON.stringify({ text: FOLLOW_UP_TEXT, whenBusy: "followUp" })})`,
  );
  const queued = await waitFor(
    `() => {
      const item = document.querySelector('.tsp-row.tsp-queue-item');
      if (!item) return null;
      const kind = item.querySelector('[data-testid="tsp-queue-kind"]');
      const edit = item.querySelector('[data-testid="tsp-queue-edit"]');
      return {
        queueKind: item.getAttribute("data-queue-kind"),
        kindText: kind?.textContent?.trim() ?? null,
        kindClass: kind?.className ?? null,
        editText: edit?.textContent?.trim() ?? null,
        editClass: edit?.className ?? null,
        editVariant: edit?.getAttribute("data-variant") ?? null,
      };
    }`,
    "queued follow-up row",
    20_000,
  );
  check(queued?.queueKind === "follow-up", "follow-up 排队条目识别为稍后类型", queued?.queueKind);
  check(queued?.kindText === "稍后", "follow-up 排队条目显示「稍后」标签", queued?.kindText);
  check(
    queued?.kindClass?.includes("ui-badge") === true,
    "排队类型标签复用 Studio Badge",
    queued?.kindClass,
  );
  check(
    queued?.editClass?.includes("ui-btn") === true && queued?.editVariant === "quiet",
    "编辑按钮复用 Studio quiet Button",
    { className: queued?.editClass, variant: queued?.editVariant },
  );
  check(queued?.editText === "编辑", "编辑按钮显示「编辑」", queued?.editText);

  const shot = await send("Page.captureScreenshot", { format: "png" });
  const shotFile = path.join(SCREEN_DIR, "01-queue-row.png");
  fs.writeFileSync(shotFile, Buffer.from(shot.data, "base64"));
  console.log(`  shot: ${shotFile}`);

  await run(`document.querySelector('[data-testid="tsp-queue-edit"]')?.click();`);
  const draft = await waitFor(
    `() => {
      const input = document.querySelector('[data-testid="composer-input"]');
      const value = input?.value ?? null;
      return value === ${JSON.stringify(FOLLOW_UP_TEXT)} ? value : null;
    }`,
    "edited follow-up draft without arrow",
    20_000,
  );
  check(draft === FOLLOW_UP_TEXT, "编辑后输入框只显示用户原文，不带 omp 的 => 前缀", draft);
  check(!draft.startsWith("=>") && !draft.startsWith("->") && !draft.startsWith("→"), "回填草稿无排队前缀");
  const editShot = await send("Page.captureScreenshot", { format: "png" });
  const editShotFile = path.join(SCREEN_DIR, "02-edited-draft.png");
  fs.writeFileSync(editShotFile, Buffer.from(editShot.data, "base64"));
  console.log(`  shot: ${editShotFile}`);
} catch (error) {
  failures.push(String(error));
  console.error(`[smoke] ${error.stack ?? error}`);
} finally {
  await stopApp();
  try {
    fakeModel?.server.close();
  } catch {
    // ignore
  }
  for (const dir of [USER_DATA, AGENT_DIR]) {
    if (keep) console.log(`[smoke] kept ${dir}`);
    else fs.rmSync(dir, { recursive: true, force: true });
  }
}

if (failures.length > 0) {
  console.error(`\n[smoke] ${failures.length} failure(s)`);
  process.exit(1);
}
console.log("\n[smoke] all queue edit checks passed");
