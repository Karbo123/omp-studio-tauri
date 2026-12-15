#!/usr/bin/env node
// 模型选择器刷新验收：隔离 userData / agent 目录启动 Tauri 应用，经 CDP 调用真实的
// `studio_invoke` 分发（渲染层的 window.studio），确认：
//   1. 已打开任务先缓存了第一个 provider 的模型，再加第二个 provider 后 listTaskModels 立刻能看到它（P0 修复点）；
//   2. 现读失败（models.yml 语法坏了，omp models --json 返回空）时保留上次列表，不清空；
//   3. 恢复配置后再次现读照常返回新模型。
// 不发 prompt、不读真实 ~/.omp；结束时按进程树收掉应用。
//
// 用法：node test/parity/model-refresh-smoke.mjs [--exe <path>] [--keep]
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
  console.error(`[smoke] missing binary: ${exe}（先 cargo build --release）`);
  process.exit(2);
}

const PROVIDER_ID = "smoke-model-refresh";
const MODEL_ID = "smoke-chat";
const USER_DATA = fs.mkdtempSync(path.join(os.tmpdir(), "omp-studio-smoke-user-"));
const AGENT_DIR = fs.mkdtempSync(path.join(os.tmpdir(), "omp-studio-smoke-agent-"));
const PORT = 9300 + Math.floor(Math.random() * 500);
const appLog = fs.createWriteStream(path.join(USER_DATA, "app.log"));

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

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

async function connectCdp() {
  const deadline = Date.now() + 90_000;
  let page;
  while (Date.now() < deadline) {
    try {
      const response = await fetch(`http://127.0.0.1:${PORT}/json/list`);
      const targets = await response.json();
      page = targets.find(
        (target) => target.type === "page" && target.webSocketDebuggerUrl,
      );
      if (page) break;
    } catch {
      // WebView2 还没起来
    }
    await sleep(300);
  }
  if (!page) throw new Error(`no CDP page target on port ${PORT}`);
  console.log(`[smoke] CDP page: ${page.url} "${page.title}"`);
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
  let diagnosed = false;
  while (Date.now() < ready) {
    const probe = await evaluate(
      "({ studio: typeof window.studio, internals: typeof window.__TAURI_INTERNALS__, href: location.href })",
    ).catch((error) => ({ error: error.message }));
    if (probe?.studio === "object" && probe.internals === "object") return;
    if (!diagnosed && Date.now() > ready - 50_000) {
      diagnosed = true;
      console.log("[smoke] renderer not ready yet:", JSON.stringify(probe));
    }
    await sleep(250);
  }
  throw new Error("window.studio never appeared");
}

function providerInput(id = PROVIDER_ID, modelId = MODEL_ID, name = "Smoke Chat") {
  return {
    id,
    baseUrl: "http://127.0.0.1:9/v1",
    api: "openai-completions",
    key: { kind: "none" },
    models: [{ id: modelId, name }],
  };
}

const hasModel = (models, provider, modelId) =>
  Array.isArray(models) &&
  models.some((model) => model?.key?.provider === provider && model?.key?.modelId === modelId);

const failures = [];
function check(condition, message, detail) {
  if (condition) {
    console.log(`  ok: ${message}`);
    return;
  }
  failures.push(message);
  console.error(`  FAIL: ${message}${detail === undefined ? "" : ` (${JSON.stringify(detail)})`}`);
}

try {
  console.log(`[smoke] launching ${exe}`);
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
  console.log("[smoke] renderer ready");

  // 先放一个 provider 再建任务：任务的目录缓存里要有内容，才复现“已打开会话看不到新模型”。
  const firstSaved = await evaluate(
    `window.studio.saveCustomProvider("add", ${JSON.stringify(providerInput("smoke-initial", "smoke-initial-chat", "Smoke Initial"))})`,
  );
  check(firstSaved?.ok === true, "第一个 provider 保存成功", firstSaved);

  const created = await evaluate(`(async () => {
    const studio = window.studio;
    const project = await studio.ensureChatsProject();
    const task = await studio.createTask({ projectId: project.id });
    const initial = await studio.listTaskModels(task.id);
    return { projectId: project.id, taskId: task.id, initial };
  })()`);
  console.log(`[smoke] task ${created.taskId} models: ${created.initial.length}`);
  check(hasModel(created.initial, "smoke-initial", "smoke-initial-chat"), "任务目录先有第一个 provider 的模型");
  check(!hasModel(created.initial, PROVIDER_ID, MODEL_ID), "第二个 provider 的模型此时还不在列表里");

  const saved = await evaluate(
    `window.studio.saveCustomProvider("add", ${JSON.stringify(providerInput(PROVIDER_ID, MODEL_ID, "Smoke Chat"))})`,
  );
  check(saved?.ok === true, "第二个 provider 保存成功", saved);

  const after = await evaluate(`window.studio.listTaskModels(${JSON.stringify(created.taskId)})`);
  console.log(`[smoke] models after second save: ${after.length}`);
  check(hasModel(after, PROVIDER_ID, MODEL_ID), "保存 provider 后 listTaskModels 立刻包含新模型", after.length);
  check(hasModel(after, "smoke-initial", "smoke-initial-chat"), "原来的模型仍在列表里");
  check(
    after.some((model) => model?.name === "Smoke Chat"),
    "新模型的显示名来自 models.yml",
  );

  // 负例：models.yml 语法坏掉 → omp models --json 返回空 → 保留上次列表。
  const modelsFile = path.join(AGENT_DIR, "models.yml");
  const goodModels = fs.readFileSync(modelsFile, "utf8");
  fs.writeFileSync(modelsFile, "providers: [unclosed\n");
  const broken = await evaluate(`window.studio.listTaskModels(${JSON.stringify(created.taskId)})`);
  console.log(`[smoke] models with broken models.yml: ${broken.length}`);
  check(hasModel(broken, PROVIDER_ID, MODEL_ID), "现读失败时保留上次列表（含新模型）", broken.length);

  fs.writeFileSync(modelsFile, goodModels);
  const restored = await evaluate(`window.studio.listTaskModels(${JSON.stringify(created.taskId)})`);
  check(hasModel(restored, PROVIDER_ID, MODEL_ID), "恢复 models.yml 后再次现读仍包含新模型", restored.length);
  check(restored.length >= after.length, "恢复后列表不缩水", { before: after.length, after: restored.length });
} catch (error) {
  failures.push(error.message);
  console.error(`[smoke] error: ${error.message}`);
  try {
    console.error(fs.readFileSync(path.join(USER_DATA, "app.log"), "utf8").split("\n").slice(-30).join("\n"));
  } catch {
    // 没有日志
  }
} finally {
  try {
    ws?.close();
  } catch {
    // ignore
  }
  if (child?.pid) killTree(child.pid);
  await sleep(1500);
  if (!keep) {
    for (const dir of [USER_DATA, AGENT_DIR]) {
      try {
        fs.rmSync(dir, { recursive: true, force: true, maxRetries: 5, retryDelay: 300 });
      } catch (error) {
        console.error(`[smoke] could not remove ${dir}: ${error.message}`);
      }
    }
  } else {
    console.log(`[smoke] kept ${USER_DATA} ${AGENT_DIR}`);
  }
}

if (failures.length) {
  console.error(`[smoke] ${failures.length} failure(s)`);
  process.exit(1);
}
console.log("[smoke] all checks passed");
