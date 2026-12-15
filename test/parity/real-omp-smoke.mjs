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
import { smokeDaemonEnv } from "./daemon-env.mjs";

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
      ...smokeDaemonEnv(),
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
  // IPC 建的任务不会自动选中：默认路径视图里任务就在默认文件夹下，点这一行把它的标签页打开。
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
      };
    })()`);
    if (typeof chosenChip.chip === "string" && chosenChip.chip.includes("1017")) break;
    await sleep(300);
  }
  check(typeof chosenChip?.chip === "string" && chosenChip.chip.includes("1017"), "胶囊换成面板选的模型", chosenChip);
  check(
    await evaluate(`(() => {
      const panel = document.querySelector('[data-testid="btw-panel"]');
      const chip = panel?.querySelector('[data-testid="model-chip-group"]');
      const input = panel?.querySelector('[data-testid="btw-input"]');
      if (!chip || !input) return false;
      return chip.getBoundingClientRect().top >= input.getBoundingClientRect().bottom - 1;
    })()`),
    "模型胶囊在输入框下边（同主输入框的工具行）",
    null,
  );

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

  // 会话图卡片：三个动作（回溯 / 分叉 / 在对话中查看）的措辞和图标（owner request，2026-12-14）。
  // 默认文件夹的任务不在"项目"分段里（没有文件夹行的图入口），入口用任务行的右键菜单（和手动操作一致）。
  const clickAt = async (point, button = "left") => {
    if (!point) return false;
    await call("Input.dispatchMouseEvent", { type: "mousePressed", x: point.x, y: point.y, button, clickCount: 1 });
    await call("Input.dispatchMouseEvent", { type: "mouseReleased", x: point.x, y: point.y, button, clickCount: 1 });
    return true;
  };
  // 右键任务行 → 任务菜单 → 会话图。菜单偶尔会自己收掉（点击落空）：整段重试几次，每次先 Esc 收干净。
  let graph = null;
  for (let attempt = 0; attempt < 3 && graph === null; attempt += 1) {
    await call("Input.dispatchKeyEvent", { type: "keyDown", key: "Escape", code: "Escape", windowsVirtualKeyCode: 27 });
    await call("Input.dispatchKeyEvent", { type: "keyUp", key: "Escape", code: "Escape", windowsVirtualKeyCode: 27 });
    await sleep(200);
    const rowPoint = await evaluate(`(() => {
      const row = document.querySelector('[data-testid="task-row"][data-flip-key=${JSON.stringify(created.taskId)}]');
      if (!row) return null;
      const box = row.getBoundingClientRect();
      return { x: box.x + Math.min(80, box.width / 2), y: box.y + box.height / 2 };
    })()`);
    if (!(await clickAt(rowPoint, "right"))) break;
    let menuOpen = false;
    const menuDeadline = Date.now() + 10_000;
    while (Date.now() < menuDeadline) {
      menuOpen = await evaluate(`Boolean(document.querySelector('[data-testid="task-menu-chat-graph"]'))`);
      if (menuOpen) break;
      await sleep(200);
    }
    if (!menuOpen) continue;
    await evaluate(`document.querySelector('[data-testid="task-menu-chat-graph"]')?.click()`);
    const graphDeadline = Date.now() + 15_000;
    while (Date.now() < graphDeadline) {
      graph = await evaluate(
        `document.querySelector('[data-testid="chat-graph-dialog"]') === null ? null : { open: true }`,
      );
      if (graph !== null) break;
      await sleep(300);
    }
  }
  check(graph !== null, "会话图打开（右键任务行 → 会话图）", graph);
  // 曲线路径（含两端）+ 先点一下选中分支：未选中分支时不画普通刻度，刻度点击也只在有选中分支时生效。
  // 图的数据是异步读的：等曲线画出来再取坐标。
  let curvePoints = null;
  const curveDeadline = Date.now() + 30_000;
  while (Date.now() < curveDeadline) {
    curvePoints = await evaluate(`(() => {
      const path = document.querySelector('[data-testid="chat-graph-dialog"] [data-testid="chat-graph-curve"] path');
      if (!path) return null;
      const ctm = path.getScreenCTM();
      const total = path.getTotalLength();
      if (total <= 0) return null;
      const points = [];
      for (let index = 0; index <= 40; index += 1) {
        const point = path.getPointAtLength((total * index) / 40).matrixTransform(ctm);
        points.push({ x: point.x, y: point.y });
      }
      return points;
    })()`);
    if (curvePoints !== null) break;
    await sleep(300);
  }
  check(curvePoints !== null, "会话图里有分支曲线", curvePoints?.length ?? null);
  await clickAt(curvePoints?.[0]);
  // 沿着曲线扫一遍：指针靠近刻度时才会画出普通刻度（悬停波包）。
  let ticks = 0;
  let curveSelected = false;
  for (const point of curvePoints ?? []) {
    await call("Input.dispatchMouseEvent", { type: "mouseMoved", x: point.x, y: point.y });
    curveSelected = await evaluate(
      `Boolean(document.querySelector('[data-testid="chat-graph-dialog"] [data-testid="chat-graph-curve"][data-selected]'))`,
    );
    ticks = await evaluate(
      `document.querySelectorAll('[data-testid="chat-graph-dialog"] [data-testid="chat-graph-tick"]').length`,
    );
    if (ticks > 0) break;
  }
  check(curveSelected === true, "点曲线选中分支", curveSelected);
  check(ticks > 0, "选中分支后画出刻度", ticks);
  const tickPoint = (index) =>
    evaluate(`(() => {
      const ticks = Array.from(document.querySelectorAll('[data-testid="chat-graph-dialog"] [data-testid="chat-graph-tick"]'));
      const tick = ticks[${index} < 0 ? ticks.length + ${index} : ${index}];
      if (!tick) return null;
      const box = tick.getBoundingClientRect();
      return { x: box.x + box.width / 2, y: box.y + box.height / 2 };
    })()`);
  const cardInfo = () =>
    evaluate(`(() => {
      const card = document.querySelector('[data-testid="chat-graph-card"]');
      if (!card) return null;
      const label = (node) => node?.textContent?.trim() ?? null;
      const rewind = card.querySelector('[data-testid="chat-graph-rewind"]');
      const fork = card.querySelector('[data-testid="chat-graph-fork-before"], [data-testid="chat-graph-fork-after"]');
      const view = card.querySelector('[data-testid="chat-graph-jump"], [data-testid="chat-graph-open"]');
      return {
        kind: card.getAttribute("data-node-kind"),
        rewind: { text: label(rewind), icon: Boolean(rewind?.querySelector("svg")) },
        fork: { text: label(fork), icon: Boolean(fork?.querySelector("svg")) },
        view: {
          text: label(view),
          icon: Boolean(view?.querySelector("svg")),
          title: view?.getAttribute("title") ?? null,
        },
      };
    })()`);
  await clickAt(await tickPoint(0));
  let card = null;
  const cardDeadline = Date.now() + 15_000;
  while (Date.now() < cardDeadline) {
    card = await cardInfo();
    if (card !== null) break;
    await sleep(200);
  }
  check(card?.kind === "user", "点刻度出现用户消息卡片", card);
  check(card?.rewind?.icon === true, "回溯按钮带图标", card?.rewind);
  check(card?.fork?.icon === true, "分叉按钮带图标", card?.fork);
  check(
    typeof card?.view?.text === "string" && card.view.text.length > 0 && card.view.text !== card.rewind?.text,
    "查看按钮的措辞与回溯不同（不再都叫跳转）",
    card?.view,
  );
  check(typeof card?.view?.title === "string" && card.view.title.length > 0, "查看按钮带说明（不回溯、不改历史）", card?.view);
  // 点最后一个刻度（AI 回答）：锁定的卡片切到 AI 节点（分叉是"含/不含"拆分按钮）。
  await clickAt(await tickPoint(-1));
  let aiCard = null;
  const aiDeadline = Date.now() + 15_000;
  while (Date.now() < aiDeadline) {
    aiCard = await cardInfo();
    if (aiCard?.kind === "assistant") break;
    await sleep(200);
  }
  check(aiCard?.kind === "assistant", "点最后一个刻度出现 AI 回答卡片", aiCard);
  check(aiCard?.fork?.icon === true, "AI 卡片的分叉主按钮也带图标", aiCard?.fork);
  await evaluate(`document.querySelector('[data-testid="chat-graph-dialog-close"]')?.click()`);
  await sleep(500);

  // 顶栏"打开的标签"按钮（owner request）：位置贴着标签条、清单列出打开的任务、关一个不关菜单、点外面才关。
  const geometry = await evaluate(`(() => {
    const toggle = document.querySelector('[data-testid="topbar-sidebar"]')?.getBoundingClientRect();
    const button = document.querySelector('[data-testid="topbar-tabs-menu"]')?.getBoundingClientRect();
    const strip = document.querySelector('[data-testid="task-tabs"]')?.getBoundingClientRect();
    if (!toggle || !button || !strip) return null;
    return {
      sidebar: document.querySelector("#app")?.getAttribute("data-sidebar") ?? null,
      gapToggle: Math.round(button.left - toggle.right),
      gapStrip: Math.round(strip.left - button.right),
    };
  })()`);
  check(
    geometry?.sidebar === "shown" && geometry.gapToggle > 16 && geometry.gapStrip >= 0 && geometry.gapStrip < 24,
    "新按钮贴着标签条、与切换侧栏之间留出空白",
    geometry,
  );
  await evaluate(`document.querySelector('[data-testid="topbar-tabs-menu"]')?.click()`);
  let tabsMenu = null;
  const tabsMenuDeadline = Date.now() + 15_000;
  while (Date.now() < tabsMenuDeadline) {
    tabsMenu = await evaluate(`(() => {
      const menu = document.querySelector('[data-testid="tabs-menu"]');
      if (!menu) return null;
      return {
        rows: Array.from(menu.querySelectorAll('[data-testid="tabs-menu-row"]')).length,
        strip: document.querySelectorAll('[data-testid="task-tabs"] [data-testid="task-tab"]').length,
        first: menu.querySelector('[data-testid="tabs-menu-open"]')?.textContent?.trim() ?? null,
        hint: menu.querySelector('[data-testid="tabs-menu-row"][data-active] .ui-menu-hint')?.textContent?.trim() ?? null,
      };
    })()`);
    if (tabsMenu !== null) break;
    await sleep(200);
  }
  check(tabsMenu !== null && tabsMenu.rows > 0 && tabsMenu.rows === tabsMenu.strip, "标签清单列出打开的任务（和标签条一致）", tabsMenu);
  check(typeof tabsMenu?.hint === "string" && tabsMenu.hint.length > 0, "当前标签在提示列有「当前」标记", tabsMenu?.hint);
  // 关一个标签：菜单不关（owner request），清单少一行。
  await evaluate(`document.querySelector('[data-testid="tabs-menu"] [data-testid="tabs-menu-close"]')?.click()`);
  let afterClose = null;
  const afterCloseDeadline = Date.now() + 15_000;
  while (Date.now() < afterCloseDeadline) {
    afterClose = await evaluate(`(() => {
      const menu = document.querySelector('[data-testid="tabs-menu"]');
      return {
        open: Boolean(menu),
        rows: menu ? menu.querySelectorAll('[data-testid="tabs-menu-row"]').length : -1,
        strip: document.querySelectorAll('[data-testid="task-tabs"] [data-testid="task-tab"]').length,
      };
    })()`);
    if (afterClose.open && afterClose.rows === 0) break;
    await sleep(300);
  }
  check(afterClose?.open === true, "点关闭按钮后菜单不消失", afterClose);
  check(afterClose?.strip === 0, "关闭标签把标签条也关掉", afterClose);
  // 点菜单外面才关（"失焦"）。
  await call("Input.dispatchMouseEvent", { type: "mousePressed", x: 8, y: 300, button: "left", clickCount: 1 });
  await call("Input.dispatchMouseEvent", { type: "mouseReleased", x: 8, y: 300, button: "left", clickCount: 1 });
  let closed = true;
  const closedDeadline = Date.now() + 10_000;
  while (Date.now() < closedDeadline) {
    closed = await evaluate(`document.querySelector('[data-testid="tabs-menu"]') === null`);
    if (closed) break;
    await sleep(200);
  }
  check(closed === true, "点菜单外面菜单才消失", closed);

  // 标签继承（owner request）：给源会话打标签，用真实 omp 分叉出 after-answer 新会话，新会话继承同一组标签。
  const sourceSessionId = await evaluate(
    `window.studio.getTaskSessionInfo(${JSON.stringify(created.taskId)}).then((info) => info.sessionId)`,
  );
  check(typeof sourceSessionId === "string" && sourceSessionId.length > 0, "源会话有会话 id", sourceSessionId);
  await evaluate(
    `window.studio.setSessionTags(${JSON.stringify(sourceSessionId)}, ["inherited-tag"])`,
  );
  const forked = await evaluate(
    `window.studio.forkTask(${JSON.stringify(created.taskId)}, null, "after-answer")`,
  );
  const forkedTaskId = forked?.task?.id;
  check(
    typeof forkedTaskId === "string" && forkedTaskId !== created.taskId,
    "forkTask 产出新任务",
    forkedTaskId,
  );
  if (typeof forkedTaskId === "string") {
    const forkedSessionId = await evaluate(
      `window.studio.getTaskSessionInfo(${JSON.stringify(forkedTaskId)}).then((info) => info.sessionId)`,
    );
    const organize = await evaluate("window.studio.getSidebarOrganize()");
    check(
      typeof forkedSessionId === "string" &&
        forkedSessionId !== sourceSessionId &&
        organize.sessionTags[forkedSessionId]?.includes("inherited-tag") === true &&
        organize.sessionTags[sourceSessionId]?.includes("inherited-tag") === true,
      "真实 omp 分叉出的会话继承源会话标签",
      { forkedSessionId, sessionTags: organize.sessionTags },
    );
    await evaluate(`window.studio.deleteTask(${JSON.stringify(forkedTaskId)})`);
  }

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
