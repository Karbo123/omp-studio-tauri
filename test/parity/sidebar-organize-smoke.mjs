#!/usr/bin/env node
// 侧栏整理 / 多选真实界面验收（隔离 userData / agent 目录，合成 omp 会话文件，不发模型请求）。
// 覆盖：路径视图（默认文件夹固定第一、文件夹整体拖拽排序、分叉嵌套 / 展平）、语义文件夹树（新建 / 子文件夹 / 重命名 / 删除 / 归属 / 计数 / 跨文件夹拖拽 / 文件夹整体拖拽排序与改父级）、
// 标签编辑 / 标签视图筛选 / 删最后一个标签清字典、最近视图、多选（Ctrl 切换 / Shift 范围 / 圆圈 / 批量菜单 / 确认框 / 归档撤销）、
// 归档视图、重启后外壳状态与整理元数据持久化。
//
// 用法：node test/parity/sidebar-organize-smoke.mjs [--exe <path>] [--keep]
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
    : path.join(repoRoot, "src-tauri/target/release/omp-studio.exe");
if (!fs.existsSync(exe)) {
  console.error(`[smoke] missing binary: ${exe}（先 npm run tauri:build -- --no-bundle）`);
  process.exit(2);
}

const USER_DATA = fs.mkdtempSync(path.join(os.tmpdir(), "omp-studio-sidebar-smoke-user-"));
const AGENT_DIR = fs.mkdtempSync(path.join(os.tmpdir(), "omp-studio-sidebar-smoke-agent-"));
const CHATS_DIR = path.join(USER_DATA, "chats");
const OTHER_DIR = path.join(fs.mkdtempSync(path.join(os.tmpdir(), "omp-studio-sidebar-smoke-proj-")), "other-project");
const PATH_DRAG_DIR = path.join(path.dirname(OTHER_DIR), "path-drag-folder");
const SCREEN_DIR = path.join(USER_DATA, "screens");
fs.mkdirSync(CHATS_DIR, { recursive: true });
fs.mkdirSync(OTHER_DIR, { recursive: true });
fs.mkdirSync(PATH_DRAG_DIR, { recursive: true });
fs.mkdirSync(SCREEN_DIR, { recursive: true });

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
let PORT = 9500 + Math.floor(Math.random() * 300);
const MINUTE = 60_000;
const NOW = Date.now();

function sessionFile({ id, title, cwd, parent = null, at }) {
  const lines = [
    JSON.stringify({ type: "title", v: 1, title }),
    JSON.stringify({
      type: "session",
      version: 3,
      id,
      timestamp: new Date(at).toISOString(),
      cwd,
      ...(parent === null ? {} : { parentSession: parent }),
    }),
    JSON.stringify({
      type: "message",
      id: `${id}-u`,
      parentId: null,
      message: { role: "user", content: [{ type: "text", text: title }] },
    }),
    JSON.stringify({
      type: "message",
      id: `${id}-a`,
      parentId: `${id}-u`,
      message: {
        role: "assistant",
        content: [{ type: "text", text: "ok" }],
        stopReason: "stop",
      },
    }),
  ];
  return `${lines.join("\n")}\n`;
}

// 合成会话：默认文件夹里 Alpha + 分叉 Beta、Delta；其它文件夹里 Gamma。mtime 决定最近排序。
const bucket = path.join(AGENT_DIR, "sessions", "2026-12");
fs.mkdirSync(bucket, { recursive: true });
const sessions = [
  { id: "sess-alpha", title: "Alpha task session", cwd: CHATS_DIR, parent: null, at: NOW - 4 * MINUTE },
  { id: "sess-beta", title: "Beta child session", cwd: CHATS_DIR, parent: "sess-alpha", at: NOW - 2 * MINUTE },
  { id: "sess-gamma", title: "Gamma other folder", cwd: OTHER_DIR, parent: null, at: NOW - 3 * MINUTE },
  { id: "sess-delta", title: "Delta newest", cwd: CHATS_DIR, parent: null, at: NOW - 1 * MINUTE },
];
for (const s of sessions) {
  const file = path.join(bucket, `${s.id}.jsonl`);
  fs.writeFileSync(file, sessionFile(s));
  fs.utimesSync(file, new Date(s.at), new Date(s.at));
}

function killTree(pid) {
  if (process.platform === "win32") spawnSync("taskkill", ["/PID", String(pid), "/T", "/F"]);
  else {
    try {
      process.kill(-pid, "SIGKILL");
    } catch {
      process.kill(pid, "SIGKILL");
    }
  }
}

let child;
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
      const response = await fetch(`http://127.0.0.1:${PORT}/json/list`);
      const targets = await response.json();
      page = targets.find((target) => target.type === "page" && target.webSocketDebuggerUrl);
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
  child.on("exit", (code) => {
    if (code !== null && code !== 0) console.error(`[smoke] app exited with ${code}`);
  });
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

async function screenshot(name) {
  const shot = await send("Page.captureScreenshot", { format: "png" });
  const file = path.join(SCREEN_DIR, `${name}.png`);
  fs.writeFileSync(file, Buffer.from(shot.data, "base64"));
  console.log(`  shot: ${file}`);
}

async function waitFor(condition, label, timeout = 15_000) {
  const deadline = Date.now() + timeout;
  let last;
  while (Date.now() < deadline) {
    try {
      last = await evaluate(condition);
      if (last) return;
    } catch (error) {
      last = error.message;
    }
    await sleep(120);
  }
  throw new Error(`timeout waiting for ${label} (last=${JSON.stringify(last)})`);
}

const failures = [];
function check(ok, message, detail) {
  if (ok) {
    console.log(`  ok: ${message}`);
    return;
  }
  failures.push(message);
  console.error(`  FAIL: ${message}${detail === undefined ? "" : ` (${JSON.stringify(detail)})`}`);
}

const rowSelector = '[data-testid="sidebar-session"], [data-testid="task-row"]';
const rowMatches = (title) =>
  `[...document.querySelectorAll(${JSON.stringify(rowSelector)})].filter(r => r.textContent.includes(${JSON.stringify(title)}))`;

async function clickRow(title, mods = {}) {
  return run(`
    const rows = ${rowMatches(title)};
    const row = rows[0];
    if (!row) return false;
    const btn = row.querySelector('.sb-row-main');
    if (!btn) return false;
    btn.dispatchEvent(new MouseEvent('click', {
      bubbles: true, cancelable: true, view: window, detail: 1,
      ctrlKey: ${Boolean(mods.ctrl)}, metaKey: false, shiftKey: ${Boolean(mods.shift)},
    }));
    return true;
  `);
}

async function clickRowIndex(index, mods = {}) {
  return run(`
    const rows = [...document.querySelectorAll(${JSON.stringify(rowSelector)})];
    const row = rows[${index}];
    if (!row) return false;
    const btn = row.querySelector('.sb-row-main');
    if (!btn) return false;
    btn.dispatchEvent(new MouseEvent('click', {
      bubbles: true, cancelable: true, view: window, detail: 1,
      ctrlKey: ${Boolean(mods.ctrl)}, metaKey: false, shiftKey: ${Boolean(mods.shift)},
    }));
    return true;
  `);
}

async function contextRow(title) {
  return run(`
    const row = ${rowMatches(title)}[0];
    if (!row) return false;
    row.dispatchEvent(new MouseEvent('contextmenu', {
      bubbles: true, cancelable: true, view: window, clientX: 160, clientY: 160,
    }));
    return true;
  `);
}

async function click(selector) {
  return run(`
    const el = document.querySelector(${JSON.stringify(selector)});
    if (!el) return false;
    el.click();
    return true;
  `);
}

async function clickButtonByText(selector, text) {
  return run(`
    const el = [...document.querySelectorAll(${JSON.stringify(selector)})]
      .find(candidate => candidate.textContent.trim() === ${JSON.stringify(text)});
    if (!el) return false;
    el.click();
    return true;
  `);
}

async function setInput(selector, value) {
  return run(`
    const el = document.querySelector(${JSON.stringify(selector)});
    if (!el) return false;
    el.focus();
    const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set;
    setter.call(el, ${JSON.stringify(value)});
    el.dispatchEvent(new Event('input', { bubbles: true }));
    return true;
  `);
}

async function pressKey(selector, key) {
  return run(`
    const el = document.querySelector(${JSON.stringify(selector)});
    if (!el) return false;
    el.dispatchEvent(new KeyboardEvent('keydown', { key: ${JSON.stringify(key)}, bubbles: true, cancelable: true }));
    return true;
  `);
}

async function mouseDrag(from, to, inspect, steps = 6) {
  await send("Input.dispatchMouseEvent", { type: "mouseMoved", x: from.x, y: from.y });
  await send("Input.dispatchMouseEvent", {
    type: "mousePressed",
    x: from.x,
    y: from.y,
    button: "left",
    buttons: 1,
    clickCount: 1,
  });
  for (let step = 1; step <= steps; step += 1) {
    const ratio = step / steps;
    await send("Input.dispatchMouseEvent", {
      type: "mouseMoved",
      x: from.x + (to.x - from.x) * ratio,
      y: from.y + (to.y - from.y) * ratio,
      button: "left",
      buttons: 1,
    });
    await sleep(35);
  }
  const middle = inspect === undefined ? undefined : await inspect();
  await send("Input.dispatchMouseEvent", {
    type: "mouseReleased",
    x: to.x,
    y: to.y,
    button: "left",
    buttons: 0,
    clickCount: 1,
  });
  await sleep(80);
  return middle;
}

async function openView(view) {
  await click('[data-testid="sidebar-view-toggle"]');
  await waitFor(`document.querySelector('[data-testid="sidebar-view-menu"]') !== null`, "view menu");
  await click(`[data-testid="sidebar-view-${view}"]`);
  await waitFor(`document.querySelector('[data-testid="sidebar-view-menu"]') === null`, "view menu closed");
  await sleep(80);
}

async function organize() {
  return evaluate("window.studio.getSidebarOrganize()");
}

try {
  console.log(`[smoke] launching ${exe}`);
  await launchApp();
  console.log("[smoke] renderer ready");

  await waitFor(`document.querySelector('[data-testid="sidebar-history-head"]') !== null`, "sidebar head");
  await waitFor(`${rowMatches("Alpha task session")}.length === 1 && ${rowMatches("Delta newest")}.length === 1`, "seeded sessions");

  // ───── 1. 路径视图：默认文件夹固定第一 / 其它文件夹可拖 / 分叉 / 展平 ─────
  const pathInitial = await run(`
    const folders = [...document.querySelectorAll('[data-testid="sidebar-folder"]')];
    const first = folders[0];
    const def = first?.querySelector('.sb-group-head');
    const other = folders.find(f => !f.hasAttribute('data-default'));
    return {
      firstIsDefault: first?.getAttribute('data-default') === 'true',
      defaultDraggable: def ? getComputedStyle(def).cursor === 'grab' : false,
      otherDraggable: other?.hasAttribute('data-folder-key') ?? false,
      defaultLabelEmpty: !first?.querySelector('.sb-group-empty'),
      rows: document.querySelectorAll(${JSON.stringify(rowSelector)}).length,
      alphaDepth: ${rowMatches("Beta child session")}[0]?.getAttribute('data-depth') ?? null,
      forkToggle: ${rowMatches("Alpha task session")}[0]?.querySelector('[data-testid="sidebar-fork-toggle"]') !== null,
    };
  `);
  check(pathInitial.firstIsDefault, "路径视图默认文件夹排第一并标记 data-default", pathInitial);
  check(pathInitial.defaultDraggable === false, "默认文件夹不可拖动", pathInitial);
  check(pathInitial.otherDraggable === true, "其它文件夹带 pointer 拖拽标识", pathInitial);
  check(pathInitial.alphaDepth === "1", "默认分叉子会话缩进一层", pathInitial.alphaDepth);
  check(pathInitial.forkToggle, "原会话行有收起 / 展开分叉箭头");
  const shell0 = await evaluate("window.studio.getShellState()");
  const defaultKey = CHATS_DIR.replace(/\\/g, "/").replace(/\/+$/, "").toLowerCase();
  check(shell0.folderOrder.every((k) => k !== defaultKey), "默认文件夹不写进 folderOrder", shell0.folderOrder);
  check(shell0.sidebarView === "path" && shell0.sidebarFlatten === false, "默认视图 path、展平关闭", shell0);

  // 刷新按钮：位于视图下拉和展平之间，点击立刻拉取运行期间新增 / 删除的会话；失效会话行恢复失败后自动移除。
  const refreshControl = await run(`
    const view = document.querySelector('[data-testid="sidebar-view-toggle"]');
    const refresh = document.querySelector('[data-testid="sidebar-refresh"]');
    const flatten = document.querySelector('[data-testid="sidebar-flatten"]');
    if (!view || !refresh || !flatten) return null;
    return {
      between:
        Boolean(view.compareDocumentPosition(refresh) & Node.DOCUMENT_POSITION_FOLLOWING) &&
        Boolean(refresh.compareDocumentPosition(flatten) & Node.DOCUMENT_POSITION_FOLLOWING),
      hasIcon: refresh.querySelector('svg') !== null,
      label: refresh.getAttribute('aria-label') ?? '',
      title: refresh.getAttribute('title') ?? '',
    };
  `);
  check(refreshControl?.between === true, "刷新按钮位于视图下拉与展平按钮之间", refreshControl);
  check(refreshControl?.hasIcon === true, "刷新按钮带刷新图标", refreshControl);
  check(
    (refreshControl?.label.length ?? 0) > 0 && (refreshControl?.title.length ?? 0) > 0,
    "刷新按钮有无障碍名称与悬停提示",
    refreshControl,
  );
  const liveSessionPath = path.join(bucket, "sess-refresh-live.jsonl");
  fs.writeFileSync(
    liveSessionPath,
    sessionFile({ id: "sess-refresh-live", title: "Refresh live session", cwd: CHATS_DIR, parent: null, at: NOW - 500 }),
  );
  fs.utimesSync(liveSessionPath, new Date(NOW - 500), new Date(NOW - 500));
  await click('[data-testid="sidebar-refresh"]');
  await waitFor(`${rowMatches("Refresh live session")}.length === 1`, "refresh picks up new session");
  await waitFor(`document.querySelector('[data-testid="sidebar-refresh"]')?.disabled === false`, "refresh idle");
  check(true, "点刷新拉取到运行期间新增的会话");
  fs.rmSync(liveSessionPath);
  await click('[data-testid="sidebar-refresh"]');
  await waitFor(`${rowMatches("Refresh live session")}.length === 0`, "refresh drops removed session");
  await waitFor(`document.querySelector('[data-testid="sidebar-refresh"]')?.disabled === false`, "refresh idle");
  check(true, "点刷新去掉磁盘上已删除的会话");

  const staleSessionPath = path.join(bucket, "sess-refresh-stale.jsonl");
  fs.writeFileSync(
    staleSessionPath,
    sessionFile({ id: "sess-refresh-stale", title: "Stale refresh session", cwd: CHATS_DIR, parent: null, at: NOW - 400 }),
  );
  fs.utimesSync(staleSessionPath, new Date(NOW - 400), new Date(NOW - 400));
  await click('[data-testid="sidebar-refresh"]');
  await waitFor(`${rowMatches("Stale refresh session")}.length === 1`, "refresh picks up stale candidate");
  await waitFor(`document.querySelector('[data-testid="sidebar-refresh"]')?.disabled === false`, "refresh idle");
  fs.rmSync(staleSessionPath);
  await clickRow("Stale refresh session");
  await waitFor(`${rowMatches("Stale refresh session")}.length === 0`, "stale session row removed", 15_000);
  check(
    await evaluate(`Boolean(document.querySelector('.toast[data-level="error"]'))`),
    "点击已失效会话行会报错并自动刷新移除该行",
  );
  await run(`[...document.querySelectorAll('.toast .ui-icon-btn')].forEach((btn) => btn.click());`);

  // 其它文件夹默认收起：展开后看到 Gamma。
  await run(`
    const other = [...document.querySelectorAll('[data-testid="sidebar-folder"]')].find(f => !f.hasAttribute('data-default'));
    other?.querySelector('.sb-group-toggle')?.click();
  `);
  await waitFor(`${rowMatches("Gamma other folder")}.length === 1`, "Gamma visible after expanding other folder");

  // 路径视图文件夹自身拖拽排序：动态加一个其它目录的会话 → 刷新 → 把 other-project 拖到 path-drag-folder 前面。
  const pathDragSessionPath = path.join(bucket, "sess-path-drag.jsonl");
  fs.writeFileSync(
    pathDragSessionPath,
    sessionFile({
      id: "sess-path-drag",
      title: "Path drag folder session",
      cwd: PATH_DRAG_DIR,
      parent: null,
      at: NOW - 700,
    }),
  );
  fs.utimesSync(pathDragSessionPath, new Date(NOW - 700), new Date(NOW - 700));
  await click('[data-testid="sidebar-refresh"]');
  await waitFor(
    `[...document.querySelectorAll('[data-testid="sidebar-folder"]')].some(f => f.textContent.includes("path-drag-folder"))`,
    "dynamic path folder appears after refresh",
  );
  await waitFor(`document.querySelector('[data-testid="sidebar-refresh"]')?.disabled === false`, "refresh idle");
  await click('[data-testid="sidebar-files-toggle"]');
  await waitFor(
    `document.querySelector('[data-testid="sidebar-files-toggle"]')?.getAttribute('aria-expanded') === 'false'`,
    "files collapsed for path folder drag",
  );
  const pathFolderDrag = await evaluate(`(() => {
    const folders = [...document.querySelectorAll('[data-testid="sidebar-folder"]')].filter(f => !f.hasAttribute('data-default'));
    const label = (section) => section.querySelector('.sb-group-name')?.textContent ?? '';
    const source = folders.find(f => label(f).includes('other-project'));
    const target = folders.find(f => label(f).includes('path-drag-folder'));
    if (!source || !target) return { ok: false, labels: folders.map(label) };
    const sb = source.querySelector('.sb-group-head')?.getBoundingClientRect();
    const tb = target.querySelector('.sb-group-head')?.getBoundingClientRect();
    if (!sb || !tb) return { ok: false };
    return {
      ok: true,
      from: { x: sb.left + 45, y: sb.top + sb.height / 2 },
      to: { x: tb.left + 60, y: tb.top + 3 },
    };
  })()`);
  check(pathFolderDrag.ok, "路径文件夹拖拽源 / 目标可见", pathFolderDrag);
  if (pathFolderDrag.ok) {
    const middle = await mouseDrag(pathFolderDrag.from, pathFolderDrag.to, () =>
      evaluate(`(() => {
        const folders = [...document.querySelectorAll('[data-testid="sidebar-folder"]')].filter(f => !f.hasAttribute('data-default'));
        const label = (section) => section.querySelector('.sb-group-name')?.textContent ?? '';
        const source = folders.find(f => label(f).includes('other-project'));
        const target = folders.find(f => label(f).includes('path-drag-folder'));
        return {
          dragging: source?.getAttribute('data-dragging') ?? null,
          drop: target?.getAttribute('data-drop') ?? null,
        };
      })()`),
    );
    check(middle.dragging === "true" && middle.drop === "before", "真实鼠标拖拽路径文件夹显示插入线", middle);
  }
  await waitFor(
    `(() => {
      const labels = [...document.querySelectorAll('[data-testid="sidebar-folder"]')]
        .filter(f => !f.hasAttribute('data-default'))
        .map(f => f.querySelector('.sb-group-name')?.textContent ?? '');
      const other = labels.findIndex(t => t.includes('other-project'));
      const dragged = labels.findIndex(t => t.includes('path-drag-folder'));
      return other !== -1 && dragged !== -1 && other < dragged;
    })()`,
    "path folder drag order applied",
  );
  await waitFor(`document.querySelector('[data-testid="sidebar-refresh"]')?.disabled === false`, "refresh idle");
  check(true, "路径视图文件夹整体拖拽排序");
  fs.rmSync(pathDragSessionPath);
  await click('[data-testid="sidebar-refresh"]');
  await waitFor(
    `[...document.querySelectorAll('[data-testid="sidebar-folder"]')].every(f => !f.textContent.includes("path-drag-folder"))`,
    "dynamic path folder removed after cleanup",
  );
  await waitFor(`document.querySelector('[data-testid="sidebar-refresh"]')?.disabled === false`, "refresh idle");
  await click('[data-testid="sidebar-files-toggle"]');
  await waitFor(
    `document.querySelector('[data-testid="sidebar-files-toggle"]')?.getAttribute('aria-expanded') === 'true'`,
    "files reopened after path folder drag",
  );
  await screenshot("01-path-view");

  // 展平开关：子会话回顶层，状态写进外壳；再关回来。
  await click('[data-testid="sidebar-flatten"]');
  await waitFor(`${rowMatches("Beta child session")}[0]?.getAttribute('data-depth') === null`, "flattened beta");
  let shell = await evaluate("window.studio.getShellState()");
  check(shell.sidebarFlatten === true, "展平写入 ShellState", shell.sidebarFlatten);
  await click('[data-testid="sidebar-flatten"]');
  await waitFor(`${rowMatches("Beta child session")}[0]?.getAttribute('data-depth') === '1'`, "unflattened beta");
  shell = await evaluate("window.studio.getShellState()");
  check(shell.sidebarFlatten === false, "取消展平写回 ShellState", shell.sidebarFlatten);

  // ───── 2. 语义视图：新建 / 子文件夹 / 重命名 / 删除 / 归属 ─────
  await openView("semantic");
  await waitFor(`document.querySelector('[data-testid="sidebar-semantic-new"]') !== null`, "semantic new button");
  shell = await evaluate("window.studio.getShellState()");
  check(shell.sidebarView === "semantic", "语义视图写入 ShellState", shell.sidebarView);
  check(await evaluate(`document.querySelector('[data-testid="sidebar-semantic-unclassified"]') !== null`), "未分类组显示历史会话");

  await click('[data-testid="sidebar-semantic-new"]');
  await waitFor(`document.querySelector('.sb-sem-input') !== null`, "semantic create input");
  await setInput(".sb-sem-input", "Work");
  await pressKey(".sb-sem-input", "Enter");
  await waitFor(`document.querySelectorAll('[data-testid="sidebar-semantic-folder"]').length === 1`, "Work folder created");
  let org = await organize();
  const work = org.folders.find((f) => f.name === "Work");
  check(Boolean(work) && work.parentId === null, "新建根语义文件夹", org.folders);

  // 子文件夹 Docs
  await click('[data-testid="sidebar-semantic-folder"] .sb-group-new');
  await waitFor(`document.querySelector('.sb-sem-input') !== null`, "subfolder input");
  await setInput(".sb-sem-input", "Docs");
  await pressKey(".sb-sem-input", "Enter");
  await waitFor(`document.querySelectorAll('[data-testid="sidebar-semantic-folder"]').length === 2`, "Docs created");
  org = await organize();
  const docs = org.folders.find((f) => f.name === "Docs");
  check(Boolean(docs) && docs.parentId === work.id, "新建子语义文件夹挂在父文件夹下", org.folders);
  const nestedSemantic = await run(`
    const section = document.querySelector('[data-testid="sidebar-semantic-folder"][data-depth]');
    return {
      exists: section !== null,
      marginLeft: section === null ? "" : getComputedStyle(section).marginLeft,
    };
  `);
  check(
    nestedSemantic.exists && parseFloat(nestedSemantic.marginLeft) > 0,
    "子语义文件夹缩进一层",
    nestedSemantic,
  );

  // 重命名 Work -> Work Updated
  await run(`
    const section = document.querySelector('[data-testid="sidebar-semantic-folder"][data-folder-id="${work.id}"]');
    section?.querySelector('.sb-group-more')?.click();
  `);
  await waitFor(`document.querySelector('[data-testid="sidebar-semantic-menu"]') !== null`, "semantic folder menu");
  await click('[data-testid="semantic-menu-rename"]');
  await waitFor(`document.querySelector('.sb-sem-input') !== null`, "semantic rename input");
  await setInput(".sb-sem-input", "Work Updated");
  await pressKey(".sb-sem-input", "Enter");
  await waitFor(
    `window.studio.getSidebarOrganize().then(o => o.folders.some(f => f.id === ${JSON.stringify(work.id)} && f.name === "Work Updated"))`,
    "renamed Work Updated",
  );
  org = await organize();
  check(org.folders.some((f) => f.id === work.id && f.name === "Work Updated"), "重命名语义文件夹", org.folders);

  // 临时文件夹 Temp：删除确认框 -> 级联删除
  await click('[data-testid="sidebar-semantic-new"]');
  await waitFor(`document.querySelector('.sb-sem-input') !== null`, "Temp input");
  await setInput(".sb-sem-input", "Temp");
  await pressKey(".sb-sem-input", "Enter");
  await waitFor(`document.querySelectorAll('[data-testid="sidebar-semantic-folder"]').length === 3`, "Temp created");
  org = await organize();
  const temp = org.folders.find((f) => f.name === "Temp");
  await run(`
    const section = document.querySelector('[data-testid="sidebar-semantic-folder"][data-folder-id="${temp.id}"]');
    section?.querySelector('.sb-group-more')?.click();
  `);
  await waitFor(`document.querySelector('[data-testid="sidebar-semantic-menu"]') !== null`, "Temp menu");
  await click('[data-testid="semantic-menu-delete"]');
  await waitFor(`document.querySelector('[data-testid="semantic-delete-dialog"]') !== null`, "semantic delete dialog");
  await click('[data-testid="semantic-delete-dialog-confirm"]');
  await waitFor(`window.studio.getSidebarOrganize().then(o => !o.folders.some(f => f.id === ${JSON.stringify(temp.id)}))`, "Temp deleted");
  check(true, "语义文件夹删除确认并移除");
  await screenshot("02-semantic-view");

  // 语义文件夹计数：展开状态也显示，0 也要显示；嵌套文件夹显示自己的直接 + 子树总数。
  const semanticCounts = await evaluate(`(() => {
    const countOf = (section) => {
      const node = section?.querySelector(':scope > .sb-group-head .sb-group-count');
      if (!node) return null;
      return {
        text: node.textContent?.trim() ?? '',
        shown: node.hasAttribute('data-shown'),
        visibility: getComputedStyle(node).visibility,
      };
    };
    const work = document.querySelector('[data-testid="sidebar-semantic-folder"][data-folder-id="${work.id}"]');
    const docs = document.querySelector('[data-testid="sidebar-semantic-folder"][data-folder-id="${docs.id}"]');
    const unclassified = document.querySelector('[data-testid="sidebar-semantic-unclassified"]');
    return { work: countOf(work), docs: countOf(docs), unclassified: countOf(unclassified) };
  })()`);
  check(
    semanticCounts.work?.text === "0" &&
      semanticCounts.docs?.text === "0" &&
      semanticCounts.unclassified?.text === "4" &&
      semanticCounts.work?.shown === true &&
      semanticCounts.docs?.shown === true &&
      semanticCounts.unclassified?.shown === true &&
      semanticCounts.work?.visibility === "visible" &&
      semanticCounts.docs?.visibility === "visible",
    "语义文件夹展开时也显示计数（含 0 与嵌套文件夹）",
    semanticCounts,
  );

  // ───── 3. 标签 + 语义归属（从会话行菜单恢复成任务后使用完整任务菜单） ─────
  // Delta 在「未分类」里：右键恢复成任务，菜单打开后点标签编辑。
  await contextRow("Delta newest");
  await waitFor(`document.querySelector('[data-testid="task-menu-tags"]') !== null`, "task menu from session row");
  await click('[data-testid="task-menu-tags"]');
  await waitFor(`document.querySelector('[data-testid="tag-editor-dialog"]') !== null`, "tag editor");
  await setInput('[data-testid="tag-editor-input"]', "#Alpha Tag");
  await pressKey('[data-testid="tag-editor-input"]', "Enter");
  check(await evaluate(`document.querySelector('[data-testid="tag-option-alpha tag"]') !== null`), "标签输入生成选项（去掉 # 并规范化）");
  await setInput('[data-testid="tag-editor-input"]', "Beta");
  await pressKey('[data-testid="tag-editor-input"]', "Enter");
  await setInput('[data-testid="tag-editor-input"]', "Long Tag One");
  await pressKey('[data-testid="tag-editor-input"]', "Enter");
  await setInput('[data-testid="tag-editor-input"]', "Long Tag Two");
  await pressKey('[data-testid="tag-editor-input"]', "Enter");
  check(
    await evaluate(`document.querySelector('[data-testid="tag-editor-dialog"]')?.textContent?.includes('#') === false`),
    "标签编辑器选项不显示 # 前缀",
  );
  await click('[data-testid="tag-editor-save"]');
  await waitFor(`document.querySelector('[data-testid="tag-editor-dialog"]') === null`, "tag editor closed");
  org = await organize();
  const deltaId = "sess-delta";
  const deltaTags = (org.sessionTags[deltaId] ?? []).slice().sort();
  const expectedTags = ["Alpha Tag", "Beta", "Long Tag One", "Long Tag Two"];
  check(JSON.stringify(deltaTags) === JSON.stringify(expectedTags), "标签保存进 sessionTags", org.sessionTags);
  check(JSON.stringify(org.tags.slice().sort()) === JSON.stringify(expectedTags), "标签字典含四个新标签", org.tags);
  await waitFor(`${rowMatches("Delta newest")}[0]?.querySelector('[data-testid="sidebar-row-tags"]') !== null`, "row tag chips");
  const tagVisual = await run(`
    const row = ${rowMatches("Delta newest")}[0];
    const area = row.querySelector('[data-testid="sidebar-row-tags"]');
    const chips = [...row.querySelectorAll('[data-testid="sidebar-tag-chip"]')];
    return {
      rowHeight: row.getBoundingClientRect().height,
      areaHeight: area?.getBoundingClientRect().height ?? 0,
      hasHashPrefix: row.textContent.includes("#"),
      chips: chips.map(c => {
        const style = getComputedStyle(c);
        const outline = c.querySelector('.sb-tag-outline');
        const body = c.querySelector('.sb-tag-body');
        const fill = c.querySelector('.sb-tag-fill');
        const dot = c.querySelector('.sb-tag-dot');
        const or = outline?.getBoundingClientRect();
        const fr = fill?.getBoundingClientRect();
        return {
          text: c.querySelector('.sb-tag-chip-text')?.textContent?.trim() ?? '',
          hue: c.getAttribute('data-hue'),
          cssHue: style.getPropertyValue('--tag-hue').trim(),
          color: style.color,
          outlineBg: outline ? getComputedStyle(outline).backgroundColor : '',
          bg: fill ? getComputedStyle(fill).backgroundColor : '',
          bodyBg: body ? getComputedStyle(body).backgroundColor : '',
          dot: dot !== null,
          dotBg: dot ? getComputedStyle(dot).backgroundColor : '',
          hasOutline: outline !== null,
          hasFill: fill !== null,
          outlineClip: outline ? getComputedStyle(outline).clipPath : '',
          fillClip: fill ? getComputedStyle(fill).clipPath : '',
          fillInset: or && fr ? { top: fr.top - or.top, right: or.right - fr.right, bottom: or.bottom - fr.bottom } : null,
          bodyBorder: body ? getComputedStyle(body).borderTopWidth : '',
          beforeContent: getComputedStyle(c, '::before').content,
        };
      }),
    };
  `);
  check(tagVisual.hasHashPrefix === false, "行内标签显示不带 # 前缀", tagVisual);
  check(
    tagVisual.chips.length === 4 &&
      tagVisual.chips.some(c => c.text === "Alpha Tag") &&
      tagVisual.chips.every(c => c.text !== "" && !c.text.startsWith("#")),
    "行内每个标签都画成彩色标签片（无 #）",
    tagVisual.chips,
  );
  check(
    tagVisual.chips.every(c => Number(c.hue) >= 0 && Number(c.hue) < 360 && c.cssHue === c.hue && c.bg !== "rgba(0, 0, 0, 0)"),
    "标签颜色由内容哈希的 --tag-hue 生成",
    tagVisual.chips,
  );
  check(
    tagVisual.chips.every(c => c.dot && c.dotBg !== "rgba(0, 0, 0, 0)"),
    "标签片带小圆点",
    tagVisual.chips,
  );
  check(
    tagVisual.chips.every(
      c =>
        c.hasOutline &&
        c.hasFill &&
        c.outlineBg !== "rgba(0, 0, 0, 0)" &&
        c.bg !== "rgba(0, 0, 0, 0)" &&
        c.outlineBg !== c.bg &&
        c.outlineClip !== "none" &&
        c.fillClip !== "none" &&
        c.fillInset &&
        Math.abs(c.fillInset.top - 1) < 0.1 &&
        Math.abs(c.fillInset.right - 1) < 0.1 &&
        Math.abs(c.fillInset.bottom - 1) < 0.1 &&
        c.bodyBg === "rgba(0, 0, 0, 0)" &&
        c.bodyBorder === "0px" &&
        c.beforeContent === "none",
    ),
    "标签片是统一的左侧尖角 + 圆角轮廓，描边与填充各一层且描边四周均匀（没有拼接缝 / 粗细不一致）",
    tagVisual.chips,
  );
  check(tagVisual.rowHeight > 50 && tagVisual.areaHeight > 30, "多标签自动换行（行高与标签区增高）", tagVisual);

  // 语义归属对话框：选了 Work Updated -> 保存
  await contextRow("Delta newest");
  await waitFor(`document.querySelector('[data-testid="task-menu-semantic-folder"]') !== null`, "task menu semantic entry");
  await click('[data-testid="task-menu-semantic-folder"]');
  await waitFor(`document.querySelector('[data-testid="semantic-picker-dialog"]') !== null`, "semantic picker");
  const pickerCount = await evaluate(`document.querySelectorAll('[data-testid="semantic-picker-dialog"] [role="radio"]').length`);
  check(pickerCount === 3, "语义归属对话框列出未分类 + 两个文件夹", pickerCount);
  await clickButtonByText('[data-testid="semantic-picker-dialog"] [role="radio"]', "Work Updated");
  await click('[data-testid="semantic-picker-save"]');
  await waitFor(`document.querySelector('[data-testid="semantic-picker-dialog"]') === null`, "semantic picker closed");
  await waitFor(
    `window.studio.getSidebarOrganize().then(o => o.sessionFolders[${JSON.stringify(deltaId)}] === ${JSON.stringify(work.id)})`,
    "delta assigned to Work Updated",
  );
  await waitFor(
    `[...document.querySelectorAll('[data-testid="sidebar-semantic-folder"][data-folder-id="${work.id}"] [data-testid="task-row"], [data-testid="sidebar-semantic-folder"][data-folder-id="${work.id}"] [data-testid="sidebar-session"]')].some(r => r.textContent.includes("Delta newest"))`,
    "delta rendered inside Work Updated",
  );
  check(true, "语义归属保存后会话在对应文件夹内显示");

  // 语义视图里的展平：未分类里 Alpha / Beta 分叉缩进可切换。
  await waitFor(`${rowMatches("Beta child session")}[0]?.getAttribute('data-depth') === '1'`, "semantic unclassified fork indent");
  await click('[data-testid="sidebar-flatten"]');
  await waitFor(`${rowMatches("Beta child session")}[0]?.getAttribute('data-depth') === null`, "semantic flatten");
  check(true, "语义视图里展平去掉分叉缩进");
  await click('[data-testid="sidebar-flatten"]');
  await waitFor(`${rowMatches("Beta child session")}[0]?.getAttribute('data-depth') === '1'`, "semantic unflatten");

  // 语义文件夹内拖拽排序：把 Alpha 也放进 Work Updated，再拖到 Delta 前面。
  const semanticGroup = `semantic:${work.id}`;
  await evaluate(`window.studio.assignSessionFolder("sess-alpha", ${JSON.stringify(work.id)}).then(() => true)`);
  await click('[data-testid="sidebar-refresh"]');
  await waitFor(
    `window.studio.getSidebarOrganize().then(o => o.sessionFolders["sess-alpha"] === ${JSON.stringify(work.id)})`,
    "alpha assigned to Work Updated",
  );
  await waitFor(
    `(() => {
      const section = document.querySelector('[data-testid="sidebar-semantic-folder"][data-folder-id="${work.id}"]');
      if (!section) return false;
      const text = section.textContent;
      return text.includes("Alpha task session") && text.includes("Delta newest");
    })()`,
    "alpha and delta both in Work Updated",
  );
  // 真实鼠标输入拖动（CDP Input.dispatchMouseEvent）：验证 pointer 拖拽，不依赖被 Tauri 拦截的 HTML5 DnD。
  const dragPoints = await evaluate(`(() => {
    const section = document.querySelector('[data-testid="sidebar-semantic-folder"][data-folder-id="${work.id}"]');
    const rows = [...section.querySelectorAll('.sb-row[data-reorder-group]')];
    const source = rows.find(r => r.textContent.includes('Alpha task session'));
    const target = rows.find(r => r.textContent.includes('Delta newest'));
    if (!source || !target) return { ok: false, rows: rows.map(r => r.textContent) };
    const sb = source.querySelector('.sb-row-main')?.getBoundingClientRect() ?? source.getBoundingClientRect();
    const tb = target.getBoundingClientRect();
    return {
      ok: true,
      sx: sb.left + Math.min(sb.width / 2, 110),
      sy: sb.top + sb.height / 2,
      tx: tb.left + 70,
      ty: tb.top + 4,
    };
  })()`);
  check(dragPoints.ok, "语义文件夹拖拽源 / 目标行存在", dragPoints);
  if (dragPoints.ok) {
    await send("Input.dispatchMouseEvent", { type: "mouseMoved", x: dragPoints.sx, y: dragPoints.sy });
    await send("Input.dispatchMouseEvent", {
      type: "mousePressed",
      x: dragPoints.sx,
      y: dragPoints.sy,
      button: "left",
      buttons: 1,
      clickCount: 1,
    });
    for (let step = 1; step <= 6; step += 1) {
      const ratio = step / 6;
      await send("Input.dispatchMouseEvent", {
        type: "mouseMoved",
        x: dragPoints.sx + (dragPoints.tx - dragPoints.sx) * ratio,
        y: dragPoints.sy + (dragPoints.ty - dragPoints.sy) * ratio,
        button: "left",
        buttons: 1,
      });
      await sleep(35);
    }
    const dragState = await evaluate(`(() => {
      const section = document.querySelector('[data-testid="sidebar-semantic-folder"][data-folder-id="${work.id}"]');
      const rows = [...section.querySelectorAll('.sb-row[data-reorder-group]')];
      const src = rows.find(r => r.textContent.includes('Alpha task session'));
      const dst = rows.find(r => r.textContent.includes('Delta newest'));
      return { dragging: src?.getAttribute('data-dragging') ?? null, drop: dst?.getAttribute('data-drop') ?? null };
    })()`);
    check(dragState.dragging === "true" && dragState.drop === "before", "真实鼠标拖拽语义文件夹行显示插入线", dragState);
    await send("Input.dispatchMouseEvent", {
      type: "mouseReleased",
      x: dragPoints.tx,
      y: dragPoints.ty,
      button: "left",
      buttons: 0,
      clickCount: 1,
    });
  }
  await waitFor(
    `window.studio.getSidebarOrganize().then(o => {
      const order = o.itemOrder[${JSON.stringify(semanticGroup)}] ?? [];
      const a = order.indexOf("sid:sess-alpha");
      const d = order.indexOf("sid:sess-delta");
      return a !== -1 && d !== -1 && a < d;
    })`,
    "semantic drag order persisted",
  );
  await waitFor(
    `(() => {
      const section = document.querySelector('[data-testid="sidebar-semantic-folder"][data-folder-id="${work.id}"]');
      const names = [...section.querySelectorAll('.sb-row')].map(r => r.textContent);
      const a = names.findIndex(t => t.includes("Alpha task session"));
      const d = names.findIndex(t => t.includes("Delta newest"));
      return a !== -1 && d !== -1 && a < d;
    })()`,
    "semantic drag order rendered",
  );
  check(true, "语义文件夹内拖拽互换会话顺序并持久化");

  // 收起文件区，给语义文件夹树足够高度，确保跨文件夹拖拽的源和目标同时在可见列表里。
  await click('[data-testid="sidebar-files-toggle"]');
  await waitFor(
    `document.querySelector('[data-testid="sidebar-files-toggle"]')?.getAttribute('aria-expanded') === 'false'`,
    "files collapsed for semantic drag",
  );

  // 跨语义文件夹自由拖拽：未分类 -> 嵌套子文件夹（落到文件夹头），计数递归更新。
  const gammaToDocs = await evaluate(`(() => {
    const source = ${rowMatches("Gamma other folder")}[0];
    const header = document.querySelector('[data-testid="sidebar-semantic-folder"][data-folder-id="${docs.id}"] > .sb-group-head');
    if (!source || !header) return { ok: false };
    const sb = source.querySelector('.sb-row-main')?.getBoundingClientRect() ?? source.getBoundingClientRect();
    const tb = header.getBoundingClientRect();
    return {
      ok: true,
      from: { x: sb.left + Math.min(sb.width / 2, 90), y: sb.top + sb.height / 2 },
      to: { x: tb.left + Math.min(tb.width / 2, 120), y: tb.top + tb.height / 2 },
    };
  })()`);
  check(gammaToDocs.ok, "跨文件夹拖拽：未分类 Gamma 与 Docs 文件夹头可见", gammaToDocs);
  if (gammaToDocs.ok) {
    const middle = await mouseDrag(gammaToDocs.from, gammaToDocs.to, () =>
      evaluate(`(() => {
        const docs = document.querySelector('[data-testid="sidebar-semantic-folder"][data-folder-id="${docs.id}"]');
        const src = ${rowMatches("Gamma other folder")}[0];
        return { dragging: src?.getAttribute('data-dragging') ?? null, drop: docs?.getAttribute('data-sem-drop') ?? null };
      })()`),
    );
    check(middle.dragging === "true" && middle.drop === "into", "拖到嵌套文件夹头显示移入高亮", middle);
  }
  await waitFor(
    `window.studio.getSidebarOrganize().then(o => o.sessionFolders["sess-gamma"] === ${JSON.stringify(docs.id)})`,
    "gamma moved into nested docs folder",
  );
  await waitFor(
    `(() => {
      const row = ${rowMatches("Gamma other folder")}[0];
      return row?.closest('[data-testid="sidebar-semantic-folder"]')?.getAttribute('data-folder-id') === ${JSON.stringify(docs.id)};
    })()`,
    "gamma rendered inside docs folder",
  );
  const countsAfterGammaToDocs = await evaluate(`(() => {
    const countOf = (selector) => document.querySelector(selector)?.querySelector(':scope > .sb-group-head .sb-group-count')?.textContent?.trim() ?? null;
    return {
      work: countOf('[data-testid="sidebar-semantic-folder"][data-folder-id="${work.id}"]'),
      docs: countOf('[data-testid="sidebar-semantic-folder"][data-folder-id="${docs.id}"]'),
      unclassified: countOf('[data-testid="sidebar-semantic-unclassified"]'),
    };
  })()`);
  check(
    countsAfterGammaToDocs.docs === "1" &&
      countsAfterGammaToDocs.work === "3" &&
      countsAfterGammaToDocs.unclassified === "1",
    "移到嵌套文件夹后父文件夹计数递归包含子文件夹，未分类计数减少",
    countsAfterGammaToDocs,
  );

  // 嵌套子文件夹里的会话拖到父文件夹头：归属回到父文件夹，子文件夹计数归 0。
  const gammaToWork = await evaluate(`(() => {
    const source = ${rowMatches("Gamma other folder")}[0];
    const header = document.querySelector('[data-testid="sidebar-semantic-folder"][data-folder-id="${work.id}"] > .sb-group-head');
    if (!source || !header) return { ok: false };
    const sb = source.querySelector('.sb-row-main')?.getBoundingClientRect() ?? source.getBoundingClientRect();
    const tb = header.getBoundingClientRect();
    return {
      ok: true,
      from: { x: sb.left + Math.min(sb.width / 2, 90), y: sb.top + sb.height / 2 },
      to: { x: tb.left + Math.min(tb.width / 2, 120), y: tb.top + tb.height / 2 },
    };
  })()`);
  if (gammaToWork.ok) {
    const middle = await mouseDrag(gammaToWork.from, gammaToWork.to, () =>
      evaluate(`document.querySelector('[data-testid="sidebar-semantic-folder"][data-folder-id="${work.id}"]')?.getAttribute('data-sem-drop') ?? null`),
    );
    check(middle === "into", "嵌套会话拖到父文件夹头显示移入高亮", middle);
  }
  await waitFor(
    `window.studio.getSidebarOrganize().then(o => o.sessionFolders["sess-gamma"] === ${JSON.stringify(work.id)})`,
    "gamma moved from nested docs to parent work",
  );
  await waitFor(
    `(() => {
      const row = ${rowMatches("Gamma other folder")}[0];
      return row?.closest('[data-testid="sidebar-semantic-folder"]')?.getAttribute('data-folder-id') === ${JSON.stringify(work.id)};
    })()`,
    "gamma rendered in parent work folder",
  );
  const countsAfterGammaToWork = await evaluate(`(() => {
    const countOf = (selector) => document.querySelector(selector)?.querySelector(':scope > .sb-group-head .sb-group-count')?.textContent?.trim() ?? null;
    return {
      work: countOf('[data-testid="sidebar-semantic-folder"][data-folder-id="${work.id}"]'),
      docs: countOf('[data-testid="sidebar-semantic-folder"][data-folder-id="${docs.id}"]'),
      unclassified: countOf('[data-testid="sidebar-semantic-unclassified"]'),
    };
  })()`);
  check(
    countsAfterGammaToWork.work === "3" &&
      countsAfterGammaToWork.docs === "0" &&
      countsAfterGammaToWork.unclassified === "1",
    "嵌套会话移到父文件夹后子文件夹计数归 0",
    countsAfterGammaToWork,
  );

  // 未分类会话拖到另一个文件夹的行上：插到目标行前（Beta 放到 Delta 前），旧分组清理。
  const betaToDelta = await evaluate(`(() => {
    const source = ${rowMatches("Beta child session")}[0];
    const work = document.querySelector('[data-testid="sidebar-semantic-folder"][data-folder-id="${work.id}"]');
    const target = [...(work?.querySelectorAll('.sb-row[data-reorder-group]') ?? [])].find(r => r.textContent.includes('Delta newest'));
    if (!source || !target) return { ok: false };
    const sb = source.querySelector('.sb-row-main')?.getBoundingClientRect() ?? source.getBoundingClientRect();
    const tb = target.getBoundingClientRect();
    return {
      ok: true,
      from: { x: sb.left + Math.min(sb.width / 2, 90), y: sb.top + sb.height / 2 },
      to: { x: tb.left + 70, y: tb.top + 4 },
    };
  })()`);
  check(betaToDelta.ok, "跨文件夹拖拽：未分类 Beta 与 Work 的 Delta 行可见", betaToDelta);
  if (betaToDelta.ok) {
    const middle = await mouseDrag(betaToDelta.from, betaToDelta.to, () =>
      evaluate(`(() => {
        const work = document.querySelector('[data-testid="sidebar-semantic-folder"][data-folder-id="${work.id}"]');
        const target = [...(work?.querySelectorAll('.sb-row[data-reorder-group]') ?? [])].find(r => r.textContent.includes('Delta newest'));
        const src = ${rowMatches("Beta child session")}[0];
        return { dragging: src?.getAttribute('data-dragging') ?? null, drop: target?.getAttribute('data-drop') ?? null };
      })()`),
    );
    check(middle.dragging === "true" && middle.drop === "before", "跨文件夹拖到目标行显示插入线", middle);
  }
  await waitFor(
    `window.studio.getSidebarOrganize().then(o => o.sessionFolders["sess-beta"] === ${JSON.stringify(work.id)})`,
    "beta assigned to work by cross-folder row drop",
  );
  await waitFor(
    `(() => {
      const work = document.querySelector('[data-testid="sidebar-semantic-folder"][data-folder-id="${work.id}"]');
      const rows = [...(work?.querySelectorAll('.sb-row[data-reorder-group]') ?? [])].map(r => r.textContent);
      const beta = rows.findIndex(t => t.includes("Beta child session"));
      const delta = rows.findIndex(t => t.includes("Delta newest"));
      return beta !== -1 && delta !== -1 && beta < delta;
    })()`,
    "beta inserted before delta in work folder",
  );
  const countsAfterBeta = await evaluate(`(() => {
    const countOf = (selector) => document.querySelector(selector)?.querySelector(':scope > .sb-group-head .sb-group-count')?.textContent?.trim() ?? null;
    return {
      work: countOf('[data-testid="sidebar-semantic-folder"][data-folder-id="${work.id}"]'),
      unclassified: countOf('[data-testid="sidebar-semantic-unclassified"]'),
    };
  })()`);
  check(
    countsAfterBeta.work === "4" && countsAfterBeta.unclassified === "0",
    "跨文件夹移到目标行后计数更新且空未分类组仍显示 0",
    countsAfterBeta,
  );

  // 移回空的未分类文件夹头（0 计数也要能作为落点）。
  const betaToUnclassified = await evaluate(`(() => {
    const source = ${rowMatches("Beta child session")}[0];
    const header = document.querySelector('[data-testid="sidebar-semantic-unclassified"] > .sb-group-head');
    if (!source || !header) return { ok: false };
    const sb = source.querySelector('.sb-row-main')?.getBoundingClientRect() ?? source.getBoundingClientRect();
    const tb = header.getBoundingClientRect();
    return {
      ok: true,
      from: { x: sb.left + Math.min(sb.width / 2, 90), y: sb.top + sb.height / 2 },
      to: { x: tb.left + Math.min(tb.width / 2, 120), y: tb.top + tb.height / 2 },
    };
  })()`);
  if (betaToUnclassified.ok) {
    const middle = await mouseDrag(betaToUnclassified.from, betaToUnclassified.to, () =>
      evaluate(`document.querySelector('[data-testid="sidebar-semantic-unclassified"]')?.getAttribute('data-sem-drop') ?? null`),
    );
    check(middle === "into", "空的未分类文件夹头可作为拖拽落点", middle);
  }
  await waitFor(
    `window.studio.getSidebarOrganize().then(o => o.sessionFolders["sess-beta"] === undefined)`,
    "beta moved back to unclassified by header drop",
  );
  await waitFor(
    `(() => {
      const row = ${rowMatches("Beta child session")}[0];
      return row?.closest('[data-testid="sidebar-semantic-unclassified"]') !== null;
    })()`,
    "beta rendered back in unclassified",
  );
  check(
    await evaluate(`(() => {
      const work = document.querySelector('[data-testid="sidebar-semantic-folder"][data-folder-id="${work.id}"]')?.querySelector(':scope > .sb-group-head .sb-group-count')?.textContent?.trim();
      const unclassified = document.querySelector('[data-testid="sidebar-semantic-unclassified"]')?.querySelector(':scope > .sb-group-head .sb-group-count')?.textContent?.trim();
      return work === "3" && unclassified === "1";
    })()`),
    "拖回未分类后父与未分类计数更新",
  );

  // 语义视图文件夹整体拖拽：新建 Zone 作为第二个根文件夹，验证根级排序、移入 Work、子文件夹间排序、嵌套移到根。
  await click('[data-testid="sidebar-semantic-new"]');
  await waitFor(`document.querySelector('.sb-sem-input') !== null`, "Zone input");
  await setInput(".sb-sem-input", "Zone");
  await pressKey(".sb-sem-input", "Enter");
  await waitFor(
    `window.studio.getSidebarOrganize().then(o => o.folders.some(f => f.name === "Zone" && f.parentId === null))`,
    "Zone created",
  );
  org = await organize();
  const zone = org.folders.find((f) => f.name === "Zone");
  check(Boolean(zone) && zone.parentId === null, "新建根语义文件夹 Zone", org.folders);
  const rootNames = async () =>
    evaluate(`window.studio.getSidebarOrganize().then(o => o.folders.filter(f => f.parentId === null).map(f => f.name))`);
  const childNames = async (parentId) =>
    evaluate(`window.studio.getSidebarOrganize().then(o => o.folders.filter(f => f.parentId === ${JSON.stringify(parentId)}).map(f => f.name))`);

  // Zone 根文件夹头拖到 Work Updated 头顶上边：根级排序 [Zone, Work Updated]。
  const zoneToWorkBefore = await evaluate(`(() => {
    const zone = document.querySelector('[data-testid="sidebar-semantic-folder"][data-folder-id="${zone.id}"] > .sb-sem-head');
    const work = document.querySelector('[data-testid="sidebar-semantic-folder"][data-folder-id="${work.id}"] > .sb-sem-head');
    if (!zone || !work) return { ok: false };
    const sb = zone.getBoundingClientRect();
    const tb = work.getBoundingClientRect();
    return {
      ok: true,
      from: { x: sb.left + 30, y: sb.top + sb.height / 2 },
      to: { x: tb.left + 60, y: tb.top + 3 },
    };
  })()`);
  check(zoneToWorkBefore.ok, "语义文件夹拖拽源 / 目标可见（根级排序）", zoneToWorkBefore);
  if (zoneToWorkBefore.ok) {
    const middle = await mouseDrag(zoneToWorkBefore.from, zoneToWorkBefore.to, () =>
      evaluate(`(() => {
        const zone = document.querySelector('[data-testid="sidebar-semantic-folder"][data-folder-id="${zone.id}"]');
        const work = document.querySelector('[data-testid="sidebar-semantic-folder"][data-folder-id="${work.id}"]');
        return { dragging: zone?.getAttribute('data-folder-dragging') ?? null, drop: work?.getAttribute('data-folder-drop') ?? null };
      })()`),
    );
    check(middle.dragging === "true" && middle.drop === "before", "拖到根文件夹上边缘显示根级插入线", middle);
  }
  await waitFor(
    `window.studio.getSidebarOrganize().then(o => {
      const roots = o.folders.filter(f => f.parentId === null).map(f => f.name);
      return roots.indexOf("Zone") === 0 && roots.indexOf("Work Updated") === 1;
    })`,
    "root folder order applied",
  );
  check(true, "语义视图根文件夹拖拽排序", await rootNames());

  // Zone 拖进 Work Updated 头部中间：成为 Work 的子文件夹（追加到 Docs 后）。
  const zoneIntoWork = await evaluate(`(() => {
    const zone = document.querySelector('[data-testid="sidebar-semantic-folder"][data-folder-id="${zone.id}"] > .sb-sem-head');
    const work = document.querySelector('[data-testid="sidebar-semantic-folder"][data-folder-id="${work.id}"] > .sb-sem-head');
    if (!zone || !work) return { ok: false };
    const sb = zone.getBoundingClientRect();
    const tb = work.getBoundingClientRect();
    return {
      ok: true,
      from: { x: sb.left + 30, y: sb.top + sb.height / 2 },
      to: { x: tb.left + 60, y: tb.top + tb.height / 2 },
    };
  })()`);
  check(zoneIntoWork.ok, "语义文件夹拖入目标头部可见", zoneIntoWork);
  if (zoneIntoWork.ok) {
    const middle = await mouseDrag(zoneIntoWork.from, zoneIntoWork.to, () =>
      evaluate(`document.querySelector('[data-testid="sidebar-semantic-folder"][data-folder-id="${work.id}"]')?.getAttribute('data-sem-folder-drop') ?? null`),
    );
    check(middle === "into", "拖到文件夹头部中间显示移入高亮", middle);
  }
  await waitFor(
    `window.studio.getSidebarOrganize().then(o => o.folders.find(f => f.id === ${JSON.stringify(zone.id)})?.parentId === ${JSON.stringify(work.id)})`,
    "zone reparented into work",
  );
  const childrenAfterInto = await childNames(work.id);
  check(childrenAfterInto.includes("Docs") && childrenAfterInto.includes("Zone") && childrenAfterInto.indexOf("Docs") < childrenAfterInto.indexOf("Zone"), "Zone 整体移入 Work 并追加在子文件夹末尾", childrenAfterInto);

  // Work 的子文件夹之间排序：Zone 拖到 Docs 头顶上边 → 子文件夹顺序 [Zone, Docs]。
  const zoneBeforeDocs = await evaluate(`(() => {
    const zone = document.querySelector('[data-testid="sidebar-semantic-folder"][data-folder-id="${zone.id}"] > .sb-sem-head');
    const docs = document.querySelector('[data-testid="sidebar-semantic-folder"][data-folder-id="${docs.id}"] > .sb-sem-head');
    if (!zone || !docs) return { ok: false };
    const sb = zone.getBoundingClientRect();
    const tb = docs.getBoundingClientRect();
    return {
      ok: true,
      from: { x: sb.left + 30, y: sb.top + sb.height / 2 },
      to: { x: tb.left + 60, y: tb.top + 3 },
    };
  })()`);
  if (zoneBeforeDocs.ok) {
    const middle = await mouseDrag(zoneBeforeDocs.from, zoneBeforeDocs.to, () =>
      evaluate(`document.querySelector('[data-testid="sidebar-semantic-folder"][data-folder-id="${docs.id}"]')?.getAttribute('data-folder-drop') ?? null`),
    );
    check(middle === "before", "子文件夹拖拽显示同级插入线", middle);
  }
  await waitFor(
    `window.studio.getSidebarOrganize().then(o => {
      const names = o.folders.filter(f => f.parentId === ${JSON.stringify(work.id)}).map(f => f.name);
      return names.indexOf("Zone") === 0 && names.indexOf("Docs") === 1;
    })`,
    "nested sibling folder order applied",
  );
  check(true, "语义视图嵌套子文件夹拖拽排序", await childNames(work.id));

  // Docs 拖到 Work Updated 头部下边缘（Work 是根文件夹）：Docs 成为根级下一项。
  const docsOutOfWork = await evaluate(`(() => {
    const docs = document.querySelector('[data-testid="sidebar-semantic-folder"][data-folder-id="${docs.id}"] > .sb-sem-head');
    const work = document.querySelector('[data-testid="sidebar-semantic-folder"][data-folder-id="${work.id}"] > .sb-sem-head');
    if (!docs || !work) return { ok: false };
    const sb = docs.getBoundingClientRect();
    const tb = work.getBoundingClientRect();
    return {
      ok: true,
      from: { x: sb.left + 30, y: sb.top + sb.height / 2 },
      to: { x: tb.left + 60, y: tb.bottom - 3 },
    };
  })()`);
  if (docsOutOfWork.ok) {
    const middle = await mouseDrag(docsOutOfWork.from, docsOutOfWork.to, () =>
      evaluate(`document.querySelector('[data-testid="sidebar-semantic-folder"][data-folder-id="${work.id}"]')?.getAttribute('data-folder-drop') ?? null`),
    );
    check(middle === "after", "嵌套文件夹拖到根文件夹下边缘显示根级插入线", middle);
  }
  await waitFor(
    `window.studio.getSidebarOrganize().then(o => {
      const docs = o.folders.find(f => f.id === ${JSON.stringify(docs.id)});
      const roots = o.folders.filter(f => f.parentId === null).map(f => f.name);
      return docs?.parentId === null && roots.indexOf("Work Updated") < roots.indexOf("Docs");
    })`,
    "nested docs folder moved out to root",
  );
  check(true, "语义视图嵌套文件夹整体拖到根级", await rootNames());

  // 标签视图：胶囊筛选交集 + 清除
  await openView("tags");
  await waitFor(`document.querySelector('[data-testid="sidebar-tag-bar"]') !== null`, "tag bar");
  const tagBar = await run(`
    return {
      pills: [...document.querySelectorAll('.sb-tag-pill')].map(p => {
        const style = getComputedStyle(p);
        return {
          text: p.querySelector('.sb-tag-chip-text')?.textContent?.trim() ?? '',
          hue: p.getAttribute('data-hue'),
          cssHue: style.getPropertyValue('--tag-hue').trim(),
          color: style.color,
          bg: p.querySelector('.sb-tag-fill') ? getComputedStyle(p.querySelector('.sb-tag-fill')).backgroundColor : '',
          outlineBg: p.querySelector('.sb-tag-outline') ? getComputedStyle(p.querySelector('.sb-tag-outline')).backgroundColor : '',
          dot: p.querySelector('.sb-tag-dot') !== null,
          hasFill: p.querySelector('.sb-tag-fill') !== null,
          hasOutline: p.querySelector('.sb-tag-outline') !== null,
          beforeContent: getComputedStyle(p, '::before').content,
        };
      }),
      hasHash: document.querySelector('.sb-tag-bar')?.textContent?.includes('#') ?? false,
      rows: [...document.querySelectorAll(${JSON.stringify(rowSelector)})].some(r => r.textContent.includes("Delta newest")),
      rowChips: [...document.querySelectorAll('[data-testid="sidebar-tag-chip"]')].length,
    };
  `);
  check(
    ["Alpha Tag", "Beta", "Long Tag One", "Long Tag Two"].every(text => tagBar.pills.some(p => p.text === text)),
    "标签视图标签片显示四个标签（无 #）",
    tagBar.pills,
  );
  check(tagBar.hasHash === false, "标签筛选条不带 # 前缀", tagBar);
  check(
    tagBar.pills.every(
      p =>
        Number(p.hue) >= 0 &&
        Number(p.hue) < 360 &&
        p.cssHue === p.hue &&
        p.bg !== "rgba(0, 0, 0, 0)" &&
        p.outlineBg !== "rgba(0, 0, 0, 0)" &&
        p.outlineBg !== p.bg &&
        p.dot &&
        p.hasFill &&
        p.hasOutline &&
        p.beforeContent === "none",
    ),
    "标签筛选标签片使用相同的哈希色相、小圆点与连续轮廓",
    tagBar.pills,
  );
  check(
    tagBar.pills.every(p => tagVisual.chips.some(c => c.text === p.text && c.hue === p.hue)),
    "同一标签在行内与筛选条色相一致",
    { pills: tagBar.pills, chips: tagVisual.chips },
  );
  check(tagBar.rows && tagBar.rowChips >= 4, "标签视图行里显示彩色标签片而非单行文本", tagBar);
  await click('[data-testid="sidebar-tag-alpha tag"]');
  await waitFor(`document.querySelectorAll(${JSON.stringify(rowSelector)}).length === 1`, "filtered by Alpha Tag");
  check(await evaluate(`document.querySelector('[data-testid="sidebar-tags-clear"]') !== null`), "选中标签出现清除筛选按钮");
  await click('[data-testid="sidebar-tag-beta"]');
  await waitFor(`document.querySelectorAll(${JSON.stringify(rowSelector)}).length === 1`, "filtered by intersection");
  await click('[data-testid="sidebar-tags-clear"]');
  await waitFor(`document.querySelectorAll(${JSON.stringify(rowSelector)}).length >= 3`, "tag filter cleared");
  await screenshot("03-tags-view");

  // 删掉所有标签：字典、胶囊、标签区都消失；标签视图显示空提示。
  await contextRow("Delta newest");
  await waitFor(`document.querySelector('[data-testid="task-menu-tags"]') !== null`, "task menu tags again");
  await click('[data-testid="task-menu-tags"]');
  await waitFor(`document.querySelector('[data-testid="tag-editor-dialog"]') !== null`, "tag editor again");
  await click('[data-testid="tag-option-alpha tag"]');
  await click('[data-testid="tag-option-beta"]');
  await click('[data-testid="tag-option-long tag one"]');
  await click('[data-testid="tag-option-long tag two"]');
  await click('[data-testid="tag-editor-save"]');
  await waitFor(`window.studio.getSidebarOrganize().then(o => o.tags.length === 0)`, "tag dictionary empty");
  org = await organize();
  check((org.sessionTags[deltaId] ?? []).length === 0, "删掉最后一个标签后 sessionTags 为空", org.sessionTags);
  await waitFor(`document.querySelector('[data-testid="sidebar-tags-empty"]') !== null`, "tags view empty note");
  check(
    (await evaluate(`document.querySelectorAll('[data-testid="sidebar-tag-bar"]').length`)) === 0,
    "标签为空时胶囊栏不显示",
  );
  check(
    (await evaluate(`${rowMatches("Delta newest")}[0]?.querySelector('[data-testid="sidebar-row-tags"]') === null`)),
    "删除标签后行标签图标消失",
  );

  // ───── 4. 最近视图 + 多选 ─────
  await openView("recent");
  await waitFor(`${rowMatches("Delta newest")}.length === 1 && ${rowMatches("Alpha task session")}.length === 1`, "recent rows");
  check(
    await evaluate(`document.querySelector('[data-testid="sidebar-flatten"]').disabled === true`),
    "最近视图展平按钮禁用",
  );
  const recentDepths = await run(`return [...document.querySelectorAll(${JSON.stringify(rowSelector)})].map(r => r.getAttribute('data-depth'));`);
  check(recentDepths.every((d) => d === null), "最近视图全部平铺无缩进", recentDepths);
  await screenshot("04-recent-view");

  // Ctrl 点 Alpha -> 进入多选；Ctrl 点 Beta -> 2 项
  await clickRow("Alpha task session", { ctrl: true });
  await waitFor(`document.querySelector('[data-testid="sidebar-select-head"]') !== null`, "selection head");
  await waitFor(`document.querySelectorAll('.sb-row-circle').length === document.querySelectorAll(${JSON.stringify(rowSelector)}).length`, "selection circles");
  await clickRow("Beta child session", { ctrl: true });
  await waitFor(`${rowMatches("Alpha task session")}[0]?.hasAttribute('data-checked') && ${rowMatches("Beta child session")}[0]?.hasAttribute('data-checked')`, "two rows checked");
  const selectInfo = await run(`
    const checked = document.querySelectorAll('.sb-row-circle[data-checked]').length;
    const row = ${rowMatches("Alpha task session")}[0];
    const circle = row.querySelector('.sb-row-circle[data-checked]');
    const after = circle ? getComputedStyle(circle, '::after') : null;
    const rowMore = row.querySelector('.sb-row-more');
    const fork = row.querySelector('[data-testid="sidebar-fork-toggle"]');
    return {
      checked,
      countText: document.querySelector('.sb-select-count')?.textContent ?? '',
      dotWidth: after?.width ?? '',
      dotBg: after?.backgroundColor ?? '',
      rowMore: rowMore !== null,
      fork: fork !== null,
    };
  `);
  check(selectInfo.checked === 2, "选中两行显示两个实心圆圈", selectInfo.checked);
  check(/\b2\b/.test(selectInfo.countText), "头部显示已选 2 项", selectInfo.countText);
  check(selectInfo.dotWidth === "8px" && selectInfo.dotBg !== "rgba(0, 0, 0, 0)", "选中圆圈中心是实心 accent 点", selectInfo);
  check(!selectInfo.rowMore && !selectInfo.fork, "多选模式隐藏行尾 ⋯ 与分叉箭头", selectInfo);
  await screenshot("05-multiselect");

  // 右键已选行 -> 批量菜单只有置顶 / 归档 / 删除
  await contextRow("Alpha task session");
  await waitFor(`document.querySelector('[data-testid="sidebar-batch-menu"]') !== null`, "batch menu");
  const batchMenu = await run(`
    const menu = document.querySelector('[data-testid="sidebar-batch-menu"]');
    return {
      pin: menu.querySelector('[data-testid="sidebar-batch-pin"]') !== null,
      archive: menu.querySelector('[data-testid="sidebar-batch-archive"]') !== null,
      delete: menu.querySelector('[data-testid="sidebar-batch-delete"]') !== null,
      restart: menu.querySelector('[data-testid="task-menu-restart"]') !== null,
      separators: menu.querySelectorAll('[role="separator"]').length,
    };
  `);
  check(batchMenu.pin && batchMenu.archive && batchMenu.delete && batchMenu.separators === 1, "批量菜单仅置顶 / 归档 / 删除", batchMenu);
  check(!batchMenu.restart, "批量菜单不显示单项任务的其它操作");
  await evaluate(`document.querySelector('[data-testid="sidebar-batch-menu"]')?.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }))`);
  await waitFor(`document.querySelector('[data-testid="sidebar-batch-menu"]') === null`, "batch menu closed");
  await pressKey(".sb-list", "Escape");
  await waitFor(`document.querySelector('[data-testid="sidebar-select-head"]') === null`, "selection exited by Esc");
  check(true, "Esc 退出多选模式");

  // Shift 范围：第一行 -> 第三行 = 3 项；再普通点击第一行 = 取消它 -> 2 项
  await clickRowIndex(0, { shift: true });
  await waitFor(`document.querySelector('[data-testid="sidebar-select-head"]') !== null`, "shift enters selection");
  await clickRowIndex(2, { shift: true });
  await waitFor(`document.querySelectorAll('.sb-row-circle[data-checked]').length === 3`, "range selects 3");
  check(true, "Shift 范围选择选中 3 行");
  await clickRowIndex(0);
  await waitFor(`document.querySelectorAll('.sb-row-circle[data-checked]').length === 2`, "plain click toggles first off");
  check(true, "多选模式普通点击切换该行选择");

  // 批量删除确认框（取消，不真正调 omp /delete）
  await click('[data-testid="sidebar-select-delete"]');
  await waitFor(`document.querySelector('[data-testid="delete-session-dialog"]') !== null`, "batch delete dialog");
  check(
    await evaluate(`document.querySelector('[data-testid="delete-session-dialog"]').textContent.includes('2')`),
    "批量删除确认框写明条数",
  );
  await click('[data-testid="delete-session-dialog-cancel"]');
  await waitFor(`document.querySelector('[data-testid="delete-session-dialog"]') === null`, "delete dialog canceled");
  check((await evaluate(`document.querySelectorAll(${JSON.stringify(rowSelector)}).length`)) === 4, "取消删除所有行都在");

  // 批量归档 + 撤销：选第一行和第三行（2 项）-> 归档隐藏 -> toast 撤销恢复
  await clickRowIndex(0, { shift: true });
  await waitFor(`document.querySelector('[data-testid="sidebar-select-head"]') !== null`, "selection for archive");
  await clickRowIndex(2, { shift: true });
  await waitFor(`document.querySelectorAll('.sb-row-circle[data-checked]').length === 3`, "3 selected for archive");
  const beforeArchive = await evaluate(`document.querySelectorAll(${JSON.stringify(rowSelector)}).length`);
  await click('[data-testid="sidebar-select-archive"]');
  await waitFor(`document.querySelectorAll(${JSON.stringify(rowSelector)}).length === ${beforeArchive - 3}`, "rows hidden by archive");
  await waitFor(`document.querySelector('.toast button:not([aria-label])') !== null`, "archive undo toast");
  check(true, "批量归档立刻隐藏选中行并弹撤销 toast");
  await screenshot("06-archive-undo-toast");
  await click(".toast button:not([aria-label])");
  await waitFor(`document.querySelectorAll(${JSON.stringify(rowSelector)}).length === ${beforeArchive}`, "undo restores rows");
  check(true, "撤销归档恢复整批行");

  // 搜索词变化退出多选
  await clickRow("Delta newest", { ctrl: true });
  await waitFor(`document.querySelector('[data-testid="sidebar-select-head"]') !== null`, "selection for search");
  await setInput('[data-testid="sidebar-search"]', "Alpha");
  await waitFor(`document.querySelector('[data-testid="sidebar-select-head"]') === null`, "search exits selection");
  await waitFor(`document.querySelectorAll(${JSON.stringify(rowSelector)}).length === 1`, "search filters to Alpha");
  check(true, "改搜索词退出多选并过滤行");
  await setInput('[data-testid="sidebar-search"]', "");
  await waitFor(`document.querySelectorAll(${JSON.stringify(rowSelector)}).length === 4`, "search cleared");

  // ───── 5. 归档单个会话并等待提交，归档视图出现 / 再离开 ─────
  await clickRow("Gamma other folder", { ctrl: true });
  await waitFor(`document.querySelector('[data-testid="sidebar-select-head"]') !== null`, "selection gamma");
  await click('[data-testid="sidebar-select-archive"]');
  await waitFor(`${rowMatches("Gamma other folder")}.length === 0`, "gamma hidden");
  console.log("  waiting 8.6s for archive commit…");
  await sleep(8600);
  await waitFor(`document.querySelector('.toast') === null`, "archive toast gone", 5000);
  await click('[data-testid="sidebar-view-toggle"]');
  await waitFor(`document.querySelector('[data-testid="sidebar-view-archived"]') !== null`, "archived view entry");
  check(true, "有归档会话时视图菜单出现「归档」");
  await click('[data-testid="sidebar-view-archived"]');
  await waitFor(`${rowMatches("Gamma other folder")}.length === 1`, "gamma in archived view");
  check(
    await evaluate(`document.querySelector('[data-testid="sidebar-flatten"]').disabled === true`),
    "归档视图展平按钮禁用",
  );
  const storedDuringArchive = await evaluate("window.studio.getShellState()");
  check(storedDuringArchive.sidebarView !== "archived", "归档视图不写入 ShellState", storedDuringArchive.sidebarView);
  await screenshot("07-archived-view");

  // ───── 6. 收尾：设置最终视图状态，重启验证持久化 ─────
  await openView("path");
  await waitFor(`document.querySelector('[data-testid="sidebar-view-path"]') === null`, "view menu closed after path");
  await click('[data-testid="sidebar-flatten"]');
  await waitFor(`window.studio.getShellState().then(s => s.sidebarFlatten === true)`, "flatten persisted");
  await openView("recent");
  await waitFor(`window.studio.getShellState().then(s => s.sidebarView === "recent")`, "recent persisted");
  const beforeRestart = await evaluate("window.studio.getShellState()");
  check(
    beforeRestart.sidebarView === "recent" && beforeRestart.sidebarFlatten === true,
    "重启前已保存 recent + flatten",
    beforeRestart,
  );

  await stopApp();
  PORT = 9500 + Math.floor(Math.random() * 300);
  console.log(`[smoke] relaunching on port ${PORT}`);
  await launchApp();
  await waitFor(`document.querySelector('[data-testid="sidebar-history-head"]') !== null`, "sidebar head after restart");
  await waitFor(`document.querySelector('[data-testid="sidebar-flatten"]') !== null`, "sidebar controls after restart");
  const afterRestart = await evaluate("window.studio.getShellState()");
  check(
    afterRestart.sidebarView === "recent" && afterRestart.sidebarFlatten === true,
    "重启后 sidebarView / sidebarFlatten 持久化",
    afterRestart,
  );
  check(
    await evaluate(`document.querySelector('[data-testid="sidebar-flatten"]').getAttribute('aria-pressed') === 'true'`),
    "重启后展平按钮保持按下",
  );
  await waitFor(`${rowMatches("Alpha task session")}.length === 1`, "sessions reloaded after restart");
  await openView("semantic");
  await waitFor(`document.querySelector('[data-testid="sidebar-semantic-folder"]') !== null`, "semantic folder after restart");
  const restartedSemantic = await run(`
    const names = [...document.querySelectorAll('[data-testid="sidebar-semantic-folder"] .sb-group-name')].map(n => n.textContent);
    return { names, org: null };
  `);
  const orgAfter = await organize();
  const rootNamesAfter = orgAfter.folders.filter((f) => f.parentId === null).map((f) => f.name);
  check(
    orgAfter.folders.some((f) => f.name === "Work Updated" && f.parentId === null) &&
      orgAfter.folders.some((f) => f.id === zone.id && f.parentId === work.id) &&
      orgAfter.folders.some((f) => f.name === "Docs" && f.parentId === null) &&
      rootNamesAfter.indexOf("Work Updated") < rootNamesAfter.indexOf("Docs"),
    "重启后语义文件夹拖拽后的嵌套关系保留",
    orgAfter.folders,
  );
  check(
    restartedSemantic.names.includes("Work Updated") && restartedSemantic.names.includes("Docs"),
    "重启后语义树渲染完整",
    restartedSemantic.names,
  );
  check(
    await evaluate(`[...document.querySelectorAll('[data-testid="sidebar-semantic-folder"][data-folder-id="${work.id}"] [data-testid="task-row"], [data-testid="sidebar-semantic-folder"][data-folder-id="${work.id}"] [data-testid="sidebar-session"]')].some(r => r.textContent.includes("Delta newest"))`),
    "重启后会话语义归属保留",
  );
  const restartedOrder = await evaluate(`(() => {
    const order = (${JSON.stringify(semanticGroup)});
    return window.studio.getSidebarOrganize().then(o => o.itemOrder[order] ?? []);
  })()`);
  const alphaAt = restartedOrder.indexOf("sid:sess-alpha");
  const deltaAt = restartedOrder.indexOf("sid:sess-delta");
  check(alphaAt !== -1 && deltaAt !== -1 && alphaAt < deltaAt, "重启后手动行顺序保留", restartedOrder);
  check(
    await evaluate(`(() => {
      const section = document.querySelector('[data-testid="sidebar-semantic-folder"][data-folder-id="${work.id}"]');
      if (!section) return false;
      const names = [...section.querySelectorAll('.sb-row')].map(r => r.textContent);
      const a = names.findIndex(t => t.includes("Alpha task session"));
      const d = names.findIndex(t => t.includes("Delta newest"));
      return a !== -1 && d !== -1 && a < d;
    })()`),
    "重启后语义文件夹行顺序与手动顺序一致",
  );
} catch (error) {
  failures.push(error.message);
  console.error(`[smoke] error: ${error.message}`);
  try {
    console.error(
      fs
        .readFileSync(path.join(USER_DATA, "app.log"), "utf8")
        .split("\n")
        .slice(-30)
        .join("\n"),
    );
  } catch {
    // 没有日志
  }
} finally {
  await stopApp();
  if (!keep) {
    for (const dir of [USER_DATA, AGENT_DIR, path.dirname(OTHER_DIR)]) {
      try {
        fs.rmSync(dir, { recursive: true, force: true, maxRetries: 5, retryDelay: 300 });
      } catch (error) {
        console.error(`[smoke] could not remove ${dir}: ${error.message}`);
      }
    }
  } else {
    console.log(`[smoke] kept ${USER_DATA} ${AGENT_DIR} ${path.dirname(OTHER_DIR)}`);
  }
}

if (failures.length) {
  console.error(`[smoke] ${failures.length} failure(s)`);
  process.exit(1);
}
console.log("[smoke] all checks passed");
