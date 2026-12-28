#!/usr/bin/env node
// 演示视频录制（owner request）：README 里内嵌的单个 GIF 从这里生成。
//
// 三段，可分开跑：
//   node test/demo/record-demo.mjs seed     — 在隔离 profile 里准备演示数据：小项目、主会话（两条真实工具调用 +
//                                             几条短问答）、四个真实文件夹的合成会话（含一个 25 天前的旧文件夹）、
//                                             语义文件夹、彩色标签和四个打开的标签；路径视图预置一个置顶文件夹。
//   node test/demo/record-demo.mjs record   — 启动 release，一条连续长镜头（真 omp、真模型 + 本地看板页面）：
//                                             路径视图（置顶文件夹 + 展开「更早」）/语义/标签/最近视图与新建文件夹、
//                                             跨文件夹拖拽、贴标签、上下文面板、模型选择器（可读模型名、右键复制模型 ID）、
//                                             真问一条 → 拉起 workflow（含发送确认与等待队列）→
//                                             设置页（模型角色/思考档位、高级设置中文分类、改主题）→
//                                             切到看板交互稿用浏览器面板看预览 → 切多个标签回主会话看 workflow 完成 →
//                                             打开内置 PDF 阅读器看缩略图 / 搜索 / 旋转 / 展开到顶栏标签再收回；
//                                             不盖标题卡、不切分镜。
//   node test/demo/record-demo.mjs encode   — 用 ffmpeg ≥ 4.3（FFMPEG 环境变量，或 PATH 上的 ffmpeg）把一条连续时间轴
//                                             合成 docs/demo/demo-story.gif（两遍调色板）；浏览器面板的原生子 WebView 用
//                                             CDP 单独截帧后按槽位合成进主画面。
//   node test/demo/record-demo.mjs all      — 顺序跑 seed / record / encode。
//
// 隔离：STUDIO_USER_DATA / PI_CODING_AGENT_DIR 指向 %TEMP%/omp-studio-demo，PI_CONFIG_DIR=omp-studio-demo。
// agent 目录里复制真实 ~/.omp/agent/models.yml，演示用 local/deepseek-v4.1-flash 真跑几条短请求（几分钱）。
// workflow 触发设置和关闭 web console 通知写在演示 cwd 的项目级覆盖文件里，不改用户自己的 ~/.omp/workflows/settings.json。
import { createHash } from "node:crypto";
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
const DEMO_GIF = "demo-story.gif";
const FAST_RATE = 4;
const BROWSER_PAGE_PORT = 19422;
const BROWSER_PAGE_URL = `http://127.0.0.1:${BROWSER_PAGE_PORT}`;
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

// ---------------------------------------------------------------- 假光标（录进 GIF）
// CDP 截图拍不到系统光标，所以往页面里插一个跟着脚本移动的 SVG 光标；位移带 CSS 过渡，
// 截图每帧都落在插值位置上，看起来是连续移动。seed 阶段不装（没在录）。点击时加一圈扩散的涟漪作为反馈。

let cursorReady = false;

async function installCursor() {
  cursorReady = await evaluate(`(() => {
    if (window.__demoCursor) return true;
    const style = document.createElement("style");
    style.textContent = [
      "#demo-cursor{position:fixed;left:0;top:0;z-index:2147483647;pointer-events:none;transform-origin:0 0;",
      "transition:transform 320ms cubic-bezier(.22,.61,.36,1);will-change:transform;}",
      "#demo-cursor .b{transform-origin:0 0;transition:transform 110ms ease;}",
      ".demo-ping{position:fixed;z-index:2147483645;pointer-events:none;width:18px;height:18px;margin:-9px 0 0 -9px;",
      "border-radius:50%;border:2px solid rgba(122,162,247,.9);opacity:.9;",
      "animation:demo-ping 420ms cubic-bezier(.2,.7,.3,1) forwards;}",
      "@keyframes demo-ping{to{transform:scale(2.6);opacity:0;}}",
    ].join("");
    document.documentElement.appendChild(style);
    window.__demoPing = (x, y) => {
      const node = document.createElement("span");
      node.className = "demo-ping";
      node.style.left = x + "px";
      node.style.top = y + "px";
      document.documentElement.appendChild(node);
      setTimeout(() => node.remove(), 460);
    };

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

/** 视口坐标点一下；先 mouseMoved，悬停态能画出来。假光标先滑到位再按下（按 320ms 过渡等它到）。 */
async function clickPoint(point, button = "left", modifiers = 0) {
  if (!point) return false;
  await moveCursor(point.x, point.y);
  await call("Input.dispatchMouseEvent", { type: "mouseMoved", x: point.x, y: point.y, button: "none", modifiers });
  await sleep(340);
  await moveCursor(point.x, point.y, 0.82);
  if (cursorReady && button === "left") await evaluate(`window.__demoPing(${point.x}, ${point.y})`);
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

async function typeSlow(text, delayMs = 30) {
  const chars = Array.from(text);
  for (let index = 0; index < chars.length; index += 2) {
    await type(chars.slice(index, index + 2).join(""));
    await sleep(delayMs);
  }
}

async function typePrompt(text, { delayMs = 0 } = {}) {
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
  if (delayMs > 0) {
    await typeSlow(text, delayMs);
  } else {
    await type(text);
  }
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

/** 模型选择器里等一行（按完整模型 id：行上同时显示可读模型名和 provider/id，完整 id 在 title 里）出现。 */
async function waitForModelOption(id, timeoutMs = 30_000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    const found = await evaluate(`Array.from(document.querySelectorAll('[data-testid="model-option"]')).some((node) =>
      (node.title ?? "").includes(${JSON.stringify(id)}) || (node.textContent ?? "").includes(${JSON.stringify(id)}))`);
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

/** 内置 PDF 阅读器演示用的最小多页 PDF（每页几行英文 + 目录项，pdf.js 可直接渲染 / 搜索）。 */
function escapePdfText(text) {
  return text.replaceAll("\\", "\\\\").replaceAll("(", "\\(").replaceAll(")", "\\)");
}

function makePdf(pages) {
  const n = pages.length;
  const pageIds = pages.map((_, index) => 3 + index);
  const contentIds = pages.map((_, index) => 3 + n + index);
  const fontId = 3 + 2 * n;
  const outlinesId = fontId + 1;
  const outlineIds = pages.map((_, index) => outlinesId + 1 + index);
  const maxId = outlinesId + n;
  const objects = new Array(maxId + 1).fill("");
  objects[1] = `<< /Type /Catalog /Pages 2 0 R /Outlines ${outlinesId} 0 R >>`;
  objects[2] = `<< /Type /Pages /Kids [${pageIds.map((id) => `${id} 0 R`).join(" ")}] /Count ${n} >>`;
  for (let index = 0; index < n; index += 1) {
    const lines = pages[index].split("\n");
    const commands = lines
      .map((line, lineIndex) => `${lineIndex === 0 ? "" : "0 -34 Td "}(${escapePdfText(line)}) Tj`)
      .join(" ");
    const stream = `BT /F1 22 Tf 72 760 Td ${commands} ET`;
    objects[pageIds[index]] = `<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Resources << /Font << /F1 ${fontId} 0 R >> >> /Contents ${contentIds[index]} 0 R >>`;
    objects[contentIds[index]] = `<< /Length ${Buffer.byteLength(stream, "utf8")} >>\nstream\n${stream}\nendstream`;
  }
  objects[fontId] = "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>";
  objects[outlinesId] = `<< /Type /Outlines /First ${outlineIds[0]} 0 R /Last ${outlineIds[n - 1]} 0 R /Count ${n} >>`;
  for (let index = 0; index < n; index += 1) {
    const parts = [
      `/Title (${index === 0 ? "Board review" : index === 1 ? "Interaction states" : "Release checklist"})`,
      `/Parent ${outlinesId} 0 R`,
      `/Dest [${pageIds[index]} 0 R /Fit]`,
      index > 0 ? `/Prev ${outlineIds[index - 1]} 0 R` : "",
      index < n - 1 ? `/Next ${outlineIds[index + 1]} 0 R` : "",
    ].filter(Boolean);
    objects[outlineIds[index]] = `<< ${parts.join(" ")} >>`;
  }
  let pdf = "%PDF-1.4\n";
  const offsets = new Array(maxId + 1).fill(0);
  for (let id = 1; id <= maxId; id += 1) {
    offsets[id] = Buffer.byteLength(pdf, "utf8");
    pdf += `${id} 0 obj\n${objects[id]}\nendobj\n`;
  }
  const xref = Buffer.byteLength(pdf, "utf8");
  pdf += `xref\n0 ${maxId + 1}\n0000000000 65535 f \n`;
  for (let id = 1; id <= maxId; id += 1) {
    pdf += `${String(offsets[id]).padStart(10, "0")} 00000 n \n`;
  }
  pdf += `trailer\n<< /Size ${maxId + 1} /Root 1 0 R >>\nstartxref\n${xref}\n%%EOF\n`;
  return Buffer.from(pdf, "utf8");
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

/** 和插件 / Rust 端一致的 workflow 项目 key：目录名 slug + resolve(cwd) sha256 前 12 位。 */
function workflowProjectKey(cwd) {
  const resolved = path.resolve(cwd);
  const base = path.basename(resolved) || "project";
  const slug =
    base
      .toLowerCase()
      .replace(/[^a-z0-9._-]+/g, "-")
      .replace(/^-+|-+$/g, "")
      .slice(0, 48) || "project";
  const hash = createHash("sha256").update(resolved).digest("hex").slice(0, 12);
  return `${slug}-${hash}`;
}

/**
 * 写演示 cwd 的项目级 workflow 覆盖文件（~/.omp/workflows/projects/<key>/settings.json），
 * 不改用户自己的 ~/.omp/workflows/settings.json；演示结束无需还原。
 */
function writeProjectWorkflowSettings(cwd, patch, { fresh = false } = {}) {
  const root = path.join(os.homedir(), ".omp", "workflows", "projects", workflowProjectKey(cwd));
  if (fresh) {
    fs.rmSync(path.join(root, "runs"), { recursive: true, force: true });
    fs.rmSync(path.join(root, "web"), { recursive: true, force: true });
  }
  const file = path.join(root, "settings.json");
  const existing = fs.existsSync(file) ? JSON.parse(fs.readFileSync(file, "utf8") || "{}") : {};
  fs.mkdirSync(root, { recursive: true });
  fs.writeFileSync(file, `${JSON.stringify({ ...existing, ...patch }, null, 2)}\n`);
  console.log(`[demo] workflow project settings: ${workflowProjectKey(cwd)} (${Object.keys(patch).join(", ")})`);
}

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
  // 关掉 omp 启动更新检查（演示里不要出现 "Update available · New version ..." 通知）。
  fs.writeFileSync(
    path.join(AGENT_DIR, "config.yml"),
    ["goal:", "  continuationModes:", "    - interactive", "    - rpc", "startup:", "  setupWizard: false", "  checkUpdate: false", ""].join("\n"),
  );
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
    fs.writeFileSync(
      path.join(projectPath, "board-review.pdf"),
      makePdf([
        "Board review\nTask board interaction draft",
        "Interaction states\nDrag, drop and tag filters",
        "Release checklist\nSmoke, workflow and PDF preview",
      ]),
    );
    console.log(`[demo] project files in ${projectPath}`);
    // 项目级覆盖：主任务开 keyword 触发（workflow / 工作流）；关掉 web console 通知，录屏里不出现临时 URL。
    writeProjectWorkflowSettings(
      projectPath,
      {
        keywordTriggerEnabled: true,
        triggerMode: "keyword",
        keywordTriggerWord: "workflow",
        keywordTriggerWords: ["workflow", "工作流"],
        web: { enabled: false },
      },
      { fresh: true },
    );

    // 任务走界面流程建（IPC 建的没有标签行；渲染进程的 store 只跟自己的动作和事件走）：
    // 草稿里先把模型换成 DeepSeek（和手动一样双击应用），再打字回车。
    const before = new Set((await evaluate("window.studio.listTasks()")).map((task) => task.id));
    await clickSelector('[data-testid="model-chip"]');
    const option = await waitForModelOption(MODEL_ID);
    if (option) {
      await evaluate(`(() => {
        const row = Array.from(document.querySelectorAll('[data-testid="model-option"]')).find(
          (node) => (node.title ?? "").includes(${JSON.stringify(MODEL_ID)}) || (node.textContent ?? "").includes(${JSON.stringify(MODEL_ID)}),
        );
        if (!row) return false;
        row.click();
        row.dispatchEvent(new MouseEvent("dblclick", { bubbles: true }));
        return true;
      })()`);
      await sleep(800);
    } else {
      const seen = await evaluate(
        `Array.from(document.querySelectorAll('[data-testid="model-option"]')).map((node) => node.title || node.textContent?.trim()).slice(0, 8)`,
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

    // 灌几条短问答：让对话滚起来有内容，不必把会话撑到几十条。
    const fillers = FILLER_QUESTIONS.slice(0, 5);
    for (const [index, question] of fillers.entries()) {
      const before = await lastEndedAt(taskId);
      await typePrompt(question);
      const settled = await waitTurn(taskId, before, 90_000);
      if (settled === "timeout") console.log(`[demo] WARN: filler ${index + 1} timed out`);
      await sleep(250);
    }
    console.log(`[demo] filler turns done: ${fillers.length}`);

    // Dynamic Workflow：打开开关（部署插件）；触发设置已在项目级覆盖文件里写好。
    await evaluate(`window.studio.setDynamicWorkflowEnabled(true)`);
    await sleep(1200);
    const settings = await evaluate(`window.studio.getWorkflowSettings(${JSON.stringify(taskId)})`);
    console.log(`[demo] workflow settings: ${JSON.stringify(settings)}`);
    await sleep(1000);

    // 额外演示数据：四个真实文件夹，各有自己的合成会话（其中一个 25 天前，用来展示「更早」分组）；
    // 路径视图把 design-notes 置顶。用来展示路径视图多文件夹、语义文件夹树、彩色标签和多标签页。
    const now = Date.now();
    const designDir = path.join(DEMO_ROOT, "projects", "design-notes");
    const docsDir = path.join(DEMO_ROOT, "projects", "docs-site");
    const releaseDir = path.join(DEMO_ROOT, "projects", "release-tools");
    const oldDir = path.join(DEMO_ROOT, "projects", "old-notes");
    fs.mkdirSync(designDir, { recursive: true });
    fs.mkdirSync(docsDir, { recursive: true });
    fs.mkdirSync(releaseDir, { recursive: true });
    fs.mkdirSync(oldDir, { recursive: true });
    fs.writeFileSync(path.join(designDir, "README.md"), "# design-notes\n\n看板交互稿与评审记录。\n");
    fs.writeFileSync(path.join(docsDir, "README.md"), "# docs-site\n\nAPI reference and release notes.\n");
    fs.writeFileSync(path.join(releaseDir, "package.json"), '{\n  "name": "release-tools"\n}\n');
    fs.writeFileSync(path.join(oldDir, "README.md"), "# old-notes\n\n上一轮评审留下的旧记录。\n");
    for (const dir of [designDir, docsDir, releaseDir, oldDir, path.join(USER_DATA, "service")]) {
      writeProjectWorkflowSettings(dir, { web: { enabled: false } }, { fresh: dir !== path.join(USER_DATA, "service") });
    }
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
      {
        key: "old",
        id: "7d8e4d20-0005-4a01-8a01-000000000105",
        title: "旧版评审记录",
        cwd: oldDir,
        at: now - 25 * 24 * 60 * 60_000,
        question: "上一轮评审最后决定了什么",
        answer: "上一轮确定了三列看板的基础布局，这一轮继续细化拖拽落点和筛选联动。",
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
        main: ["核心", "重构", "待评审"],
        design: ["设计", "前端", "待评审"],
        api: ["文档", "API"],
        release: ["文档", "发布"],
        tests: ["测试", "前端"],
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
      folderOrder: [folderKey(designDir), folderKey(docsDir), folderKey(releaseDir), folderKey(oldDir)],
      pinnedFolders: [folderKey(designDir)],
      openTabs,
      activeTab: taskId,
      taskColors: {
        [taskId]: 1,
        [extra.design.taskId]: 3,
        [extra.api.taskId]: 5,
        [extra.tests.taskId]: 2,
      },
    })})`);
    await evaluate(`window.studio.setTheme("night-sakura")`);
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
  capture = {
    frames: [],
    marks: [],
    startedAt: Date.now(),
    stopped: false,
    child: null,
    lastChildFile: null,
    overlay: null,
  };
  const session = capture;
  return (async () => {
    while (!session.stopped) {
      const at = Date.now() - session.startedAt;
      try {
      const shot = await call("Page.captureScreenshot", { format: "jpeg", quality: 96 });
      if (session.stopped) break;
      const index = session.frames.length + 1;
      const file = `frame-${String(index).padStart(5, "0")}.jpg`;
        fs.writeFileSync(path.join(FRAMES, file), Buffer.from(shot.data, "base64"));
        const frame = { at, file };
        if (session.child) {
          // 浏览器子 WebView 是原生覆盖层，主 WebView 截图只有黑底：隔帧抓一次子页面，其余帧复用上一张。
          if (index % 2 === 0 || !session.lastChildFile) {
            try {
              const childShot = await session.child.call("Page.captureScreenshot", {
                format: "jpeg",
                quality: 96,
              });
              const childFile = `child-${String(index).padStart(5, "0")}.jpg`;
              fs.writeFileSync(path.join(FRAMES, childFile), Buffer.from(childShot.data, "base64"));
              session.lastChildFile = childFile;
            } catch {
              // 子页面刚关掉或暂时忙：下一次再试，仍复用上一张
            }
          }
          if (session.lastChildFile) frame.child = session.lastChildFile;
        }
        session.frames.push(frame);
      } catch {
        // 截图偶发失败：跳过这一帧
      }
    }
  })();
}

/** 连上浏览器面板的原生子 WebView（主 WebView 同一个 WebView2 环境，远程调试端口里是另一个 page target）。 */
async function attachChildCapture(urlPart) {
  const deadline = Date.now() + 12_000;
  let target = null;
  while (Date.now() < deadline && target === null) {
    try {
      const targets = await (await fetch(`http://127.0.0.1:${PORT}/json/list`)).json();
      target = targets.find((item) => item.type === "page" && item.webSocketDebuggerUrl && item.url.includes(urlPart)) ?? null;
    } catch {
      // not up yet
    }
    if (target === null) await sleep(180);
  }
  if (target === null) throw new Error(`browser child target not found: ${urlPart}`);
  const socket = new WebSocket(target.webSocketDebuggerUrl);
  await new Promise((resolve, reject) => {
    socket.addEventListener("open", resolve);
    socket.addEventListener("error", () => reject(new Error("browser child websocket failed")));
  });
  let seq = 0;
  const pending = new Map();
  const failAll = () => {
    for (const item of pending.values()) {
      clearTimeout(item.timer);
      item.reject(new Error("browser child closed"));
    }
    pending.clear();
  };
  socket.addEventListener("close", failAll);
  socket.addEventListener("message", (event) => {
    const message = JSON.parse(event.data);
    const item = pending.get(message.id);
    if (!item) return;
    pending.delete(message.id);
    clearTimeout(item.timer);
    if (message.error) item.reject(new Error(message.error.message));
    else item.resolve(message.result);
  });
  const callChild = (method, params = {}) =>
    new Promise((resolve, reject) => {
      const id = ++seq;
      const timer = setTimeout(() => {
        pending.delete(id);
        reject(new Error(`${method} timeout`));
      }, 15_000);
      pending.set(id, { resolve, reject, timer });
      socket.send(JSON.stringify({ id, method, params }));
    });
  if (capture) capture.child = { call: callChild, socket };
  console.log(`[demo] child browser attached: ${target.url}`);
  return callChild;
}

function detachChildCapture() {
  if (!capture) return;
  const child = capture.child;
  capture.child = null;
  capture.lastChildFile = null;
  try {
    child?.socket?.close();
  } catch {
    // gone
  }
}

async function childScroll(callChild, top, behavior = "smooth") {
  try {
    await callChild("Runtime.evaluate", {
      expression: `window.scrollTo({ top: ${top}, behavior: ${JSON.stringify(behavior)} })`,
      returnByValue: true,
    });
  } catch {
    // child closing
  }
}

async function childScrollHeight(callChild) {
  try {
    const result = await callChild("Runtime.evaluate", {
      expression: "({ height: document.documentElement.scrollHeight, view: innerHeight })",
      returnByValue: true,
    });
    return result?.result?.value ?? null;
  } catch {
    return null;
  }
}

async function stopCapture() {
  capture.stopped = true;
  await sleep(500);
  detachChildCapture();
  const timeline = {
    exe,
    startedAt: capture.startedAt,
    overlay: capture.overlay,
    frames: capture.frames.map(({ at, file, child }) => ({ at, file, ...(child ? { child } : {}) })),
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

/** 本地看板预览页：窄面板下自动变成单列，颜色跟 night-sakura 主题相配；页面头部有一条轻微的呼吸动画。 */
function kanbanPageHtml() {
  return `<!doctype html><html lang="zh-CN"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>Task Board · 交互预览</title>
<style>
  :root { color-scheme: dark; --bg:#1a1424; --panel:#241c31; --card:#2d2239; --line:#463555; --text:#f2e9f2; --muted:#b4a2be; --accent:#ff7eb6; --purple:#c7a6ff; --green:#6fd39a; --amber:#f0b545; --pink:#ff8db8; }
  * { box-sizing: border-box; }
  html { scroll-behavior: smooth; }
  body { margin:0; font-family:"Segoe UI","Microsoft YaHei",system-ui,sans-serif; background:radial-gradient(1100px 480px at 10% -5%, #3a2140 0, var(--bg) 55%); color:var(--text); padding:20px 16px 30px; }
  header { display:flex; align-items:flex-start; justify-content:space-between; gap:10px; flex-wrap:wrap; margin-bottom:16px; }
  h1 { font-size:23px; margin:0; letter-spacing:.015em; color:#fdf3fc; }
  .sub { color:var(--muted); font-size:12px; margin-top:4px; }
  .badge { display:inline-flex; align-items:center; gap:6px; background:rgba(255,126,182,.14); color:#ffc2dc; border:1px solid rgba(255,126,182,.38); border-radius:999px; padding:5px 11px; font-size:11px; white-space:nowrap; }
  .badge::before { content:""; width:6px; height:6px; border-radius:50%; background:var(--green); box-shadow:0 0 0 0 rgba(111,211,154,.5); animation:pulse 2.2s ease-out infinite; }
  @keyframes pulse { 0%{box-shadow:0 0 0 0 rgba(111,211,154,.45);} 70%{box-shadow:0 0 0 6px rgba(111,211,154,0);} 100%{box-shadow:0 0 0 0 rgba(111,211,154,0);} }
  .filters { display:flex; flex-wrap:wrap; gap:6px; margin:0 0 14px; }
  .filter { font-size:11px; padding:4px 10px; border-radius:999px; border:1px solid var(--line); color:var(--muted); background:rgba(36,28,49,.78); }
  .filter.on { color:#ffd8e9; border-color:rgba(255,126,182,.6); background:rgba(255,126,182,.18); }
  .board { display:grid; grid-template-columns:1fr; gap:14px; }
  @media (min-width: 760px) { .board { grid-template-columns:repeat(3,minmax(0,1fr)); } }
  .col { background:rgba(36,28,49,.82); border:1px solid var(--line); border-radius:14px; padding:12px; }
  .col h2 { font-size:12px; letter-spacing:.08em; color:var(--muted); display:flex; align-items:center; gap:7px; margin:2px 2px 10px; }
  .col h2 .status { width:7px; height:7px; border-radius:50%; }
  .col[data-kind="todo"] .status { background:var(--accent); }
  .col[data-kind="doing"] .status { background:var(--amber); }
  .col[data-kind="done"] .status { background:var(--green); }
  .count { margin-left:auto; background:#3b2a48; color:var(--text); border-radius:999px; padding:2px 8px; font-size:11px; }
  .card { background:var(--card); border:1px solid #4c395c; border-radius:12px; padding:12px 13px; margin-bottom:10px; box-shadow:0 5px 18px rgba(8,3,14,.28); }
  .card:last-child { margin-bottom:0; }
  .card strong { display:block; font-size:13.5px; font-weight:600; margin-bottom:6px; color:#fdf2fb; }
  .card p { margin:0 0 10px; color:#cbb8d3; font-size:11.5px; line-height:1.55; }
  .row { display:flex; align-items:center; gap:6px; flex-wrap:wrap; }
  .pill { font-size:10px; border-radius:999px; padding:2px 8px; white-space:nowrap; }
  .p1 { background:rgba(255,126,182,.18); color:#ffbdda; }
  .p2 { background:rgba(240,181,69,.18); color:#f7d08e; }
  .p3 { background:rgba(111,211,154,.18); color:#b7edcd; }
  .p4 { background:rgba(199,166,255,.18); color:#dcc6ff; }
  .p5 { background:rgba(199,166,255,.16); color:#d7bfff; }
  .avatar { margin-left:auto; width:20px; height:20px; border-radius:50%; background:linear-gradient(135deg,#ff7eb6,#c7a6ff); font-size:9px; display:grid; place-items:center; color:#1a1424; font-weight:700; flex:none; }
</style></head><body>
<header>
  <div><h1>Task Board</h1><div class="sub">看板重构 · 交互预览</div></div>
  <span class="badge">7 个任务 · 本周迭代</span>
</header>
<div class="filters"><span class="filter on">全部</span><span class="filter">交互</span><span class="filter">前端</span><span class="filter">测试</span><span class="filter">高优先级</span></div>
<div class="board">
  <section class="col" data-kind="todo"><h2><span class="status"></span>待办 <span class="count">3</span></h2>
    <article class="card"><strong>整理拖拽落点状态</strong><p>卡片跨列拖动时显示占位，松手后才写入状态。</p><div class="row"><span class="pill p1">高优先级</span><span class="pill p4">交互</span><span class="avatar">林</span></div></article>
    <article class="card"><strong>补齐空状态文案</strong><p>未分类和空文件夹需要明确的下一步提示。</p><div class="row"><span class="pill p2">中优先级</span><span class="pill p5">文案</span><span class="avatar">周</span></div></article>
    <article class="card"><strong>键盘快捷键速查</strong><p>整理常用的移动与切换焦点操作。</p><div class="row"><span class="pill p3">低优先级</span><span class="pill p4">交互</span><span class="avatar">陈</span></div></article>
  </section>
  <section class="col" data-kind="doing"><h2><span class="status"></span>进行中 <span class="count">2</span></h2>
    <article class="card"><strong>实时协作光标</strong><p>显示其他成员正在编辑的卡片。</p><div class="row"><span class="pill p1">高优先级</span><span class="pill p4">前端</span><span class="avatar">王</span></div></article>
    <article class="card"><strong>筛选栏与标签联动</strong><p>点击标签胶囊后即时过滤看板卡片。</p><div class="row"><span class="pill p2">中优先级</span><span class="pill p4">筛选</span><span class="avatar">林</span></div></article>
  </section>
  <section class="col" data-kind="done"><h2><span class="status"></span>已完成 <span class="count">2</span></h2>
    <article class="card"><strong>三列基础布局</strong><p>待办 / 进行中 / 已完成。</p><div class="row"><span class="pill p3">完成</span><span class="pill p4">前端</span><span class="avatar">陈</span></div></article>
    <article class="card"><strong>任务卡片层级</strong><p>标题、优先级和负责人对齐。</p><div class="row"><span class="pill p3">完成</span><span class="pill p5">设计</span><span class="avatar">周</span></div></article>
  </section>
</div>
</body></html>`;
}

async function phaseRecord() {
  if (!fs.existsSync(exe)) throw new Error(`missing binary: ${exe}`);
  if (!fs.existsSync(META)) throw new Error(`missing demo metadata: ${META} (run seed first)`);
  const meta = JSON.parse(fs.readFileSync(META, "utf8"));
  fs.rmSync(FRAMES, { recursive: true, force: true });
  fs.mkdirSync(FRAMES, { recursive: true });

  const http = await import("node:http");
  const pageHtml = kanbanPageHtml();
  const server = http.createServer((req, res) => {
    if (req.url === "/favicon.ico") {
      res.writeHead(204);
      res.end();
      return;
    }
    res.writeHead(200, { "content-type": "text/html; charset=utf-8" });
    res.end(pageHtml);
  });
  await new Promise((resolve) => server.listen(BROWSER_PAGE_PORT, "127.0.0.1", resolve));

  await launch();
  try {
    // 等界面稳下来，先把可能挂着的"等你确认"全部批掉。
    await sleep(4000);
    for (let attempt = 0; attempt < 10; attempt += 1) {
      if (!(await clearGate())) break;
      await sleep(500);
    }
    await sleep(1200);
    // 上一轮留在 drafts.json 里的草稿清掉（此时还没装假光标）。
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
    // 路径视图把真实文件夹都展开（展开状态只在内存里，seed 后要重新点开），让第一帧就有完整工作区。
    await evaluate(`(() => {
      for (const button of document.querySelectorAll('[data-testid="sidebar-folder"] .sb-group-toggle[data-collapsed="true"]')) button.click();
      return true;
    })()`);
    await scrollTranscript("bottom");
    await sleep(900);
    await installCursor();
    const captureLoop = startCapture();
    const director = (async () => {
      mark("story:start");
      await sleep(500);

      // 1) 侧栏视图与整理：路径（置顶文件夹 + 展开「更早」）→ 语义（折叠 → 新建「本周迭代」→ 把看板交互稿拖进去 → 贴新标签）→ 标签筛选 → 最近 → 回到路径。
      let head = await pointOfText('[data-testid="sidebar-folder"] .sb-group-toggle', "design-notes");
      if (head) {
        await moveCursor(head.x, head.y);
        await sleep(650);
      }
      const olderToggle = await waitFor('[data-testid="sidebar-older"]', 4_000);
      if (olderToggle) {
        await hoverPoint(olderToggle);
        await sleep(420);
        await clickPoint(olderToggle);
        await sleep(750);
        const oldHead = await pointOfText('[data-testid="sidebar-folder"] .sb-group-toggle', "old-notes");
        if (oldHead) {
          await hoverPoint(oldHead);
          await sleep(260);
          await clickPoint(oldHead);
          await sleep(650);
          const oldRow = await pointOfText('[data-testid="task-row"] .sb-row-main', "旧版评审记录");
          if (oldRow) {
            await moveCursor(oldRow.x, oldRow.y);
            await sleep(900);
          }
        }
        const olderAgain = await waitFor('[data-testid="sidebar-older"]', 2_000);
        if (olderAgain) {
          await clickPoint(olderAgain);
          await sleep(550);
        }
      }
      await clickSelector('[data-testid="sidebar-view-toggle"]');
      await sleep(500);
      const semanticItem = await waitFor('[data-testid="sidebar-view-semantic"]', 5_000);
      if (semanticItem) {
        await moveCursor(semanticItem.x, semanticItem.y);
        await sleep(450);
      }
      await clickSelector('[data-testid="sidebar-view-semantic"]');
      await sleep(900);
      for (const name of ["文档与发布", "质量保障"]) {
        const toggle = await pointOfText(".sb-sem-toggle", name);
        if (toggle) {
          await moveCursor(toggle.x, toggle.y);
          await sleep(350);
          await clickPoint(toggle);
          await sleep(550);
        }
      }
      const newFolderButton = await waitFor('[data-testid="sidebar-semantic-new"]', 4_000);
      if (newFolderButton) {
        await hoverPoint(newFolderButton);
        await sleep(600);
        await clickPoint(newFolderButton);
        await sleep(450);
        const input = await waitFor(".sb-sem-input", 4_000);
        if (input) {
          await clickPoint(input);
          await sleep(150);
          await typeSlow("本周迭代", 46);
          await sleep(300);
          await pressEnter();
          await sleep(900);
        }
      }
      const newFolderHead = await pointOfText('[data-testid="sidebar-semantic-folder"] .sb-sem-toggle', "本周迭代");
      if (newFolderHead) {
        await moveCursor(newFolderHead.x, newFolderHead.y);
        await sleep(650);
      }
      const designRow = await pointOfText('[data-testid="task-row"] .sb-row-main', meta.titles.design);
      if (designRow && newFolderHead) {
        await hoverPoint(designRow);
        await sleep(260);
        await dragPoint(designRow, newFolderHead, 18);
        await sleep(1200);
        const moved = await evaluate(`(() => {
          const folder = [...document.querySelectorAll('[data-testid="sidebar-semantic-folder"]')]
            .find((section) => (section.querySelector(".sb-sem-folder .sb-group-name, .sb-sem-folder .sb-group-name, .sb-sem-toggle")?.textContent ?? "").includes("本周迭代"));
          return Boolean(folder && (folder.textContent ?? "").includes(${JSON.stringify(meta.titles.design)}));
        })()`);
        console.log(`[demo] semantic drag moved design task: ${moved}`);
        if (!moved) throw new Error("dragging the task into the new semantic folder did not move it");
      } else {
        throw new Error("could not locate design row or new semantic folder for drag");
      }
      const movedRow = await pointOfText('[data-testid="task-row"] .sb-row-main', meta.titles.design);
      if (movedRow) {
        await clickPoint(movedRow, "right");
        await sleep(600);
        const tagsItem = await waitFor('[data-testid="task-menu-tags"]', 4_000);
        if (tagsItem) {
          await hoverPoint(tagsItem);
          await sleep(420);
          await clickPoint(tagsItem);
          await sleep(700);
          const tagInput = await waitFor('[data-testid="tag-editor-input"]', 5_000);
          if (tagInput) {
            await clickPoint(tagInput);
            await sleep(150);
            await typeSlow("视觉走查", 52);
            await pressEnter();
            await sleep(500);
            await clickSelector('[data-testid="tag-editor-save"]');
            await sleep(900);
          }
        }
      }
      await clickSelector('[data-testid="sidebar-view-toggle"]');
      await sleep(450);
      await clickSelector('[data-testid="sidebar-view-tags"]');
      await sleep(900);
      const newTag = await waitFor('[data-testid="sidebar-tag-视觉走查"]', 4_000);
      if (newTag) {
        await hoverPoint(newTag);
        await sleep(450);
        await clickPoint(newTag);
        await sleep(1100);
      }
      const recentStart = await clickSelector('[data-testid="sidebar-view-toggle"]');
      await sleep(300);
      await clickSelector('[data-testid="sidebar-view-recent"]');
      await sleep(950);
      // 多选：Ctrl+点击两条会话，顶部切换为「已选 2 项」+ 置顶 / 归档 / 删除批量操作，再退出。
      const multiA = await pointOfText('[data-testid="task-row"] .sb-row-main', meta.titles.design);
      const multiB = await pointOfText('[data-testid="task-row"] .sb-row-main', meta.titles.api);
      if (multiA && multiB) {
        await hoverPoint(multiA);
        await sleep(260);
        await clickPoint(multiA, "left", 2);
        await sleep(550);
        await hoverPoint(multiB);
        await sleep(260);
        await clickPoint(multiB, "left", 2);
        await sleep(700);
        const selectHead = await waitFor('[data-testid="sidebar-select-head"]', 3_000);
        if (selectHead) {
          await hoverPoint(selectHead);
          await sleep(450);
          const archiveAction = await waitFor('[data-testid="sidebar-select-archive"]', 2_000);
          if (archiveAction) {
            await hoverPoint(archiveAction);
            await sleep(650);
          }
          const exitSelection = await waitFor('[data-testid="sidebar-exit-selection"]', 2_000);
          if (exitSelection) {
            await hoverPoint(exitSelection);
            await sleep(280);
            await clickPoint(exitSelection);
            await sleep(650);
          }
        } else {
          console.log("[demo] WARN: sidebar multi-select did not activate; skipped");
        }
      }
      await clickSelector('[data-testid="sidebar-view-toggle"]');
      await sleep(250);
      await clickSelector('[data-testid="sidebar-view-path"]');
      await sleep(800);

      // 2) 核心对话 + 上下文面板 + 真发一条短问题（流式回答）。
      await scrollTranscript("top");
      await sleep(1200);
      await scrollTranscript("bottom");
      await sleep(900);
      const meter = await waitFor('[data-testid="context-meter"]', 6_000);
      if (meter) {
        await clickPoint(meter);
        await sleep(1100);
        const knob = await evaluate(`(() => {
          const node = document.querySelector('[data-testid="context-auto-slider"]');
          if (!node) return null;
          const box = node.getBoundingClientRect();
          return box.width > 0 ? { x: box.x + box.width * 0.8, y: box.y + box.height / 2 } : null;
        })()`);
        if (knob) {
          await clickPoint(knob);
          await sleep(900);
        }
        await pressEscape();
        await sleep(600);
      }
      const mainTaskId = await currentTaskId();
      const mainPrevious = await lastEndedAt(mainTaskId);
      // 模型选择器：可读模型名 + provider/id，右键行可复制模型 ID。
      const modelChip = await waitFor('[data-testid="model-chip"]', 5_000);
      if (modelChip) {
        await hoverPoint(modelChip);
        await sleep(280);
        await clickPoint(modelChip);
        await waitFor('[data-testid="model-option"]', 6_000);
        await sleep(600);
        const modelRowCenter = await evaluate(`(() => {
          const row = Array.from(document.querySelectorAll('[data-testid="model-option"]')).find(
            (node) => (node.title ?? "").includes(${JSON.stringify(MODEL_ID)}) || (node.textContent ?? "").includes(${JSON.stringify(MODEL_ID)}),
          );
          if (!row) return null;
          const box = row.getBoundingClientRect();
          return box.width > 0 ? { x: box.x + Math.min(box.width * 0.45, 190), y: box.y + box.height / 2 } : null;
        })()`);
        if (modelRowCenter) {
          await moveCursor(modelRowCenter.x, modelRowCenter.y);
          await sleep(750);
          await clickPoint(modelRowCenter, "right");
          await sleep(650);
          const copyId = await waitFor('[data-testid="model-copy-id"]', 4_000);
          if (copyId) {
            await hoverPoint(copyId);
            await sleep(750);
            await clickPoint(copyId);
            await sleep(900);
          }
        }
        await pressEscape();
        await sleep(350);
        await pressEscape();
        await sleep(450);
      }
      await typePrompt("接下来把看板重构拆成三步计划，每一步一句话，直接回答", { delayMs: 30 });
      await sleep(400);
      mark("gif:fast:start");
      const planTurn = await waitTurn(mainTaskId, mainPrevious, 120_000);
      mark("gif:fast:end");
      console.log(`[demo] plan turn: ${planTurn}`);
      await sleep(900);
      await scrollTranscript("bottom");
      await sleep(500);

      // 3) Dynamic Workflow：一句自然语言带 workflow 关键词，面板实时看执行图和子代理。
      const workflowButton = await waitFor('[data-testid="topbar-workflows"]', 5_000);
      if (!workflowButton) throw new Error("workflow toggle not available");
      const workflowPrevious = await lastEndedAt(mainTaskId);
      await typePrompt(
        "用 workflow 的 multi-perspective 模式做个轻量评审：从交互、状态、测试、发布四个视角看这块看板——三列状态、拖拽落点、标签筛选、回归清单。只根据这段描述回答，每个视角两句话，不用读文件直接开始",
        { delayMs: 24 },
      );
      await sleep(350);
      await clickPoint(workflowButton);
      await sleep(900);
      mark("gif:fast:start");
      let runVisible = await waitForRun(60_000);
      mark("gif:fast:end");
      if (!runVisible) {
        console.log("[demo] keyword trigger did not start a run; falling back to /workflows run");
        await waitTurn(mainTaskId, workflowPrevious, 120_000);
        await typePrompt(
          "/workflows run 用 multi-perspective 从交互、状态、测试、发布四个视角快速评审三列看板、拖拽落点、标签筛选和回归清单，每个视角两句话，不读文件",
          { delayMs: 14 },
        );
        await sleep(500);
        const held = await evaluate(`(() => {
          const input = document.querySelector('[data-testid="composer-input"]');
          return Boolean(input && (input.value ?? "").trim().startsWith("/workflows"));
        })()`);
        if (held) await pressEnter();
        mark("gif:fast:start");
        runVisible = await waitForRun(90_000);
        mark("gif:fast:end");
      }
      console.log(`[demo] workflow run visible: ${runVisible}`);
      await waitFor('[data-testid="workflows-graph-node"], [data-testid="workflows-graph-agent"]', 12_000);
      await sleep(900);
      // 3b) 工作流刚启动、一定还在后台运行：立刻发新消息弹出确认框 → 选“否”进入等待队列 → 展示队列卡片后移除，
      // 再继续看 graph / 子代理会话（放在前面，避免模型跑得快导致这一段被跳过）。
      const workflowStillRunning = await evaluate(`window.studio.listTasks().then((tasks) => {
        const task = tasks.find((item) => item.id === ${JSON.stringify(mainTaskId)});
        return Boolean(task?.workflows?.some((run) => run.status === "running" || run.status === "pending"));
      })`);
      if (workflowStillRunning) {
        await typePrompt("等工作流结束后，把结论整理成三条发布要点", { delayMs: 24 });
        const confirmQueue = await waitFor('[data-testid="workflow-send-confirm-queue"]', 8_000);
        if (confirmQueue) {
          await sleep(900);
          await hoverPoint(confirmQueue);
          await sleep(550);
          await clickPoint(confirmQueue);
          await sleep(900);
          const deferredRow = await waitFor('[data-testid="deferred-queue-item"]', 5_000);
          if (deferredRow) {
            await hoverPoint(deferredRow);
            await sleep(1100);
            const removeDeferred = await waitFor('[data-testid="deferred-queue-remove"]', 3_000);
            if (removeDeferred) {
              await clickPoint(removeDeferred);
              await sleep(700);
            }
          }
        }
      } else {
        console.log("[demo] WARN: workflow finished before the send-confirm scene; skipped");
      }
      const firstNode = await centerOf('[data-testid="workflows-graph-node"], [data-testid="workflows-graph-agent"]');
      if (firstNode) {
        await moveCursor(firstNode.x, firstNode.y);
        await sleep(600);
      }
      const nodes = await evaluate(`Array.from(document.querySelectorAll('[data-testid="workflows-graph-node"], [data-testid="workflows-graph-agent"]')).map((node) => {
        const box = node.getBoundingClientRect();
        return { x: box.x + box.width / 2, y: box.y + box.height / 2, status: node.getAttribute("data-status") };
      })`);
      if (nodes[1]) {
        await moveCursor(nodes[1].x, nodes[1].y);
        await sleep(650);
      }
      await sleep(800);
      if (nodes[0]) {
        await clickPoint(nodes[0]);
        await sleep(1200);
        await waitFor('[data-testid="workflows-session"]', 5_000);
        await sleep(1200);
        await evaluate(`(() => { const pane = document.querySelector('[data-testid="workflows-session"]'); if (pane) pane.scrollTop = Math.min(220, pane.scrollHeight); return true; })()`);
        await sleep(900);
        const graphTab = await waitFor('[data-testid="workflows-tabs-graph"]', 4_000);
        if (graphTab) {
          await clickPoint(graphTab);
          await sleep(1100);
        }
      }
      const closeWorkflows = await waitFor('[data-testid="workflows-close"]', 3_000);
      if (closeWorkflows) {
        await clickPoint(closeWorkflows);
        await sleep(900);
      }

      // 4) 设置页：模型角色与思考档位 → 高级设置中文分类 → 通用外观演示多主题（樱粉 → Tokyo Night → 夜樱，最终留在夜樱）→ 返回会话。
      await clickSelector(".sb-settings");
      await sleep(900);
      await clickSelector('[data-testid="settings-nav-models"]');
      await waitFor('[data-testid="setting-role-row-default"]', 8_000);
      await sleep(1100);
      const defaultModel = await waitFor('[data-testid="setting-default-model"]', 5_000);
      if (defaultModel) {
        await hoverPoint(defaultModel);
        await sleep(900);
      }
      const thinkingSelect = await waitFor('[data-testid="setting-role-default-thinking"]', 5_000);
      if (thinkingSelect) {
        await hoverPoint(thinkingSelect);
        await sleep(800);
      }
      // 高级设置：中文分类和小节，按用户要做的事组织。
      await clickSelector('[data-testid="settings-nav-advanced"]');
      await waitFor('[data-testid="advanced-toc"]', 8_000);
      await sleep(800);
      const advancedItem = await waitFor('[data-testid^="advanced-toc-"]', 4_000);
      if (advancedItem) {
        await hoverPoint(advancedItem);
        await sleep(700);
        await clickPoint(advancedItem);
        await sleep(1100);
      }
      const advancedRows = await waitFor('[data-testid^="cfg-advanced-"]', 5_000);
      if (advancedRows) {
        await evaluate(`(() => {
          const pane = document.querySelector('[data-testid^="cfg-advanced-"]')?.parentElement;
          if (pane) pane.scrollTop = Math.min(260, pane.scrollHeight);
          return true;
        })()`);
        await sleep(950);
      }
      await clickSelector('[data-testid="settings-nav-general"]');
      await sleep(800);
      await evaluate(`document.querySelector('[data-testid="theme-gallery"]')?.scrollIntoView({ block: "center" })`);
      await sleep(1000);
      for (const [themeId, holdMs] of [
        ["sakura", 1800],
        ["tokyo-night", 1400],
        ["night-sakura", 2100],
      ]) {
        await evaluate(
          `document.querySelector('[data-testid="theme-card-${themeId}"]')?.scrollIntoView({ block: "center", behavior: "smooth" })`,
        );
        await sleep(650);
        const themeCard = await waitFor(`[data-testid="theme-card-${themeId}"]`, 5_000);
        if (themeCard) {
          await hoverPoint(themeCard);
          await sleep(450);
          await clickPoint(themeCard);
          await sleep(holdMs);
        }
      }
      const back = await waitFor('[data-testid="settings-back"]', 4_000);
      if (back) {
        await clickPoint(back);
        await sleep(1300);
      }

      // 5) 多标签 + 浏览器面板：切到「看板交互稿」，让 omp 用浏览器面板打开本地预览；页面滚动时子 WebView 一并录下。
      await clickTaskTabByTitle(meta.titles.design);
      await parkPointer();
      await sleep(1100);
      await scrollTranscript("bottom");
      await sleep(500);
      const designTaskId = await currentTaskId();
      const designPrevious = await lastEndedAt(designTaskId);
      await typePrompt(
        `看板预览在 ${BROWSER_PAGE_URL} ：请直接用 Studio 的浏览器面板打开（默认 browser.open，不要指定 app，也不要用 headless Chromium），用一句话告诉我页面标题和三列名称。`,
        { delayMs: 22 },
      );
      await sleep(350);
      mark("gif:fast:start");
      let panelSeen = false;
      const panelDeadline = Date.now() + 45_000;
      while (Date.now() < panelDeadline) {
        if (await clearGate()) continue;
        if (await centerOf('[data-testid="browser-panel"]')) {
          panelSeen = true;
          break;
        }
        await sleep(350);
      }
      mark("gif:fast:end");
      if (!panelSeen) throw new Error("browser panel did not open for the browser prompt");
      await waitFor('[data-testid="browser-view"]', 6_000);
      await sleep(650);
      const slotInfo = await evaluate(`(() => {
        const box = document.querySelector('[data-testid="browser-view"]')?.getBoundingClientRect();
        return box ? { slot: { x: box.x, y: box.y, width: box.width, height: box.height }, innerWidth, innerHeight } : null;
      })()`);
      if (slotInfo && capture) capture.overlay = slotInfo;
      const callChild = await attachChildCapture(String(BROWSER_PAGE_PORT));
      const metrics = await childScrollHeight(callChild);
      console.log(`[demo] browser slot: ${JSON.stringify(slotInfo)} child metrics: ${JSON.stringify(metrics)}`);
      await childScroll(callChild, 0, "instant");
      await sleep(1000);
      await childScroll(callChild, 190, "smooth");
      await sleep(1300);
      await childScroll(callChild, 350, "smooth");
      await sleep(1300);
      await parkPointer();
      await sleep(500);
      const designState = await evaluate(`window.studio.listTasks().then((tasks) => {
        const task = tasks.find((item) => item.id === ${JSON.stringify(designTaskId)});
        return { status: task?.lastTurn?.status ?? null, endedAt: task?.lastTurn?.endedAt ?? null };
      })`);
      if (designState.status === "running" || designState.endedAt === designPrevious) {
        mark("gif:fast:start");
        const browserTurn = await waitTurn(designTaskId, designPrevious, 120_000);
        mark("gif:fast:end");
        console.log(`[demo] browser turn: ${browserTurn}`);
      }
      await sleep(900);
      await scrollTranscript("bottom");
      await sleep(900);
      const browserClose = await waitFor('[data-testid="browser-close"]', 4_000);
      if (browserClose) {
        await clickPoint(browserClose);
        detachChildCapture();
        await sleep(950);
      } else {
        detachChildCapture();
      }
      await clickTaskTabByTitle(meta.titles.api);
      await parkPointer();
      await sleep(950);
      await clickTaskTabByTitle(meta.titles.tests);
      await parkPointer();
      await sleep(950);
      await clickTaskTabByTitle(meta.titles.main);
      await parkPointer();
      await sleep(900);

      // 6) 回到主会话：workflow 已在后台跑完，看完成后的执行图、点子代理结果，然后回到对话收尾。
      const workflowsAgain = await waitFor('[data-testid="topbar-workflows"]', 5_000);
      if (workflowsAgain) {
        await clickPoint(workflowsAgain);
        await sleep(900);
        await waitForRun(12_000);
        await waitFor('[data-testid="workflows-graph-node"], [data-testid="workflows-graph-agent"]', 8_000);
        const readRunStatus = () =>
          evaluate(`document.querySelector(".workflows-run-state")?.getAttribute("data-status") ?? null`);
        let status = await readRunStatus();
        if (status === "running" || status === "pending") {
          mark("gif:fast:start");
          const waitUntil = Date.now() + 60_000;
          while (Date.now() < waitUntil) {
            status = await readRunStatus();
            if (status !== "running" && status !== "pending" && status !== null) break;
            await clearGate();
            await sleep(450);
          }
          mark("gif:fast:end");
        }
        console.log(`[demo] workflow final status: ${status}`);
        await sleep(1000);
        const doneNode = await evaluate(`(() => {
          const node = document.querySelector('[data-testid="workflows-graph-node"][data-status="done"]') ??
            document.querySelector('[data-testid="workflows-graph-agent"][data-status="done"]') ??
            document.querySelector('[data-testid="workflows-graph-node"]') ??
            document.querySelector('[data-testid="workflows-graph-agent"]');
          if (!node) return null;
          const box = node.getBoundingClientRect();
          return { x: box.x + box.width / 2, y: box.y + box.height / 2 };
        })()`);
        if (doneNode) {
          await moveCursor(doneNode.x, doneNode.y);
          await sleep(550);
          await clickPoint(doneNode);
          await sleep(1100);
          await waitFor('[data-testid="workflows-session"]', 4_000);
          await sleep(1400);
          const graphTab = await waitFor('[data-testid="workflows-tabs-graph"]', 4_000);
          if (graphTab) {
            await clickPoint(graphTab);
            await sleep(950);
          }
        }
        const closeAgain = await waitFor('[data-testid="workflows-close"]', 3_000);
        if (closeAgain) {
          await clickPoint(closeAgain);
          await sleep(850);
        }
      }
      // 7) 内置 PDF 阅读器：打开演示项目里的 board-review.pdf，看缩略图 / 搜索 / 旋转 / 展开到顶栏标签再收回。
      await evaluate(`(() => {
        const section = document.querySelector('[data-testid="sidebar-files"]');
        if (section && !section.hasAttribute("data-open")) {
          section.querySelector('[data-testid="sidebar-files-toggle"]')?.click();
        }
        return true;
      })()`);
      const pdfRow = await waitForText('[data-testid="file-tree-row"]', "board-review.pdf", 8_000);
      if (pdfRow) {
        await clickPoint(pdfRow);
        await waitFor('[data-testid="pdf-page-total"]', 15_000);
        await waitFor('[data-testid="pdf-viewer"] .page canvas', 20_000);
        await sleep(1100);
        const thumbsTab = await waitFor('[data-testid="pdf-sidebar-thumbs"]', 4_000);
        if (thumbsTab) {
          await hoverPoint(thumbsTab);
          await sleep(350);
          await clickPoint(thumbsTab);
          await sleep(700);
          const secondThumb = await waitFor('.pdf-thumb:nth-child(2)', 4_000);
          if (secondThumb) {
            await hoverPoint(secondThumb);
            await sleep(300);
            await clickPoint(secondThumb);
            await sleep(950);
          }
        }
        const searchToggle = await waitFor('[data-testid="pdf-search-toggle"]', 4_000);
        if (searchToggle) {
          await clickPoint(searchToggle);
          await sleep(500);
          const searchInput = await waitFor('[data-testid="pdf-search-input"]', 4_000);
          if (searchInput) {
            await clickPoint(searchInput);
            await typeSlow("checklist", 46);
            await sleep(1100);
            const closeSearch = await waitFor('[data-testid="pdf-search-close"]', 3_000);
            if (closeSearch) {
              await clickPoint(closeSearch);
              await sleep(500);
            }
          }
        }
        const rotate = await waitFor('[data-testid="pdf-rotate"]', 4_000);
        if (rotate) {
          await hoverPoint(rotate);
          await sleep(350);
          await clickPoint(rotate);
          await sleep(750);
          await clickPoint(rotate);
          await sleep(650);
        }
        const expand = await waitFor('[data-testid="pdf-viewer"] [data-testid="pdf-expand"]', 4_000);
        if (expand) {
          await hoverPoint(expand);
          await sleep(350);
          await clickPoint(expand);
          await waitFor('[data-testid="expanded-preview"]', 12_000);
          await waitFor('[data-testid="task-tab-pdf"]', 6_000);
          await sleep(1900);
          const collapse = await waitFor('[data-testid="expanded-preview"] [data-testid="pdf-expand"]', 4_000);
          if (collapse) {
            await hoverPoint(collapse);
            await sleep(350);
            await clickPoint(collapse);
            await waitFor('[data-testid="file-preview"]', 10_000);
            await sleep(1000);
          }
        }
      }
      await parkPointer();
      await sleep(600);
      const cursorEnd = await evaluate("({ x: innerWidth * 0.55, y: innerHeight * 0.82 })");
      await moveCursor(cursorEnd.x, cursorEnd.y);
      await sleep(850);
      mark("story:end");
    })();
    let directorError = null;
    try {
      await director;
    } catch (error) {
      directorError = error;
    }
    await stopCapture();
    await captureLoop;
    if (directorError) throw directorError;
  } finally {
    server.close();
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

function run(command, commandArgs) {
  const result = spawnSync(command, commandArgs, { stdio: ["ignore", "pipe", "pipe"] });
  if (result.status !== 0) {
    throw new Error(`${command} failed:\n${result.stderr?.toString().slice(-2500)}`);
  }
}

/** 中间无损视频（ffv1 恒定 12fps）的实际帧数；用来确认 concat 列表和时间轴对齐。 */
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
      p += 1;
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

const GIF_SIZE = "1280:854";
const GIF_FPS = 12;
const GIF_WIDTH = 1280;
const GIF_HEIGHT = 854;

/** 把连续时间轴展开成恒定的 12fps 输出帧：普通段按真实时间，fast 段按 FAST_RATE 压缩（允许丢帧）。 */
function buildOutputFrames(timeline) {
  const fastSpans = [];
  let open = null;
  for (const m of timeline.marks) {
    if (m.name === "gif:fast:start") open = m.frame;
    else if (m.name === "gif:fast:end" && open !== null) {
      fastSpans.push([open, m.frame]);
      open = null;
    }
  }
  if (open !== null) fastSpans.push([open, timeline.frames.length]);
  const fast = (index) => fastSpans.some(([from, to]) => index >= from && index < to);
  const frames = timeline.frames;
  const out = [];
  let desired = 0;
  let emitted = 0;
  for (let index = 0; index < frames.length; index += 1) {
    const current = frames[index];
    const next = frames[index + 1];
    let seconds = next ? (next.at - current.at) / 1000 : 0.09;
    seconds = Math.max(0.03, Math.min(0.65, seconds));
    if (fast(index)) seconds /= FAST_RATE;
    desired += seconds * GIF_FPS;
    const copies = Math.max(0, Math.round(desired) - emitted);
    emitted += copies;
    for (let copy = 0; copy < copies; copy += 1) {
      out.push({ file: current.file, child: current.child ?? null });
    }
  }
  if (out.length === 0) throw new Error("timeline produced no frames");
  // 保证最后一帧一定是终点画面（快速段可能把最后一帧丢掉）。
  const tail = frames[frames.length - 1];
  if (out[out.length - 1]?.file !== tail.file) out.push({ file: tail.file, child: tail.child ?? null });
  console.log(
    `[demo] timeline ${frames.length} captured frames -> ${out.length} output frames (${(out.length / GIF_FPS).toFixed(2)}s), fast spans: ${fastSpans.map(([a, b]) => `${a}-${b}`).join(", ") || "none"}`,
  );
  return out;
}

function writeImageSequence(files, listPath) {
  if (files.length === 0) throw new Error(`empty image sequence: ${listPath}`);
  const lines = [];
  const duration = (1 / GIF_FPS).toFixed(6);
  for (const file of files) {
    lines.push(`file '${path.join(FRAMES, file).replace(/\\/g, "/")}'`);
    lines.push(`duration ${duration}`);
  }
  lines.push(`file '${path.join(FRAMES, files[files.length - 1]).replace(/\\/g, "/")}'`);
  fs.writeFileSync(listPath, lines.join("\n"));
}

async function phaseEncode() {
  const ffmpeg = ffmpegPath();
  const timeline = JSON.parse(fs.readFileSync(TIMELINE, "utf8"));
  fs.mkdirSync(OUT_DIR, { recursive: true });
  const outFrames = buildOutputFrames(timeline);

  // 浏览器子 WebView 的帧：找到第一段连续带 child 的输出帧，填平缺口，再按同一 12fps 节奏做成一条小视频。
  let firstChild = -1;
  let lastChild = -1;
  for (let index = 0; index < outFrames.length; index += 1) {
    if (outFrames[index].child) {
      if (firstChild === -1) firstChild = index;
      lastChild = index;
    }
  }
  if (firstChild !== -1) {
    let lastFile = outFrames[firstChild].child;
    for (let index = firstChild; index <= lastChild; index += 1) {
      if (outFrames[index].child) lastFile = outFrames[index].child;
      else outFrames[index].child = lastFile;
    }
  }

  const mainList = path.join(DEMO_ROOT, "main-frames.txt");
  const mainMkv = path.join(DEMO_ROOT, "main-frames.mkv");
  writeImageSequence(
    outFrames.map((frame) => frame.file),
    mainList,
  );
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
    mainList,
    "-vf",
    `fps=${GIF_FPS},scale=${GIF_SIZE}:flags=lanczos,setsar=1,format=gbrp`,
    "-an",
    "-r",
    String(GIF_FPS),
    "-c:v",
    "ffv1",
    "-level",
    "3",
    mainMkv,
  ]);
  const mainCount = videoFrames(ffmpeg, mainMkv);
  console.log(`[demo] main video: ${mainCount} frames (expected ${outFrames.length})`);
  // concat 的最后一帧重复与 fps 取整在某些 ffmpeg 版本上会多出 1 帧（约 83ms），允许 ±1 但拒绝真正的不同步。
  if (mainCount < outFrames.length || mainCount > outFrames.length + 1) {
    throw new Error(`main video frame count mismatch: ${mainCount} != ${outFrames.length}`);
  }

  let finalMkv = mainMkv;
  if (firstChild !== -1 && timeline.overlay) {
    const slot = timeline.overlay.slot;
    const sx = GIF_WIDTH / timeline.overlay.innerWidth;
    const sy = GIF_HEIGHT / timeline.overlay.innerHeight;
    const x = Math.round(slot.x * sx);
    const y = Math.round(slot.y * sy);
    const width = Math.max(2, Math.round(slot.width * sx));
    const height = Math.max(2, Math.round(slot.height * sy));
    const childFiles = outFrames.slice(firstChild, lastChild + 1).map((frame) => frame.child);
    const childList = path.join(DEMO_ROOT, "child-frames.txt");
    const childMkv = path.join(DEMO_ROOT, "child-frames.mkv");
    writeImageSequence(childFiles, childList);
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
      childList,
      "-vf",
      `fps=${GIF_FPS},scale=${width}:${height}:flags=lanczos,setsar=1,format=gbrp`,
      "-an",
      "-r",
      String(GIF_FPS),
      "-c:v",
      "ffv1",
      "-level",
      "3",
      childMkv,
    ]);
    const childCount = videoFrames(ffmpeg, childMkv);
    console.log(
      `[demo] child video: ${childCount} frames at ${x},${y} ${width}x${height} (overlay ${firstChild}-${lastChild})`,
    );
    if (childCount < childFiles.length || childCount > childFiles.length + 1) {
      throw new Error(`child video frame count mismatch: ${childCount} != ${childFiles.length}`);
    }
    const start = firstChild / GIF_FPS;
    const end = (lastChild + 1) / GIF_FPS;
    finalMkv = path.join(DEMO_ROOT, "final-frames.mkv");
    run(ffmpeg, [
      "-y",
      "-hide_banner",
      "-loglevel",
      "error",
      "-i",
      mainMkv,
      "-i",
      childMkv,
      "-filter_complex",
      `[1:v]setpts=PTS+${start.toFixed(6)}/TB[child];[0:v][child]overlay=x=${x}:y=${y}:eof_action=pass:enable='between(t,${start.toFixed(6)},${(end - 0.001).toFixed(6)})'[v]`,
      "-map",
      "[v]",
      "-an",
      "-c:v",
      "ffv1",
      "-level",
      "3",
      finalMkv,
    ]);
    const finalCount = videoFrames(ffmpeg, finalMkv);
    console.log(`[demo] composited video: ${finalCount} frames`);
    if (finalCount !== mainCount) throw new Error(`composited frame count mismatch: ${finalCount} != ${mainCount}`);
  } else {
    console.log("[demo] no browser child frames; skipping overlay");
  }

  const palette = path.join(DEMO_ROOT, "demo-palette.png");
  const out = path.join(OUT_DIR, DEMO_GIF);
  run(ffmpeg, [
    "-y",
    "-hide_banner",
    "-loglevel",
    "error",
    "-i",
    finalMkv,
    "-vf",
    "palettegen=stats_mode=full:max_colors=256:reserve_transparent=0",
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
    "-i",
    finalMkv,
    "-i",
    palette,
    "-filter_complex",
    "[0:v][1:v]paletteuse=dither=sierra2_4a:diff_mode=rectangle",
    "-loop",
    "0",
    out,
  ]);
  for (const file of [mainList, mainMkv, palette]) {
    if (file !== finalMkv) fs.rmSync(file, { force: true });
  }
  for (const name of ["child-frames.txt", "child-frames.mkv", "final-frames.mkv"]) {
    fs.rmSync(path.join(DEMO_ROOT, name), { force: true });
  }
  const info = gifInfo(out);
  console.log(
    `[demo] ${path.relative(repoRoot, out)}  ${info.width}x${info.height}  ${info.frames} frames  ${info.duration.toFixed(2)}s  ${(info.bytes / 1048576).toFixed(2)} MB`,
  );
  if (info.bytes > 20 * 1048576) {
    console.warn(`[demo] WARN: ${path.relative(repoRoot, out)} is over 20 MB; trim a beat or lower max_colors`);
  }
}

// ---------------------------------------------------------------- main

try {
  if (phase === "seed" || phase === "all") await phaseSeed();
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
