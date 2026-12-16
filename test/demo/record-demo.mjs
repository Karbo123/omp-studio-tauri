#!/usr/bin/env node
// 演示视频录制（owner request，2026-12-14）：README 里内嵌的 GIF 从这里生成。
//
// 四段，可分开跑：
//   node test/demo/record-demo.mjs seed     — 在隔离 profile 里准备演示数据：小项目、主会话、额外的真实文件夹 /
//                                             合成会话（合法 omp 会话，不出现启动失败）、语义文件夹和彩色标签、多个打开的任务标签、
//                                             隐藏项目 / 回溯旧版本 / 孤立附属目录的演示数据，打开 Dynamic Workflow 并写好触发。
//   node test/demo/record-demo.mjs record   — 启动 release，按分镜驱动界面（真 omp、真模型），逐帧截图到 frames/，
//                                             时间轴（帧号 + 毫秒 + 分镜标记）写 timeline.json。
//   node test/demo/record-demo.mjs encode   — 用 ffmpeg ≥ 4.3（FFMPEG 环境变量，或 PATH 上的 ffmpeg）把分镜按
//                                             侧栏整理与多标签 / 会话管理 / 核心对话 / Dynamic Workflow / 会话图 加转场合成一条
//                                             docs/demo/demo.gif（两遍调色板），并打印尺寸、帧数、时长、大小。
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
import { smokeDaemonEnv } from "../parity/daemon-env.mjs";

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
const META = path.join(DEMO_ROOT, "meta.json");
const OUT_DIR = path.join(repoRoot, "docs/demo");
const CONFIG_DIR = "omp-studio-demo";
const PORT = 9411;
const MODEL_ID = "local/deepseek-v4.1-flash";
const DEMO_LEFT_SESSION_ID = "7d8e4d20-0005-4a01-8a01-000000000105";
const DEMO_HIDDEN_PROJECT_ID = "demo-hidden-project";
const DEMO_HIDDEN_SESSION_ID = "7d8e4d20-0006-4a01-8a01-000000000106";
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

/** 门（审批 / 提问）开着时答掉它：点第一个选项（审批门是 Yes）再点 Select。
 *  Ctrl+Enter 对"过期"的门不生效（Composer 的 tooOld 分支），所以直接点对话框里的元素。 */
async function clearGate() {
  const pending = await evaluate(`(() => {
    const input = document.querySelector('[data-testid="composer-input"]');
    return Boolean(input && (input.placeholder ?? "").includes("Ctrl+Enter"));
  })()`);
  if (!pending) return false;
  const findInCard = (names, selector) => `(() => {
    const card = document.querySelector(".tspi-ov-card");
    if (!card) return null;
    const nodes = Array.from(card.querySelectorAll(${JSON.stringify(selector)}));
    for (const name of ${JSON.stringify(names)}) {
      const hit = nodes.find((node) => (node.textContent ?? "").trim() === name);
      if (hit) {
        const box = hit.getBoundingClientRect();
        if (box.width > 0 && box.height > 0) return { x: box.x + box.width / 2, y: box.y + box.height / 2 };
      }
    }
    return null;
  })()`;
  const option = await evaluate(findInCard(["Yes", "是", "OK"], "button, [role='button'], li, .tspi-item"));
  if (option) {
    await clickPoint(option);
    await sleep(700);
  } else {
    const input = await waitFor('[data-testid="composer-input"]');
    if (input) await clickPoint(input);
    await sleep(300);
    await pressCtrlEnter();
    await sleep(1200);
  }
  const submit = await evaluate(findInCard(["Select", "Submit", "OK", "提交"], "button, [role='button'], .tspi-ov-foot *"));
  if (submit) {
    await clickPoint(submit);
    await sleep(1200);
  } else if (await evaluate(`Boolean(document.querySelector(".tspi-ov-card"))`)) {
    await pressEnter();
    await sleep(800);
  }
  console.log("[demo] answered the pending gate");
  return true;
}

// ---------------------------------------------------------------- 假光标 + 分镜标题（录进 GIF）
// CDP 截图拍不到系统光标，所以往页面里插一个跟着脚本移动的 SVG 光标；位移带 CSS 过渡，
// 截图是 7fps，每帧都落在插值位置上，看起来是连续移动。seed 阶段不装（没在录）。
// 每个分镜开头还会盖一张居中的标题卡（半透明遮罩 + 大字），只是覆盖在界面上，不是新页面。

let cursorReady = false;

async function installCursor() {
  cursorReady = await evaluate(`(() => {
    if (window.__demoCursor) return true;
    const style = document.createElement("style");
    style.textContent = [
      "#demo-title{position:fixed;inset:0;z-index:2147483646;pointer-events:none;display:flex;",
      "flex-direction:column;align-items:center;justify-content:center;gap:14px;background:rgba(8,9,12,.52);",
      "opacity:0;transition:opacity 260ms ease;font-family:system-ui,'Segoe UI','Microsoft YaHei',sans-serif;}",
      "#demo-title.on{opacity:1;}",
      "#demo-title .t{font-size:46px;font-weight:600;color:#fff;letter-spacing:.01em;",
      "text-shadow:0 4px 24px rgba(0,0,0,.55);transform:scale(.94);transition:transform 260ms ease;}",
      "#demo-title.on .t{transform:scale(1);}",
      "#demo-title .s{font-size:18px;color:rgba(255,255,255,.85);}",
      "#demo-cursor{position:fixed;left:0;top:0;z-index:2147483647;pointer-events:none;transform-origin:0 0;",
      "transition:transform 300ms cubic-bezier(.22,.61,.36,1);will-change:transform;}",
      "#demo-cursor .b{transform-origin:0 0;transition:transform 110ms ease;}",
    ].join("");
    document.documentElement.appendChild(style);

    const title = document.createElement("div");
    title.id = "demo-title";
    title.innerHTML = '<div class="t"></div><div class="s"></div>';
    document.documentElement.appendChild(title);
    window.__demoTitle = (main, sub = "") => {
      title.querySelector(".t").textContent = main;
      const line = title.querySelector(".s");
      line.textContent = sub;
      line.style.display = sub === "" ? "none" : "";
      title.classList.add("on");
    };
    window.__demoTitleHide = () => title.classList.remove("on");

    const node = document.createElement("div");
    node.id = "demo-cursor";
    node.innerHTML =
      '<div class="b"><svg width="24" height="24" viewBox="0 0 24 24" xmlns="http://www.w3.org/2000/svg"' +
      ' style="filter:drop-shadow(0 1px 1.5px rgba(0,0,0,.45))">' +
      '<path d="M2 1.5 2 19.9 6.9 15.1 10.2 22.3 13.6 20.7 10.3 13.6 16.9 13.3 Z"' +
      ' fill="#fff" stroke="#181818" stroke-width="1.4" stroke-linejoin="round"/></svg></div>';
    document.documentElement.appendChild(node);
    window.__demoCursor = (x, y, scale = 1) => {
      node.style.transform = "translate(" + (x - 2) + "px," + (y - 1.5) + "px)";
      node.querySelector(".b").style.transform = "scale(" + scale + ")";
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

/** 分镜开头盖一张居中标题卡（停留约 2.6s，由调用方再收起）。 */
async function showTitle(main, sub = "") {
  if (!cursorReady) return;
  await evaluate(`window.__demoTitle(${JSON.stringify(main)}, ${JSON.stringify(sub)})`);
}

async function hideTitle() {
  if (!cursorReady) return;
  await evaluate(`window.__demoTitleHide()`);
}

/** 视口坐标点一下；先 mouseMoved，悬停态能画出来。假光标先滑到位再按下（按 300ms 过渡等它到）。 */
async function clickPoint(point, button = "left", modifiers = 0) {
  if (!point) return false;
  await moveCursor(point.x, point.y);
  await call("Input.dispatchMouseEvent", { type: "mouseMoved", x: point.x, y: point.y, button: "none", modifiers });
  await sleep(340);
  await moveCursor(point.x, point.y, 0.82);
  await call("Input.dispatchMouseEvent", { type: "mousePressed", x: point.x, y: point.y, button, modifiers, clickCount: 1 });
  await call("Input.dispatchMouseEvent", { type: "mouseReleased", x: point.x, y: point.y, button, modifiers, clickCount: 1 });
  await sleep(140);
  await moveCursor(point.x, point.y, 1);
  return true;
}

/** 按住左键从 from 拖到 to（会话图框选），带假光标移动。 */
async function dragPoint(from, to, steps = 14) {
  if (!from || !to) return false;
  await hoverPoint(from);
  await sleep(260);
  await moveCursor(from.x, from.y, 0.82);
  await call("Input.dispatchMouseEvent", {
    type: "mousePressed",
    x: from.x,
    y: from.y,
    button: "left",
    buttons: 1,
    clickCount: 1,
  });
  for (let step = 1; step <= steps; step += 1) {
    const point = {
      x: from.x + ((to.x - from.x) * step) / steps,
      y: from.y + ((to.y - from.y) * step) / steps,
    };
    await moveCursor(point.x, point.y, 0.82);
    await call("Input.dispatchMouseEvent", {
      type: "mouseMoved",
      x: point.x,
      y: point.y,
      button: "left",
      buttons: 1,
    });
    await sleep(55);
  }
  await moveCursor(to.x, to.y, 0.82);
  await call("Input.dispatchMouseEvent", {
    type: "mouseReleased",
    x: to.x,
    y: to.y,
    button: "left",
    buttons: 0,
    clickCount: 1,
  });
  await sleep(160);
  await moveCursor(to.x, to.y, 1);
  return true;
}

async function hoverPoint(point) {
  if (!point) return;
  await moveCursor(point.x, point.y);
  await call("Input.dispatchMouseEvent", { type: "mouseMoved", x: point.x, y: point.y, button: "none" });
}

/** 点完或悬停后把真实指针挪到对话区中间：避免浏览器原生 title 提示在等待时盖住侧栏内容。 */
async function parkPointer() {
  const point = await evaluate("({ x: innerWidth * 0.62, y: innerHeight * 0.5 })");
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

/** 按文字找元素中心（任务行 / 标签 / 标签页字号不同，录制脚本不想绑死精确宽度）。 */
async function pointOfText(selector, text) {
  return evaluate(`(() => {
    const needle = ${JSON.stringify(text)};
    const nodes = Array.from(document.querySelectorAll(${JSON.stringify(selector)}));
    const node = nodes.find((candidate) => {
      const haystack = (candidate.getAttribute("title") ?? "") + "\\n" + (candidate.textContent ?? "");
      return haystack.includes(needle);
    });
    if (!node) return null;
    const box = node.getBoundingClientRect();
    if (box.width === 0 || box.height === 0) return null;
    return { x: box.x + box.width / 2, y: box.y + box.height / 2 };
  })()`);
}

async function waitForText(selector, text, timeoutMs = 20_000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    const point = await pointOfText(selector, text);
    if (point) return point;
    await sleep(200);
  }
  return null;
}

async function clickByText(selector, text, timeoutMs = 20_000) {
  const point = await waitForText(selector, text, timeoutMs);
  if (!point) throw new Error(`element not found by text: ${selector} / ${text}`);
  await clickPoint(point);
  return point;
}

/** seed 阶段用：在侧栏点开某个任务行（恢复任务并按真实交互登记一个打开的标签）。 */
async function clickSidebarRowByTitle(title, timeoutMs = 20_000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    const clicked = await evaluate(`(() => {
      const rows = Array.from(document.querySelectorAll('[data-testid="task-row"], [data-testid="sidebar-session"]'));
      const row = rows.find((candidate) => (candidate.textContent ?? "").includes(${JSON.stringify(title)}));
      const button = row?.querySelector(".sb-row-main");
      if (!(button instanceof HTMLElement)) return false;
      button.click();
      return true;
    })()`);
    if (clicked) return;
    await sleep(250);
  }
  throw new Error(`sidebar row not found: ${title}`);
}

/** 在顶栏点一个打开的任务标签（按标题文字）。 */
async function clickTaskTabByTitle(title, timeoutMs = 20_000) {
  return clickByText('[data-testid="task-tab"] .task-tab-main', title, timeoutMs);
}

async function typePrompt(text) {
  // 门开着时打字会进"拒绝"输入框、回车也不发送：先答掉再输入。
  for (let attempt = 0; attempt < 6; attempt += 1) {
    if (!(await clearGate())) break;
    await sleep(600);
  }
  const point = await waitFor('[data-testid="composer-input"]');
  if (!point) throw new Error("composer input not found");
  await clickPoint(point);
  await sleep(250);
  // 清掉遗留草稿：上一次没发出去的文本会留在 drafts.json 里，不清会拼在新文本前面。
  const ctrlA = { modifiers: 2, key: "a", code: "KeyA", windowsVirtualKeyCode: 65 };
  await call("Input.dispatchKeyEvent", { type: "keyDown", ...ctrlA });
  await call("Input.dispatchKeyEvent", { type: "keyUp", ...ctrlA });
  await sleep(120);
  const back = { key: "Backspace", code: "Backspace", windowsVirtualKeyCode: 8 };
  await call("Input.dispatchKeyEvent", { type: "keyDown", ...back });
  await call("Input.dispatchKeyEvent", { type: "keyUp", ...back });
  await sleep(150);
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
      ...smokeDaemonEnv(),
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

/** 等任务这一轮跑完（用 lastTurn.endedAt 区分新旧轮，发完 prompt 立刻返回上一轮的 completed 不算）。
 *  中途"等你确认"就答掉：needs_you 不算跑完，不然下一个 prompt 会进到门的拒绝输入框里。 */
async function waitTurn(taskId, previousEndedAt = null, timeoutMs = 300_000) {
  const deadline = Date.now() + timeoutMs;
  const read = () =>
    evaluate(
      `window.studio.listTasks().then((tasks) => { const task = tasks.find((t) => t.id === ${JSON.stringify(taskId)}); return { status: task?.lastTurn?.status ?? null, endedAt: task?.lastTurn?.endedAt ?? null }; })`,
    );
  while (Date.now() < deadline) {
    const state = await read();
    if (state.status === "needs_you") {
      await clearGate();
      await sleep(600);
      continue;
    }
    if (state.status !== null && state.status !== "running") {
      if (previousEndedAt === null || state.endedAt !== previousEndedAt) {
        // 状态偶尔闪一下（工具间隙的假结束）：连续两次一样才算真的跑完。
        await sleep(900);
        const again = await read();
        if (again.status === state.status && again.endedAt === state.endedAt) return state.status;
      }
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

/** 删掉指定任务（会话图录完之后删掉分叉任务；删任务会经 omp `/delete` 删掉会话文件）。 */
async function deleteTaskById(taskId) {
  if (!taskId) return false;
  const result = await evaluate(`window.studio.deleteTask(${JSON.stringify(taskId)}).then(
    () => ({ ok: true }),
    (error) => ({ ok: false, message: String(error?.message ?? error) }),
  )`);
  if (!result?.ok) {
    console.log(`[demo] WARN: fork delete failed: ${JSON.stringify(result)}`);
    return false;
  }
  const deadline = Date.now() + 15_000;
  while (Date.now() < deadline) {
    const present = await evaluate(`Boolean(document.querySelector('[data-testid="task-row"][data-flip-key="${taskId}"]'))`);
    if (!present) {
      console.log(`[demo] fork task ${taskId} deleted`);
      return true;
    }
    await sleep(250);
  }
  console.log(`[demo] WARN: fork row ${taskId} still visible after delete`);
  return false;
}

// ---------------------------------------------------------------- seed phase

/** omp 的会话桶：cwd 在临时目录下时是 `-tmp-<相对路径>`；在 home 下是 `-<相对路径>`（与真实 omp 会话目录一致）。 */
function ompBucketForCwd(cwd) {
  const normalized = path.resolve(cwd);
  const tempRoot = path.resolve(os.tmpdir());
  const home = path.resolve(os.homedir());
  const encode = (prefix, relative) =>
    `${prefix}${relative
      .replace(/[\\/]+/g, "-")
      .replace(/[^A-Za-z0-9._-]+/g, "-")
      .toLowerCase()}`;
  if (normalized.toLowerCase().startsWith(`${tempRoot.toLowerCase()}${path.sep}`)) {
    return encode("-tmp-", path.relative(tempRoot, normalized));
  }
  if (normalized.toLowerCase().startsWith(`${home.toLowerCase()}${path.sep}`)) {
    return encode("-", path.relative(home, normalized));
  }
  const parsed = path.parse(normalized);
  const rest = normalized.slice(parsed.root.length);
  const drive = parsed.root.replace(/[:\\/]/g, "");
  return encode(`--${drive}--`, rest).replace(/--$/, "--");
}

/** omp 的 title 行是定长预分配的（实测第一行 UTF-8 255 字节）；太短会让 `--resume` 报 header malformed。 */
function paddedTitleLine(title, at) {
  const base = { type: "title", v: 1, title, source: "auto", updatedAt: new Date(at).toISOString() };
  const text = JSON.stringify(base);
  const overhead = Buffer.byteLength(',"pad":""}', "utf8");
  const pad = " ".repeat(Math.max(0, 255 - Buffer.byteLength(text, "utf8") - overhead));
  return `${text.slice(0, -1)},"pad":${JSON.stringify(pad)}}`;
}

/**
 * 合成演示会话：给侧栏多文件夹、语义文件夹、标签、打开标签和会话管理页提供素材。
 * 必须是 omp 能 `--resume` 的合法会话：定长 title 行、model_change、带 model/provider/usage 的回答；
 * 否则点开标签时 omp 以 1 退出，侧栏就会出现失败红叉。
 */
function syntheticSessionFile({ id, title, cwd, at, question, answer }) {
  const iso = new Date(at).toISOString();
  const runtime = { version: "19.6.1" };
  const [provider, ...modelParts] = MODEL_ID.split("/");
  const model = modelParts.join("/");
  const lines = [
    paddedTitleLine(title, at),
    JSON.stringify({ type: "session", version: 3, id, timestamp: iso, cwd }),
    JSON.stringify({
      type: "model_change",
      id: `${id}-m`,
      parentId: null,
      timestamp: iso,
      runtime,
      model: MODEL_ID,
      resolvedModelIsFallback: false,
    }),
    JSON.stringify({
      type: "thinking_level_change",
      id: `${id}-t`,
      parentId: `${id}-m`,
      timestamp: iso,
      runtime,
      thinkingLevel: "high",
      configured: null,
    }),
    JSON.stringify({
      type: "message",
      id: `${id}-u`,
      parentId: `${id}-t`,
      timestamp: iso,
      runtime,
      message: {
        role: "user",
        content: [{ type: "text", text: question }],
        attribution: "user",
        timestamp: at,
      },
    }),
    JSON.stringify({
      type: "message",
      id: `${id}-a`,
      parentId: `${id}-u`,
      timestamp: new Date(at + 1000).toISOString(),
      runtime,
      message: {
        role: "assistant",
        content: [{ type: "text", text: answer }],
        api: "openai-responses",
        provider,
        model,
        usage: {
          input: 240,
          output: 48,
          cacheRead: 0,
          cacheWrite: 0,
          totalTokens: 288,
          cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, total: 0 },
        },
        stopReason: "stop",
        timestamp: at + 1000,
      },
    }),
  ];
  return `${lines.join("\n")}\n`;
}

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

// seed 的第二阶段：这些短问答把会话撑到 ~50 条消息。会话图上的刻度会密起来，hero 的滚动也更有内容；
// 问题都贴着演示项目问，模型基本不用跑工具（快，也不容易跑偏）。
const FILLER_QUESTIONS = [
  "用一句话说明 store.ts 里 TaskStore 的职责",
  "todo / doing / done 三种状态分别渲染到看板的哪一列？",
  "board.ts 是怎么把任务按状态分组的？",
  "这个项目的测试文件叫什么，覆盖了哪些行为？",
  "npm start 会做什么？",
  "Task 类型现在有哪些字段？",
  "如果要加一个 priority 字段，需要动哪几个文件？",
  "store.ts 里的函数命名风格是什么？",
  "看板的列标题是在哪里定义的？",
  "测试里怎么构造一个临时任务？",
  "这个项目用了哪些运行时依赖？",
  "package.json 里的 scripts 有哪些？",
  "README 里怎么描述这个项目的定位？",
  "如果要把 done 改名叫 archived，影响哪些地方？",
  "board.ts 有没有处理空列的情况？",
  "这个项目开了 TypeScript 的严格模式吗？",
  "测试断言用的是哪套风格？",
  "store.ts 里删除任务的函数是怎么写的？",
  "任务标题为空时界面显示什么？",
  "CONTRIBUTING.md 里提到了哪些命令？",
  "看板渲染是同步还是异步的？",
  "如果要支持拖拽换列，改动会落在哪些文件？",
  "用三句话总结这个项目的整体设计",
];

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
  // 关键词自动触发要 keywordTriggerEnabled（插件读的是这个文件，不看 PI_CONFIG_DIR）：备份完把开关写进去，
  // encode 阶段整体还原。arming 的指令是隐藏消息（display:false），对话里只留用户那句自然的话。
  try {
    const seeded = fs.existsSync(realSettings) ? JSON.parse(fs.readFileSync(realSettings, "utf8") || "{}") : {};
    seeded.keywordTriggerEnabled = true;
    fs.mkdirSync(path.dirname(realSettings), { recursive: true });
    fs.writeFileSync(realSettings, `${JSON.stringify(seeded, null, 2)}\n`);
    console.log("[demo] keyword trigger enabled in ~/.omp/workflows/settings.json");
  } catch (error) {
    console.log(`[demo] WARN: could not enable the keyword trigger: ${error}`);
  }
  console.log("[demo] profile ready");

  let seeded = null;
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

    // 第二轮：新建文件（写工具卡片 + diff，不像 edit 那样有"匹配失败"的误报尾巴）。
    const beforeTurn2 = await lastEndedAt(taskId);
    await typePrompt("给项目加一个 CONTRIBUTING.md，用几句话说明怎么安装依赖和跑测试");
    const second = await waitTurn(taskId, beforeTurn2);
    console.log(`[demo] turn 2: ${second}`);
    await sleep(1000);

    // 工具调用可能弹"等你确认"：批准掉，让任务回到空闲（不然录制时输入框是拒绝模式）。
    for (let attempt = 0; attempt < 20; attempt += 1) {
      const approved = await clearGate();
      if (!approved) break;
      const settled = await waitTurn(taskId, await lastEndedAt(taskId), 300_000);
      console.log(`[demo] after gate ${attempt + 1}: ${settled}`);
      await sleep(800);
    }

    // 灌一批短问答：会话撑到 ~50 条消息（会话图刻度更密，hero 的滚动更有内容）。
    for (const [index, question] of FILLER_QUESTIONS.entries()) {
      const before = await lastEndedAt(taskId);
      await typePrompt(question);
      const settled = await waitTurn(taskId, before, 90_000);
      if (settled === "timeout") console.log(`[demo] WARN: filler ${index + 1} timed out`);
      await sleep(250);
    }
    console.log(`[demo] filler turns done: ${FILLER_QUESTIONS.length}`);

    // 分叉不提前 seed：录会话图时现场点「从这里新建会话」，并立刻演示左边的父子行。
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

    // 额外演示数据：三个真实文件夹，各有自己的合成会话；用来展示路径视图多文件夹、语义文件夹树、彩色标签和多标签页。
    const now = Date.now();
    const designDir = path.join(DEMO_ROOT, "projects", "design-notes");
    const docsDir = path.join(DEMO_ROOT, "projects", "docs-site");
    const releaseDir = path.join(DEMO_ROOT, "projects", "release-tools");
    fs.mkdirSync(designDir, { recursive: true });
    fs.mkdirSync(docsDir, { recursive: true });
    fs.mkdirSync(releaseDir, { recursive: true });
    fs.writeFileSync(path.join(designDir, "README.md"), "# design-notes\n\n看板交互稿与评审记录。\n");
    fs.writeFileSync(path.join(docsDir, "README.md"), "# docs-site\n\nAPI reference and release notes.\n");
    fs.writeFileSync(path.join(releaseDir, "package.json"), '{\n  "name": "release-tools"\n}\n');
    const demoExtras = [
      {
        key: "design",
        id: "7d8e4d20-0001-4a01-8a01-000000000101",
        title: "看板交互稿",
        cwd: designDir,
        at: now - 4 * 60_000,
        question: "帮我把看板交互稿的要点列一下",
        answer: "交互稿已整理：顶部是三列状态栏，任务卡片拖动时显示落点，右侧保留筛选和搜索入口。",
      },
      {
        key: "api",
        id: "7d8e4d20-0002-4a01-8a01-000000000102",
        title: "接口文档校对",
        cwd: docsDir,
        at: now - 3 * 60_000,
        question: "核对一下接口文档里任务创建和移动的字段",
        answer: "已校对 3 处接口说明，建议统一 `POST /tasks` 的请求字段命名，并补上状态迁移示例。",
      },
      {
        key: "release",
        id: "7d8e4d20-0003-4a01-8a01-000000000103",
        title: "发布说明整理",
        cwd: docsDir,
        at: now - 2 * 60_000,
        question: "把这一版的发布说明整理成三条",
        answer: "发布说明整理完成：新增侧栏多视图整理，优化彩色标签片显示，补充队列消息排序说明。",
      },
      {
        key: "tests",
        id: "7d8e4d20-0004-4a01-8a01-000000000104",
        title: "回归测试清单",
        cwd: releaseDir,
        at: now - 1 * 60_000,
        question: "列一份发布前的回归测试清单",
        answer: "回归清单：多选批量操作、路径视图排序、语义文件夹跨层拖拽、标签筛选与多标签页切换。",
      },
    ];
    // 合成会话必须放在 omp 按 cwd 算出的项目桶里，并且是合法会话头；否则点开标签时 omp 启动失败会出现红叉。
    for (const item of demoExtras) {
      const bucket = path.join(AGENT_DIR, "sessions", ompBucketForCwd(item.cwd));
      fs.mkdirSync(bucket, { recursive: true });
      const file = path.join(bucket, `${item.id}.jsonl`);
      fs.writeFileSync(file, syntheticSessionFile(item));
      fs.utimesSync(file, new Date(item.at), new Date(item.at));
    }
    const extra = {};
    for (const item of demoExtras) {
      const task = await evaluate(`window.studio.resumeSession(${JSON.stringify(item.id)})`);
      extra[item.key] = { ...item, taskId: task.id };
      console.log(`[demo] extra task ${item.title}: ${task.id}`);
      await sleep(1000);
    }
    // 等所有合成任务真的和 omp 握上手并进入空闲；任何一个 error 都直接让 seed 失败，别把失败红叉录进视频。
    const extraTaskIds = new Set(Object.values(extra).map((item) => item.taskId));
    const extraStartDeadline = Date.now() + 45_000;
    while (Date.now() < extraStartDeadline) {
      const states = (await evaluate("window.studio.listTasks()")).filter((task) => extraTaskIds.has(task.id));
      const errored = states.find((task) => task.status === "error" || task.error);
      if (errored) {
        throw new Error(`demo extra task failed to start: ${errored.title}: ${JSON.stringify(errored.error)}`);
      }
      if (states.length === extraTaskIds.size && states.every((task) => task.status !== "starting" && task.status !== "running")) {
        break;
      }
      await sleep(500);
    }
    const mainTitle = "看板重构 · 主会话";
    await evaluate(`window.studio.renameTask(${JSON.stringify(taskId)}, ${JSON.stringify(mainTitle)})`);
    await sleep(500);
    // 刷新侧栏（新项目 / 新任务 / 文件夹）（渲染进程要看到这些额外数据）。
    await evaluate(`document.querySelector('[data-testid="sidebar-refresh"]')?.click()`);
    await sleep(1500);

    const refOf = async (id) => {
      const ref = await evaluate(`window.studio.getTaskSessionRef(${JSON.stringify(id)})`);
      if (!ref?.sessionId) throw new Error(`missing session ref for task ${id}`);
      return ref.sessionId;
    };
    const sessionIds = {
      main: await refOf(taskId),
      design: await refOf(extra.design.taskId),
      api: await refOf(extra.api.taskId),
      release: await refOf(extra.release.taskId),
      tests: await refOf(extra.tests.taskId),
    };
    const folderIds = await evaluate(`(async () => {
      const make = async (name, parentId) => {
        const org = await window.studio.createSemanticFolder(name, parentId);
        const folder = org.folders.find((candidate) => candidate.name === name && candidate.parentId === parentId);
        if (!folder) throw new Error("create folder failed: " + name);
        return folder.id;
      };
      const product = await make("产品", null);
      const core = await make("核心会话", product);
      const design = await make("交互设计", product);
      const docs = await make("文档与发布", null);
      const api = await make("API 文档", docs);
      const release = await make("发布说明", docs);
      const quality = await make("质量保障", null);
      const tests = await make("回归测试", quality);
      return { product, core, design, docs, api, release, quality, tests };
    })()`);
    await evaluate(`(async () => {
      const tags = ${JSON.stringify({
        main: ["核心", "重构", "工作流", "长会话", "待评审"],
        design: ["设计", "前端", "待评审"],
        api: ["文档", "API", "进行中"],
        release: ["文档", "发布"],
        tests: ["测试", "前端", "质量"],
      })};
      await window.studio.setSessionTags(${JSON.stringify(sessionIds.main)}, tags.main);
      await window.studio.setSessionTags(${JSON.stringify(sessionIds.design)}, tags.design);
      await window.studio.setSessionTags(${JSON.stringify(sessionIds.api)}, tags.api);
      await window.studio.setSessionTags(${JSON.stringify(sessionIds.release)}, tags.release);
      await window.studio.setSessionTags(${JSON.stringify(sessionIds.tests)}, tags.tests);
      const folders = ${JSON.stringify(folderIds)};
      await window.studio.assignSessionFolder(${JSON.stringify(sessionIds.main)}, folders.core);
      await window.studio.assignSessionFolder(${JSON.stringify(sessionIds.design)}, folders.design);
      await window.studio.assignSessionFolder(${JSON.stringify(sessionIds.api)}, folders.api);
      await window.studio.assignSessionFolder(${JSON.stringify(sessionIds.release)}, folders.release);
      await window.studio.assignSessionFolder(${JSON.stringify(sessionIds.tests)}, folders.tests);
    })()`);
    await sleep(800);

    // 先切到「最近」视图，所有任务平铺在一列里，不受路径视图刷新 / 文件夹折叠影响；
    // 顶栏打开四个标签：主会话 + 看板交互稿 + 接口文档校对 + 回归测试清单；最后回到主会话。
    await clickSelector('[data-testid="sidebar-view-toggle"]');
    await sleep(500);
    await clickSelector('[data-testid="sidebar-view-recent"]');
    await sleep(1000);
    await clickSidebarRowByTitle(mainTitle);
    await sleep(500);
    await clickSidebarRowByTitle("看板交互稿");
    await sleep(900);
    await clickSidebarRowByTitle("接口文档校对");
    await sleep(900);
    await clickSidebarRowByTitle("回归测试清单");
    await sleep(900);
    await clickSidebarRowByTitle(mainTitle);
    await sleep(1000);
    const openTabs = [taskId, extra.design.taskId, extra.api.taskId, extra.tests.taskId];
    const folderKey = (dir) => dir.replace(/\\/g, "/").replace(/\/+$/, "").toLowerCase();
    await evaluate(`window.studio.setShellState(${JSON.stringify({
      sidebarWidth: 320,
      sidebarView: "path",
      sidebarFlatten: false,
      sidebarFilesOpen: false,
      folderOrder: [folderKey(designDir), folderKey(docsDir), folderKey(releaseDir)],
      openTabs,
      activeTab: taskId,
      taskColors: {
        [taskId]: 1,
        [extra.design.taskId]: 3,
        [extra.api.taskId]: 5,
        [extra.tests.taskId]: 2,
      },
    })})`);
    await sleep(1500);
    const tabCount = await evaluate(`document.querySelectorAll('[data-testid="task-tab"]').length`);
    console.log(`[demo] open tabs visible: ${tabCount}`);
    const meta = {
      mainTaskId: taskId,
      titles: {
        main: mainTitle,
        design: "看板交互稿",
        api: "接口文档校对",
        release: "发布说明整理",
        tests: "回归测试清单",
      },
      taskIds: {
        main: taskId,
        design: extra.design.taskId,
        api: extra.api.taskId,
        release: extra.release.taskId,
        tests: extra.tests.taskId,
      },
      sessionIds,
      folderIds,
    };
    fs.writeFileSync(META, JSON.stringify(meta, null, 2));
    const tasks = await evaluate("window.studio.listTasks()");
    console.log(`[demo] tasks after seed: ${tasks.map((task) => task.id).join(", ")}`);
    seeded = { taskId, now };
  } finally {
    await quit();
  }
  if (seeded) seedSessionManagementFixtures(seeded);
}

/** seed 完 quit 之后改 tasks.json / 写附属文件：隐藏项目、回溯旧版本、孤立附属目录（会话管理分镜用）。 */
function seedSessionManagementFixtures({ taskId, now }) {
  const tasksFile = path.join(USER_DATA, "tasks.json");
  if (!fs.existsSync(tasksFile)) {
    console.log("[demo] WARN: tasks.json missing; skipping session management fixtures");
    return;
  }
  const store = JSON.parse(fs.readFileSync(tasksFile, "utf8"));
  const mainTask = store.tasks?.find((task) => task.id === taskId);
  if (!mainTask?.sessionFile) {
    console.log("[demo] WARN: main task missing; skipping session management fixtures");
    return;
  }
  const mainProject = store.projects?.find((project) => project.id === mainTask.projectId);
  const mainCwd = mainTask.cwd ?? mainProject?.path ?? path.join(USER_DATA, "chats");
  const mainBucket = path.dirname(mainTask.sessionFile);

  // 回溯旧版本：同一任务桶里的另一个旧会话文件，被 mainTask.leftSessionFiles 隐藏（不会出现在 Chat Graph）。
  const leftOldFile = path.join(mainBucket, `2026-12-10T09-30-00-000Z_${DEMO_LEFT_SESSION_ID}.jsonl`);
  fs.writeFileSync(
    leftOldFile,
    syntheticSessionFile({
      id: DEMO_LEFT_SESSION_ID,
      title: "看板重构 · 回溯前",
      cwd: mainCwd,
      at: now - 6 * 60_000,
      question: "先读一下这个项目，用一句话介绍它是做什么的",
      answer: "这是回溯前的旧版本快照：保留了读项目和生成贡献指南之前的对话历史。",
    }),
  );
  fs.utimesSync(leftOldFile, new Date(now - 6 * 60_000), new Date(now - 6 * 60_000));
  mainTask.leftSessionFiles = [leftOldFile];

  // 被移出列表的项目：项目 hidden=true，里面有一条历史会话；会话管理页显示「已移出列表的项目」。
  const hiddenDir = path.join(DEMO_ROOT, "projects", "hidden-demo");
  fs.mkdirSync(hiddenDir, { recursive: true });
  fs.writeFileSync(path.join(hiddenDir, "README.md"), "# hidden-demo\n\n移出列表的演示项目；数据仍在，可恢复到侧栏。\n");
  const hiddenBucket = path.join(AGENT_DIR, "sessions", ompBucketForCwd(hiddenDir));
  fs.mkdirSync(hiddenBucket, { recursive: true });
  const hiddenFile = path.join(hiddenBucket, `2026-12-11T10-00-00-000Z_${DEMO_HIDDEN_SESSION_ID}.jsonl`);
  fs.writeFileSync(
    hiddenFile,
    syntheticSessionFile({
      id: DEMO_HIDDEN_SESSION_ID,
      title: "旧版官网改版",
      cwd: hiddenDir,
      at: now - 20 * 60_000,
      question: "整理旧版官网改版的待办",
      answer: "旧版官网改版的待办已整理；项目从侧栏移出列表，但会话数据仍保留在磁盘上。",
    }),
  );
  if (!store.projects.some((project) => project.id === DEMO_HIDDEN_PROJECT_ID)) {
    store.projects.push({
      id: DEMO_HIDDEN_PROJECT_ID,
      name: "hidden-demo",
      path: hiddenDir,
      hidden: true,
    });
  }

  // 孤立附属目录：没有同名 .jsonl 的附属目录，里面有子代理记录、变更追踪、local 日志和 blobs 缓存。
  const orphanDir = path.join(mainBucket, "orphan-demo");
  fs.mkdirSync(path.join(orphanDir, "local"), { recursive: true });
  fs.mkdirSync(path.join(orphanDir, "blobs"), { recursive: true });
  fs.writeFileSync(path.join(orphanDir, "Agent.jsonl"), "旧子代理记录（演示用的孤立附属目录）\n");
  fs.writeFileSync(path.join(orphanDir, "changes.jsonl"), '{"type":"demo","entries":12}\n');
  fs.writeFileSync(path.join(orphanDir, "local", "0.log"), "工具输出日志（演示用的孤立附属目录）\n");
  fs.writeFileSync(path.join(orphanDir, "blobs", "demo-cache"), Buffer.alloc(64 * 1024, 1));

  fs.writeFileSync(tasksFile, `${JSON.stringify(store, null, 2)}\n`);
  console.log("[demo] session management fixtures: hidden project, rewind old version, orphan folder");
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

/** 等 workflow 面板里出现运行（顺带把"等你确认"答掉）。 */
async function waitForRun(timeoutMs) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (await clearGate()) continue;
    const visible = await evaluate(`(() => {
      const panel = document.querySelector('[data-testid="workflows-panel"]');
      if (!panel) return false;
      return panel.querySelector('[data-testid="workflows-empty"]') === null;
    })()`);
    if (visible) return true;
    await sleep(1500);
  }
  return false;
}

async function phaseRecord() {
  if (!fs.existsSync(exe)) throw new Error(`missing binary: ${exe}`);
  if (!fs.existsSync(META)) throw new Error(`missing demo metadata: ${META} (run seed first)`);
  const meta = JSON.parse(fs.readFileSync(META, "utf8"));
  fs.rmSync(FRAMES, { recursive: true, force: true });
  fs.mkdirSync(FRAMES, { recursive: true });
  await launch();
  try {
    // 恢复上次打开的任务：等界面稳下来，先把可能挂着的"等你确认"全部批掉。
    await sleep(4000);
    for (let attempt = 0; attempt < 10; attempt += 1) {
      if (!(await clearGate())) break;
      await sleep(500);
    }
    await sleep(1500);
    // 上一次录制留在 drafts.json 里的草稿会显示在输入框里：趁还没开录清掉（此时还没有假光标）。
    const stale = await waitFor('[data-testid="composer-input"]', 5_000);
    if (stale) {
      await clickPoint(stale);
      await sleep(200);
      const ctrlA = { modifiers: 2, key: "a", code: "KeyA", windowsVirtualKeyCode: 65 };
      await call("Input.dispatchKeyEvent", { type: "keyDown", ...ctrlA });
      await call("Input.dispatchKeyEvent", { type: "keyUp", ...ctrlA });
      await sleep(120);
      const back = { key: "Backspace", code: "Backspace", windowsVirtualKeyCode: 8 };
      await call("Input.dispatchKeyEvent", { type: "keyDown", ...back });
      await call("Input.dispatchKeyEvent", { type: "keyUp", ...back });
      await sleep(250);
    }
    await installCursor();
    const captureLoop = startCapture();
    const director = (async () => {
      // 1) 会话图：标题卡 → 右键会话 → 会话图 → 点刻度 → 扫曲线 → 现场「从这里新建会话」分叉 → 回主会话看两条线 → 框选 / 菜单 / 精确删除分叉线。
      mark("gif:graph:start");
      await showTitle("会话图编辑", "现场分叉 · 框选多线 · 精确删除 / 合并 / 压缩摘要");
      await sleep(2600);
      await hideTitle();
      await sleep(600);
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
      // 沿最长的曲线扫一遍：刻度是指针靠近才画的，扫过去全部点亮（主线有 25 个刻度）。
      const sweep = await evaluate(`(() => {
        const dialog = document.querySelector('[data-testid="chat-graph-dialog"]');
        if (!dialog) return [];
        const paths = Array.from(dialog.querySelectorAll('[data-testid="chat-graph-curve"] path'));
        if (paths.length === 0) return [];
        const path = paths.reduce((best, node) => (node.getTotalLength() > best.getTotalLength() ? node : best));
        const ctm = path.getScreenCTM();
        const total = path.getTotalLength();
        const out = [];
        for (let i = 0; i <= 28; i += 1) {
          const point = path.getPointAtLength((total * i) / 28).matrixTransform(ctm);
          out.push({ x: point.x, y: point.y });
        }
        return out;
      })()`);
      for (const point of sweep) {
        await hoverPoint(point);
        await sleep(70);
      }
      await sleep(600);
      // 现场分叉：选一个靠后的用户消息刻度，点「从这里新建会话」，让左侧真正出现父子两行（不是提前 seed 的）。
      const graphDialogSelector = '[data-testid="chat-graph-dialog"]';
      let forkTick = -1;
      for (let index = 0; index < 6; index += 1) {
        try {
          await clickGraphTick(index);
        } catch {
          break;
        }
        const hasFork = await evaluate(
          `Boolean(document.querySelector('${graphDialogSelector} [data-testid="chat-graph-fork-before"]'))`,
        );
        if (hasFork) forkTick = index;
        await sleep(180);
      }
      let liveForkTaskId = null;
      if (forkTick >= 0) {
        await clickGraphTick(forkTick);
        await sleep(500);
        const forkButton = await centerOf(`${graphDialogSelector} [data-testid="chat-graph-fork-before"]`);
        if (forkButton) await hoverPoint(forkButton);
        await sleep(1300);
        const beforeForkIds = new Set((await evaluate("window.studio.listTasks()")).map((task) => task.id));
        await clickSelector(`${graphDialogSelector} [data-testid="chat-graph-fork-before"]`);
        liveForkTaskId = await waitForNewTask(beforeForkIds, 30_000);
        console.log(`[demo] live fork task id: ${liveForkTaskId}`);
        await sleep(1200);
        // 给分叉任务一个可辨认的标题，避免顶栏 / 侧栏出现两条同名会话；这是演示数据的命名，不是隐藏操作。
        await evaluate(`window.studio.renameTask(${JSON.stringify(liveForkTaskId)}, "看板重构 · 分叉")`);
        await sleep(800);
        // 焦点已经切到分叉子任务：让左侧父子行停一下，观众能看清这就是上一步「从这里新建会话」产生的。
        const childRow = await centerOf(`[data-testid="task-row"][data-flip-key="${liveForkTaskId}"]`);
        if (childRow) await moveCursor(childRow.x, childRow.y);
        await sleep(1700);
        // 切回主会话再打开会话图：现在图里有主会话和分叉两条线，接着演示精确删除分叉。
        await clickTaskTabByTitle(meta.titles.main);
        await parkPointer();
        await sleep(1400);
        await openChatGraph(meta.mainTaskId);
        await sleep(1600);
      } else {
        console.log("[demo] WARN: no user tick in the graph; skipping live fork");
      }
      // 画布编辑：先关掉刻度的卡片（重新打开会话图后本来就没有卡片），再拖动框选全部线条，右键查看合并 / 压缩 / 删除菜单。
      if (await evaluate(`Boolean(document.querySelector('${graphDialogSelector} [data-testid="chat-graph-card"]'))`)) {
        await pressEscape();
        await sleep(500);
        if (await evaluate(`Boolean(document.querySelector('[data-testid="chat-graph-compress-menu"]'))`)) {
          await pressEscape();
          await sleep(300);
        }
      }
      await sleep(700);
      const graphCanvas = await evaluate(`(() => {
        const box = document.querySelector('[data-testid="chat-graph-dialog"] .chat-graph-canvas')?.getBoundingClientRect();
        if (!box) return null;
        return { left: box.left, top: box.top, right: box.right, bottom: box.bottom, width: box.width, height: box.height };
      })()`);
      if (graphCanvas) {
        await dragPoint(
          { x: graphCanvas.left + 14, y: graphCanvas.top + 14 },
          { x: graphCanvas.right - 14, y: graphCanvas.bottom - 14 },
        );
        await sleep(1300);
        const blank = { x: graphCanvas.right - 34, y: graphCanvas.bottom - 34 };
        await clickPoint(blank, "right");
        await sleep(900);
        const mergeItem = await centerOf('[data-testid="chat-graph-menu"] [data-testid="chat-graph-merge"]');
        if (mergeItem) {
          await hoverPoint(mergeItem);
          await sleep(1000);
        }
        await clickSelector('[data-testid="chat-graph-menu"] [data-testid="chat-graph-compress"]');
        await sleep(1200);
        const softItem = await centerOf('[data-testid="chat-graph-compress-menu"] [data-testid="chat-graph-compress-soft"]');
        if (softItem) {
          await hoverPoint(softItem);
          await sleep(1300);
        }
        await pressEscape();
        await sleep(700);
        // 只选中分叉会话的曲线，演示删除确认框里的会话标题和安全删除；保留主会话曲线。
        await clickPoint(blank);
        await sleep(500);
        const forkSession = await evaluate(`(async () => {
          const tasks = await window.studio.listTasks();
          const fork = tasks.find((task) => task.id === ${JSON.stringify(liveForkTaskId)});
          const main = tasks.find((task) => task.id === ${JSON.stringify(meta.mainTaskId)});
          if (!fork?.sessionFile || !main) return null;
          const graph = await window.studio.getProjectChatGraph(main.cwd);
          const session = graph.sessions.find((entry) => entry.taskId === fork.id || entry.file === fork.sessionFile);
          return session ? { id: session.id, title: session.title } : null;
        })()`);
        let forkCurve = null;
        if (forkSession) {
          forkCurve = await evaluate(`(() => {
            const prefix = ${JSON.stringify(`${forkSession.id}:`)};
            const group = [...document.querySelectorAll('[data-testid="chat-graph-curve"]')]
              .find((node) => node.getAttribute('data-curve-id')?.startsWith(prefix));
            const path = group?.querySelector('path');
            if (!path) return null;
            const ctm = path.getScreenCTM();
            const point = path.getPointAtLength(path.getTotalLength() * 0.55).matrixTransform(ctm);
            return { x: point.x, y: point.y };
          })()`);
        }
        if (forkCurve) {
          await clickPoint(forkCurve);
          await sleep(900);
          await clickPoint(blank, "right");
          await sleep(750);
          await clickSelector('[data-testid="chat-graph-menu"] [data-testid="chat-graph-delete-lines"]');
          await waitFor('[data-testid="chat-graph-delete-dialog"]', 5_000);
          await sleep(2200);
          await clickSelector('[data-testid="chat-graph-delete-dialog-confirm"]');
          mark("gif:graph:cut");
          const forkPrefix = `${forkSession.id}:`;
          const deleteDeadline = Date.now() + 20_000;
          while (Date.now() < deleteDeadline) {
            const stillThere = await evaluate(`[...document.querySelectorAll('[data-testid="chat-graph-curve"]')]
              .some((node) => node.getAttribute('data-curve-id')?.startsWith(${JSON.stringify(forkPrefix)}))`);
            if (!stillThere) break;
            await sleep(350);
          }
          await sleep(1400);
          mark("gif:graph:resume");
        } else {
          console.log("[demo] WARN: fork curve not found for delete scene");
        }
        await sleep(500);
      }
      mark("gif:graph:end");
      await evaluate(`document.querySelector('[data-testid="chat-graph-dialog-close"]')?.click()`);
      await sleep(500);
      // 2) 图录完了：删掉刚才的分叉任务（删任务会删会话文件，所以放到图之后）；侧栏在下面的侧栏分镜里不再留着父子行。
      const forkStillExists =
        liveForkTaskId !== null &&
        (await evaluate(
          `window.studio.listTasks().then((tasks) => tasks.some((task) => task.id === ${JSON.stringify(liveForkTaskId)}))`,
        ));
      if (forkStillExists) await deleteTaskById(liveForkTaskId);
      await sleep(1200);
      // 路径视图默认只展开当前选中任务所在的文件夹：先点开其余真实文件夹，让多文件夹分组和行内标签都露出来。
      await evaluate(`(() => {
        for (const button of document.querySelectorAll('[data-testid="sidebar-folder"] .sb-group-toggle[data-collapsed="true"]')) {
          button.click();
        }
        return true;
      })()`);
      await sleep(800);

      // 3) 侧栏整理与多标签：路径多文件夹 → 视图菜单 → 语义嵌套文件夹 / 数量 → 标签筛选 → 多选批量菜单 → 顶栏切标签。
      mark("gif:sidebar:start");
      await showTitle("侧栏整理与多标签", "路径 / 语义 / 标签视图 · 多选批量操作 · 彩色标签片 · 多标签页");
      await sleep(2000);
      await hideTitle();
      await sleep(400);
      // 路径视图：真实文件夹分组（默认文件夹 + design-notes / docs-site / release-tools）。
      // 不用 hoverPoint：真实鼠标悬停 1 秒会弹出原生路径提示，改只移假光标看布局。
      const pathHead = await centerOf('[data-testid="sidebar-folder"][data-default] .sb-group-toggle');
      if (pathHead) await moveCursor(pathHead.x, pathHead.y);
      await sleep(800);
      const designHead = await pointOfText('[data-testid="sidebar-folder"] .sb-group-toggle', "design-notes");
      if (designHead) await moveCursor(designHead.x, designHead.y);
      await sleep(500);
      // 打开视图菜单：四个分类视图都带图标和说明。
      await clickSelector('[data-testid="sidebar-view-toggle"]');
      await parkPointer();
      await sleep(1200);
      // 语义视图：自建嵌套文件夹树、每个文件夹右侧数量、行内多行彩色标签。
      await clickSelector('[data-testid="sidebar-view-semantic"]');
      await parkPointer();
      await sleep(1100);
      const newFolderButton = await waitFor('[data-testid="sidebar-semantic-new"]', 3_000);
      if (newFolderButton) {
        await hoverPoint(newFolderButton);
        await sleep(900);
      }
      const nested = await pointOfText('[data-testid="sidebar-semantic-folder"] .sb-group-toggle', "核心会话");
      if (nested) await moveCursor(nested.x, nested.y);
      await sleep(700);
      const semanticRow = await pointOfText('[data-testid="task-row"] .sb-row-main', meta.titles.main);
      if (semanticRow) await moveCursor(semanticRow.x, semanticRow.y);
      await sleep(1000);
      // 标签视图：彩色标签筛选条 + 所有会话的标签片；点「前端」只看相关会话。
      await clickSelector('[data-testid="sidebar-view-toggle"]');
      await parkPointer();
      await sleep(400);
      await clickSelector('[data-testid="sidebar-view-tags"]');
      await parkPointer();
      await sleep(1000);
      const tagBarPoint = await pointOfText('[data-testid="sidebar-tag-bar"] .sb-tag-pill', "前端");
      if (tagBarPoint) {
        await moveCursor(tagBarPoint.x, tagBarPoint.y);
        await sleep(450);
      }
      await clickSelector('[data-testid="sidebar-tag-前端"]');
      await parkPointer();
      await sleep(1400);
      // 清掉筛选，回到路径视图，再演示顶栏多个打开的任务标签切换。
      const clearPoint = await waitFor('[data-testid="sidebar-tags-clear"]', 6_000);
      if (clearPoint) {
        await clickPoint(clearPoint);
        await parkPointer();
        await sleep(700);
      }
      await clickSelector('[data-testid="sidebar-view-toggle"]');
      await parkPointer();
      await sleep(400);
      await clickSelector('[data-testid="sidebar-view-path"]');
      await parkPointer();
      await sleep(800);
      // 多选：Ctrl+点击进入选择模式，再点另一行选中两项；头部换成批量操作，右键弹批量菜单。
      const mainRowPoint = await pointOfText('[data-testid="task-row"] .sb-row-main', meta.titles.main);
      if (mainRowPoint) {
        await clickPoint(mainRowPoint, "left", 2);
        await sleep(900);
      }
      const designRowPoint = await pointOfText('[data-testid="task-row"] .sb-row-main', meta.titles.design);
      if (designRowPoint) {
        await clickPoint(designRowPoint);
        await sleep(1000);
        await clickPoint(designRowPoint, "right");
        await sleep(900);
        const archiveItem = await centerOf('[data-testid="sidebar-batch-menu"] [data-testid="sidebar-batch-archive"]');
        if (archiveItem) {
          await hoverPoint(archiveItem);
          await sleep(1100);
        }
        await pressEscape();
        await sleep(600);
      }
      const exitSelection = await waitFor('[data-testid="sidebar-exit-selection"]', 4_000);
      if (exitSelection) {
        await hoverPoint(exitSelection);
        await sleep(700);
        await clickPoint(exitSelection);
        await sleep(600);
      }
      await parkPointer();
      await sleep(400);
      await clickTaskTabByTitle(meta.titles.api);
      await parkPointer();
      await sleep(1400);
      await clickTaskTabByTitle(meta.titles.main);
      await parkPointer();
      await sleep(1400);
      mark("gif:sidebar:end");
      await sleep(300);

      // 4) 核心对话：标题卡 → 滚到顶再滑回底，展示已有的两轮 + 工具卡片。
      mark("gif:hero:start");
      await showTitle("核心对话", "一条指令：工具调用、流式回答都在一个窗口里");
      await sleep(2600);
      await hideTitle();
      await sleep(600);
      await scrollTranscript("top");
      await sleep(1800);
      await scrollTranscript("bottom");
      await sleep(2200);

      // 上下文面板：为当前会话单独调自动压缩阈值（滑杆每档 5%，可随时恢复跟随全局）。
      const meter = await waitFor('[data-testid="context-meter"]', 8_000);
      if (meter) {
        await clickPoint(meter);
        await sleep(1300);
        const knob = await evaluate(`(() => {
          const node = document.querySelector('[data-testid="context-auto-slider"]');
          if (!node) return null;
          const box = node.getBoundingClientRect();
          if (box.width === 0 || box.height === 0) return null;
          return { x: box.x + box.width * 0.8, y: box.y + box.height / 2 };
        })()`);
        if (knob) {
          await clickPoint(knob);
          await sleep(1200);
        }
        await pressEscape();
        await sleep(800);
      }

      // 5) 真发一条（不用工具、答得快）：把刚才的改动总结成提交信息（流式回答）。
      const heroTask = await currentTaskId();
      const heroPrevious = await lastEndedAt(heroTask);
      await typePrompt("把刚才加的 CONTRIBUTING.md 总结成一条 git 提交信息，只根据对话里的内容回答，不要运行任何命令");
      await sleep(6000); // 流式回答的开头
      mark("gif:hero:cut");
      await waitTurn(heroTask, heroPrevious, 180_000);
      await sleep(1200);
      mark("gif:hero:resume");
      await sleep(1600);

      // 6) 模型选择器：点胶囊、悬停一行、Esc 收起。
      await clickSelector('[data-testid="model-chip"]');
      await sleep(1500);
      const option = await waitFor('[data-testid="model-option"]', 10_000);
      await hoverPoint(option);
      await sleep(1500);
      await pressEscape();
      await sleep(900);

      mark("gif:hero:end");

      // 7) Workflow：打开面板。先走关键词触发——arming 的指令是隐藏消息，对话里只留用户那句自然的话；
      //    模型没动就退回 /workflows run（这条命令的指令文本会显示在对话里，但保证跑起来）。
      mark("gif:workflow:start");
      await showTitle("Dynamic Workflow", "一句命令，拉起多视角 agent 编排");
      await sleep(2600);
      await hideTitle();
      await sleep(600);
      await clickSelector('[data-testid="topbar-workflows"]');
      await sleep(1800);
      await clearGate();
      await typePrompt("用 workflow 分析一下这个项目的架构，直接启动运行");
      await sleep(4000);
      mark("gif:workflow:cut");
      let runVisible = await waitForRun(50_000);
      if (!runVisible) {
        console.log("[demo] keyword trigger did not start a run; falling back to /workflows run");
        // 这一轮可能还在自言自语：等它跑完再强令，别把命令当成插话发出去。
        const task = await currentTaskId();
        await waitTurn(task, await lastEndedAt(task), 150_000);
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
        runVisible = await waitForRun(90_000);
      }
      console.log(`[demo] workflow run visible: ${runVisible}`);
      // 让 agent 真跑起来（计数往上走）再录这一段。
      await sleep(8000);
      mark("gif:workflow:resume");
      const recordUntil = Date.now() + 12_000;
      while (Date.now() < recordUntil) {
        await sleep(1200);
        await clearGate();
      }
      mark("gif:workflow:end");
      await pressEscape();
      await sleep(1000);

      // 3b) 会话管理：放在工作流之后录，主会话的同名附属目录里已经有子代理 / 工具输出等真实附属记录。
      mark("gif:sessions:start");
      await clickSelector(".sb-settings");
      await sleep(1000);
      await clickSelector('[data-testid="settings-nav-sessions"]');
      await waitFor('[data-testid="session-management"]', 12_000);
      await sleep(1200);
      await showTitle("会话管理", "全局会话 · 隐藏项目 · 回溯旧版本 · 孤立附属目录 · 附属记录");
      await sleep(2300);
      await hideTitle();
      await sleep(500);
      const summaryPoint = await centerOf('[data-testid="sessions-summary"]');
      if (summaryPoint) await hoverPoint(summaryPoint);
      await sleep(1100);
      // 隐藏项目：滚动到项目行并悬停「恢复到侧栏」。
      await evaluate(
        `document.querySelector('[data-testid^="sessions-hidden-project-"]')?.scrollIntoView({ block: "center" })`,
      );
      await sleep(1000);
      const restoreProject = await centerOf('[data-testid^="sessions-hidden-project-"] button');
      if (restoreProject) await hoverPoint(restoreProject);
      await sleep(1100);
      // 回溯旧版本行。
      const leftRow = await evaluate(`(() => {
        const row = [...document.querySelectorAll('[data-testid^="sessions-session-"]')]
          .find((node) => (node.textContent ?? "").includes("回溯旧版本"));
        if (!row) return false;
        row.scrollIntoView({ block: "center" });
        return true;
      })()`);
      if (leftRow) await sleep(1200);
      // 孤立附属目录行。
      const orphanRow = await evaluate(`(() => {
        const row = document.querySelector('[data-testid^="sessions-orphan-"]');
        if (!row) return false;
        row.scrollIntoView({ block: "center" });
        return true;
      })()`);
      if (orphanRow) {
        await sleep(800);
        const point = await centerOf('[data-testid^="sessions-orphan-"]');
        if (point) await moveCursor(point.x, point.y);
        await sleep(1100);
      }
      // 附属记录分类。
      const aux = await evaluate(`(() => {
        const list = document.querySelector('[data-testid="sessions-auxiliary"]');
        if (!list) return false;
        list.scrollIntoView({ block: "center" });
        return true;
      })()`);
      if (aux) {
        await sleep(800);
        const firstAux = await centerOf(".smg-aux-row");
        if (firstAux) await hoverPoint(firstAux);
        await sleep(1100);
      }
      // 录到会话管理页为止；不再按 Esc 返回（否则会闪回上次打开的工作流面板）。
      mark("gif:sessions:end");
      await sleep(300);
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
    await sleep(6000);
    await typePrompt("运行 git status，再用一句话告诉我结果");
    const deadline = Date.now() + 120_000;
    let found = false;
    while (Date.now() < deadline) {
      const tasks = await evaluate(`window.studio.listTasks()`);
      const task = tasks.find((item) => (item.dialogs ?? []).length > 0);
      if (task) {
        console.log(`[demo] gate: status=${task.status} dialogs=${JSON.stringify(task.dialogs).slice(0, 2000)}`);
        const dom = await evaluate(`(() => {
          const card = document.querySelector(".tspi-ov-card");
          const input = document.querySelector('[data-testid="composer-input"]');
          return {
            card: card ? card.outerHTML.slice(0, 3000) : null,
            placeholder: input?.placeholder ?? null,
            draft: input?.value ?? null,
          };
        })()`);
        console.log(`[demo] probe dom: ${JSON.stringify(dom).slice(0, 4000)}`);
        const shot = await call("Page.captureScreenshot", { format: "png" });
        fs.writeFileSync(path.join(DEMO_ROOT, "probe-gate.png"), Buffer.from(shot.data, "base64"));
        found = true;
        break;
      }
      await sleep(1500);
    }
    if (!found) console.log("[demo] no gate appeared within 120s");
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

/** 中间无损视频（ffv1 恒定 12fps）的实际帧数；用来算转场 offset，不靠估算时长。 */
function videoFrames(command, file) {
  const result = spawnSync(command, ["-hide_banner", "-i", file, "-map", "0:v", "-f", "null", "-"], {
    encoding: "utf8",
  });
  const matches = [...(result.stderr ?? "").matchAll(/frame=\s*(\d+)/g)];
  if (result.status !== 0 || matches.length === 0) {
    throw new Error(`could not read the frame count of ${file}`);
  }
  return Number(matches[matches.length - 1][1]);
}

/** 读成品 GIF 的尺寸、帧数、时长；encode 结束时打印出来，方便核对 README 内嵌的演示文件。 */
function gifInfo(file) {
  const bytes = fs.readFileSync(file);
  if (bytes.length < 13 || bytes.toString("ascii", 0, 6) !== "GIF89a") throw new Error(`not a GIF: ${file}`);
  const width = bytes.readUInt16LE(6);
  const height = bytes.readUInt16LE(8);
  let p = 13;
  if (bytes[10] & 0x80) p += 3 * (1 << ((bytes[10] & 7) + 1));
  let frames = 0;
  let delayCs = 0;
  let pendingDelay = 0;
  while (p < bytes.length) {
    const block = bytes[p++];
    if (block === 0x3b) break;
    if (block === 0x21) {
      const label = bytes[p++];
      if (label === 0xf9) {
        const len = bytes[p++];
        pendingDelay = bytes.readUInt16LE(p + 1);
        p += len;
      }
      while (p < bytes.length) {
        const size = bytes[p++];
        if (size === 0) break;
        p += size;
      }
    } else if (block === 0x2c) {
      const flags = bytes[p + 8];
      p += 9;
      if (flags & 0x80) p += 3 * (1 << ((flags & 7) + 1));
      p += 1; // LZW minimum code size
      while (p < bytes.length) {
        const size = bytes[p++];
        if (size === 0) break;
        p += size;
      }
      delayCs += pendingDelay || 10;
      pendingDelay = 0;
      frames += 1;
    } else {
      throw new Error(`unexpected GIF block 0x${block.toString(16)} in ${file}`);
    }
  }
  return { width, height, frames, duration: delayCs / 100, bytes: bytes.length };
}

/** 演示里的等待段压快一点（hero / workflow 各带一个 1.2-1.4 倍速；侧栏 / 会话图保持原速看清文字）。 */
const SCENE_SPEED = { sidebar: 1, sessions: 1.15, hero: 1.3, workflow: 1.25, graph: 1 };
/** README 里只内嵌一条演示 GIF：按这个顺序把分镜串起来。 */
const SCENE_ORDER = ["sidebar", "sessions", "hero", "workflow", "graph"];
const GIF_SIZE = "960:641";
const GIF_FPS = 12;
/** 分镜之间在深色底上淡出再淡入（0.6s），首尾各淡入淡出，循环时不跳帧。 */
const XFADE_DURATION = 0.6;
const FADE_IN = 0.4;
const FADE_OUT = 0.5;
const FADE_TAIL = 0.05;
const FADE_COLOR = "0x0b0c10";

async function phaseEncode() {
  const ffmpeg = ffmpegPath();
  const timeline = JSON.parse(fs.readFileSync(TIMELINE, "utf8"));
  fs.mkdirSync(OUT_DIR, { recursive: true });
  const sceneFiles = [];
  const sceneDurations = [];
  for (const name of SCENE_ORDER) {
    const ranges = sceneRanges(timeline, name);
    const listPath = path.join(DEMO_ROOT, `${name}.txt`);
    concatList(ranges, listPath);
    const scene = path.join(DEMO_ROOT, `${name}-scene.mkv`);
    const speed = SCENE_SPEED[name] ?? 1;
    const pre = speed === 1 ? "" : `setpts=PTS/${speed},`;
    run(ffmpeg, [
      "-y",
      "-hide_banner",
      "-loglevel",
      "error",
      "-f",
      "concat",
      "-safe",
      "0",
      "-i",
      listPath,
      "-vf",
      `${pre}fps=${GIF_FPS},scale=${GIF_SIZE}:flags=lanczos,setsar=1,format=gbrp`,
      "-an",
      "-c:v",
      "ffv1",
      "-level",
      "3",
      scene,
    ]);
    const frames = videoFrames(ffmpeg, scene);
    sceneFiles.push(scene);
    sceneDurations.push(frames / GIF_FPS);
    console.log(`[demo] scene ${name}: ${frames} frames, ${(frames / GIF_FPS).toFixed(2)}s, speed=${speed}`);
  }
  // 每条分镜先转到恒定 12fps 的无损中间文件，再按实际时长用 xfade 接起来（需要 ffmpeg ≥ 4.3）。
  const filters = sceneFiles.map(
    (_, index) => `[${index}:v]fps=${GIF_FPS},setpts=PTS-STARTPTS,format=gbrp[v${index}]`,
  );
  let previous = "v0";
  let total = sceneDurations[0];
  for (let index = 1; index < sceneFiles.length; index += 1) {
    const label = `x${index}`;
    const offset = Math.max(0, total - XFADE_DURATION);
    filters.push(
      `[${previous}][v${index}]xfade=transition=fadeblack:duration=${XFADE_DURATION}:offset=${offset.toFixed(3)}[${label}]`,
    );
    previous = label;
    total += sceneDurations[index] - XFADE_DURATION;
  }
  const fadeOutStart = Math.max(0, total - FADE_OUT - FADE_TAIL);
  filters.push(
    `[${previous}]fade=t=in:st=0:d=${FADE_IN}:color=${FADE_COLOR},fade=t=out:st=${fadeOutStart.toFixed(3)}:d=${FADE_OUT}:color=${FADE_COLOR}[vout]`,
  );
  const chain = filters.join(";");
  const inputArgs = sceneFiles.flatMap((file) => ["-i", file]);
  const palette = path.join(DEMO_ROOT, "demo-palette.png");
  const out = path.join(OUT_DIR, "demo.gif");
  run(ffmpeg, [
    "-y",
    "-hide_banner",
    "-loglevel",
    "error",
    ...inputArgs,
    "-filter_complex",
    `${chain};[vout]palettegen=stats_mode=diff:max_colors=220`,
    "-frames:v",
    "1",
    "-update",
    "1",
    palette,
  ]);
  run(ffmpeg, [
    "-y",
    "-hide_banner",
    "-loglevel",
    "error",
    ...inputArgs,
    "-i",
    palette,
    "-filter_complex",
    `${chain};[vout][${sceneFiles.length}:v]paletteuse=dither=bayer:bayer_scale=4:diff_mode=rectangle`,
    "-loop",
    "0",
    out,
  ]);
  for (const file of [...sceneFiles, palette]) fs.rmSync(file, { force: true });
  const info = gifInfo(out);
  console.log(
    `[demo] ${path.relative(repoRoot, out)}  ${info.width}x${info.height}  ${info.frames} frames  ${info.duration.toFixed(2)}s  ${(info.bytes / 1048576).toFixed(2)} MB`,
  );
  if (info.bytes > 25 * 1048576) {
    console.warn(`[demo] WARN: ${path.relative(repoRoot, out)} is over 25 MB; trim a scene or lower max_colors`);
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
