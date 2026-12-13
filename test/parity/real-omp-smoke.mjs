#!/usr/bin/env node
// 真实 omp 冒烟：隔离 userData / agent 目录启动 release，经 CDP 走一遍
// ensureChatsProject → createTask → listTaskModels → sendPrompt → 等 lastTurn 完成 → deleteTask。
// 发一条短请求，再走一遍 /btw 第一问 + 追问（回归：临时话题 id 没换成磁盘真 id 时第二问发不出去）；
// 再从输入框打 /btw 打开面板，用面板里的模型胶囊选另一个模型提问（提问期间会话换成它、答完换回原来的）；
// 不读用户真实会话，结束时按进程树收掉应用。
//
// 用法：node test/parity/real-omp-smoke.mjs [--exe <path>]
import fs from "node:fs";
import http from "node:http";
import os from "node:os";
import net from "node:net";
import path from "node:path";
import { spawn, spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");
const args = process.argv.slice(2);
const exeArg = args.indexOf("--exe");
const exe =
  exeArg >= 0
    ? path.resolve(args[exeArg + 1])
    : path.join(repoRoot, "src-tauri/target/release/omp-studio.exe");
const USER_DATA = fs.mkdtempSync(path.join(os.tmpdir(), "omp-studio-real-smoke-user-"));
const AGENT_DIR = fs.mkdtempSync(path.join(os.tmpdir(), "omp-studio-real-smoke-agent-"));
const PORT = 9990 + Math.floor(Math.random() * 9);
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

let child;
let ws;
async function evaluate(expression) {
  const id = ++evaluate.seq;
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error("CDP evaluate timed out")), 30_000);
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

/** 通用 CDP 调用（输入事件等 evaluate 表达不了的）。 */
async function call(method, params) {
  const id = ++call.seq;
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error(`${method} timed out`)), 30_000);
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

/** 往当前焦点里打一段字（输入法路径：insertText，keydown 拦不住的那种）。 */
async function type(text) {
  await call("Input.insertText", { text });
}

async function pressEnter() {
  // `keyDown` + `text` 才会走默认动作（表单提交）；只有 rawKeyDown 时旁路面板的输入框不提交。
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

try {
  if (!fs.existsSync(exe)) throw new Error(`missing binary: ${exe}`);

  // 临时 agent 目录里放一个本地假 provider：模型 id 仍是 local/deepseek-v4.1-flash，
  // 请求打到本进程内的 OpenAI 兼容 SSE 服务，不花钱、不依赖网络。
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
        response.end(
          JSON.stringify({
            object: "list",
            data: [
              { id: "deepseek-v4.1-flash", object: "model" },
              { id: "deepseek-v4.1-flash-1017", object: "model" },
            ],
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
      - id: deepseek-v4.1-flash-1017
        name: DeepSeek V4.1 Flash 1017
`,
  );
  console.log(`[real-omp] fake model backend on ${fakeModel.port}`);
  console.log(`[real-omp] launching ${exe}`);
  child = spawn(exe, [], {
    env: {
      ...process.env,
      STUDIO_USER_DATA: USER_DATA,
      PI_CODING_AGENT_DIR: AGENT_DIR,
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
      page = targets.find((target) => target.type === "page" && target.webSocketDebuggerUrl && target.url.includes("localhost"));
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
  check(true, "renderer + bridge 就绪");

  const created = await evaluate(`(async () => {
    const studio = window.studio;
    const project = await studio.ensureChatsProject();
    const task = await studio.createTask({ projectId: project.id, model: { provider: "local", modelId: "deepseek-v4.1-flash" } });
    return { projectId: project.id, taskId: task.id };
  })()`);
  console.log(`[real-omp] task ${created.taskId}`);
  check(Boolean(created.taskId), "createTask 返回任务");

  const models = await evaluate(`window.studio.listTaskModels(${JSON.stringify(created.taskId)})`);
  check(
    Array.isArray(models) && models.some((model) => model?.key?.provider === "local" && model?.key?.modelId === "deepseek-v4.1-flash"),
    "模型选择器能看到 DeepSeek 模型",
    models?.length,
  );

  // 等任务进程握手（status 不再是 starting），再发 prompt。
  const task = (id) =>
    `window.studio.listTasks().then((tasks) => tasks.find((task) => task.id === ${JSON.stringify(id)}))`;
  const startDeadline = Date.now() + 60_000;
  let state;
  while (Date.now() < startDeadline) {
    state = await evaluate(task(created.taskId));
    if (state?.status && state.status !== "starting") break;
    await sleep(300);
  }
  check(state?.status !== "error", "任务进程起来了", state?.status);

  await evaluate(
    `window.studio.sendPrompt(${JSON.stringify(created.taskId)}, ${JSON.stringify({ text: "Reply with exactly: OK", whenBusy: "steer" })})`,
  );
  const doneDeadline = Date.now() + 180_000;
  let completed = null;
  while (Date.now() < doneDeadline) {
    completed = await evaluate(task(created.taskId));
    const turn = completed?.lastTurn?.status;
    if (turn === "completed" || turn === "error") break;
    await sleep(500);
  }
  check(completed?.lastTurn?.status === "completed", "prompt 跑完（lastTurn=completed）", completed?.lastTurn);
  check(Boolean(completed?.sessionFile), "会话文件已写入隔离 agent 目录", completed?.sessionFile);
  const snapshot = await evaluate(`window.studio.getTspSnapshot(${JSON.stringify(created.taskId)})`);
  const text = JSON.stringify(snapshot?.document ?? "");
  check(/OK/.test(text), "文档里能读到回答", text.length);

  // /btw：第一问返回的必须是磁盘真 id（不是 live:N），追问才发得出去。
  const btwId = await evaluate(
    `window.studio.askBtw(${JSON.stringify(created.taskId)}, "Reply with exactly: ping")`,
  );
  check(typeof btwId === "string" && btwId.length > 0, "askBtw 返回话题 id", btwId);
  check(typeof btwId === "string" && !btwId.startsWith("live:"), "话题 id 已换成磁盘真 id", btwId);
  const btwRecord = (id) =>
    `window.studio.getBtw(${JSON.stringify(created.taskId)}).then((records) => records.find((record) => record.id === ${JSON.stringify(id)}))`;
  let btwState = null;
  let btwDeadline = Date.now() + 90_000;
  while (Date.now() < btwDeadline) {
    btwState = await evaluate(btwRecord(btwId));
    if (btwState?.status === "complete") break;
    await sleep(300);
  }
  check(btwState?.status === "complete", "第一问回答完成", btwState?.status);
  await evaluate(
    `window.studio.askBtw(${JSON.stringify(created.taskId)}, "Reply with exactly: pong", ${JSON.stringify(btwId)})`,
  );
  let followState = null;
  btwDeadline = Date.now() + 90_000;
  while (Date.now() < btwDeadline) {
    followState = await evaluate(btwRecord(btwId));
    if (followState?.followUps?.at(-1)?.status === "complete") break;
    await sleep(300);
  }
  check(
    followState?.followUps?.at(-1)?.status === "complete",
    "追问回答完成（第二问能发出去）",
    followState?.followUps?.length,
  );

  // 面板里的模型胶囊（owner request）：输入框里打 /btw 打开面板 → 胶囊里选另一个模型 → 提问期间会话就是它、答完换回。
  // IPC 建的任务不会自动选中：侧栏切到"对话"模式，点这一行把它的标签页打开。
  await evaluate(`(() => {
    document.querySelector('[data-testid="sidebar-history-by-chats"]')?.click();
    return true;
  })()`);
  let selected = false;
  const selectDeadline = Date.now() + 15_000;
  while (Date.now() < selectDeadline) {
    selected = await evaluate(`(() => {
      const row = document.querySelector('[data-testid="task-row"][data-flip-key=${JSON.stringify(created.taskId)}]');
      const button = row?.querySelector('.sb-row-main') ?? row;
      button?.click();
      return Boolean(row);
    })()`);
    if (selected) break;
    await sleep(300);
  }
  check(selected === true, "侧栏里选中这个任务", selected);
  await sleep(1200);
  await evaluate(`(() => {
    const input = document.querySelector('[data-testid="composer-input"]');
    input?.focus();
    return document.activeElement === input;
  })()`);
  await type("/btw");
  await pressEnter();
  await sleep(400);
  await pressEnter();
  let panel = null;
  const panelDeadline = Date.now() + 20_000;
  while (Date.now() < panelDeadline) {
    panel = await evaluate(`(() => {
      const panel = document.querySelector('[data-testid="btw-panel"]');
      const chip = panel?.querySelector('[data-testid="model-chip"]');
      return { open: Boolean(panel), chip: chip?.textContent?.trim() ?? null };
    })()`);
    if (panel.open) break;
    await sleep(300);
  }
  check(panel?.open === true, "/btw 打开旁路面板（输入框里打的）", panel);
  check(
    typeof panel?.chip === "string" && panel.chip.includes("DeepSeek V4.1 Flash"),
    "面板里画出了模型胶囊",
    panel?.chip,
  );

  await evaluate(`document.querySelector('[data-testid="btw-panel"] [data-testid="model-chip"]')?.click()`);
  let options = [];
  const optionDeadline = Date.now() + 15_000;
  while (Date.now() < optionDeadline) {
    options = await evaluate(
      `Array.from(document.querySelectorAll('[data-testid="model-option"]')).map((row) => row.textContent?.trim() ?? "")`,
    );
    if (options.some((text) => text.includes("1017"))) break;
    await sleep(300);
  }
  check(options.some((text) => text.includes("1017")), "模型选择器里能看到第二个模型", options);
  const applied = await evaluate(`(() => {
    const row = Array.from(document.querySelectorAll('[data-testid="model-option"]')).find((row) => (row.textContent ?? "").includes("1017"));
    if (!row) return "no row";
    // 列表是"点一下记住、双击应用"（和手动用一样）。
    row.click();
    row.dispatchEvent(new MouseEvent("dblclick", { bubbles: true }));
    return "applied";
  })()`);
  check(applied === "applied", "在列表里应用第二个模型", applied);
  let chosenChip = null;
  const chosenDeadline = Date.now() + 15_000;
  while (Date.now() < chosenDeadline) {
    chosenChip = await evaluate(`(() => {
      const panel = document.querySelector('[data-testid="btw-panel"]');
      return {
        chip: panel?.querySelector('[data-testid="model-chip"]')?.textContent?.trim() ?? null,
        reset: Boolean(panel?.querySelector('[data-testid="btw-model-reset"]')),
      };
    })()`);
    if (typeof chosenChip.chip === "string" && chosenChip.chip.includes("1017")) break;
    await sleep(300);
  }
  check(typeof chosenChip?.chip === "string" && chosenChip.chip.includes("1017"), "胶囊换成面板选的模型", chosenChip);
  check(chosenChip?.reset === true, "出现重置按钮（回到会话模型）", chosenChip?.reset);

  await evaluate(`(() => {
    const input = document.querySelector('[data-testid="btw-input"]');
    input?.focus();
    return document.activeElement === input;
  })()`);
  await type("Reply with exactly: chip");
  await pressEnter();
  let switched = null;
  const switchedDeadline = Date.now() + 30_000;
  while (Date.now() < switchedDeadline) {
    switched = await evaluate(task(created.taskId));
    if (switched?.model?.key?.modelId === "deepseek-v4.1-flash-1017") break;
    await sleep(300);
  }
  check(
    switched?.model?.key?.modelId === "deepseek-v4.1-flash-1017",
    "提问期间会话换成面板选的模型",
    switched?.model?.key,
  );
  let chipTurn = null;
  const chipDeadline = Date.now() + 90_000;
  while (Date.now() < chipDeadline) {
    const records = await evaluate(`window.studio.getBtw(${JSON.stringify(created.taskId)})`);
    // 面板选中的话题默认是最近那个：这一问会落成它的追问，所以第一问和追问都要看。
    chipTurn = null;
    for (const record of records) {
      if ((record.question ?? "").includes("chip")) chipTurn = { question: record.question, status: record.status };
      for (const turn of record.followUps ?? []) {
        if ((turn.question ?? "").includes("chip")) chipTurn = { question: turn.question, status: turn.status };
      }
      if (chipTurn) break;
    }
    if (["complete", "error", "cancelled", "interrupted"].includes(chipTurn?.status)) break;
    await sleep(300);
  }
  check(chipTurn?.status === "complete", "面板里问的回答完成", chipTurn?.status);
  let restoredAgain = null;
  const backDeadline = Date.now() + 60_000;
  while (Date.now() < backDeadline) {
    restoredAgain = await evaluate(task(created.taskId));
    if (restoredAgain?.model?.key?.modelId === "deepseek-v4.1-flash") break;
    await sleep(300);
  }
  check(
    restoredAgain?.model?.key?.modelId === "deepseek-v4.1-flash",
    "答完换回会话原来的模型",
    restoredAgain?.model?.key,
  );

  await evaluate(`window.studio.deleteTask(${JSON.stringify(created.taskId)})`);
  const tasks = await evaluate("window.studio.listTasks()");
  check(!tasks.some((task) => task.id === created.taskId), "deleteTask 移除了任务");
} catch (error) {
  failures.push(error.message);
  console.error(`[real-omp] error: ${error.message}`);
} finally {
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
  await sleep(2000);
  if (fakeModel) fakeModel.server.close();
  for (const dir of [USER_DATA, AGENT_DIR]) {
    try {
      fs.rmSync(dir, { recursive: true, force: true, maxRetries: 5, retryDelay: 300 });
    } catch (error) {
      console.error(`[real-omp] could not remove ${dir}: ${error.message}`);
    }
  }
}

if (failures.length) {
  console.error(`[real-omp] ${failures.length} failure(s)`);
  process.exit(1);
}
console.log("[real-omp] all checks passed");
