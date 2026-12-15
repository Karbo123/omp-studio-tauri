#!/usr/bin/env node
// 构建会话计划书卡片 + local:// 内部路径验收（隔离 userData / agent 目录，合成 omp 会话文件，不发模型请求）。
// 覆盖：getTaskPlan 返回 local:// URI 和会话 local/ 挂载的绝对路径；TspView 顶部出现计划卡片；
// 卡片按钮打开右侧预览；正文里的 local:// 路径识别成 PathText 链接并 Ctrl+单击打开预览。
//
// 用法：node test/parity/plan-notice-smoke.mjs [--exe <path>] [--keep]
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

const USER_DATA = fs.mkdtempSync(path.join(os.tmpdir(), "omp-studio-plan-smoke-user-"));
const AGENT_DIR = fs.mkdtempSync(path.join(os.tmpdir(), "omp-studio-plan-smoke-agent-"));
const CHATS_DIR = path.join(USER_DATA, "chats");
const SCREEN_DIR = path.join(USER_DATA, "screens");
fs.mkdirSync(CHATS_DIR, { recursive: true });
fs.mkdirSync(SCREEN_DIR, { recursive: true });

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const PORT = 9700 + Math.floor(Math.random() * 200);
const NOW = Date.now();
const TASK_ID = "task-plan-smoke";
const PROJECT_ID = "project-plan-smoke";
const SESSION_ID = "01a15fac-0518-70e8-83a4-c77fcf32657b";
const PLAN_TEXT = "# Approved plan\n\n- Review the change\n- Run the checks\n";
const sessionFile = path.join(AGENT_DIR, "sessions", "2026-12", "2026-12-15T00-00-00-000Z_build.jsonl");
const sessionDir = sessionFile.slice(0, -".jsonl".length);
const planFile = path.join(sessionDir, "local", "plan.md");

function fixtureSession() {
  const lines = fs
    .readFileSync(path.join(repoRoot, "fixtures/omp-session/linear.jsonl"), "utf8")
    .trim()
    .split("\n")
    .map((line) => JSON.parse(line));
  const title = lines.find((line) => line.type === "title");
  const session = lines.find((line) => line.type === "session");
  const user = lines.find((line) => line.type === "message" && line.message?.role === "user");
  const assistant = lines.find(
    (line) => line.type === "message" && line.message?.role === "assistant" && line.message?.stopReason === "stop",
  );
  if (!title || !session || !user || !assistant) throw new Error("fixture linear.jsonl shape changed");
  title.title = "Build with approved plan";
  title.updatedAt = new Date(NOW).toISOString();
  session.id = SESSION_ID;
  session.timestamp = new Date(NOW).toISOString();
  session.cwd = CHATS_DIR;
  user.message.content = [{ type: "text", text: "执行批准的计划" }];
  assistant.message.content = [{ type: "text", text: "计划书见 local://plan.md 。" }];
  const modeChange = {
    type: "mode_change",
    id: "m-plan-smoke",
    parentId: null,
    timestamp: new Date(NOW + 1).toISOString(),
    data: { approvedPlanFilePath: "local://plan.md" },
  };
  const sessionIndex = lines.indexOf(session);
  lines.splice(sessionIndex + 1, 0, modeChange);
  return `${lines.map((line) => JSON.stringify(line)).join("\n")}\n`;
}

fs.mkdirSync(path.dirname(sessionFile), { recursive: true });
fs.mkdirSync(path.dirname(planFile), { recursive: true });
fs.writeFileSync(sessionFile, fixtureSession());
fs.writeFileSync(planFile, PLAN_TEXT);
fs.writeFileSync(
  path.join(USER_DATA, "tasks.json"),
  JSON.stringify(
    {
      version: 1,
      projects: [{ id: PROJECT_ID, path: CHATS_DIR, name: "chats", hidden: false }],
      tasks: [
        {
          id: TASK_ID,
          projectId: PROJECT_ID,
          sessionFile,
          title: "Build with approved plan",
          createdAt: NOW - 60_000,
          updatedAt: NOW - 60_000,
          archived: false,
          model: { provider: "local", modelId: "deepseek-v4.1-flash" },
          thinkingLevel: null,
          worktreePath: null,
          worktreeBranch: null,
          worktreeBase: null,
        },
      ],
    },
    null,
    2,
  ),
);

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
      const response = await fetch(`http://127.0.0.1:${PORT}/json/list`);
      const targets = await response.json();
      page = targets.find((target) => target.type === "page" && target.webSocketDebuggerUrl && target.url.includes("localhost"));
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

const failures = [];
function check(ok, message, detail) {
  if (ok) {
    console.log(`  ok: ${message}`);
    return;
  }
  failures.push(message);
  console.error(`  FAIL: ${message}${detail === undefined ? "" : ` (${JSON.stringify(detail)})`}`);
}

async function startFakeProvider() {
  fakeModel = await new Promise((resolve, reject) => {
    const server = http.createServer((request, response) => {
      if (request.method === "POST" && request.url?.endsWith("/chat/completions")) {
        response.writeHead(200, { "Content-Type": "text/event-stream" });
        response.end("data: [DONE]\n\n");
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
}

try {
  await startFakeProvider();
  console.log(`[smoke] launching ${exe}`);
  await launchApp();

  const planInfo = await evaluate(`window.studio.getTaskPlan(${JSON.stringify(TASK_ID)})`);
  check(planInfo?.uri === "local://plan.md", "getTaskPlan 返回 local:// URI", planInfo);
  check(planInfo?.exists === true, "getTaskPlan 确认计划书存在", planInfo);
  check(
    typeof planInfo?.path === "string" && planInfo.path.toLowerCase().endsWith("\\local\\plan.md"),
    "getTaskPlan 解析到会话 local/ 挂载下的绝对路径",
    planInfo?.path,
  );
  const absPath = planInfo?.path ?? "";

  const rowReady = await waitFor(
    `() => Boolean(document.querySelector('[data-testid="task-row"][data-flip-key="${TASK_ID}"]'))`,
    "task row",
    30_000,
  );
  check(rowReady === true, "侧栏显示合成任务");
  await run(`
    const row = document.querySelector('[data-testid="task-row"][data-flip-key="${TASK_ID}"]');
    row?.querySelector('.sb-row-main')?.click();
  `);

  const notice = await waitFor(
    `() => {
      const el = document.querySelector('[data-testid="plan-notice"]');
      if (!el) return null;
      const uriLink = el.querySelector('[data-testid="plan-notice-uri"] [data-testid="path-link"]');
      if (!uriLink) return null;
      const open = el.querySelector('[data-testid="plan-notice-open"]');
      const icon = el.querySelector('[data-icon]');
      return {
        text: el.textContent ?? "",
        uriText: uriLink?.textContent?.trim() ?? null,
        uriPath: uriLink?.getAttribute("data-path") ?? null,
        uriTitle: uriLink?.getAttribute("title") ?? null,
        icon: icon?.getAttribute("data-icon") ?? null,
        openVariant: open?.getAttribute("data-variant") ?? null,
        openClass: open?.className ?? null,
        openDisabled: open?.disabled ?? null,
        missing: Boolean(el.querySelector('[data-testid="plan-notice-missing"]')),
      };
    }`,
    "plan notice",
    45_000,
  );
  check(notice !== null, "构建会话顶部显示计划书条目", notice);
  check(notice?.uriText === "local://plan.md", "条目显示原始 local:// 内部路径", notice?.uriText);
  check(
    notice?.uriPath?.toLowerCase().endsWith("\\local\\plan.md") === true,
    "条目里的 local:// 路径被识别成可点击路径链接并解析到绝对路径",
    notice?.uriPath,
  );
  check(
    notice?.uriTitle?.includes(absPath) === true,
    "路径链接的悬停提示包含解析后的绝对路径（不再把绝对路径铺在界面上）",
    notice?.uriTitle,
  );
  check(
    !notice?.text?.includes(absPath),
    "界面正文不再显示原始绝对路径调试文本",
    notice?.text,
  );
  check(Boolean(notice?.icon), "计划书条目使用 Studio 文件类型图标", notice?.icon);
  check(
    notice?.openClass?.includes("ui-btn") === true && notice?.openVariant === "quiet",
    "打开按钮复用 Studio 的 quiet Button",
    { className: notice?.openClass, variant: notice?.openVariant },
  );
  check(notice?.openDisabled === false && notice?.missing === false, "计划存在时打开按钮可用且不标缺失", notice);

  // 对话线 portal 到整块主区：高度覆盖输入框区域，不再被过程区高度限制。
  const rail = await waitFor(
    `() => {
      const line = document.querySelector('[data-testid="conversation-line"]');
      const panel = document.querySelector('[data-testid="main-panel"]');
      const composer = document.querySelector('[data-testid="composer-stack"]');
      if (!line || !panel || !composer) return null;
      const lr = line.getBoundingClientRect();
      const pr = panel.getBoundingClientRect();
      const cr = composer.getBoundingClientRect();
      return {
        parent: line.parentElement?.getAttribute('data-testid'),
        ticks: line.querySelectorAll('[data-testid="conversation-line-tick"]').length,
        lineHeight: lr.height,
        lineBottom: lr.bottom,
        panelHeight: pr.height,
        composerTop: cr.top,
        composerBottom: cr.bottom,
      };
    }`,
    "conversation rail portal",
    20_000,
  );
  check(rail?.parent === "main-panel", "对话线挂到主区面板上", rail);
  check(rail?.ticks >= 2, "对话线显示用户消息刻度", rail);
  check(
    typeof rail?.lineBottom === "number" &&
      typeof rail?.composerTop === "number" &&
      typeof rail?.composerBottom === "number" &&
      rail.lineBottom > rail.composerTop + 20 &&
      rail.lineBottom >= rail.composerBottom - 40,
    "对话线高度覆盖输入框区域",
    rail,
  );
  await screenshot("01-plan-notice");

  const messageLinks = await run(`
    return [...document.querySelectorAll('[data-testid="path-link"]')]
      .filter((link) => !link.closest('[data-testid="plan-notice"]'))
      .map((link) => ({
        text: link.textContent?.trim() ?? "",
        path: link.getAttribute("data-path") ?? "",
      }));
  `);
  check(
    messageLinks.some(
      (link) => link.text === "local://plan.md" && link.path.toLowerCase().endsWith("\\local\\plan.md"),
    ),
    "正文里的 local:// 路径识别成路径链接并解析到同一挂载",
    messageLinks,
  );

  // 1. 卡片按钮打开计划书预览。
  await run(`document.querySelector('[data-testid="plan-notice-open"]')?.click();`);
  const openedByButton = await waitFor(
    `() => {
      const body = document.querySelector('[data-testid="file-preview-body"]');
      const name = document.querySelector('[data-testid="file-preview-name"]');
      if (!body || !name) return null;
      return { name: name.textContent?.trim(), text: body.textContent ?? "" };
    }`,
    "plan preview from button",
    15_000,
  );
  check(openedByButton?.name === "plan.md", "计划卡片按钮打开 plan.md 预览", openedByButton);
  check(openedByButton?.text?.includes("Approved plan") === true, "预览显示计划书内容", openedByButton?.text);
  await screenshot("02-plan-preview");
  await run(`document.querySelector('[data-testid="file-preview-close"]')?.click();`);
  await waitFor(`() => !document.querySelector('[data-testid="file-preview"]')`, "preview closed", 10_000);

  // 2. 正文里的 local:// 路径 Ctrl+单击同样打开预览。
  const clickedMessageLink = await run(`
    const link = [...document.querySelectorAll('[data-testid="path-link"]')]
      .find((el) => !el.closest('[data-testid="plan-notice"]') && el.textContent?.includes('local://plan.md'));
    if (!link) return false;
    link.dispatchEvent(new MouseEvent('click', {
      bubbles: true, cancelable: true, view: window, detail: 1, ctrlKey: true,
    }));
    return true;
  `);
  check(clickedMessageLink === true, "正文 local:// 路径链接可触发");
  const openedByLink = await waitFor(
    `() => {
      const body = document.querySelector('[data-testid="file-preview-body"]');
      if (!body) return null;
      const text = body.textContent ?? "";
      return text.includes("Approved plan") ? text : null;
    }`,
    "plan preview from local link",
    15_000,
  );
  check(openedByLink?.includes("Approved plan") === true, "正文 local:// 链接打开同一份计划书预览", openedByLink);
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
  if (keep) {
    console.log(`[smoke] kept userData=${USER_DATA} agentDir=${AGENT_DIR}`);
  } else {
    for (const dir of [USER_DATA, AGENT_DIR]) {
      try {
        fs.rmSync(dir, { recursive: true, force: true });
      } catch {
        // ignore
      }
    }
  }
}

if (failures.length > 0) {
  console.error(`\n[smoke] ${failures.length} failure(s)`);
  process.exit(1);
}
console.log("\n[smoke] all plan notice / local:// checks passed");
