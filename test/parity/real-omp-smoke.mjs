#!/usr/bin/env node
// 真实 omp 冒烟：隔离 userData / agent 目录启动 release，经 CDP 走一遍
// ensureChatsProject → createTask → listTaskModels → sendPrompt → 等 lastTurn 完成 → deleteTask。
// 发一条短请求，再走一遍 /btw 第一问 + 追问（回归：临时话题 id 没换成磁盘真 id 时第二问发不出去）；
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
