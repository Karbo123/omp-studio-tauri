#!/usr/bin/env node
// 会话级自动压缩阈值真实界面验收（隔离 userData / agent + 假本地 provider + 真实 omp + release exe + CDP）。
// 覆盖：上下文浮层里的滑块（5–100%，步长 5）、跟随全局 / 本会话 / 不压缩 / 恢复跟随全局；IPC 校验；
// 覆盖层文件写入 + 运行中的 omp 通过 --config 设置监视器实时重读（TaskState.contextCompaction mark 跟着变）；
// 100% 上限；重启后 tasks.json 与覆盖层保留。
//
// 用法：node test/parity/context-auto-smoke.mjs [--exe <path>] [--keep]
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

const USER_DATA = fs.mkdtempSync(path.join(os.tmpdir(), "omp-studio-context-auto-user-"));
const AGENT_DIR = fs.mkdtempSync(path.join(os.tmpdir(), "omp-studio-context-auto-agent-"));
const SCREEN_DIR = path.join(USER_DATA, "screens");
fs.mkdirSync(SCREEN_DIR, { recursive: true });
let PORT = 9800 + Math.floor(Math.random() * 40);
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
      last = await evaluate(condition);
      if (last) return last;
    } catch (error) {
      last = error.message;
    }
    await sleep(150);
  }
  throw new Error(`timeout waiting for ${label} (last=${JSON.stringify(last)})`);
}

async function screenshot(name) {
  const shot = await send("Page.captureScreenshot", { format: "png" });
  const file = path.join(SCREEN_DIR, `${name}.png`);
  fs.writeFileSync(file, Buffer.from(shot.data, "base64"));
  console.log(`  shot: ${file}`);
}

async function startFakeProvider() {
  fakeModel = await new Promise((resolve, reject) => {
    const server = http.createServer((request, response) => {
      if (request.method === "POST" && request.url?.endsWith("/chat/completions")) {
        let body = "";
        request.on("data", (chunk) => (body += chunk));
        request.on("end", () => {
          response.writeHead(200, {
            "Content-Type": "text/event-stream",
            "Cache-Control": "no-cache",
            Connection: "keep-alive",
          });
          const chunk = (delta, finish = null, usage = undefined) =>
            JSON.stringify({
              id: "chatcmpl-context-auto",
              object: "chat.completion.chunk",
              created: 0,
              model: "deepseek-v4.1-flash",
              choices: [{ index: 0, delta, finish_reason: finish }],
              ...(usage && { usage }),
            });
          response.write(`data: ${chunk({ role: "assistant", content: "OK" })}\n\n`);
          response.write(`data: ${chunk({}, "stop", { prompt_tokens: 1, completion_tokens: 1, total_tokens: 2 })}\n\n`);
          response.write("data: [DONE]\n\n");
          response.end();
        });
        return;
      }
      if (request.method === "GET" && request.url?.endsWith("/models")) {
        response.writeHead(200, { "Content-Type": "application/json" });
        response.end(JSON.stringify({ object: "list", data: [{ id: "deepseek-v4.1-flash", object: "model" }] }));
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
  // 全局设置：50% 自动压缩，作为会话覆盖的默认值。
  fs.writeFileSync(
    path.join(AGENT_DIR, "config.yml"),
    `compaction:
  enabled: true
  thresholdPercent: 50
  thresholdTokens: -1
  modelThresholdsEnabled: false
  idleEnabled: false
`,
  );
}

function overlayFile(taskId) {
  return path.join(USER_DATA, "compaction-overlays", `${taskId}.yml`);
}

function readOverlay(taskId) {
  try {
    return fs.readFileSync(overlayFile(taskId), "utf8");
  } catch {
    return null;
  }
}

async function waitOverlay(taskId, expected, label, timeout = 15_000) {
  const deadline = Date.now() + timeout;
  let last = null;
  while (Date.now() < deadline) {
    last = readOverlay(taskId);
    if (last === expected) return last;
    await sleep(150);
  }
  throw new Error(`timeout waiting for ${label} (last=${JSON.stringify(last)})`);
}

/** 打开 omp 的 /context 报告（再关掉），读「Auto-Compact Buffer」那一行：按运行中 omp 的实时设置算。 */
async function contextBufferTokens(taskId) {
  const report = await evaluate(`window.studio.readTspContext(${JSON.stringify(taskId)})`);
  const row = report?.rows?.find?.((entry) => entry.key === "buffer");
  return row ? row.tokens : null;
}

async function waitBuffer(taskId, predicate, label, timeout = 15_000) {
  const deadline = Date.now() + timeout;
  let last = null;
  while (Date.now() < deadline) {
    try {
      last = await contextBufferTokens(taskId);
      if (last !== null && predicate(last)) return last;
    } catch (error) {
      last = error.message;
    }
    await sleep(250);
  }
  throw new Error(`timeout waiting for ${label} (last=${JSON.stringify(last)})`);
}

function clickPoint(point, button = "left") {
  return (async () => {
    if (!point) return false;
    await send("Input.dispatchMouseEvent", { type: "mouseMoved", x: point.x, y: point.y });
    await send("Input.dispatchMouseEvent", {
      type: "mousePressed",
      x: point.x,
      y: point.y,
      button,
      buttons: button === "right" ? 2 : 1,
      clickCount: 1,
    });
    await send("Input.dispatchMouseEvent", {
      type: "mouseReleased",
      x: point.x,
      y: point.y,
      button,
      buttons: 0,
      clickCount: 1,
    });
    return true;
  })();
}

async function clickSelector(selector) {
  const point = await evaluate(`(() => {
    const node = document.querySelector(${JSON.stringify(selector)});
    if (!node) return null;
    const box = node.getBoundingClientRect();
    return { x: box.x + box.width / 2, y: box.y + box.height / 2 };
  })()`);
  await clickPoint(point);
  return Boolean(point);
}

async function pressKey(key, code, vk) {
  await send("Input.dispatchKeyEvent", {
    type: "keyDown",
    key,
    code,
    windowsVirtualKeyCode: vk,
    nativeVirtualKeyCode: vk,
  });
  await send("Input.dispatchKeyEvent", {
    type: "keyUp",
    key,
    code,
    windowsVirtualKeyCode: vk,
    nativeVirtualKeyCode: vk,
  });
}

async function focusSlider() {
  await evaluate(`document.querySelector('[data-testid="context-auto-slider"]')?.focus()`);
}

async function waitControl(predicate, label, timeout = 15_000) {
  const deadline = Date.now() + timeout;
  let last = null;
  while (Date.now() < deadline) {
    last = await controlInfo();
    if (last && predicate(last)) return last;
    await sleep(100);
  }
  throw new Error(`timeout waiting for ${label} (last=${JSON.stringify(last)})`);
}

const controlInfo = () =>
  run(`
    const root = document.querySelector('[data-testid="context-compaction"]');
    const slider = document.querySelector('[data-testid="context-auto-slider"]');
    const off = document.querySelector('[data-testid="context-auto-off"]');
    const reset = document.querySelector('[data-testid="context-auto-reset"]');
    const state = document.querySelector('[data-testid="context-auto-state"]');
    const wrap = slider?.closest('.ctx-auto-slider-wrap');
    return root && slider && off && state
      ? {
          stateText: state.textContent?.trim() ?? null,
          custom: state.getAttribute('data-custom') !== null,
          offAttr: state.getAttribute('data-off') !== null,
          slider: {
            min: slider.min,
            max: slider.max,
            step: slider.step,
            value: slider.value,
            disabled: slider.disabled,
            mode: wrap?.getAttribute('data-mode') ?? null,
            fill: slider.style.getPropertyValue('--fill'),
          },
          offChecked: off.getAttribute('aria-checked') === 'true',
          resetVisible: Boolean(reset),
          compactButton: Boolean(document.querySelector('[data-testid="context-compact"]')),
          handoffButton: Boolean(document.querySelector('[data-testid="context-handoff"]')),
          summaryVisible: Boolean(document.querySelector('[data-testid="context-summary"]')),
          reserveAt: document.querySelector('[data-testid="context-reserve"]')?.getAttribute('data-at') ?? null,
          bufferText: [...document.querySelectorAll('[data-testid="context-row"][data-part="buffer"] dd')]
            .map((node) => node.textContent?.trim() ?? "")
            .join(" / "),
        }
      : null;
  `);

try {
  await startFakeProvider();
  console.log(`[context-auto] launching ${exe}`);
  await launchApp();

  const created = await evaluate(`(async () => {
    const studio = window.studio;
    const project = await studio.ensureChatsProject();
    const task = await studio.createTask({ projectId: project.id, model: { provider: "local", modelId: "deepseek-v4.1-flash" } });
    return { projectId: project.id, taskId: task.id };
  })()`);
  const taskId = created.taskId;
  check(Boolean(taskId), "createTask 返回任务", created);
  const taskExpr = `window.studio.listTasks().then((tasks) => tasks.find((task) => task.id === ${JSON.stringify(taskId)}) ?? null)`;

  async function waitTask(predicateSource, label, timeout = 30_000) {
    const deadline = Date.now() + timeout;
    let last = null;
    while (Date.now() < deadline) {
      try {
        last = await evaluate(taskExpr);
        if (last && (await evaluate(`((task) => (${predicateSource}))(${JSON.stringify(last)})`))) return last;
      } catch (error) {
        last = { error: error.message };
      }
      await sleep(200);
    }
    throw new Error(`timeout waiting for ${label} (last=${JSON.stringify(last)})`);
  }

  const initial = await waitTask(
    "task.status !== 'starting' && task.contextCompaction?.autoAtPercent === 50",
    "task starts with global 50% auto-compact mark",
    60_000,
  );
  check(initial.autoCompactThreshold === null, "新任务默认跟随全局（autoCompactThreshold=null）", initial.autoCompactThreshold);
  await waitFor(`Boolean(document.querySelector('[data-testid="task-row"][data-flip-key=${JSON.stringify(taskId)}]'))`, "task row");
  await waitOverlay(taskId, "{}\n", "initial empty compaction overlay");
  check(readOverlay(taskId) === "{}\n", "启动时写入空覆盖层（跟随全局）", readOverlay(taskId));

  // 真实 omp 发一条 prompt，确认事件流跑完（假本地 provider，不花钱）。
  await evaluate(
    `window.studio.sendPrompt(${JSON.stringify(taskId)}, ${JSON.stringify({ text: "Reply with exactly: OK", whenBusy: "steer" })})`,
  );
  const completed = await waitTask("task.lastTurn?.status === 'completed'", "prompt completes", 60_000);
  check(completed.lastTurn?.status === "completed", "真实 omp prompt 事件流跑完", completed.lastTurn);

  await run(`
    const row = document.querySelector('[data-testid="task-row"][data-flip-key=${JSON.stringify(taskId)}]');
    (row?.querySelector('.sb-row-main') ?? row)?.click();
  `);
  await waitFor(
    `Boolean(document.querySelector('[data-testid="composer-input"]') && document.querySelector('[data-testid="context-meter"]'))`,
    "composer and context meter",
    30_000,
  );
  await clickSelector('[data-testid="context-meter"]');
  await waitFor(`Boolean(document.querySelector('[data-testid="context-compaction"]'))`, "context popover", 15_000);
  await waitFor(`Boolean(document.querySelector('[data-testid="context-auto-slider"]'))`, "auto-compact control");

  const initialControl = await controlInfo();
  check(initialControl?.slider?.min === "5", "滑块最低 5%", initialControl?.slider);
  check(initialControl?.slider?.max === "100", "滑块最高 100%", initialControl?.slider);
  check(initialControl?.slider?.step === "5", "滑块步长 5%", initialControl?.slider);
  check(initialControl?.slider?.value === "50", "跟随全局时滑块显示生效值 50%", initialControl?.slider);
  check(initialControl?.slider?.mode === "inherit", "控件初始为跟随全局样式", initialControl?.slider?.mode);
  check(/Global|跟随全局/.test(initialControl?.stateText ?? ""), "初始状态写「跟随全局」", initialControl?.stateText);
  check(initialControl?.offChecked === false && initialControl?.resetVisible === false, "初始无本会话覆盖", initialControl);
  check(
    initialControl?.compactButton === true && initialControl?.handoffButton === true,
    "保留立即压缩 / 交接按钮",
    initialControl,
  );
  check(initialControl?.reserveAt === "50", "上下文条刻度显示全局 50%", initialControl?.reserveAt);
  const initialBuffer = await contextBufferTokens(taskId);
  check(
    initialBuffer !== null && initialBuffer > 500_000 && initialBuffer < 550_000,
    "全局 50% 时 omp /context 的自动压缩预留约 50% 窗口",
    initialBuffer,
  );
  await screenshot("01-inherit-50");

  // 后端校验：不是 0 / 5 的倍数或超范围必须拒绝。
  const invalid = await evaluate(
    `window.studio.setTaskAutoCompactThreshold(${JSON.stringify(taskId)}, 7).then(() => 'ok', (error) => String(error?.message ?? error))`,
  );
  check(invalid !== "ok" && /5|autoCompactThreshold|倍数/.test(invalid), "非法阈值 7 被拒绝", invalid);
  const afterInvalid = await evaluate(taskExpr);
  check(afterInvalid.autoCompactThreshold === null, "非法阈值不改变任务状态", afterInvalid.autoCompactThreshold);
  check(readOverlay(taskId) === "{}\n", "非法阈值不改变覆盖层", readOverlay(taskId));

  // 键盘操作真实滑块：50% → 90%（8 次 +5）。
  await focusSlider();
  for (let i = 0; i < 8; i += 1) {
    await pressKey("ArrowRight", "ArrowRight", 39);
    await sleep(30);
  }
  const custom90 = await waitTask("task.autoCompactThreshold === 90", "threshold 90 persisted", 15_000);
  check(custom90.autoCompactThreshold === 90, "滑块八次 +5 到 90% 并写入任务记录", custom90.autoCompactThreshold);
  const control90 = await controlInfo();
  check(
    control90?.custom === true &&
      control90?.stateText?.includes("90%") &&
      /Session|本会话/.test(control90?.stateText ?? "") &&
      control90?.slider?.value === "90" &&
      control90?.slider?.mode === "custom" &&
      control90?.resetVisible === true,
    "界面切到本会话 90% 并出现恢复全局按钮",
    control90,
  );
  check(
    readOverlay(taskId)?.includes("thresholdPercent: 90") &&
      readOverlay(taskId)?.includes("thresholdTokens: -1") &&
      readOverlay(taskId)?.includes("modelThresholdsEnabled: false") &&
      readOverlay(taskId)?.includes("idleEnabled: false") &&
      readOverlay(taskId)?.includes("enabled: true"),
    "覆盖层写入 90% 并清掉全局固定阈值 / 模型阈值 / idle compaction",
    readOverlay(taskId),
  );
  const buffer90 = await waitBuffer(
    taskId,
    (value) => value > 90_000 && value < 120_000,
    "omp live reloads overlay to 90% (buffer ~10% window)",
  );
  check(buffer90 > 90_000 && buffer90 < 120_000, "运行中的 omp 不重启就把自动压缩预留改成约 10% 窗口（实时重读覆盖层）", buffer90);
  const control90Refreshed = await waitControl(
    (control) => control.reserveAt === "90" && (control.bufferText?.includes("105K") ?? false),
    "context breakdown rows refresh to 10% buffer",
  );
  check(
    control90Refreshed.reserveAt === "90" && control90Refreshed.bufferText.includes("105K"),
    "浮层里的 Context 构成行随阈值刷新成约 10% 预留",
    control90Refreshed,
  );
  await screenshot("02-session-90");

  // 上限 100%。
  await focusSlider();
  await pressKey("End", "End", 35);
  const custom100 = await waitTask("task.autoCompactThreshold === 100", "threshold 100 persisted", 15_000);
  check(custom100.autoCompactThreshold === 100, "滑块能到 100% 并保存", custom100.autoCompactThreshold);
  check(readOverlay(taskId)?.includes("thresholdPercent: 100"), "覆盖层写入 100%", readOverlay(taskId));
  const control100 = await controlInfo();
  check(control100?.slider?.value === "100" && control100?.stateText?.includes("100%"), "界面显示 100%", control100);
  const buffer100 = await waitBuffer(
    taskId,
    (value) => value > 0 && value < 30_000,
    "omp live reloads overlay to 100% (buffer ~1% window, omp clamps 100 to 99)",
  );
  check(buffer100 > 0 && buffer100 < 30_000, "omp 重读到 100% 阈值（内部夹到 99%，预留约 1% 窗口）", buffer100);

  // 不压缩开关（真实鼠标点击）。
  check(await clickSelector('[data-testid="context-auto-off"]'), "点到不压缩开关");
  const offState = await waitTask("task.autoCompactThreshold === 0", "off persisted", 15_000);
  check(offState.autoCompactThreshold === 0, "打开不压缩写入 0", offState.autoCompactThreshold);
  const offOverlay = readOverlay(taskId);
  check(
    offOverlay?.includes("enabled: false") && offOverlay?.includes("idleEnabled: false"),
    "不压缩覆盖层关掉自动压缩与 idle compaction",
    offOverlay,
  );
  const liveOff = await waitTask("task.contextCompaction === null", "omp turns auto compaction off live", 15_000);
  check(liveOff.contextCompaction === null, "运行中的 omp 重读后不再给出自动压缩 mark", liveOff.contextCompaction);
  const bufferOff = await waitBuffer(taskId, (value) => value === 0, "omp context buffer drops to 0 when off");
  check(bufferOff === 0, "运行中的 omp 重读后 /context 的自动压缩预留归 0", bufferOff);
  const controlOff = await controlInfo();
  check(
    controlOff?.offAttr === true &&
      controlOff?.offChecked === true &&
      controlOff?.slider?.disabled === true &&
      controlOff?.slider?.value === "50" &&
      /不压缩|Off/.test(controlOff?.stateText ?? "") &&
      /Session|本会话/.test(controlOff?.stateText ?? "") &&
      controlOff?.summaryVisible === false &&
      controlOff?.reserveAt === null,
    "界面显示本会话不压缩、滑块禁用、无刻度",
    controlOff,
  );
  await screenshot("03-session-off");

  // 关闭不压缩应恢复上次自定义 100%；点恢复全局回 50%。
  check(await clickSelector('[data-testid="context-auto-off"]'), "再次点到不压缩开关");
  const restoredCustom = await waitTask("task.autoCompactThreshold === 100", "previous custom restored", 15_000);
  check(restoredCustom.autoCompactThreshold === 100, "关闭不压缩恢复上次自定义阈值 100%", restoredCustom.autoCompactThreshold);
  await waitTask("task.contextCompaction?.autoAtPercent >= 99", "omp reloads custom after switch off", 15_000);
  await waitBuffer(taskId, (value) => value > 0 && value < 30_000, "omp buffer returns to ~1% after re-enable");

  check(await clickSelector('[data-testid="context-auto-reset"]'), "点到恢复跟随全局");
  const resetState = await waitTask("task.autoCompactThreshold === null", "reset to global persisted", 15_000);
  check(resetState.autoCompactThreshold === null, "恢复跟随全局清掉本会话覆盖", resetState.autoCompactThreshold);
  await waitOverlay(taskId, "{}\n", "empty overlay after reset");
  check(readOverlay(taskId) === "{}\n", "恢复全局后覆盖层清空", readOverlay(taskId));
  const bufferReset = await waitBuffer(
    taskId,
    (value) => value > 500_000 && value < 550_000,
    "omp live reloads back to global 50%",
  );
  check(bufferReset > 500_000 && bufferReset < 550_000, "运行中的 omp 重读回全局 50%（预留约 50% 窗口）", bufferReset);
  const controlReset = await waitControl(
    (control) =>
      control.custom === false &&
      control.resetVisible === false &&
      control.slider?.value === "50" &&
      control.slider?.mode === "inherit" &&
      control.stateText?.includes("50%") &&
      /Global|跟随全局/.test(control.stateText ?? "") &&
      control.reserveAt === "50" &&
      (control.bufferText?.includes("524K") ?? false),
    "control resets to global 50%",
  );
  check(
    controlReset.custom === false &&
      controlReset.resetVisible === false &&
      controlReset.slider?.value === "50" &&
      controlReset.slider?.mode === "inherit" &&
      controlReset.stateText?.includes("50%") &&
      /Global|跟随全局/.test(controlReset.stateText ?? "") &&
      controlReset.reserveAt === "50" &&
      controlReset.bufferText.includes("524K"),
    "界面恢复跟随全局 50%（omp 输入框 mark 落后时也按全局设置显示）",
    controlReset,
  );
  // omp 的输入框卡片 mark 在运行中改阈值后要等下一次会话事件才重算；发一轮确认它会追平。
  await evaluate(
    `window.studio.sendPrompt(${JSON.stringify(taskId)}, ${JSON.stringify({ text: "Reply with exactly: OK", whenBusy: "steer" })})`,
  );
  const caughtUp = await waitTask(
    "task.lastTurn?.status === 'completed' && task.contextCompaction?.autoAtPercent === 50",
    "omp mark catches up to 50% after a turn",
    30_000,
  );
  check(caughtUp.contextCompaction?.autoAtPercent === 50, "下一轮会话后 omp 输入框 mark 追平全局 50%", caughtUp.contextCompaction);

  // 设成 75% 后重启，验证设置保留且启动自动重写覆盖层。
  await focusSlider();
  for (let i = 0; i < 5; i += 1) {
    await pressKey("ArrowRight", "ArrowRight", 39);
    await sleep(30);
  }
  await waitTask("task.autoCompactThreshold === 75", "threshold 75 persisted", 15_000);
  const buffer75 = await waitBuffer(
    taskId,
    (value) => value > 250_000 && value < 275_000,
    "omp live reloads 75% (buffer ~25% window)",
  );
  check(buffer75 > 250_000 && buffer75 < 275_000, "运行中的 omp 重读到 75%（预留约 25% 窗口）", buffer75);
  check(readOverlay(taskId)?.includes("thresholdPercent: 75"), "重启前覆盖层是 75%", readOverlay(taskId));

  await stopApp();
  PORT = 9800 + Math.floor(Math.random() * 40);
  console.log(`[context-auto] relaunching on port ${PORT}`);
  await launchApp();
  const reloaded = await evaluate(taskExpr);
  check(reloaded?.autoCompactThreshold === 75, "重启后任务记录保留 75%", reloaded?.autoCompactThreshold);
  await waitFor(`Boolean(document.querySelector('[data-testid="task-row"][data-flip-key=${JSON.stringify(taskId)}]'))`, "task row after restart", 30_000);
  await run(`
    const row = document.querySelector('[data-testid="task-row"][data-flip-key=${JSON.stringify(taskId)}]');
    (row?.querySelector('.sb-row-main') ?? row)?.click();
  `);
  await waitFor(
    `Boolean(document.querySelector('[data-testid="composer-input"]') && document.querySelector('[data-testid="context-meter"]'))`,
    "composer after restart",
    30_000,
  );
  const restarted = await waitTask("task.contextCompaction?.autoAtPercent === 75", "omp starts with saved 75%", 60_000);
  check(restarted.contextCompaction?.autoAtPercent === 75, "重启后 omp 启动就按 75% 生效", restarted.contextCompaction);
  check(readOverlay(taskId)?.includes("thresholdPercent: 75"), "重启后覆盖层按 tasks.json 重写", readOverlay(taskId));
  const restartBuffer = await waitBuffer(
    taskId,
    (value) => value > 250_000 && value < 275_000,
    "omp starts with saved 75% buffer",
  );
  check(restartBuffer > 250_000 && restartBuffer < 275_000, "重启后 /context 预留按 75% 生效", restartBuffer);
  await clickSelector('[data-testid="context-meter"]');
  await waitFor(`Boolean(document.querySelector('[data-testid="context-auto-slider"]'))`, "control after restart");
  const restartControl = await controlInfo();
  check(
    restartControl?.custom === true &&
      restartControl?.slider?.value === "75" &&
      restartControl?.stateText?.includes("75%") &&
      restartControl?.resetVisible === true,
    "重启后控件显示本会话 75%",
    restartControl,
  );
  await screenshot("04-after-restart-75");

  await stopApp();
  if (failures.length > 0) {
    console.error(`\n[context-auto] ${failures.length} check(s) failed`);
    process.exitCode = 1;
  } else {
    console.log("[context-auto] all checks passed");
  }
} catch (error) {
  console.error(`[context-auto] ERROR: ${error?.stack ?? error}`);
  process.exitCode = 1;
  await stopApp();
} finally {
  fakeModel?.server?.close();
  if (!keep) {
    fs.rmSync(USER_DATA, { recursive: true, force: true });
    fs.rmSync(AGENT_DIR, { recursive: true, force: true });
  } else {
    console.log(`[context-auto] kept ${USER_DATA}`);
    console.log(`[context-auto] kept ${AGENT_DIR}`);
  }
}
