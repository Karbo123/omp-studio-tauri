#!/usr/bin/env node
// 内置 PDF 阅读器验收（隔离 userData / agent + 假 provider + release exe + CDP，不发模型请求）。
// 覆盖：打开 PDF → 页面 / 文本层渲染 → 缩略图 → 目录跳页 → 文档搜索 → 旋转 → 文件被覆盖时提示新版并重新加载
// → 文件被移走 / 移回时提示消失；覆盖时写入成功证明阅读器不锁文件。
//
// 用法：node test/parity/pdf-viewer-smoke.mjs [--exe <path>] [--keep]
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

const USER_DATA = fs.mkdtempSync(path.join(os.tmpdir(), "omp-studio-pdf-smoke-user-"));
const AGENT_DIR = fs.mkdtempSync(path.join(os.tmpdir(), "omp-studio-pdf-smoke-agent-"));
const WORK_DIR = fs.mkdtempSync(path.join(os.tmpdir(), "omp-studio-pdf-smoke-work-"));
const SCREEN_DIR = path.join(USER_DATA, "screens");
fs.mkdirSync(SCREEN_DIR, { recursive: true });
const PORT = 9900 + Math.floor(Math.random() * 200);
const NOW = Date.now();
const TASK_ID = "task-pdf-smoke";
const PROJECT_ID = "project-pdf-smoke";
const SESSION_ID = "01a15fac-0518-70e8-83a4-c77fcf32657c";
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

function escapePdfText(text) {
  return text.replaceAll("\\", "\\\\").replaceAll("(", "\\(").replaceAll(")", "\\)");
}

/** 最小 Helvetica 多页 PDF：每页几行 ASCII 文字，外加每页一个目录项（用来测目录跳页）。 */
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
  for (let index = 0; index < n; index++) {
    const lines = pages[index].split("\n");
    const commands = lines
      .map((line, lineIndex) => `${lineIndex === 0 ? "" : "0 -34 Td "}(${escapePdfText(line)}) Tj`)
      .join(" ");
    const stream = `BT /F1 22 Tf 72 760 Td ${commands} ET`;
    objects[pageIds[index]] =
      `<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Resources << /Font << /F1 ${fontId} 0 R >> >> /Contents ${contentIds[index]} 0 R >>`;
    objects[contentIds[index]] =
      `<< /Length ${Buffer.byteLength(stream, "utf8")} >>\nstream\n${stream}\nendstream`;
  }
  objects[fontId] = "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>";
  objects[outlinesId] =
    `<< /Type /Outlines /First ${outlineIds[0]} 0 R /Last ${outlineIds[n - 1]} 0 R /Count ${n} >>`;
  for (let index = 0; index < n; index++) {
    const parts = [
      `/Title (Page ${index + 1})`,
      `/Parent ${outlinesId} 0 R`,
      `/Dest [${pageIds[index]} 0 R /Fit]`,
      index > 0 ? `/Prev ${outlineIds[index - 1]} 0 R` : "",
      index < n - 1 ? `/Next ${outlineIds[index + 1]} 0 R` : "",
    ].filter(Boolean);
    objects[outlineIds[index]] = `<< ${parts.join(" ")} >>`;
  }

  let pdf = "%PDF-1.4\n";
  const offsets = new Array(maxId + 1).fill(0);
  for (let id = 1; id <= maxId; id++) {
    offsets[id] = Buffer.byteLength(pdf, "utf8");
    pdf += `${id} 0 obj\n${objects[id]}\nendobj\n`;
  }
  const xref = Buffer.byteLength(pdf, "utf8");
  pdf += `xref\n0 ${maxId + 1}\n0000000000 65535 f \n`;
  for (let id = 1; id <= maxId; id++) {
    pdf += `${String(offsets[id]).padStart(10, "0")} 00000 n \n`;
  }
  pdf += `trailer\n<< /Size ${maxId + 1} /Root 1 0 R >>\nstartxref\n${xref}\n%%EOF\n`;
  return Buffer.from(pdf, "utf8");
}

const reportPdf = path.join(WORK_DIR, "report.pdf");
const V1_PAGES = [
  "Hello PDF viewer\nFirst page for the Studio PDF smoke test",
  "Needle search target on page two",
  "Third page content",
];
const V2_PAGES = [
  ...V1_PAGES,
  "Version two fourth page",
];
fs.writeFileSync(reportPdf, makePdf(V1_PAGES));
fs.writeFileSync(path.join(WORK_DIR, "notes.txt"), "plain text nearby\n");
fs.writeFileSync(path.join(WORK_DIR, "broken.pdf"), "this is not a pdf file\n");
const percentPdf = path.join(WORK_DIR, "percent%20name.pdf");
fs.writeFileSync(percentPdf, makePdf(V1_PAGES));

const sessionFile = path.join(AGENT_DIR, "sessions", "2026-12", "2026-12-18T00-00-00-000Z_pdf.jsonl");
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
  title.title = "PDF viewer smoke";
  title.updatedAt = new Date(NOW).toISOString();
  session.id = SESSION_ID;
  session.timestamp = new Date(NOW).toISOString();
  session.cwd = WORK_DIR;
  user.message.content = [{ type: "text", text: "看看 report.pdf" }];
  assistant.message.content = [{ type: "text", text: "好的，PDF 在这里。" }];
  return `${lines.map((line) => JSON.stringify(line)).join("\n")}\n`;
}
fs.mkdirSync(path.dirname(sessionFile), { recursive: true });
fs.writeFileSync(sessionFile, fixtureSession());
fs.writeFileSync(
  path.join(USER_DATA, "tasks.json"),
  JSON.stringify(
    {
      version: 1,
      projects: [{ id: PROJECT_ID, path: WORK_DIR, name: "pdf-smoke", hidden: false }],
      tasks: [
        {
          id: TASK_ID,
          projectId: PROJECT_ID,
          sessionFile,
          title: "PDF viewer smoke",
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
fs.writeFileSync(path.join(USER_DATA, "settings.json"), JSON.stringify({ locale: "zh-CN" }, null, 2));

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
const failures = [];

function check(ok, message, detail) {
  if (ok) {
    console.log(`  ok: ${message}`);
    return;
  }
  failures.push(message);
  console.error(`  FAIL: ${message}${detail === undefined ? "" : ` (${JSON.stringify(detail)})`}`);
}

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
    if (entry) {
      pending.delete(message.id);
      if (message.error) entry.reject(new Error(message.error.message));
      else entry.resolve(message.result ?? {});
      return;
    }
    if (message.method === "Runtime.exceptionThrown") {
      const detail = message.params?.exceptionDetails;
      console.error(
        `[cdp exception] ${detail?.exception?.description ?? detail?.text ?? JSON.stringify(message.params)}`,
      );
    } else if (message.method === "Runtime.consoleAPICalled" && message.params?.type === "error") {
      console.error(
        `[cdp console.error] ${(message.params.args ?? [])
          .map((arg) => arg.value ?? arg.description ?? "")
          .join(" ")}`,
      );
    }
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

async function screenshot(name) {
  const shot = await send("Page.captureScreenshot", { format: "png" });
  const file = path.join(SCREEN_DIR, `${name}.png`);
  fs.writeFileSync(file, Buffer.from(shot.data, "base64"));
  console.log(`  shot: ${file}`);
}

async function waitFor(condition, label, timeout = 25_000) {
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

  await waitFor(
    `() => {
      const folder = Array.from(document.querySelectorAll('[data-testid="sidebar-folder"]')).find((el) =>
        (el.getAttribute('aria-label') ?? '').includes('pdf-smoke'),
      );
      if (!folder) return false;
      const toggle = folder.querySelector('.sb-group-toggle');
      if (toggle?.getAttribute('aria-expanded') === 'false') {
        toggle.click();
        return false;
      }
      return Boolean(folder.querySelector('[data-testid="task-row"][data-flip-key="${TASK_ID}"]'));
    }`,
    "task row",
    30_000,
  );

  // 直接验证 IPC：目录外 / 链接预览的版本检查，以及文件名里带字面 `%20` 时不会被二次解码。
  const versionProbe = await evaluate(`(async () => {
    const target = { kind: "task", taskId: ${JSON.stringify(TASK_ID)} };
    const linked = await window.studio.readLinkedPreviewFile(${JSON.stringify(TASK_ID)}, ${JSON.stringify(reportPdf)});
    const linkedVersion = await window.studio.previewFileVersion(target, linked.path, true);
    const percentFile = await window.studio.readPreviewFile(target, "percent%20name.pdf");
    const percentVersion = await window.studio.previewFileVersion(target, percentFile.path, false);
    return {
      linkedKind: linked.kind,
      linkedUrl: linked.pdfUrl,
      linkedVersion,
      percentKind: percentFile.kind,
      percentVersion,
    };
  })()`);
  check(
    versionProbe.linkedKind === "pdf" &&
      versionProbe.linkedVersion?.exists === true &&
      versionProbe.linkedVersion?.size === fs.statSync(reportPdf).size,
    "链接预览返回 PDF 与正确的版本元数据",
    versionProbe,
  );
  check(
    versionProbe.percentKind === "pdf" &&
      versionProbe.percentVersion?.exists === true &&
      versionProbe.percentVersion?.size === fs.statSync(percentPdf).size,
    "文件名含字面 %20 时版本检查仍命中同一文件",
    versionProbe,
  );
  await run(`
    const row = document.querySelector('[data-testid="task-row"][data-flip-key="${TASK_ID}"]');
    row?.querySelector('.sb-row-main')?.click();
  `);

  // 文件区默认展开；若收起就先点开，再等 report.pdf 行。
  const treeReady = await waitFor(
    `() => {
      const section = document.querySelector('[data-testid="sidebar-files"]');
      if (!section) return false;
      if (!section.hasAttribute('data-open')) {
        section.querySelector('[data-testid="sidebar-files-toggle"]')?.click();
        return false;
      }
      return Array.from(document.querySelectorAll('[data-testid="file-tree-row"]')).some((row) =>
        (row.textContent ?? "").includes("report.pdf"),
      );
    }`,
    "file tree report.pdf row",
    30_000,
  );
  check(treeReady === true, "侧栏文件树列出 report.pdf");
  await run(`
    const row = Array.from(document.querySelectorAll('[data-testid="file-tree-row"]')).find((item) =>
      (item.textContent ?? "").includes("report.pdf"),
    );
    row?.click();
  `);

  const total = await waitFor(
    `() => {
      const el = document.querySelector('[data-testid="pdf-page-total"]');
      return el && (el.textContent ?? "").includes("3") ? el.textContent.trim() : null;
    }`,
    "PDF loaded with 3 pages",
    30_000,
  );
  check(total.includes("3"), "PDF 加载并显示 3 页", total);
  const viewerReady = await waitFor(
    `() => {
      const page = document.querySelector('[data-testid="pdf-viewer"] .page');
      const canvas = page?.querySelector("canvas");
      const text = page?.querySelector(".textLayer")?.textContent ?? "";
      return Boolean(page && canvas && canvas.width > 0 && canvas.height > 0 && text.includes("Hello PDF viewer"));
    }`,
    "first PDF page canvas and text layer",
    30_000,
  );
  check(viewerReady === true, "第一页 canvas 与文本层渲染完成");
  const chrome = await run(`return ({
    bar: Boolean(document.querySelector('.file-preview .file-preview-bar')),
    toolbar: Boolean(document.querySelector('[data-testid="pdf-viewer"] .pdf-toolbar')),
    open: Boolean(document.querySelector('[data-testid="pdf-viewer"] .pdf-toolbar [data-testid="file-preview-open"]')),
    reveal: Boolean(document.querySelector('[data-testid="pdf-viewer"] .pdf-toolbar [data-testid="file-preview-reveal"]')),
    expand: Boolean(document.querySelector('[data-testid="pdf-viewer"] .pdf-toolbar [data-testid="pdf-expand"]')),
  })`);
  check(
    chrome.bar === false && chrome.toolbar && chrome.open && chrome.reveal && chrome.expand,
    "PDF 第二条文件名栏已去掉，打开 / 在文件夹中显示 / 展开按钮都在 PDF 工具栏",
    chrome,
  );
  await screenshot("01-first-page");

  // 展开到主区域：顶栏出现和任务同级的 PDF 标签，主区变成整幅阅读器；再按一次收回到右侧面板。
  await run(`document.querySelector('[data-testid="pdf-viewer"] [data-testid="pdf-expand"]')?.click();`);
  const expanded = await waitFor(
    `() => {
      const section = document.querySelector('[data-testid="expanded-preview"]');
      const tab = document.querySelector('[data-testid="task-tab-pdf"]');
      const total = section?.querySelector('[data-testid="pdf-page-total"]')?.textContent ?? "";
      const button = section?.querySelector('[data-testid="pdf-expand"]');
      const taskTab = document.querySelector('[data-testid="task-tab"][data-task-id="${TASK_ID}"]');
      if (!section || !tab || section.contains(document.querySelector('[data-testid="file-preview"]')) || !total.includes("3")) return null;
      if (button?.getAttribute("aria-pressed") !== "true") return null;
      return {
        width: Math.round(section.getBoundingClientRect().width),
        tabActive: tab.hasAttribute("data-active"),
        tabText: tab.textContent ?? "",
        taskTabActive: Boolean(taskTab?.hasAttribute("data-active")),
        hasBar: Boolean(section.querySelector(".file-preview-bar")),
        hasOpen: Boolean(section.querySelector('[data-testid="file-preview-open"]')),
        hasReveal: Boolean(section.querySelector('[data-testid="file-preview-reveal"]')),
      };
    }`,
    "expanded PDF in main area",
    30_000,
  );
  check(
    expanded.width > 650 &&
      expanded.tabActive &&
      expanded.tabText.includes("report.pdf") &&
      !expanded.taskTabActive &&
      !expanded.hasBar &&
      expanded.hasOpen &&
      expanded.hasReveal,
    "展开后主区域显示整幅 PDF，顶栏 PDF 标签与任务标签同级且激活",
    expanded,
  );
  const rightGone = await waitFor(
    `() => !document.querySelector('[data-testid="file-preview"]')`,
    "right preview panel leaving expanded mode",
    8_000,
  );
  check(rightGone === true, "展开后右侧预览面板收起，主区占满宽度");
  await screenshot("06-expanded");

  await run(`document.querySelector('[data-testid="expanded-preview"] [data-testid="pdf-expand"]')?.click();`);
  const collapsedByButton = await waitFor(
    `() => {
      const panel = document.querySelector('[data-testid="file-preview"]');
      const total = panel?.querySelector('[data-testid="pdf-page-total"]')?.textContent ?? "";
      return panel && !document.querySelector('[data-testid="expanded-preview"]') && total.includes("3")
        ? true
        : null;
    }`,
    "collapse expanded PDF by toolbar button",
    30_000,
  );
  check(collapsedByButton === true, "再按展开按钮收回到右侧预览面板");
  const tabGone = await waitFor(
    `() => !document.querySelector('[data-testid="task-tab-pdf"]')`,
    "top PDF tab removed after collapse",
    5_000,
  );
  check(tabGone === true, "收回后顶栏 PDF 标签消失");

  // 缩略图
  await run(`document.querySelector('[data-testid="pdf-sidebar-thumbs"]')?.click();`);
  const thumbs = await waitFor(
    `() => {
      const sidebar = document.querySelector('[data-testid="pdf-sidebar"]');
      if (!sidebar) return null;
      const buttons = sidebar.querySelectorAll('.pdf-thumb');
      if (buttons.length !== 3) return null;
      const drawn = sidebar.querySelectorAll('.pdf-thumb canvas').length;
      return drawn > 0 ? { buttons: buttons.length, drawn } : null;
    }`,
    "PDF thumbnails",
    20_000,
  );
  check(thumbs.buttons === 3 && thumbs.drawn > 0, "缩略图侧栏显示 3 页并画出缩略图", thumbs);
  await screenshot("02-thumbnails");

  // 目录
  await run(`document.querySelector('[data-testid="pdf-sidebar-outline"]')?.click();`);
  const outline = await waitFor(
    `() => {
      const sidebar = document.querySelector('[data-testid="pdf-sidebar"]');
      const text = sidebar?.textContent ?? "";
      return text.includes("Page 1") && text.includes("Page 2") && text.includes("Page 3") ? text : null;
    }`,
    "PDF outline entries",
    20_000,
  );
  check(outline.includes("Page 2"), "目录显示 Page 1-3", outline);
  await run(`
    const item = Array.from(document.querySelectorAll('.pdf-outline-item')).find((el) =>
      (el.textContent ?? "").trim() === "Page 2",
    );
    item?.click();
  `);
  const jumped = await waitFor(
    `() => {
      const input = document.querySelector('.pdf-page-input');
      return input && input.value === "2";
    }`,
    "outline jumps to page 2",
    10_000,
  );
  check(jumped === true, "点目录 Page 2 跳到第 2 页");

  // 搜索
  await run(`document.querySelector('[data-testid="pdf-search-toggle"]')?.click();`);
  await waitFor(`() => Boolean(document.querySelector('[data-testid="pdf-search-input"]'))`, "search input");
  await run(`
    const input = document.querySelector('[data-testid="pdf-search-input"]');
    const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set;
    setter.call(input, 'Needle');
    input.dispatchEvent(new Event('input', { bubbles: true }));
  `);
  const count = await waitFor(
    `() => {
      const el = document.querySelector('[data-testid="pdf-search-count"]');
      const text = el?.textContent?.trim() ?? "";
      return text === "1 / 1" ? text : null;
    }`,
    "PDF search match count",
    20_000,
  );
  check(count === "1 / 1", "文档搜索找到 1 个 Needle（总量正确）", count);
  await screenshot("03-search");
  await run(`document.querySelector('[data-testid="pdf-search-close"]')?.click();`);

  // 旋转 / 放大 / 适应宽度
  const beforeZoom = await run(`return document.querySelector('[data-testid="pdf-zoom-value"]')?.textContent?.trim() ?? "";`);
  await run(`
    const button = document.querySelector('.pdf-toolbar button[aria-label="放大"], .pdf-toolbar button[aria-label="Zoom in"]');
    button?.click();
  `);
  const afterZoom = await waitFor(
    `() => {
      const text = document.querySelector('[data-testid="pdf-zoom-value"]')?.textContent?.trim() ?? "";
      return text !== ${JSON.stringify(beforeZoom)} ? text : null;
    }`,
    "zoom in changes zoom label",
    10_000,
  );
  check(afterZoom !== beforeZoom, "放大按钮改变缩放百分比", { beforeZoom, afterZoom });
  await run(`document.querySelector('[data-testid="pdf-rotate"]')?.click();`);
  const rotated = await waitFor(
    `() => {
      const button = document.querySelector('[data-testid="pdf-rotate"]');
      const title = button?.getAttribute("title") ?? "";
      return button?.getAttribute("aria-pressed") === "true" && title.includes("90°") ? true : null;
    }`,
    "rotate button active with 90 degrees",
    10_000,
  );
  check(rotated === true, "旋转按钮高亮并在提示里显示 90°");
  await run(`document.querySelector('[data-testid="pdf-fit-width"]')?.click();`);

  // 覆盖文件：写入必须成功（不锁文件），阅读器提示有更新版本，点重新加载看到新版 4 页。
  await sleep(500);
  let overwriteError = null;
  try {
    fs.writeFileSync(reportPdf, makePdf(V2_PAGES));
  } catch (error) {
    overwriteError = error;
  }
  check(overwriteError === null, "阅读器打开时仍可覆盖 PDF 文件（不阻塞写）", overwriteError?.message);
  const banner = await waitFor(
    `() => {
      const el = document.querySelector('[data-testid="pdf-update-banner"]');
      const text = el?.textContent?.trim() ?? "";
      return el && (text.includes("更新版本") || text.includes("newer version")) ? text : null;
    }`,
    "newer PDF banner",
    12_000,
  );
  check(banner.includes("重新加载") || banner.includes("Reload"), "检测到新版 PDF 并显示重新加载提示", banner);
  await screenshot("04-update-banner");
  await run(`document.querySelector('[data-testid="pdf-reload"]')?.click();`);
  const reloaded = await waitFor(
    `() => {
      const el = document.querySelector('[data-testid="pdf-page-total"]');
      const banner = document.querySelector('[data-testid="pdf-update-banner"]');
      return el && (el.textContent ?? "").includes("4") && !banner ? el.textContent.trim() : null;
    }`,
    "reloaded PDF with 4 pages",
    30_000,
  );
  check(reloaded.includes("4"), "重新加载后显示新的 4 页 PDF 且提示消失", reloaded);

  // 移走 / 移回文件：提示出现再消失。
  const moved = `${reportPdf}.moved`;
  fs.renameSync(reportPdf, moved);
  const missing = await waitFor(
    `() => {
      const el = document.querySelector('[data-testid="pdf-update-banner"]');
      const text = el?.textContent?.trim() ?? "";
      return el && (text.includes("移动") || text.includes("deleted") || text.includes("moved")) ? text : null;
    }`,
    "missing PDF banner",
    12_000,
  );
  check(missing.includes("重新加载") || missing.includes("Reload"), "PDF 被移走时提示文件缺失", missing);
  fs.renameSync(moved, reportPdf);
  const cleared = await waitFor(
    `() => !document.querySelector('[data-testid="pdf-update-banner"]')`,
    "missing banner clears",
    12_000,
  );
  check(cleared === true, "PDF 移回后提示自动消失");

  // 展开时保留页码，顶栏 PDF 标签的 × 收回右侧面板；点会话标签也能退出展开回到对话。
  await run(`
    const input = document.querySelector('.pdf-page-input');
    const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set;
    setter.call(input, '2');
    input.dispatchEvent(new Event('input', { bubbles: true }));
    input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
  `);
  await waitFor(
    `() => document.querySelector('.pdf-page-input')?.value === "2"`,
    "navigate to page 2 before expanding",
    10_000,
  );
  await run(`document.querySelector('[data-testid="pdf-viewer"] [data-testid="pdf-expand"]')?.click();`);
  const expandedPage = await waitFor(
    `() => {
      const section = document.querySelector('[data-testid="expanded-preview"]');
      const input = section?.querySelector('.pdf-page-input');
      const tab = document.querySelector('[data-testid="task-tab-pdf"]');
      return input?.value === "2" && tab?.hasAttribute("data-active") ? true : null;
    }`,
    "expanded PDF restores page 2",
    30_000,
  );
  check(expandedPage === true, "展开到主区域后保留当前页码");
  await waitFor(`() => !document.querySelector('[data-testid="file-preview"]')`, "right panel hidden", 8_000);
  await run(`document.querySelector('[data-testid="task-tab-pdf-close"]')?.click();`);
  const closedByTab = await waitFor(
    `() => {
      const panel = document.querySelector('[data-testid="file-preview"]');
      const input = panel?.querySelector('.pdf-page-input');
      return panel && !document.querySelector('[data-testid="expanded-preview"]') && input?.value === "2" ? true : null;
    }`,
    "top PDF tab close collapses and keeps page 2",
    30_000,
  );
  check(closedByTab === true, "点顶栏 PDF 标签的 × 收回右侧面板并保留页码");

  await run(`document.querySelector('[data-testid="pdf-viewer"] [data-testid="pdf-expand"]')?.click();`);
  await waitFor(
    `() => Boolean(document.querySelector('[data-testid="expanded-preview"] [data-testid="pdf-page-total"]'))`,
    "re-expanded PDF",
    30_000,
  );
  await run(`
    const tab = document.querySelector('[data-testid="task-tab"][data-task-id="${TASK_ID}"] .task-tab-main');
    tab?.click();
  `);
  const backToConversation = await waitFor(
    `() => {
      const taskTab = document.querySelector('[data-testid="task-tab"][data-task-id="${TASK_ID}"]');
      return !document.querySelector('[data-testid="expanded-preview"]') &&
        !document.querySelector('[data-testid="task-tab-pdf"]') &&
        taskTab?.hasAttribute("data-active") &&
        Boolean(document.querySelector('[data-testid="file-preview"]'))
        ? true
        : null;
    }`,
    "session tab exits expanded PDF",
    30_000,
  );
  check(backToConversation === true, "点任务标签退出展开，回到对话并恢复右侧预览");

  // 损坏的 PDF：阅读器显示错误浮层与重新加载按钮，不把整个应用弄白屏。
  await run(`
    const row = Array.from(document.querySelectorAll('[data-testid="file-tree-row"]')).find((item) =>
      (item.textContent ?? "").includes("broken.pdf"),
    );
    row?.click();
  `);
  const broken = await waitFor(
    `() => {
      const title = document.querySelector('[data-testid="pdf-viewer"] .pdf-card-title');
      const text = title?.textContent?.trim() ?? "";
      return text.includes("加载失败") && Boolean(document.querySelector('[data-testid="file-preview"]')) ? text : null;
    }`,
    "corrupt PDF error card",
    20_000,
  );
  check(broken.includes("broken.pdf") === false && broken.includes("加载失败"), "损坏 PDF 显示错误卡片且预览面板仍在", broken);

  await screenshot("05-reloaded");
  console.log(`[smoke] screenshots: ${SCREEN_DIR}`);
} catch (error) {
  failures.push(error instanceof Error ? error.message : String(error));
  console.error(`  FAIL: ${error instanceof Error ? error.stack : error}`);
  try {
    console.error(
      "[smoke] dom probe:",
      JSON.stringify(
        await evaluate(`({
          text: (document.body.innerText ?? "").slice(0, 1200),
          viewer: Boolean(document.querySelector('[data-testid="pdf-viewer"]')),
          loading: Boolean(document.querySelector('[data-testid="pdf-loading"]')),
          preview: Boolean(document.querySelector('[data-testid="file-preview"]')),
          rootHtml: (document.querySelector('#root')?.innerHTML ?? "").slice(0, 1200),
        })`),
      ),
    );
  } catch {
    // ignore
  }
  try {
    await screenshot("failure");
  } catch {
    // ignore
  }
} finally {
  try {
    await stopApp();
  } catch {
    // ignore
  }
  try {
    fakeModel?.server?.close();
  } catch {
    // ignore
  }
  if (!keep) {
    for (const dir of [USER_DATA, AGENT_DIR, WORK_DIR]) {
      try {
        fs.rmSync(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 150 });
      } catch {
        // leave for temp cleanup
      }
    }
  } else {
    console.log(`[smoke] kept: ${USER_DATA}`);
  }
}

if (failures.length > 0) {
  console.error(`\n[smoke] ${failures.length} failure(s):\n- ${failures.join("\n- ")}`);
  process.exit(1);
}
console.log("\n[smoke] all checks passed");
