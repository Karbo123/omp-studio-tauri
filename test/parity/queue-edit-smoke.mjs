#!/usr/bin/env node
// 排队消息操作验收（隔离 userData / agent + 假 provider 挂起回答 + 真实 omp + release exe + CDP）。
// 覆盖：运行中排队显示 #N 序号 / Studio Badge / quiet 编辑按钮 / 移除按钮（不显示 omp 的 N queued 徽标）；
// 三条消息顺序（插话在前、稍后在后的先后顺序）；按按钮移除指定条目并重新编号；拖拽同类型条目重排；
// 按指定条目编辑（不带 omp 内部 `=> ` 前缀）并保留其余队列；omp 内部回填状态行不显示。
//
// 用法：node test/parity/queue-edit-smoke.mjs [--exe <path>] [--keep]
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

const USER_DATA = fs.mkdtempSync(path.join(os.tmpdir(), "omp-studio-queue-edit-user-"));
const AGENT_DIR = fs.mkdtempSync(path.join(os.tmpdir(), "omp-studio-queue-edit-agent-"));
const SCREEN_DIR = path.join(USER_DATA, "screens");
fs.mkdirSync(SCREEN_DIR, { recursive: true });
const PORT = 9700 + Math.floor(Math.random() * 250);
const FOLLOW_UP_TEXT = "编辑后的待发送消息：为什么没有箭头";
const SECOND_TEXT = "第二条待发送消息";
const THIRD_TEXT = "第三条需要拖到前面";
const STEER_TEXT = "插话：先处理这一条";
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

const queueRows = () =>
  run(`
    return [...document.querySelectorAll(".tsp-row.tsp-queue-item")].map((row) => ({
      id: row.getAttribute("data-id"),
      index: row.querySelector('[data-testid="tsp-queue-index"]')?.textContent?.trim() ?? null,
      kind: row.getAttribute("data-queue-kind"),
      badge: row.querySelector('[data-testid="tsp-queue-kind"]')?.textContent?.trim() ?? null,
      text: row.querySelector(".tsp-queue-body")?.textContent?.trim() ?? null,
      reorderable: row.getAttribute("data-reorderable"),
      cursor: getComputedStyle(row).cursor,
      indexTitle: row.querySelector('[data-testid="tsp-queue-index"]')?.getAttribute("title") ?? null,
      dragging: row.getAttribute("data-dragging"),
      drop: row.getAttribute("data-drop"),
    }));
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
      const item = document.querySelector(".tsp-row.tsp-queue-item");
      if (!item) return null;
      const kind = item.querySelector('[data-testid="tsp-queue-kind"]');
      const edit = item.querySelector('[data-testid="tsp-queue-edit"]');
      const remove = item.querySelector('[data-testid="tsp-queue-remove"]');
      const index = item.querySelector('[data-testid="tsp-queue-index"]');
      return {
        queueKind: item.getAttribute("data-queue-kind"),
        indexText: index?.textContent?.trim() ?? null,
        kindText: kind?.textContent?.trim() ?? null,
        kindClass: kind?.className ?? null,
        editText: edit?.textContent?.trim() ?? null,
        editClass: edit?.className ?? null,
        editVariant: edit?.getAttribute("data-variant") ?? null,
        removeClass: remove?.className ?? null,
        removeLabel: remove?.getAttribute("aria-label") ?? null,
        reorderable: item.getAttribute("data-reorderable"),
        cursor: getComputedStyle(item).cursor,
        indexTitle: index?.getAttribute("title") ?? null,
        hasCountBadge: item.querySelector(".tsp-badge:not([data-testid])") !== null,
      };
    }`,
    "queued follow-up row",
    20_000,
  );
  check(queued?.queueKind === "follow-up", "follow-up 排队条目识别为稍后类型", queued?.queueKind);
  check(queued?.indexText === "#1", "排队条目带 #1 序号", queued?.indexText);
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
  check(
    queued?.removeClass?.includes("ui-icon-btn") === true && queued?.removeLabel === "移除这条排队消息",
    "移除按钮复用 Studio IconButton",
    { className: queued?.removeClass, label: queued?.removeLabel },
  );
  check(queued?.hasCountBadge === false, "不再显示 omp 的 N queued 原生徽标", queued?.hasCountBadge);
  check(
    queued?.reorderable === null && queued?.cursor === "default",
    "只有一条待发送消息时不显示抓手、不可拖拽",
    { reorderable: queued?.reorderable, cursor: queued?.cursor },
  );
  check(
    typeof queued?.indexTitle === "string" && !queued.indexTitle.includes("拖动"),
    "只有一条时不显示拖拽排序说明",
    queued?.indexTitle,
  );

  const shot = await send("Page.captureScreenshot", { format: "png" });
  const shotFile = path.join(SCREEN_DIR, "01-queue-row.png");
  fs.writeFileSync(shotFile, Buffer.from(shot.data, "base64"));
  console.log(`  shot: ${shotFile}`);

  await evaluate(
    `window.studio.sendPrompt(${JSON.stringify(created.taskId)}, ${JSON.stringify({ text: SECOND_TEXT, whenBusy: "followUp" })})`,
  );
  await sleep(600);
  await evaluate(
    `window.studio.sendPrompt(${JSON.stringify(created.taskId)}, ${JSON.stringify({ text: STEER_TEXT, whenBusy: "steer" })})`,
  );
  const threeTexts = await waitQueueTexts([STEER_TEXT, FOLLOW_UP_TEXT, SECOND_TEXT], "three queued rows in display order");
  check(
    JSON.stringify(threeTexts) === JSON.stringify([STEER_TEXT, FOLLOW_UP_TEXT, SECOND_TEXT]),
    "三条消息按显示顺序排队",
    threeTexts,
  );
  const multiple = await queueRows();
  check(multiple.length === 3, "队列显示三条待发送消息", multiple.length);
  check(
    multiple.map((row) => row.index).join(",") === "#1,#2,#3",
    "排队序号按显示顺序编号",
    multiple.map((row) => row.index),
  );
  check(
    multiple.map((row) => row.kind).join(",") === "steering,follow-up,follow-up",
    "插话排在稍后之前",
    multiple.map((row) => row.kind),
  );
  check(
    multiple.map((row) => row.text).join("|") === [STEER_TEXT, FOLLOW_UP_TEXT, SECOND_TEXT].join("|"),
    "三条消息文字与发送顺序一致",
    multiple.map((row) => row.text),
  );
  check(
    multiple.find((row) => row.text === STEER_TEXT)?.reorderable === null &&
      multiple.find((row) => row.text === FOLLOW_UP_TEXT)?.reorderable === "true" &&
      multiple.find((row) => row.text === SECOND_TEXT)?.reorderable === "true",
    "只有同类型达到两条的组（稍后）可拖拽，单条插话不可拖拽",
    multiple.map((row) => ({ text: row.text, kind: row.kind, reorderable: row.reorderable })),
  );

  await run(`
    const row = [...document.querySelectorAll(".tsp-row.tsp-queue-item")].find(
      (item) => (item.querySelector(".tsp-queue-body")?.textContent ?? "").trim() === ${JSON.stringify(SECOND_TEXT)},
    );
    row?.querySelector('[data-testid="tsp-queue-remove"]')?.click();
  `);
  const afterRemove = await waitQueueTexts([STEER_TEXT, FOLLOW_UP_TEXT], "queue after removing second follow-up");
  check(afterRemove.length === 2, "移除按钮删掉指定条目并保留其余顺序", afterRemove);
  const rowsAfterRemove = await queueRows();
  check(
    rowsAfterRemove.map((row) => row.index).join(",") === "#1,#2",
    "移除后序号重新连号",
    rowsAfterRemove.map((row) => row.index),
  );
  const composerAfterRemove = await evaluate(
    `document.querySelector('[data-testid="composer-input"]')?.value ?? null`,
  );
  check(composerAfterRemove === "", "移除不会把消息放进输入框", composerAfterRemove);

  await evaluate(
    `window.studio.sendPrompt(${JSON.stringify(created.taskId)}, ${JSON.stringify({ text: THIRD_TEXT, whenBusy: "followUp" })})`,
  );
  await waitQueueTexts([STEER_TEXT, FOLLOW_UP_TEXT, THIRD_TEXT], "third follow-up queued");

  // 真实鼠标输入（CDP Input.dispatchMouseEvent）：WebView2 上 Tauri 的 drag-drop 处理器会拦 HTML5 DnD，
  // 队列拖拽走 pointer 事件，必须用真实按下 / 移动 / 松开验证。
  await evaluate(`(() => {
    window.__queueMotion = [];
    let last = "";
    const snap = () => {
      const queue = document.querySelector('[data-testid="tsp-queue"]');
      const rows = [...document.querySelectorAll(".tsp-row.tsp-queue-item")];
      return {
        q: document.querySelectorAll(".tsp-queue").length,
        n: rows.length,
        order: rows.map(r => (r.querySelector(".tsp-queue-body")?.textContent ?? "").trim()),
        indexes: rows.map(r => r.querySelector('[data-testid="tsp-queue-index"]')?.textContent?.trim() ?? ""),
        pending: queue?.getAttribute("data-pending") ?? null,
        busy: queue?.getAttribute("data-busy") ?? null,
      };
    };
    const record = () => {
      const s = snap();
      const key = JSON.stringify(s);
      if (key === last) return;
      last = key;
      window.__queueMotion.push({ t: Math.round(performance.now()), ...s });
    };
    record();
    window.__queueMotionObserver = new MutationObserver(record);
    window.__queueMotionObserver.observe(document.body, {
      subtree: true,
      childList: true,
      attributes: true,
      characterData: true,
    });
    return true;
  })()`);
  const points = await evaluate(`(() => {
    const rows = [...document.querySelectorAll(".tsp-row.tsp-queue-item")];
    const textOf = (row) => (row.querySelector(".tsp-queue-body")?.textContent ?? "").trim();
    const src = rows.find((row) => textOf(row) === ${JSON.stringify(THIRD_TEXT)});
    const dst = rows.find((row) => textOf(row) === ${JSON.stringify(FOLLOW_UP_TEXT)});
    if (!src || !dst) return { error: "missing rows" };
    const body = src.querySelector(".tsp-queue-body")?.getBoundingClientRect();
    const srcBox = src.getBoundingClientRect();
    const dstBox = dst.getBoundingClientRect();
    return {
      sx: (body ?? srcBox).left + Math.min((body ?? srcBox).width / 2, 80),
      sy: (body ?? srcBox).top + (body ?? srcBox).height / 2,
      tx: dstBox.left + dstBox.width / 2,
      ty: dstBox.top + dstBox.height / 4,
    };
  })()`);
  check(!points?.error, "找到拖拽源行和目标行", points);
  if (!points?.error) {
    await send("Input.dispatchMouseEvent", { type: "mouseMoved", x: points.sx, y: points.sy });
    await send("Input.dispatchMouseEvent", {
      type: "mousePressed",
      x: points.sx,
      y: points.sy,
      button: "left",
      buttons: 1,
      clickCount: 1,
    });
    for (let step = 1; step <= 6; step += 1) {
      const ratio = step / 6;
      await send("Input.dispatchMouseEvent", {
        type: "mouseMoved",
        x: points.sx + (points.tx - points.sx) * ratio,
        y: points.sy + (points.ty - points.sy) * ratio,
        button: "left",
        buttons: 1,
      });
      await sleep(35);
    }
    await sleep(60);
    const drag = await evaluate(`(() => {
      const rows = [...document.querySelectorAll(".tsp-row.tsp-queue-item")];
      const textOf = (row) => (row.querySelector(".tsp-queue-body")?.textContent ?? "").trim();
      const indexOf = (row) => row.querySelector('[data-testid="tsp-queue-index"]')?.textContent?.trim() ?? "";
      const src = rows.find((row) => textOf(row) === ${JSON.stringify(THIRD_TEXT)});
      const dst = rows.find((row) => textOf(row) === ${JSON.stringify(FOLLOW_UP_TEXT)});
      const moved = rows.some((row) => getComputedStyle(row).transform !== "none");
      return {
        dragging: src?.getAttribute("data-dragging") ?? null,
        drop: dst?.getAttribute("data-drop") ?? null,
        reordering: document.querySelector('[data-testid="tsp-queue"]')?.getAttribute("data-reordering") ?? null,
        count: rows.length,
        thirdIndex: src ? indexOf(src) : null,
        followIndex: dst ? indexOf(dst) : null,
        moved,
      };
    })()`);
    check(drag?.dragging === "true" && drag?.reordering === "true", "真实鼠标拖拽进入拖拽状态", drag);
    check(drag?.drop === "before", "真实鼠标悬停显示插入位置", drag?.drop);
    check(drag?.count === 3, "拖拽过程中队列行数保持 3 条", drag);
    check(drag?.thirdIndex === "#2" && drag?.followIndex === "#3", "拖拽过程中序号实时反映预览顺序", drag);
    check(drag?.moved === true, "拖拽过程中行用 transform 让位", drag);
    await send("Input.dispatchMouseEvent", {
      type: "mouseReleased",
      x: points.tx,
      y: points.ty,
      button: "left",
      buttons: 0,
      clickCount: 1,
    });
  }
  await waitFor(
    `() => {
      const queue = document.querySelector('[data-testid="tsp-queue"]');
      if (!queue) return false;
      if (queue.getAttribute("data-pending") !== null || queue.getAttribute("data-busy") !== null) return false;
      const texts = [...document.querySelectorAll(".tsp-row.tsp-queue-item")].map(
        (row) => (row.querySelector(".tsp-queue-body")?.textContent ?? "").trim(),
      );
      return texts.join("|") === ${JSON.stringify([STEER_TEXT, THIRD_TEXT, FOLLOW_UP_TEXT].join("|"))};
    }`,
    "queue reorder settled",
  );
  const queueMotion = await evaluate(`(() => {
    window.__queueMotionObserver?.disconnect();
    return window.__queueMotion;
  })()`);
  const targetOrder = [STEER_TEXT, THIRD_TEXT, FOLLOW_UP_TEXT].join("|");
  check(
    queueMotion.length > 0 && queueMotion.every((snap) => snap.q === 1 && snap.n === 3),
    "拖拽和重排期间队列始终保留 3 行（没有删除再插入的抖动）",
    queueMotion,
  );
  check(
    queueMotion.some(
      (snap) => snap.pending === "true" && snap.busy === "true" && snap.order.join("|") === targetOrder,
    ),
    "松手后先以目标顺序占位，等待 omp 重新排队完成",
    queueMotion,
  );
  check(
    queueMotion[queueMotion.length - 1]?.pending === null &&
      queueMotion[queueMotion.length - 1]?.order.join("|") === targetOrder,
    "omp 完成后平滑切回真实队列且顺序一致",
    queueMotion[queueMotion.length - 1],
  );
  const reorderedTexts = await waitQueueTexts([STEER_TEXT, THIRD_TEXT, FOLLOW_UP_TEXT], "queue reordered by drag");
  check(
    reorderedTexts.join("|") === [STEER_TEXT, THIRD_TEXT, FOLLOW_UP_TEXT].join("|"),
    "拖拽后队列按新顺序显示",
    reorderedTexts,
  );
  const rowsReordered = await queueRows();
  check(
    rowsReordered.map((row) => row.index).join(",") === "#1,#2,#3",
    "拖拽后序号仍是连续顺序",
    rowsReordered.map((row) => row.index),
  );

  await run(`
    const row = [...document.querySelectorAll(".tsp-row.tsp-queue-item")].find(
      (item) => (item.querySelector(".tsp-queue-body")?.textContent ?? "").trim() === ${JSON.stringify(THIRD_TEXT)},
    );
    row?.querySelector('[data-testid="tsp-queue-edit"]')?.click();
  `);
  const draft = await waitFor(
    `() => {
      const input = document.querySelector('[data-testid="composer-input"]');
      const value = input?.value ?? null;
      return value === ${JSON.stringify(THIRD_TEXT)} ? value : null;
    }`,
    "edited middle queued message without arrow",
    20_000,
  );
  check(draft === THIRD_TEXT, "编辑指定的中间条目只回填那一条原文", draft);
  check(!draft.startsWith("=>") && !draft.startsWith("->") && !draft.startsWith("→"), "回填草稿无排队前缀");
  const afterEdit = await waitQueueTexts([STEER_TEXT, FOLLOW_UP_TEXT], "remaining queue after targeted edit");
  check(afterEdit.length === 2, "编辑指定条目后其余排队消息仍在", afterEdit);
  const rowsAfterEdit = await queueRows();
  check(
    rowsAfterEdit.map((row) => row.index).join(",") === "#1,#2",
    "编辑后剩余条目重新编号",
    rowsAfterEdit.map((row) => row.index),
  );
  const statusNotes = await evaluate(
    `[...document.querySelectorAll('[data-testid="tsp-status-note"]')].map((el) => el.textContent ?? "")`,
  );
  check(
    !statusNotes.some((text) => text.includes("Restored last queued message to editor")),
    "omp 内部的排队回填状态行不在对话里显示",
    statusNotes,
  );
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
