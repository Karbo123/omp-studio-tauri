#!/usr/bin/env node
// 排队消息「立即」发送验收（隔离 userData / agent + 挂起 SSE 假 provider + 真实 omp + release exe + CDP）。
// 覆盖：排队卡片在「编辑」左边显示「立即」（向上发送箭头图标）按钮；点中间条目立即发送时中断原请求，
// 下一请求只带被点的条目（不重复、不提前带其余条目），其余条目留在队列里并在之后按原顺序交付。
//
// 用法：node test/parity/queue-now-smoke.mjs [--exe <path>] [--keep]
import fs from "node:fs";
import http from "node:http";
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
    : path.join(repoRoot, "src-tauri/target/release/omp-studio.exe");
if (!fs.existsSync(exe)) {
  console.error(`[smoke] missing binary: ${exe}（先 npm run tauri:build -- --no-bundle）`);
  process.exit(2);
}

const USER_DATA = fs.mkdtempSync(path.join(os.tmpdir(), "omp-studio-queue-now-user-"));
const AGENT_DIR = fs.mkdtempSync(path.join(os.tmpdir(), "omp-studio-queue-now-agent-"));
const SCREEN_DIR = path.join(USER_DATA, "screens");
fs.mkdirSync(SCREEN_DIR, { recursive: true });
const PORT = 9950 + Math.floor(Math.random() * 200);
const FIRST = "KEEP_WORKING_REQUEST";
const KEEP_TEXT = "保留在队列里的第一条消息";
const TARGET_TEXT = "立即发送的目标消息";
const TARGET_REPLY = "目标消息已处理";
const KEEP_REPLY = "剩余消息已处理";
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
let ws;
let seq = 0;
const pending = new Map();
const requests = [];
let firstInterrupted = false;
let finishTargetResponse = null;
let finishTargetReady = false;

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
      ...smokeDaemonEnv(),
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
        const chunks = [];
        request.on("data", (chunk) => chunks.push(chunk));
        request.on("end", () => {
          let users = [];
          try {
            const body = JSON.parse(Buffer.concat(chunks).toString("utf8"));
            users = (body.messages ?? [])
              .filter((message) => message.role === "user")
              .map((message) =>
                typeof message.content === "string"
                  ? message.content
                  : (message.content ?? []).map((part) => part.text ?? "").join(""),
              );
          } catch {
            // 非主请求的解析失败按普通回应处理
          }
          const lastUser = users.at(-1) ?? "";
          const kind = lastUser.includes(TARGET_TEXT)
            ? "target"
            : lastUser.includes(KEEP_TEXT)
              ? "keep"
              : lastUser.includes(FIRST)
                ? "first"
                : "other";
          if (kind !== "other") requests.push({ kind, users, at: Date.now() });

          response.writeHead(200, {
            "Content-Type": "text/event-stream",
            "Cache-Control": "no-cache",
            Connection: "keep-alive",
          });
          const chunk = (delta, finish = null) =>
            `data: ${JSON.stringify({
              id: "chatcmpl-queue-now",
              object: "chat.completion.chunk",
              created: 0,
              model: "deepseek-v4.1-flash",
              choices: [{ index: 0, delta, finish_reason: finish }],
            })}\n\n`;
          const sendChunk = (delta, finish = null) => {
            if (!response.writableEnded) response.write(chunk(delta, finish));
          };
          sendChunk({ role: "assistant", content: "" });

          if (kind === "first") {
            sendChunk({ content: "working " });
            response.on("close", () => {
              if (!response.writableEnded) firstInterrupted = true;
            });
            return;
          }
          if (kind === "target") {
            finishTargetResponse = () => {
              sendChunk({ content: TARGET_REPLY });
              sendChunk({}, "stop");
              response.end("data: [DONE]\n\n");
            };
            finishTargetReady = true;
            return;
          }
          if (kind === "keep") {
            sendChunk({ content: KEEP_REPLY });
            sendChunk({}, "stop");
            response.end("data: [DONE]\n\n");
            return;
          }
          sendChunk({ content: "OK" });
          sendChunk({}, "stop");
          response.end("data: [DONE]\n\n");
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

const queueRows = () =>
  run(`
    return [...document.querySelectorAll(".tsp-row.tsp-queue-item")].map((row) => {
      const now = row.querySelector('[data-testid="tsp-queue-send-now"]');
      const edit = row.querySelector('[data-testid="tsp-queue-edit"]');
      const remove = row.querySelector('[data-testid="tsp-queue-remove"]');
      return {
        id: row.getAttribute("data-id"),
        index: row.querySelector('[data-testid="tsp-queue-index"]')?.textContent?.trim() ?? null,
        kind: row.getAttribute("data-queue-kind"),
        text: row.querySelector(".tsp-queue-body")?.textContent?.trim() ?? null,
        sendNowText: now?.textContent?.trim() ?? null,
        sendNowLabel: now?.getAttribute("aria-label") ?? null,
        sendNowTitle: now?.getAttribute("title") ?? null,
        sendNowHasIcon: Boolean(now?.querySelector("svg")),
        sendNowIconPath: now?.querySelector("svg path")?.getAttribute("d") ?? null,
        sendNowClass: now?.className ?? null,
        sendNowRight: now?.getBoundingClientRect().right ?? null,
        editLeft: edit?.getBoundingClientRect().left ?? null,
        editText: edit?.textContent?.trim() ?? null,
        removeExists: Boolean(remove),
        busy: row.closest('[data-testid="tsp-queue"]')?.getAttribute("data-busy") ?? null,
      };
    });
  `);

async function waitQueueTexts(expected, label, timeout = 20_000) {
  const deadline = Date.now() + timeout;
  let last;
  while (Date.now() < deadline) {
    try {
      last = (await queueRows()).map((row) => row.text);
      if (JSON.stringify(last) === JSON.stringify(expected)) return last;
    } catch (error) {
      last = error.message;
    }
    await sleep(150);
  }
  throw new Error(`timeout waiting for ${label} (last=${JSON.stringify(last)})`);
}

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
    `window.studio.sendPrompt(${JSON.stringify(created.taskId)}, ${JSON.stringify({ text: FIRST, whenBusy: "steer" })})`,
  );
  const running = await waitFor(
    `() => window.studio.listTasks().then((tasks) => tasks.find((task) => task.id === ${JSON.stringify(created.taskId)})?.status === "running")`,
    "task running",
    30_000,
  );
  check(running === true, "任务进入运行中");

  await evaluate(
    `window.studio.sendPrompt(${JSON.stringify(created.taskId)}, ${JSON.stringify({ text: KEEP_TEXT, whenBusy: "followUp" })})`,
  );
  await waitQueueTexts([KEEP_TEXT], "first queued row");
  await evaluate(
    `window.studio.sendPrompt(${JSON.stringify(created.taskId)}, ${JSON.stringify({ text: TARGET_TEXT, whenBusy: "followUp" })})`,
  );
  await waitQueueTexts([KEEP_TEXT, TARGET_TEXT], "two queued rows");
  await sleep(300);

  const rows = await queueRows();
  check(rows.length === 2, "队列显示两条待发送消息", rows.length);
  check(
    rows.map((row) => row.index).join(",") === "#1,#2",
    "两条排队消息按发送顺序编号",
    rows.map((row) => row.index),
  );
  for (const [position, row] of rows.entries()) {
    check(row.sendNowText === "立即", `第 ${position + 1} 条带「立即」按钮`, row.sendNowText);
    check(row.sendNowHasIcon === true, `第 ${position + 1} 条「立即」按钮带图标`, row.sendNowClass);
    check(
      row.sendNowIconPath === "M8 13V3.5M4 7.5l4-4 4 4",
      `第 ${position + 1} 条「立即」按钮使用向上发送箭头`,
      row.sendNowIconPath,
    );
    check(
      row.sendNowLabel?.includes("立即发送") === true &&
        row.sendNowTitle?.includes("立即发送") === true,
      `第 ${position + 1} 条「立即」按钮有明确文案 / 悬停提示`,
      { label: row.sendNowLabel, title: row.sendNowTitle },
    );
    check(
      row.sendNowClass?.includes("ui-btn") === true && row.editText === "编辑",
      `第 ${position + 1} 条「立即」复用 Studio quiet Button`,
      row.sendNowClass,
    );
    check(
      row.sendNowRight !== null && row.editLeft !== null && row.sendNowRight <= row.editLeft + 0.5,
      `第 ${position + 1} 条「立即」位于「编辑」左边`,
      { nowRight: row.sendNowRight, editLeft: row.editLeft },
    );
    check(row.removeExists === true, `第 ${position + 1} 条仍有移除按钮`);
  }
  const shot = await send("Page.captureScreenshot", { format: "png" });
  const shotFile = path.join(SCREEN_DIR, "01-queue-actions.png");
  fs.writeFileSync(shotFile, Buffer.from(shot.data, "base64"));
  console.log(`  shot: ${shotFile}`);

  // 点 #2（不是队首）的「立即」：它应当立即发送；#1 留在队列里。
  await run(`
    const row = [...document.querySelectorAll(".tsp-row.tsp-queue-item")].find(
      (item) => (item.querySelector(".tsp-queue-body")?.textContent ?? "").trim() === ${JSON.stringify(TARGET_TEXT)},
    );
    row?.querySelector('[data-testid="tsp-queue-send-now"]')?.click();
  `);

  const targetDeadline = Date.now() + 30_000;
  while (Date.now() < targetDeadline) {
    if (requests.some((request) => request.kind === "target") && finishTargetReady) break;
    await sleep(200);
  }
  const targetRequest = requests.find((request) => request.kind === "target");
  check(Boolean(targetRequest), "点击 #2 的「立即」后发起新请求", requests.map((request) => request.kind));
  check(firstInterrupted === true, "原请求被中断", firstInterrupted);
  if (targetRequest) {
    const targetMessages = targetRequest.users.filter((text) => text.includes(TARGET_TEXT));
    const keepMessages = targetRequest.users.filter((text) => text.includes(KEEP_TEXT));
    check(targetMessages.length === 1, "新请求里目标消息只出现一次", targetRequest.users);
    check(
      targetRequest.users.at(-1)?.includes(TARGET_TEXT) === true,
      "目标消息成为下一请求的最后一条用户消息",
      targetRequest.users.at(-1),
    );
    check(keepMessages.length === 0, "其余排队消息没有跟着目标一起立即发送", targetRequest.users);
  }
  const remaining = await waitQueueTexts([KEEP_TEXT], "remaining queued row after immediate send", 20_000);
  check(JSON.stringify(remaining) === JSON.stringify([KEEP_TEXT]), "未点选的第一条仍留在队列里", remaining);
  const remainingRows = await queueRows();
  check(remainingRows[0]?.index === "#1", "剩余排队消息重新编号为 #1", remainingRows[0]?.index);

  check(typeof finishTargetResponse === "function", "目标请求已挂起并可结束", finishTargetReady);
  finishTargetResponse?.();

  const keepDeadline = Date.now() + 30_000;
  while (Date.now() < keepDeadline) {
    if (requests.some((request) => request.kind === "keep")) break;
    await sleep(200);
  }
  const keepRequest = requests.find((request) => request.kind === "keep");
  check(Boolean(keepRequest), "目标回答结束后，剩余排队消息自动发送", requests.map((request) => request.kind));
  if (keepRequest) {
    check(
      keepRequest.users.filter((text) => text.includes(KEEP_TEXT)).length === 1,
      "剩余消息只发送一次",
      keepRequest.users,
    );
    check(
      keepRequest.users.some((text) => text.includes(TARGET_TEXT)),
      "剩余消息在目标消息之后发送",
      keepRequest.users,
    );
  }
  const emptyQueue = await waitQueueTexts([], "queue empty after remaining message sent", 20_000);
  check(emptyQueue.length === 0, "全部消息发送后队列清空", emptyQueue);
  const viewText = await waitFor(
    `() => document.querySelector('[data-testid="tsp-view"]')?.textContent?.includes(${JSON.stringify(KEEP_REPLY)}) === true`,
    "remaining reply rendered",
    20_000,
  );
  check(viewText === true, "对话区显示剩余消息的回答");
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
console.log("\n[smoke] all queue now checks passed");
