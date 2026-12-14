#!/usr/bin/env node
// 演示视频录制（owner request，2026-12-14）：README 里内嵌的 GIF 从这里生成。
//
// 四段，可分开跑：
//   node test/demo/record-demo.mjs seed     — 在隔离 profile 里准备演示数据：小项目、两个会话（含一个分叉）、
//                                             打开 Dynamic Workflow 并写好 keyword 触发。
//   node test/demo/record-demo.mjs record   — 启动 release，按分镜驱动界面（真 omp、真模型），逐帧截图到 frames/，
//                                             时间轴（帧号 + 毫秒 + 分镜标记）写 timeline.json。
//   node test/demo/record-demo.mjs encode   — 用 ffmpeg（FFMPEG 环境变量，或 PATH 上的 ffmpeg）把分镜编成
//                                             docs/demo/*.gif（两遍调色板）。
//   node test/demo/record-demo.mjs probe    — 调试：打开会话图点一个刻度，打印曲线/刻度/卡片状态并截图。
//   node test/demo/record-demo.mjs all      — 顺序跑 seed / record / encode。
//
// 隔离：STUDIO_USER_DATA / PI_CODING_AGENT_DIR 指向 %TEMP%/omp-studio-demo，PI_CONFIG_DIR=omp-studio-demo
// （插件、workflows/settings.json 落 ~/omp-studio-demo，不碰 ~/.omp）。agent 目录里复制真实
// ~/.omp/agent/models.yml，演示用 local/deepseek-v4.1-flash 真跑几条短请求（几分钱）。
// seed 会先清空 profile、演示项目和 ~/omp-studio-demo。
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { spawn, spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");
const args = process.argv.slice(2);
const phase = (args[0] ?? "all").toLowerCase();
const exeArg = args.indexOf("--exe");
const exe =
  exeArg >= 0 ? path.resolve(args[exeArg + 1]) : path.join(repoRoot, "src-tauri/target/release/omp-studio.exe");

const DEMO_ROOT = path.join(os.tmpdir(), "omp-studio-demo");
const USER_DATA = path.join(DEMO_ROOT, "user-data");
const AGENT_DIR = path.join(DEMO_ROOT, "agent");
const FRAMES = path.join(DEMO_ROOT, "frames");
const TIMELINE = path.join(DEMO_ROOT, "timeline.json");
const OUT_DIR = path.join(repoRoot, "docs/demo");
const CONFIG_DIR = "omp-studio-demo";
const PORT = 9411;
const MODEL_ID = "local/deepseek-v4.1-flash";
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

let child;
let ws;
let capture = null;

// ---------------------------------------------------------------- CDP helpers

async function evaluate(expression) {
  const id = ++evaluate.seq;
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error("CDP evaluate timed out")), 60_000);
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

async function call(method, params) {
  const id = ++call.seq;
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error(`${method} timed out`)), 60_000);
    const listener = (event) => {
      const message = JSON.parse(event.data);
      if (message.id !== id) return;
      clearTimeout(timer);
      ws.removeEventListener("message", listener);
      if (message.error) return reject(new Error(message.error.message));
      resolve(message.result);
    };
    ws.addEventListener("message", listener);
    ws.send(JSON.stringify({ id, method, params }));
  });
}
call.seq = 0;

async function type(text) {
  await call("Input.insertText", { text });
}

async function pressEnter() {
  const key = {
    key: "Enter",
    code: "Enter",
    text: "\r",
    unmodifiedText: "\r",
    windowsVirtualKeyCode: 13,
    nativeVirtualKeyCode: 13,
  };
  await call("Input.dispatchKeyEvent", { type: "keyDown", ...key });
  await call("Input.dispatchKeyEvent", { type: "keyUp", ...key });
}

async function pressEscape() {
  const key = { key: "Escape", code: "Escape", windowsVirtualKeyCode: 27, nativeVirtualKeyCode: 27 };
  await call("Input.dispatchKeyEvent", { type: "keyDown", ...key });
  await call("Input.dispatchKeyEvent", { type: "keyUp", ...key });
}

async function pressCtrlEnter() {
  // modifiers: Alt=1, Ctrl=2, Meta=4, Shift=8。
  const key = {
    key: "Enter",
    code: "Enter",
    text: "\r",
    unmodifiedText: "\r",
    windowsVirtualKeyCode: 13,
    nativeVirtualKeyCode: 13,
    modifiers: 2,
  };
  await call("Input.dispatchKeyEvent", { type: "keyDown", ...key });
  await call("Input.dispatchKeyEvent", { type: "keyUp", ...key });
}

/** 有"等你确认"（输入框占位符带 Ctrl+Enter）时按 Ctrl+Enter 批准，让任务回到空闲。 */
async function clearGate() {
  const pending = await evaluate(`(() => {
    const input = document.querySelector('[data-testid="composer-input"]');
    return Boolean(input && (input.placeholder ?? "").includes("Ctrl+Enter"));
  })()`);
  if (!pending) return false;
  const point = await waitFor('[data-testid="composer-input"]');
  if (point) await clickPoint(point);
  await sleep(300);
  await pressCtrlEnter();
  await sleep(1800);
  console.log("[demo] approved the pending gate");
  return true;
}

// ---------------------------------------------------------------- 假光标（录进 GIF 的鼠标指针）
// CDP 截图拍不到系统光标，所以往页面里插一个跟着脚本移动的 SVG 光标；位移带 CSS 过渡，
// 截图是 7fps，每帧都落在插值位置上，看起来是连续移动。seed 阶段不装（没在录）。

let cursorReady = false;

async function installCursor() {
  cursorReady = await evaluate(`(() => {
    if (window.__demoCursor) return true;
    const node = document.createElement("div");
    node.id = "demo-cursor";
    node.style.cssText =
      "position:fixed;left:0;top:0;z-index:2147483647;pointer-events:none;transform-origin:0 0;" +
      "transition:transform 140ms cubic-bezier(.25,.1,.25,1);will-change:transform;";
    node.innerHTML =
      '<svg width="24" height="24" viewBox="0 0 24 24" xmlns="http://www.w3.org/2000/svg"' +
      ' style="filter:drop-shadow(0 1px 1.5px rgba(0,0,0,.45))">' +
      '<path d="M2 1.5 2 19.9 6.9 15.1 10.2 22.3 13.6 20.7 10.3 13.6 16.9 13.3 Z"' +
      ' fill="#fff" stroke="#181818" stroke-width="1.4" stroke-linejoin="round"/></svg>';
    document.documentElement.appendChild(node);
    window.__demoCursor = (x, y, scale = 1) => {
      node.style.transform = "translate(" + (x - 2) + "px," + (y - 1.5) + "px) scale(" + scale + ")";
    };
    window.__demoCursor(innerWidth * 0.45, innerHeight * 0.72);
    return true;
  })()`);
  console.log(`[demo] cursor installed: ${cursorReady}`);
}

async function moveCursor(x, y, scale = 1) {
  if (!cursorReady) return;
  await evaluate(`window.__demoCursor(${x}, ${y}, ${scale})`);
}

/** 视口坐标点一下；先 mouseMoved，悬停态能画出来。假光标跟着走，按下时缩一下。 */
async function clickPoint(point, button = "left") {
  if (!point) return false;
  await moveCursor(point.x, point.y);
  await call("Input.dispatchMouseEvent", { type: "mouseMoved", x: point.x, y: point.y, button: "none" });
  await sleep(120);
  await moveCursor(point.x, point.y, 0.82);
  await call("Input.dispatchMouseEvent", { type: "mousePressed", x: point.x, y: point.y, button, clickCount: 1 });
  await call("Input.dispatchMouseEvent", { type: "mouseReleased", x: point.x, y: point.y, button, clickCount: 1 });
  await moveCursor(point.x, point.y, 1);
  return true;
}

async function hoverPoint(point) {
  if (!point) return;
  await moveCursor(point.x, point.y);
  await call("Input.dispatchMouseEvent", { type: "mouseMoved", x: point.x, y: point.y, button: "none" });
}

/** 元素中心的视口坐标；找不到返回 null。 */
async function centerOf(selector) {
  return evaluate(`(() => {
    const node = document.querySelector(${JSON.stringify(selector)});
    if (!node) return null;
    const box = node.getBoundingClientRect();
    if (box.width === 0 || box.height === 0) return null;
    return { x: box.x + box.width / 2, y: box.y + box.height / 2 };
  })()`);
}

async function waitFor(selector, timeoutMs = 20_000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    const point = await centerOf(selector);
    if (point) return point;
    await sleep(200);
  }
  return null;
}

async function clickSelector(selector, button = "left", timeoutMs = 20_000) {
  const point = await waitFor(selector, timeoutMs);
  if (!point) throw new Error(`element not found: ${selector}`);
  await clickPoint(point, button);
  return point;
}

async function typePrompt(text) {
  const point = await waitFor('[data-testid="composer-input"]');
  if (!point) throw new Error("composer input not found");
  await clickPoint(point);
  await sleep(250);
  await type(text);
  await sleep(250);
  await pressEnter();
}

// ---------------------------------------------------------------- app lifecycle

async function launch() {
  child = spawn(exe, [], {
    env: {
      ...process.env,
      STUDIO_USER_DATA: USER_DATA,
      PI_CODING_AGENT_DIR: AGENT_DIR,
      PI_CONFIG_DIR: CONFIG_DIR,
      STUDIO_E2E_NO_PET: "1",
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
      page = targets.find(
        (target) => target.type === "page" && target.webSocketDebuggerUrl && target.url.includes("localhost"),
      );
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
}

async function quit() {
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
  child = undefined;
  ws = undefined;
  await sleep(2500);
}

// ---------------------------------------------------------------- task helpers

/** 等任务这一轮跑完（用 lastTurn.endedAt 区分新旧轮，发完 prompt 立刻返回上一轮的 completed 不算）。 */
async function waitTurn(taskId, previousEndedAt = null, timeoutMs = 300_000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    const state = await evaluate(
      `window.studio.listTasks().then((tasks) => { const task = tasks.find((t) => t.id === ${JSON.stringify(taskId)}); return { status: task?.lastTurn?.status ?? null, endedAt: task?.lastTurn?.endedAt ?? null }; })`,
    );
    if (state.status !== null && state.status !== "running") {
      if (previousEndedAt === null || state.endedAt !== previousEndedAt) return state.status;
    }
    await sleep(400);
  }
  return "timeout";
}

/** 取当前 lastTurn 的 endedAt（发下一条前记下来）。 */
async function lastEndedAt(taskId) {
  return evaluate(
    `window.studio.listTasks().then((tasks) => { const task = tasks.find((t) => t.id === ${JSON.stringify(taskId)}); return task?.lastTurn?.endedAt ?? null; })`,
  );
}

/** 模型选择器里等一行（按 id 前缀，如 local/deepseek-v4.1-flash）出现。 */
async function waitForModelOption(id, timeoutMs = 30_000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    const found = await evaluate(`Array.from(document.querySelectorAll('[data-testid="model-option"]')).some((node) =>
      (node.textContent ?? "").trim().split("–")[0] === ${JSON.stringify(id)})`);
    if (found) return true;
    await sleep(300);
  }
  return false;
}

/** 等出现一个不在 before 里的任务（界面流程建任务后拿 id）。 */
async function waitForNewTask(before, timeoutMs = 60_000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    const tasks = await evaluate("window.studio.listTasks()");
    const fresh = tasks.find((task) => !before.has(task.id));
    if (fresh) return fresh.id;
    await sleep(400);
  }
  throw new Error("no new task appeared");
}

async function currentTaskId() {
  const selected = await evaluate(`(() => {
    const row = document.querySelector('[data-testid="task-row"][data-selected="true"]') ??
      document.querySelector('[data-testid="task-row"]');
    return row?.getAttribute('data-flip-key') ?? null;
  })()`);
  if (!selected) throw new Error("no selected task");
  return selected;
}

/** 会话区滚动：找页面里最大的一块可滚动区域（主对话区），滚到顶或底。 */
async function scrollTranscript(to) {
  await evaluate(`(() => {
    const scrollers = Array.from(document.querySelectorAll("*")).filter((node) => {
      const style = getComputedStyle(node);
      return /(auto|scroll)/.test(style.overflowY) && node.scrollHeight > node.clientHeight + 50 && node.clientHeight > 300;
    });
    scrollers.sort((a, b) => b.clientHeight - a.clientHeight);
    const scroller = scrollers[0] ?? document.scrollingElement;
    if (!scroller) return false;
    scroller.scrollTop = ${to === "top" ? "0" : "scroller.scrollHeight"};
    return true;
  })()`);
}

// ---------------------------------------------------------------- graph helpers

/** 右键任务行 → 任务菜单 → 会话图；菜单偶尔自己收掉，整段重试。 */
async function openChatGraph(taskId) {
  for (let attempt = 0; attempt < 3; attempt += 1) {
    await pressEscape();
    await sleep(300);
    const row = await centerOf(`[data-testid="task-row"][data-flip-key="${taskId}"]`);
    if (!row) continue;
    await clickPoint(row, "right");
    const entry = await waitFor('[data-testid="task-menu-chat-graph"]', 8_000);
    if (!entry) continue;
    await clickPoint(entry);
    const dialog = await waitFor('[data-testid="chat-graph-dialog"]', 15_000);
    if (dialog) return true;
  }
  throw new Error("chat graph did not open");
}

/** 曲线画出来 → 点曲线选中分支 → 沿曲线扫（刻度在指针靠近时才画）→ 点第 index 个刻度。 */
async function clickGraphTick(index) {
  const dialog = '[data-testid="chat-graph-dialog"]';
  const selected = await evaluate(
    `Boolean(document.querySelector('${dialog} [data-testid="chat-graph-curve"][data-selected]'))`,
  );
  if (!selected) {
    let curvePoints = null;
    const curveDeadline = Date.now() + 30_000;
    while (Date.now() < curveDeadline) {
      curvePoints = await evaluate(`(() => {
        const path = document.querySelector('${dialog} [data-testid="chat-graph-curve"] path');
        if (!path) return null;
        const ctm = path.getScreenCTM();
        const total = path.getTotalLength();
        if (total <= 0) return null;
        const points = [];
        for (let i = 0; i <= 40; i += 1) {
          const point = path.getPointAtLength((total * i) / 40).matrixTransform(ctm);
          points.push({ x: point.x, y: point.y });
        }
        return points;
      })()`);
      if (curvePoints !== null) break;
      await sleep(300);
    }
    if (!curvePoints) throw new Error("no graph curve");
    await clickPoint(curvePoints[0]);
    await sleep(400);
  }
  const scanPoints = await evaluate(`(() => {
    const path = document.querySelector('${dialog} [data-testid="chat-graph-curve"] path');
    if (!path) return [];
    const ctm = path.getScreenCTM();
    const total = path.getTotalLength();
    const points = [];
    for (let i = 0; i <= 40; i += 1) {
      const point = path.getPointAtLength((total * i) / 40).matrixTransform(ctm);
      points.push({ x: point.x, y: point.y });
    }
    return points;
  })()`);
  let ticks = [];
  for (const point of scanPoints) {
    await hoverPoint(point);
    ticks = await evaluate(`(() => {
      const nodes = Array.from(document.querySelectorAll('${dialog} [data-testid="chat-graph-tick"]'));
      return nodes.map((node) => {
        const box = node.getBoundingClientRect();
        return { x: box.x + box.width / 2, y: box.y + box.height / 2 };
      });
    })()`);
    if (ticks.length > index) break;
  }
  const tickPoint = ticks[index];
  if (!tickPoint) throw new Error(`no graph tick at index ${index} (have ${ticks.length})`);
  await clickPoint(tickPoint);
  await sleep(700);
}

/** 删掉当前选中之外的那个任务行（会话图录完之后调用——删任务会经 omp `/delete` 删掉会话文件）。 */
async function deleteOtherTask() {
  for (let attempt = 0; attempt < 3; attempt += 1) {
    await pressEscape();
    await sleep(300);
    const row = await evaluate(`(() => {
      const rows = Array.from(document.querySelectorAll('[data-testid="task-row"]'));
      const other = rows.find((node) => node.getAttribute("data-selected") !== "true");
      if (!other) return null;
      const box = other.getBoundingClientRect();
      return { x: box.x + box.width / 2, y: box.y + box.height / 2 };
    })()`);
    if (!row) {
      console.log("[demo] only one task row; nothing to delete");
      return false;
    }
    await clickPoint(row, "right");
    const entry = await waitFor('[data-testid="task-menu-delete"]', 8_000);
    if (!entry) continue;
    await clickPoint(entry);
    const confirm = await waitFor('[data-testid="delete-session-dialog-confirm"]', 8_000);
    if (!confirm) continue;
    await clickPoint(confirm);
    const deadline = Date.now() + 20_000;
    while (Date.now() < deadline) {
      const count = await evaluate(`document.querySelectorAll('[data-testid="task-row"]').length`);
      if (count <= 1) {
        console.log(`[demo] second task deleted (rows=${count})`);
        return true;
      }
      await sleep(400);
    }
  }
  console.log("[demo] WARN: could not delete the second task");
  await pressEscape();
  return false;
}

// ---------------------------------------------------------------- seed phase

const PROJECT_FILES = {
  "package.json": `{
  "name": "task-board",
  "version": "0.1.0",
  "private": true,
  "type": "module",
  "scripts": { "test": "node --test test/*.test.ts", "start": "node src/index.ts" },
  "devDependencies": { "typescript": "^5.6.0" }
}
`,
  "README.md": `# task-board

一个极简的任务看板：任务放在内存里，按状态分列渲染成文本；逻辑集中在 \`src/store.ts\`，\`src/board.ts\` 只负责排版。

## 用法

\`\`\`bash
npm test      # 跑单元测试
npm start     # 打印当前看板
\`\`\`
`,
  "src/store.ts": `export type Task = {
  id: number;
  title: string;
  status: "todo" | "doing" | "done";
  createdAt: string;
};

export class TaskStore {
  #tasks: Task[] = [];
  #nextId = 1;

  add(title: string): Task {
    const task: Task = {
      id: this.#nextId++,
      title,
      status: "todo",
      createdAt: new Date().toISOString(),
    };
    this.#tasks.push(task);
    return task;
  }

  move(id: number, status: Task["status"]): Task {
    const task = this.#find(id);
    task.status = status;
    return task;
  }

  remove(id: number): boolean {
    const at = this.#tasks.findIndex((task) => task.id === id);
    if (at < 0) return false;
    this.#tasks.splice(at, 1);
    return true;
  }

  byStatus(status: Task["status"]): Task[] {
    return this.#tasks.filter((task) => task.status === status);
  }

  all(): readonly Task[] {
    return this.#tasks;
  }

  #find(id: number): Task {
    const task = this.#tasks.find((candidate) => candidate.id === id);
    if (!task) throw new Error(\`no task \${id}\`);
    return task;
  }
}
`,
  "src/board.ts": `import type { Task, TaskStore } from "./store.ts";

const COLUMNS: Array<[Task["status"], string]> = [
  ["todo", "待办"],
  ["doing", "进行中"],
  ["done", "完成"],
];

export function renderBoard(store: TaskStore): string {
  return COLUMNS.map(([status, title]) => {
    const lines = store.byStatus(status).map((task) => \`  #\${task.id} \${task.title}\`);
    return \`\${title} (\${lines.length})\\n\${lines.join("\\n")}\`;
  }).join("\\n\\n");
}
`,
  "src/index.ts": `import { TaskStore } from "./store.ts";
import { renderBoard } from "./board.ts";

const store = new TaskStore();
store.add("整理需求");
store.add("实现看板");
store.add("补测试");
store.move(2, "doing");

console.log(renderBoard(store));
`,
  "test/store.test.ts": `import assert from "node:assert/strict";
import test from "node:test";
import { TaskStore } from "../src/store.ts";

test("add assigns increasing ids and starts in todo", () => {
  const store = new TaskStore();
  const first = store.add("a");
  const second = store.add("b");
  assert.equal(first.id, 1);
  assert.equal(second.id, 2);
  assert.equal(first.status, "todo");
});

test("move and remove update the board", () => {
  const store = new TaskStore();
  const task = store.add("a");
  store.move(task.id, "done");
  assert.equal(store.byStatus("done").length, 1);
  assert.equal(store.remove(task.id), true);
  assert.equal(store.all().length, 0);
});
`,
};

async function phaseSeed() {
  if (!fs.existsSync(exe)) throw new Error(`missing binary: ${exe}`);
  // 清掉上一轮：profile、config dir（~ 下的 omp-studio-demo）。
  fs.rmSync(DEMO_ROOT, { recursive: true, force: true });
  fs.rmSync(path.join(os.homedir(), CONFIG_DIR), { recursive: true, force: true });
  fs.mkdirSync(USER_DATA, { recursive: true });
  fs.mkdirSync(AGENT_DIR, { recursive: true });
  const realModels = path.join(os.homedir(), ".omp/agent/models.yml");
  if (!fs.existsSync(realModels)) throw new Error(`no models.yml at ${realModels}`);
  fs.copyFileSync(realModels, path.join(AGENT_DIR, "models.yml"));
  // omp-dynamic-workflows 的触发设置写死在 ~/.omp/workflows/settings.json（不看 PI_CONFIG_DIR），
  // 演示需要 keywordTriggerEnabled: true：先备份用户真实设置，encode 阶段再还原。
  const realSettings = path.join(os.homedir(), ".omp/workflows/settings.json");
  if (fs.existsSync(realSettings)) {
    fs.copyFileSync(realSettings, path.join(DEMO_ROOT, "settings-backup.json"));
    console.log("[demo] backed up ~/.omp/workflows/settings.json");
  } else {
    fs.writeFileSync(path.join(DEMO_ROOT, "settings-backup.json"), "");
    console.log("[demo] no real workflow settings; will remove the file after");
  }
  console.log("[demo] profile ready");

  await launch();
  try {
    // 演示项目写进默认 chats 目录（渲染进程没有"按路径加项目"的命令，addProject 会弹系统对话框）。
    const projectPath = await evaluate(`(async () => (await window.studio.ensureChatsProject()).path)()`);
    for (const [rel, text] of Object.entries(PROJECT_FILES)) {
      const file = path.join(projectPath, rel);
      fs.mkdirSync(path.dirname(file), { recursive: true });
      fs.writeFileSync(file, text);
    }
    console.log(`[demo] project files in ${projectPath}`);

    // 任务走界面流程建（IPC 建的没有标签行；渲染进程的 store 只跟自己的动作和事件走）：
    // 草稿里先把模型换成 DeepSeek（和手动一样双击应用），再打字回车。
    const before = new Set((await evaluate("window.studio.listTasks()")).map((task) => task.id));
    await clickSelector('[data-testid="model-chip"]');
    const option = await waitForModelOption(MODEL_ID);
    if (option) {
      await evaluate(`(() => {
        const row = Array.from(document.querySelectorAll('[data-testid="model-option"]')).find(
          (node) => (node.textContent ?? "").trim().split("–")[0] === ${JSON.stringify(MODEL_ID)},
        );
        if (!row) return false;
        row.click();
        row.dispatchEvent(new MouseEvent("dblclick", { bubbles: true }));
        return true;
      })()`);
      await sleep(800);
    } else {
      const seen = await evaluate(
        `Array.from(document.querySelectorAll('[data-testid="model-option"]')).map((node) => node.textContent?.trim()).slice(0, 8)`,
      );
      console.log(`[demo] WARN: ${MODEL_ID} not in the picker; options: ${JSON.stringify(seen)}`);
    }
    await pressEscape();
    await sleep(500);

    // 第一轮：读项目、一句话介绍（工具卡片 + 短回答）。
    await typePrompt("先读一下这个项目，用一句话介绍它是做什么的");
    const taskId = await waitForNewTask(before);
    console.log(`[demo] task ${taskId}`);
    const first = await waitTurn(taskId);
    console.log(`[demo] turn 1: ${first}`);
    await sleep(1000);

    // 第二轮：改代码（diff 卡片）。
    const beforeTurn2 = await lastEndedAt(taskId);
    await typePrompt("给 store.ts 的 Task 加上 done 布尔字段，保持现有函数行为一致");
    const second = await waitTurn(taskId, beforeTurn2);
    console.log(`[demo] turn 2: ${second}`);
    await sleep(1000);

    // 编辑工具异常会弹"等你确认"：批准掉，让任务回到空闲（不然录制时输入框是拒绝模式）。
    for (let attempt = 0; attempt < 3; attempt += 1) {
      const approved = await clearGate();
      if (!approved) break;
      const settled = await waitTurn(taskId, await lastEndedAt(taskId), 300_000);
      console.log(`[demo] after gate ${attempt + 1}: ${settled}`);
      await sleep(800);
    }

    // 会话图：找"用户消息"刻度（卡片带 chat-graph-fork-before），在最后一个上分叉（图里就有两条分支）。
    await openChatGraph(taskId);
    await sleep(600);
    let userTick = -1;
    for (let index = 0; index < 6; index += 1) {
      try {
        await clickGraphTick(index);
      } catch {
        break;
      }
      const hasFork = await evaluate(
        `Boolean(document.querySelector('[data-testid="chat-graph-dialog"] [data-testid="chat-graph-fork-before"]'))`,
      );
      if (hasFork) userTick = index;
    }
    let forked = false;
    if (userTick >= 0) {
      await clickGraphTick(userTick);
      await sleep(400);
      forked = await evaluate(`(() => {
        const button = document.querySelector('[data-testid="chat-graph-dialog"] [data-testid="chat-graph-fork-before"]');
        if (!button) return false;
        button.click();
        return true;
      })()`);
    } else {
      console.log("[demo] WARN: no user tick in the graph; skipping the fork");
    }
    console.log(`[demo] fork clicked: ${forked} (tick ${userTick})`);
    await sleep(8000);
    await pressEscape();
    await sleep(800);

    // Dynamic Workflow：打开开关（部署插件），keyword 触发词 workflow / 工作流。
    await evaluate(`window.studio.setDynamicWorkflowEnabled(true)`);
    await sleep(1200);
    const settings = await evaluate(`window.studio.saveWorkflowSettings(${JSON.stringify(taskId)}, {
      enabled: true,
      mode: "keyword",
      words: ["workflow", "工作流"],
    })`);
    console.log(`[demo] workflow settings: ${JSON.stringify(settings)}`);
    await sleep(1500);
    const tasks = await evaluate("window.studio.listTasks()");
    console.log(`[demo] tasks after seed: ${tasks.map((task) => task.id).join(", ")}`);
  } finally {
    await quit();
  }
}

// ---------------------------------------------------------------- record phase

function mark(name) {
  if (!capture) return;
  capture.marks.push({ name, frame: capture.frames.length, at: Date.now() - capture.startedAt });
  console.log(`[demo] mark ${name} @ frame ${capture.frames.length}`);
}

function startCapture() {
  capture = { frames: [], marks: [], startedAt: Date.now(), stopped: false };
  const session = capture;
  return (async () => {
    while (!session.stopped) {
      const at = Date.now() - session.startedAt;
      try {
        const shot = await call("Page.captureScreenshot", { format: "jpeg", quality: 85 });
        if (session.stopped) break;
        const file = `frame-${String(session.frames.length + 1).padStart(5, "0")}.jpg`;
        fs.writeFileSync(path.join(FRAMES, file), Buffer.from(shot.data, "base64"));
        session.frames.push({ at, file });
      } catch {
        // 截图偶发失败：跳过这一帧
      }
    }
  })();
}

async function stopCapture() {
  capture.stopped = true;
  await sleep(500);
  const timeline = {
    exe,
    startedAt: capture.startedAt,
    frames: capture.frames.map(({ at, file }) => ({ at, file })),
    marks: capture.marks,
  };
  fs.writeFileSync(TIMELINE, JSON.stringify(timeline, null, 2));
  console.log(`[demo] captured ${capture.frames.length} frames -> ${FRAMES}`);
  console.log(`[demo] marks: ${capture.marks.map((m) => `${m.name}@${m.frame}`).join(", ")}`);
  capture = null;
}

async function phaseRecord() {
  if (!fs.existsSync(exe)) throw new Error(`missing binary: ${exe}`);
  fs.rmSync(FRAMES, { recursive: true, force: true });
  fs.mkdirSync(FRAMES, { recursive: true });
  await launch();
  try {
    // 恢复上次打开的任务：等界面稳下来，先把可能挂着的"等你确认"批掉。
    await sleep(4000);
    await clearGate();
    await sleep(1500);
    await installCursor();
    const captureLoop = startCapture();
    const director = (async () => {
      // 1) 会话图：右键会话 → 会话图 → 点分支曲线 → 点刻度 → 卡片三个动作。
      mark("gif:graph:start");
      await openChatGraph(await currentTaskId());
      await sleep(1500);
      await clickGraphTick(0);
      await sleep(2200);
      const card = await waitFor('[data-testid="chat-graph-card"]', 10_000);
      if (card) {
        await hoverPoint(card);
        await sleep(1200);
        const fork = await centerOf('[data-testid="chat-graph-fork-before"]');
        await hoverPoint(fork);
        await sleep(1500);
      }
      mark("gif:graph:end");
      await pressEscape();
      await sleep(600);

      // 2) 图录完了：删掉分叉出来的父任务（删任务会删会话文件，所以放到图之后），侧栏只留一个任务。
      await deleteOtherTask();
      await sleep(1200);

      // 3) 会话开头：滚到顶再滑回底，展示已有的两轮 + 工具卡片。
      mark("gif:hero:start");
      await scrollTranscript("top");
      await sleep(1800);
      await scrollTranscript("bottom");
      await sleep(2200);

      // 4) 真发一条（不用工具、答得快）：把刚才的改动总结成提交信息（流式回答）。
      const heroTask = await currentTaskId();
      const heroPrevious = await lastEndedAt(heroTask);
      await typePrompt("把刚才的改动总结成一条 git 提交信息");
      await sleep(6000); // 流式回答的开头
      mark("gif:hero:cut");
      await waitTurn(heroTask, heroPrevious, 60_000);
      await sleep(400);
      mark("gif:hero:resume");
      await sleep(1600);

      // 5) 模型选择器：点胶囊、悬停一行、Esc 收起。
      await clickSelector('[data-testid="model-chip"]');
      await sleep(1500);
      const option = await waitFor('[data-testid="model-option"]', 10_000);
      await hoverPoint(option);
      await sleep(1500);
      await pressEscape();
      await sleep(900);

      // 6) 侧栏 + 标签清单：悬停任务行，点开"打开的标签"，再收起。
      const row = await waitFor('[data-testid="task-row"]');
      await hoverPoint(row);
      await sleep(900);
      await clickSelector('[data-testid="topbar-tabs-menu"]');
      await sleep(1600);
      await pressEscape();
      await sleep(900);
      mark("gif:hero:end");

      // 7) Workflow：打开面板，用 /workflows run 直接下令（插件里这条命令会强制模型调 workflow 工具，
      // 比 keyword 触发稳：keyword 只是"授权"，模型可能自己跑 bash 不调工具）。
      mark("gif:workflow:start");
      await clickSelector('[data-testid="topbar-workflows"]');
      await sleep(1800);
      await clearGate();
      await typePrompt("/workflows run 用 multi_perspective_analysis 分析一下这个项目的架构");
      // 斜杠守卫对不认识的命令会先拦一次：文本还留在输入框里就再回车一次。
      await sleep(500);
      const held = await evaluate(`(() => {
        const input = document.querySelector('[data-testid="composer-input"]');
        return Boolean(input && (input.value ?? "").trim().startsWith("/workflows"));
      })()`);
      if (held) {
        console.log("[demo] slash guard held the command; sending again");
        await pressEnter();
      }
      await sleep(4000);
      mark("gif:workflow:cut");
      // 运行起来：等面板里出现 run（模型决定调 workflow 工具 + 运行注册），最多 120s；出现后再录 14s。
      const runDeadline = Date.now() + 120_000;
      let runVisible = false;
      while (Date.now() < runDeadline) {
        runVisible = await evaluate(`(() => {
          const panel = document.querySelector('[data-testid="workflows-panel"]');
          if (!panel) return false;
          return panel.querySelector('[data-testid="workflows-empty"]') === null;
        })()`);
        if (runVisible) break;
        await sleep(1500);
      }
      console.log(`[demo] workflow run visible: ${runVisible}`);
      mark("gif:workflow:resume");
      await sleep(14_000);
      mark("gif:workflow:end");
      await pressEscape();
      await sleep(1000);
    })();
    await director;
    await stopCapture();
    await captureLoop;
  } finally {
    await quit();
  }
}

// ---------------------------------------------------------------- probe phase (调试用)

async function phaseProbe() {
  await launch();
  try {
    await sleep(4000);
    const taskId = await currentTaskId();
    console.log(`[demo] probe task ${taskId}`);
    await openChatGraph(taskId);
    await sleep(1500);
    const before = await evaluate(`(() => {
      const dialog = document.querySelector('[data-testid="chat-graph-dialog"]');
      return {
        curves: dialog?.querySelectorAll('[data-testid="chat-graph-curve"]').length ?? -1,
        selected: Boolean(dialog?.querySelector('[data-testid="chat-graph-curve"][data-selected]')),
        ticks: dialog?.querySelectorAll('[data-testid="chat-graph-tick"]').length ?? -1,
      };
    })()`);
    console.log(`[demo] probe before ${JSON.stringify(before)}`);
    await clickGraphTick(1);
    const after = await evaluate(`(() => {
      const dialog = document.querySelector('[data-testid="chat-graph-dialog"]');
      return {
        selected: Boolean(dialog?.querySelector('[data-testid="chat-graph-curve"][data-selected]')),
        ticks: dialog?.querySelectorAll('[data-testid="chat-graph-tick"]').length ?? -1,
        cardAnchor: Boolean(dialog?.querySelector('[data-testid="chat-graph-card-anchor"]')),
        card: Boolean(dialog?.querySelector('[data-testid="chat-graph-card"]')),
        forkBefore: Boolean(dialog?.querySelector('[data-testid="chat-graph-fork-before"]')),
        forkAfter: Boolean(dialog?.querySelector('[data-testid="chat-graph-fork-after"]')),
      };
    })()`);
    console.log(`[demo] probe after ${JSON.stringify(after)}`);
    const shot = await call("Page.captureScreenshot", { format: "png" });
    fs.writeFileSync(path.join(DEMO_ROOT, "probe-graph.png"), Buffer.from(shot.data, "base64"));
  } finally {
    await quit();
  }
}

// ---------------------------------------------------------------- encode phase

function ffmpegPath() {
  if (process.env.FFMPEG) return process.env.FFMPEG;
  const found = spawnSync(process.platform === "win32" ? "where" : "which", ["ffmpeg"], { encoding: "utf8" });
  const first = found.stdout?.split(/\r?\n/).find((line) => line.trim());
  if (found.status === 0 && first) return first.trim();
  throw new Error("ffmpeg not found; set FFMPEG to ffmpeg.exe");
}

function sceneRanges(timeline, name) {
  const at = (suffix) => timeline.marks.find((m) => m.name === `gif:${name}:${suffix}`);
  const start = at("start");
  const end = at("end");
  if (!start || !end) throw new Error(`no marks for ${name}`);
  const cut = at("cut");
  const resume = at("resume");
  const spans = cut && resume ? [[start.frame, cut.frame], [resume.frame, end.frame]] : [[start.frame, end.frame]];
  return spans
    .map(([from, to]) => timeline.frames.slice(from, to + 1))
    .filter((frames) => frames.length > 1);
}

function concatList(ranges, listPath) {
  const lines = [];
  for (const frames of ranges) {
    for (let i = 0; i < frames.length; i += 1) {
      const current = frames[i];
      const next = frames[i + 1] ?? { at: current.at + 80 };
      const duration = Math.max(0.02, Math.min(0.5, (next.at - current.at) / 1000));
      lines.push(`file '${path.join(FRAMES, current.file).replace(/\\/g, "/")}'`);
      lines.push(`duration ${duration.toFixed(3)}`);
    }
    lines.push(`file '${path.join(FRAMES, frames[frames.length - 1].file).replace(/\\/g, "/")}'`);
  }
  fs.writeFileSync(listPath, lines.join("\n"));
}

function run(command, commandArgs) {
  const result = spawnSync(command, commandArgs, { stdio: ["ignore", "pipe", "pipe"] });
  if (result.status !== 0) {
    throw new Error(`${command} failed:\n${result.stderr?.toString().slice(-2000)}`);
  }
}

/** 演示里的等待段压快一点（hero / workflow 各带一个 1.2-1.4 倍速）。 */
const SCENE_SPEED = { hero: 1.3, workflow: 1.25, graph: 1 };

async function phaseEncode() {
  const ffmpeg = ffmpegPath();
  const timeline = JSON.parse(fs.readFileSync(TIMELINE, "utf8"));
  fs.mkdirSync(OUT_DIR, { recursive: true });
  for (const name of ["hero", "workflow", "graph"]) {
    const ranges = sceneRanges(timeline, name);
    const listPath = path.join(DEMO_ROOT, `${name}.txt`);
    concatList(ranges, listPath);
    const palette = path.join(DEMO_ROOT, `${name}-palette.png`);
    const out = path.join(OUT_DIR, `${name}.gif`);
    const speed = SCENE_SPEED[name] ?? 1;
    const pre = speed === 1 ? "" : `setpts=PTS/${speed},`;
    run(ffmpeg, [
      "-y",
      "-f",
      "concat",
      "-safe",
      "0",
      "-i",
      listPath,
      "-vf",
      `${pre}fps=12,scale=960:-1:flags=lanczos,palettegen=stats_mode=diff:max_colors=200`,
      palette,
    ]);
    run(ffmpeg, [
      "-y",
      "-f",
      "concat",
      "-safe",
      "0",
      "-i",
      listPath,
      "-i",
      palette,
      "-lavfi",
      `${pre}fps=12,scale=960:-1:flags=lanczos[x];[x][1:v]paletteuse=dither=bayer:bayer_scale=2:diff_mode=rectangle`,
      "-loop",
      "0",
      out,
    ]);
    const size = fs.statSync(out).size;
    const frames = ranges.reduce((total, frames) => total + frames.length, 0);
    console.log(
      `[demo] ${path.relative(repoRoot, out)}  ${frames} frames  ${(size / 1048576).toFixed(2)} MB  speed=${speed}`,
    );
  }
  // 还原用户真实的 workflow 设置（seed 前备份的）。
  const backup = path.join(DEMO_ROOT, "settings-backup.json");
  const realSettings = path.join(os.homedir(), ".omp/workflows/settings.json");
  if (fs.existsSync(backup)) {
    const text = fs.readFileSync(backup, "utf8");
    if (text.trim().length > 0) {
      fs.mkdirSync(path.dirname(realSettings), { recursive: true });
      fs.writeFileSync(realSettings, text);
      console.log("[demo] restored ~/.omp/workflows/settings.json");
    } else if (fs.existsSync(realSettings)) {
      fs.rmSync(realSettings, { force: true });
      console.log("[demo] removed the workflow settings file we created");
    }
  }
}

// ---------------------------------------------------------------- main

try {
  if (phase === "seed" || phase === "all") await phaseSeed();
  if (phase === "probe") await phaseProbe();
  if (phase === "record" || phase === "all") await phaseRecord();
  if (phase === "encode" || phase === "all") await phaseEncode();
  console.log("[demo] done");
} catch (error) {
  console.error(`[demo] error: ${error.message}`);
  process.exitCode = 1;
  try {
    await quit();
  } catch {
    // ignore
  }
}
