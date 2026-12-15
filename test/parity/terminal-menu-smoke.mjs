#!/usr/bin/env node
// 多标签内置终端 + 菜单图标真实界面验收（隔离 userData / agent 目录，新任务草稿页，不发模型请求）。
// 覆盖：侧栏视图菜单每行有图标且当前项用尾部 ✓；输入框右键编辑菜单每行有图标；
// 终端面板是 Studio token 卡片而不是纯黑；同一草稿可新建 / 切换 / 关闭多个终端标签；关掉最后一个标签收起面板且不误开新 shell。
//
// 用法：node test/parity/terminal-menu-smoke.mjs [--exe <path>] [--keep]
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

const USER_DATA = fs.mkdtempSync(path.join(os.tmpdir(), "omp-studio-terminal-menu-user-"));
const AGENT_DIR = fs.mkdtempSync(path.join(os.tmpdir(), "omp-studio-terminal-menu-agent-"));
const SCREEN_DIR = path.join(USER_DATA, "screens");
fs.mkdirSync(SCREEN_DIR, { recursive: true });
const PORT = 9800 + Math.floor(Math.random() * 100);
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
  await sleep(1200);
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
    await sleep(120);
  }
  throw new Error(`timeout waiting for ${label} (last=${JSON.stringify(last)})`);
}

async function pressEscape() {
  await send("Input.dispatchKeyEvent", { type: "keyDown", key: "Escape", code: "Escape", windowsVirtualKeyCode: 27 });
  await send("Input.dispatchKeyEvent", { type: "keyUp", key: "Escape", code: "Escape", windowsVirtualKeyCode: 27 });
  await sleep(150);
}

try {
  console.log(`[smoke] launching ${exe}`);
  await launchApp();
  await waitFor(`() => Boolean(document.querySelector('[data-testid="sidebar-view-toggle"]'))`, "sidebar", 30_000);

  // ───── 1. 侧栏视图菜单：每行都有前导图标，当前项用尾部 ✓ ─────
  await run(`document.querySelector('[data-testid="sidebar-view-toggle"]')?.click();`);
  const sidebarMenu = await waitFor(
    `() => {
      const menu = document.querySelector('[data-testid="sidebar-view-menu"]');
      if (!menu) return null;
      const items = [...menu.querySelectorAll('.ui-menu-item')];
      return {
        count: items.length,
        withIcon: items.filter((item) => item.querySelector(':scope > svg, :scope > span > svg, :scope > span > .icon')).length,
        checked: items.filter((item) => item.querySelector('.ui-menu-check')).length,
      };
    }`,
    "sidebar view menu",
    10_000,
  );
  check(sidebarMenu?.count >= 4, "侧栏视图菜单列出视图", sidebarMenu);
  check(sidebarMenu?.withIcon === sidebarMenu?.count, "侧栏视图菜单每行都有图标", sidebarMenu);
  check(sidebarMenu?.checked >= 1, "当前视图用尾部 ✓ 标记", sidebarMenu);
  await screenshot("01-sidebar-view-menu");
  await pressEscape();
  await waitFor(`() => !document.querySelector('[data-testid="sidebar-view-menu"]')`, "sidebar menu closed", 5_000);

  // ───── 2. 输入框右键编辑菜单：动作项有图标 ─────
  await run(`
    const input = document.querySelector('[data-testid="composer-input"]');
    if (!input) return false;
    input.focus();
    const rect = input.getBoundingClientRect();
    input.dispatchEvent(new MouseEvent('contextmenu', {
      bubbles: true, cancelable: true, view: window, detail: 1, button: 2,
      clientX: rect.left + 20, clientY: rect.top + 20,
    }));
    return true;
  `);
  const editMenu = await waitFor(
    `() => {
      const menu = document.querySelector('[data-testid="edit-menu"]');
      if (!menu) return null;
      const items = [...menu.querySelectorAll('.ui-menu-item')];
      return {
        count: items.length,
        withIcon: items.filter((item) => item.querySelector(':scope > svg')).length,
      };
    }`,
    "edit menu",
    10_000,
  );
  check(editMenu?.count >= 3, "输入框右键菜单列出编辑项", editMenu);
  check(editMenu?.withIcon === editMenu?.count, "输入框右键菜单每行都有图标", editMenu);
  await screenshot("02-edit-menu");
  await pressEscape();
  await waitFor(`() => !document.querySelector('[data-testid="edit-menu"]')`, "edit menu closed", 5_000);

  // ───── 3. 多标签内置终端 + Studio 样式 ─────
  await run(`document.querySelector('[data-testid="topbar-terminal"]')?.click();`);
  await waitFor(
    `() => Boolean(document.querySelector('[data-testid="terminal-panel"]'))`,
    "terminal panel",
    20_000,
  );
  const terminalStyle = await waitFor(
    `() => {
      const panel = document.querySelector('[data-testid="terminal-panel"]');
      const head = document.querySelector('.terminal-head');
      const host = document.querySelector('.terminal-host .xterm textarea');
      const shell = document.querySelector('[data-testid="terminal-shell"]');
      if (!panel || !head || !host || !shell) return null;
      const title = panel.getAttribute('aria-label') ?? '';
      const shellText = shell.textContent?.trim() ?? '';
      if (shellText === '' || shellText === title) return null;
      const probe = document.createElement('span');
      probe.style.cssText = 'position:absolute;visibility:hidden;pointer-events:none';
      document.body.append(probe);
      probe.style.color = 'var(--bg-tool)';
      const tool = getComputedStyle(probe).color;
      probe.style.color = 'var(--bg-raised)';
      const raised = getComputedStyle(probe).color;
      probe.remove();
      const panelStyle = getComputedStyle(panel);
      return {
        shell: shellText,
        panelBg: panelStyle.backgroundColor,
        toolBg: tool,
        headBg: getComputedStyle(head).backgroundColor,
        raisedBg: raised,
        radius: parseFloat(panelStyle.borderTopLeftRadius),
        tabs: document.querySelectorAll('[data-testid="terminal-tab"]').length,
      };
    }`,
    "terminal styled and connected",
    30_000,
  );
  check(terminalStyle?.tabs === 1, "首次打开有一个终端标签", terminalStyle);
  check(
    terminalStyle?.panelBg === terminalStyle?.toolBg && terminalStyle?.headBg === terminalStyle?.raisedBg,
    "终端面板和标签头使用 Studio tokens",
    { panelBg: terminalStyle?.panelBg, toolBg: terminalStyle?.toolBg, headBg: terminalStyle?.headBg, raisedBg: terminalStyle?.raisedBg },
  );
  check(terminalStyle?.panelBg !== "rgb(0, 0, 0)", "终端面板不再是纯黑", terminalStyle?.panelBg);
  check(Number.isFinite(terminalStyle?.radius) && terminalStyle.radius > 0, "终端面板带圆角卡片外观", terminalStyle?.radius);
  check(typeof terminalStyle?.shell === "string" && terminalStyle.shell.length > 0, "终端 shell 已启动并报告名称", terminalStyle?.shell);

  // 新建第二个标签并切到它。
  await run(`document.querySelector('[data-testid="terminal-new-tab"]')?.click();`);
  const twoTabs = await waitFor(
    `() => {
      const tabs = [...document.querySelectorAll('[data-testid="terminal-tab"]')];
      if (tabs.length !== 2) return null;
      const active = tabs.find((tab) => tab.hasAttribute('data-active'));
      const label = active?.querySelector('.terminal-tab-label')?.textContent?.trim() ?? '';
      return { count: tabs.length, activeLabel: label, activeIndex: tabs.indexOf(active) };
    }`,
    "second terminal tab",
    15_000,
  );
  check(twoTabs?.count === 2 && twoTabs?.activeIndex === 1, "新建第二个终端标签并设为当前", twoTabs);
  check(twoTabs?.activeLabel.endsWith("2") === true, "第二个标签显示序号 2", twoTabs?.activeLabel);
  await waitFor(
    `() => {
      const shell = document.querySelector('[data-testid="terminal-shell"]');
      const panel = document.querySelector('[data-testid="terminal-panel"]');
      return Boolean(shell && panel && shell.textContent?.trim() && shell.textContent.trim() !== panel.getAttribute('aria-label'));
    }`,
    "second tab shell connected",
    30_000,
  );
  await screenshot("03-terminal-two-tabs");

  // 切回第一个标签：后台 shell 还在，openTerminal 回放 backlog。
  await run(`document.querySelectorAll('[data-testid="terminal-tab"] .terminal-tab-main')[0]?.click();`);
  const backToFirst = await waitFor(
    `() => {
      const tabs = [...document.querySelectorAll('[data-testid="terminal-tab"]')];
      const active = tabs.find((tab) => tab.hasAttribute('data-active'));
      if (tabs.length !== 2 || !active || tabs.indexOf(active) !== 0) return null;
      const shell = document.querySelector('[data-testid="terminal-shell"]');
      const panel = document.querySelector('[data-testid="terminal-panel"]');
      if (!shell || !panel || !shell.textContent?.trim() || shell.textContent.trim() === panel.getAttribute('aria-label')) return null;
      return { count: tabs.length, activeIndex: tabs.indexOf(active), shell: shell.textContent.trim() };
    }`,
    "switch back to first terminal tab",
    30_000,
  );
  check(backToFirst?.activeIndex === 0 && backToFirst?.count === 2, "切回第一个标签，两个标签都在", backToFirst);

  // 关第二个标签，再关最后一个标签：面板收起且不误开新 shell。
  await run(`
    const tabs = [...document.querySelectorAll('[data-testid="terminal-tab"]')];
    const target = tabs[1];
    target?.querySelector('[data-testid="terminal-tab-close"]')?.click();
  `);
  await waitFor(`() => document.querySelectorAll('[data-testid="terminal-tab"]').length === 1`, "close second tab", 10_000);
  check(true, "关闭第二个标签只移除它");
  await run(`document.querySelector('[data-testid="terminal-tab-close"]')?.click();`);
  await waitFor(`() => !document.querySelector('[data-testid="terminal-panel"]')`, "terminal panel hidden", 10_000);
  await sleep(500);
  const afterClose = await evaluate(
    `({ panel: Boolean(document.querySelector('[data-testid="terminal-panel"]')), tabs: document.querySelectorAll('[data-testid="terminal-tab"]').length, xterm: Boolean(document.querySelector('.terminal-host .xterm')) })`,
  );
  check(
    afterClose.panel === false && afterClose.tabs === 0 && afterClose.xterm === false,
    "关闭最后一个标签后终端面板收起且不误开新 shell",
    afterClose,
  );
} catch (error) {
  failures.push(String(error));
  console.error(`[smoke] ${error.stack ?? error}`);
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
  if (keep) {
    console.log(`[smoke] kept userData=${USER_DATA} agentDir=${AGENT_DIR}`);
  } else {
    for (const dir of [USER_DATA, AGENT_DIR]) {
      try {
        fs.rmSync(dir, { recursive: true, force: true, maxRetries: 5, retryDelay: 300 });
      } catch (error) {
        console.error(`[smoke] could not remove ${dir}: ${error.message}`);
      }
    }
  }
}

if (failures.length > 0) {
  console.error(`\n[smoke] ${failures.length} failure(s)`);
  process.exit(1);
}
console.log("\n[smoke] all terminal / menu icon checks passed");
