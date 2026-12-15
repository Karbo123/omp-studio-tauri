#!/usr/bin/env node
// 浏览器关闭冒烟（所有者要求的行为，偏离参考版）：omp 能关掉它自己打开的页面，用户的页面照旧拒绝。
// 隔离 userData / agent 目录启动 release；经窗口按键走真实界面路径建任务（Ctrl+N → 打字 → 回车，
// 渲染进程自己建任务、切视图、刷项目列表），再从任务的 CDP overlay 直连它的 CDP 口：
//   1. 用户的页面（omp 没打开过）`Target.closeTarget` 被拒绝，页面还在；
//   2. omp 自己打开的页面（`Target.createTarget` 过）`Target.closeTarget` 真的关：回 `{success:true}`、
//      收到 `targetDestroyed`、目标列表空了；
//   3. 关掉之后改一次窗口尺寸（渲染进程重排）：界面收起面板后不会把页面重新摆回来，目标列表仍为空；
//   4. 同一个 CDP 口还能再开页面。
// 不花模型费用：假 provider（本进程内的 SSE 服务），不发真实请求。
// 不用 --remote-debugging-port：这个 WebView2 参数会让进程里后续创建的 WebView 全部失败（0x8007139F），
// 宠物窗和浏览器子页都建不出来，所以界面交互走窗口按键而不是主界面 CDP。
// 用法：node test/parity/browser-close-smoke.mjs [--exe <path>]
import fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import { spawn, spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import { smokeDaemonEnv } from "./daemon-env.mjs";

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");
const args = process.argv.slice(2);
const exeArg = args.indexOf("--exe");
const exe =
  exeArg >= 0
    ? path.resolve(args[exeArg + 1])
    : path.join(repoRoot, "src-tauri/target/release/omp-studio.exe");
const keysScript = path.join(repoRoot, "test/parity/smoke-window-keys.ps1");
const USER_DATA = fs.mkdtempSync(path.join(os.tmpdir(), "omp-studio-browser-smoke-user-"));
const AGENT_DIR = fs.mkdtempSync(path.join(os.tmpdir(), "omp-studio-browser-smoke-agent-"));
let fakeModel;
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const failures = [];
const check = (ok, message, detail) => {
  if (ok) console.log(`  ok: ${message}`);
  else {
    failures.push(message);
    console.error(`  FAIL: ${message}${detail === undefined ? "" : ` (${JSON.stringify(detail)})`}`);
  }
};

async function waitFor(what, predicate, timeoutMs = 15_000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    const value = await predicate();
    if (value) return value;
    await sleep(200);
  }
  return null;
}

function sendKeys(text) {
  return spawnSync(
    "powershell",
    ["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", keysScript, "-AppPid", String(child.pid), "-Text", text],
    { encoding: "utf8" },
  );
}

function clickSend() {
  return spawnSync(
    "powershell",
    ["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", keysScript, "-AppPid", String(child.pid), "-ClickSend"],
    { encoding: "utf8" },
  );
}

function resizeWindow() {
  return spawnSync(
    "powershell",
    ["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", keysScript, "-AppPid", String(child.pid), "-Resize"],
    { encoding: "utf8" },
  );
}

/** 任务 CDP 口的客户端：call 等对应 id 的回复，events 收集推送。 */
function connectTaskCdp(url) {
  return new Promise((resolve, reject) => {
    const socket = new WebSocket(url);
    const pending = new Map();
    const events = [];
    let seq = 0;
    const timer = setTimeout(() => reject(new Error("task CDP open timed out")), 15_000);
    socket.addEventListener("message", (event) => {
      const message = JSON.parse(event.data);
      if (typeof message.id === "number") {
        const entry = pending.get(message.id);
        if (!entry) return;
        pending.delete(message.id);
        if (message.error) entry.reject(new Error(`${message.error.code}: ${message.error.message}`));
        else entry.resolve(message.result);
        return;
      }
      events.push(message);
    });
    socket.addEventListener("error", () => reject(new Error("task CDP websocket failed")));
    socket.addEventListener("close", (event) => {
      if (pending.size > 0) console.error(`[browser-close] task CDP closed (${event.code}) with ${pending.size} pending`);
    });
    socket.addEventListener("open", () => {
      clearTimeout(timer);
      resolve({
        socket,
        events,
        call: (method, params = {}) =>
          new Promise((res, rej) => {
            const id = ++seq;
            const callTimer = setTimeout(() => {
              pending.delete(id);
              rej(new Error(`${method} timed out`));
            }, 10_000);
            pending.set(id, {
              resolve: (value) => {
                clearTimeout(callTimer);
                res(value);
              },
              reject: (error) => {
                clearTimeout(callTimer);
                rej(error);
              },
            });
            socket.send(JSON.stringify({ id, method, params }));
          }),
        waitEvent: (method, predicate, timeoutMs = 10_000) =>
          waitFor(
            method,
            () => events.some((message) => message.method === method && predicate(message)),
            timeoutMs,
          ),
      });
    });
  });
}

/** tasks.json 里找任务 id（文件可能是数组或带 tasks 的对象）。 */
function taskIdFromFile() {
  const file = path.join(USER_DATA, "tasks.json");
  if (!fs.existsSync(file)) return null;
  try {
    const parsed = JSON.parse(fs.readFileSync(file, "utf8"));
    const list = Array.isArray(parsed) ? parsed : Array.isArray(parsed?.tasks) ? parsed.tasks : [];
    const task = list.find((entry) => typeof entry?.id === "string" && entry.id.includes("-"));
    return task?.id ?? null;
  } catch {
    return null;
  }
}

let child;
let cdp;
try {
  if (!fs.existsSync(exe)) throw new Error(`missing binary: ${exe}`);
  if (!fs.existsSync(keysScript)) throw new Error(`missing helper: ${keysScript}`);

  // 假 provider：草稿发送走真实界面路径（建任务 + 切视图），请求打到本进程内的 SSE 服务，不花钱。
  fakeModel = await new Promise((resolve, reject) => {
    const server = http.createServer((request, response) => {
      if (request.method === "POST" && request.url?.endsWith("/chat/completions")) {
        request.on("data", () => {});
        request.on("end", () => {
          response.writeHead(200, {
            "Content-Type": "text/event-stream",
            "Cache-Control": "no-cache",
            Connection: "keep-alive",
          });
          const chunk = (delta, finish = null, usage = undefined) =>
            JSON.stringify({
              id: "chatcmpl-smoke",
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

  console.log(`[browser-close] launching ${exe}`);
  child = spawn(exe, [], {
    env: {
      ...process.env,
      STUDIO_USER_DATA: USER_DATA,
      PI_CODING_AGENT_DIR: AGENT_DIR,
      ...smokeDaemonEnv(),
    },
    detached: process.platform !== "win32",
    stdio: ["ignore", "pipe", "pipe"],
  });
  child.stdout.on("data", () => {});
  child.stderr.on("data", () => {});

  // 真实界面路径建任务：激活窗口 → Ctrl+N（新建任务草稿）→ 打字 → 回车发送。
  const windowReady = await waitFor(
    "app window",
    () => {
      const probe = spawnSync(
        "powershell",
        ["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", keysScript, "-AppPid", String(child.pid)],
        { encoding: "utf8" },
      );
      return probe.status === 0;
    },
    60_000,
  );
  check(Boolean(windowReady), "应用主窗口就绪");
  if (!windowReady) throw new Error("app window never appeared");
  await sleep(2500);

  const newTask = sendKeys("^n");
  check(newTask.status === 0, "Ctrl+N 发给了应用窗口", newTask.stderr?.trim());
  await sleep(1500);
  // 文字只用字母：这台机器的输入法会把空格当候选确认、冒号转全角。
  const typed = sendKeys("OK");
  check(typed.status === 0, "草稿内容已输入", typed.stderr?.trim());
  await sleep(800);
  // 回车会被输入法吃掉（keyCode 229 → 输入框当成组合态，只换行），用 UI Automation 点"发送"按钮。
  const clicked = clickSend();
  check(clicked.status === 0, "已点发送按钮", clicked.stderr?.trim());

  const taskId = await waitFor("created task", () => taskIdFromFile(), 60_000);
  console.log(`[browser-close] task ${taskId}`);
  check(Boolean(taskId), "草稿发送后建出任务");
  if (!taskId) throw new Error("no task in tasks.json");

  // 等这个任务的 CDP overlay（任务启动时写的），拿到口。
  const overlayPath = path.join(USER_DATA, "browser-overlays", `${taskId}.yml`);
  const overlay = await waitFor(
    "browser overlay",
    () => (fs.existsSync(overlayPath) ? fs.readFileSync(overlayPath, "utf8") : null),
    90_000,
  );
  if (!overlay) throw new Error(`no browser overlay at ${overlayPath}`);
  const cdpUrl = /cdpUrl:\s*(http:\/\/127\.0\.0\.1:\d+)/.exec(overlay)?.[1];
  check(Boolean(cdpUrl), "任务 overlay 里有 CDP 口", cdpUrl);
  if (!cdpUrl) throw new Error("overlay has no cdpUrl");

  const version = await (await fetch(`${cdpUrl}/json/version`)).json();
  check(typeof version.webSocketDebuggerUrl === "string", "CDP 口给 webSocketDebuggerUrl");
  cdp = await connectTaskCdp(version.webSocketDebuggerUrl);
  await cdp.call("Target.setDiscoverTargets", { discover: true });

  // 1. 用户的页面（连接时建出来、omp 没打开过）：照旧拒绝。
  const before = await cdp.call("Target.getTargets");
  const pageTarget = before.targetInfos.find((target) => target.type === "page");
  check(Boolean(pageTarget), "连接后有页面目标");
  const refused = await cdp
    .call("Target.closeTarget", { targetId: pageTarget.targetId })
    .then(() => null, (error) => error.message);
  check(
    typeof refused === "string" && refused.includes("not allowed in the omp-studio browser"),
    "用户的页面被拒绝关闭",
    refused,
  );
  const afterRefuse = await cdp.call("Target.getTargets");
  check(afterRefuse.targetInfos.some((target) => target.type === "page"), "拒绝后页面还在");

  // 2. omp 自己打开的页面：真的关。
  const opened = await cdp.call("Target.createTarget", { url: "https://example.com" });
  check(opened?.targetId === pageTarget.targetId, "createTarget 还是同一个页面目标", opened);
  const closed = await cdp.call("Target.closeTarget", { targetId: opened.targetId });
  check(closed?.success === true, "closeTarget 回 {success:true}", closed);
  const destroyed = await cdp.waitEvent("Target.targetDestroyed", (message) => message.params.targetId === opened.targetId);
  check(Boolean(destroyed), "收到 targetDestroyed");
  const afterClose = await cdp.call("Target.getTargets");
  check(afterClose.targetInfos.length === 0, "页面目标没了", afterClose.targetInfos.length);

  // 3. 渲染进程重排一次：面板已经收起，页面不会被重新摆回来。
  await sleep(1500);
  const resized = resizeWindow();
  check(resized.status === 0, "窗口尺寸改了一次", resized.stderr?.trim());
  await sleep(1500);
  const afterResize = await cdp.call("Target.getTargets");
  check(afterResize.targetInfos.length === 0, "重排后页面没有回来（面板确实收起了）", afterResize.targetInfos.length);

  // 4. 同一个 CDP 口还能再开页面。
  const reopened = await cdp.call("Target.createTarget", { url: "https://example.com" });
  check(typeof reopened?.targetId === "string" && reopened.targetId.length > 0, "关掉之后还能再开页面", reopened);
  const afterReopen = await cdp.call("Target.getTargets");
  check(afterReopen.targetInfos.some((target) => target.type === "page"), "新页面在目标列表里");
} catch (error) {
  failures.push(error.message);
  console.error(`[browser-close] error: ${error.message}`);
  try {
    const logDir = path.join(USER_DATA, "logs");
    if (fs.existsSync(logDir)) {
      for (const name of fs.readdirSync(logDir).slice(-1)) {
        const lines = fs.readFileSync(path.join(logDir, name), "utf8").trimEnd().split("\n");
        console.error(`[browser-close] app log (${name}, last ${Math.min(lines.length, 40)} lines):\n${lines.slice(-40).join("\n")}`);
      }
    }
  } catch (logError) {
    console.error(`[browser-close] log dump failed: ${logError.message}`);
  }
} finally {
  try {
    cdp?.socket.close();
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
  await sleep(3000);
  if (fakeModel) fakeModel.server.close();
  for (const dir of [USER_DATA, AGENT_DIR]) {
    try {
      fs.rmSync(dir, { recursive: true, force: true, maxRetries: 8, retryDelay: 400 });
    } catch (error) {
      console.error(`[browser-close] could not remove ${dir}: ${error.message}`);
    }
  }
}

if (failures.length) {
  console.error(`[browser-close] ${failures.length} failure(s)`);
  process.exit(1);
}
console.log("[browser-close] all checks passed");
