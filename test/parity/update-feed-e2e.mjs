#!/usr/bin/env node
// 自动更新 e2e：测试构建（测试公钥 + 本地 feed）→ 应用经 CDP 检查 / 下载 → 签名校验 →
// 统一退出流程 → 启动 dummy 安装器写 marker。失败路径：签名错误、feed 404、安装前 feed 版本变了。
//
// 全部用临时目录：测试签名私钥、feed、dummy 安装器、CARGO_TARGET_DIR 都不进仓库、不覆盖用户安装。
// 生产 NSIS 安装仍需独立实例验收；这里验证到"下载 + 签名校验 + 安装交接"。
//
// 用法：node test/parity/update-feed-e2e.mjs [--exe <path>] [--keep]
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import net from "node:net";
import { spawn, spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");
// 版本从被测应用推导，不能写死：版本一旦追平，"新版本"就不再是升级。
const appVersion = (() => {
  const cargo = fs.readFileSync(path.join(repoRoot, "src-tauri/Cargo.toml"), "utf8");
  const match = cargo.match(/^version\s*=\s*"([^"]+)"/m);
  if (!match) throw new Error("cannot read the app version from src-tauri/Cargo.toml");
  return match[1];
})();
function bumpPatch(version) {
  const parts = version.split(".");
  const last = parts.length - 1;
  parts[last] = String(Number(parts[last]) + 1);
  return parts.join(".");
}
const updateVersion = bumpPatch(appVersion);
const newerVersion = bumpPatch(updateVersion);
const cli = path.join(repoRoot, "node_modules/@tauri-apps/cli/tauri.js");
const args = process.argv.slice(2);
const keep = args.includes("--keep");
const exeArg = args.indexOf("--exe");
const workArg = args.indexOf("--work");
const work = workArg >= 0 ? path.resolve(args[workArg + 1]) : fs.mkdtempSync(path.join(os.tmpdir(), "omp-studio-update-e2e-"));
fs.mkdirSync(work, { recursive: true });
const targetDir = path.join(work, "target");
const exe = exeArg >= 0 ? path.resolve(args[exeArg + 1]) : path.join(targetDir, "release/omp-studio.exe");
const feedDir = path.join(work, "feed");
const keysDir = path.join(work, "keys");
const marker = path.join(work, "installer-ran.txt");
const failures = [];
// WebView2 150+ 在提权进程里忽略 WEBVIEW2_* 环境变量；CI 用 HKLM 策略给出固定端口（见 workflow）。
const fixedCdpPort = Number(process.env.STUDIO_E2E_CDP_PORT) || 0;
async function waitPortClosed(port) {
  const deadline = Date.now() + 15_000;
  while (Date.now() < deadline) {
    try {
      await fetch(`http://127.0.0.1:${port}/json/version`);
    } catch {
      return;
    }
    await sleep(200);
  }
}

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const check = (ok, message, detail) => {
  if (ok) console.log(`  ok: ${message}`);
  else {
    failures.push(message);
    console.error(`  FAIL: ${message}${detail === undefined ? "" : ` (${JSON.stringify(detail)})`}`);
  }
};

function run(command, argv, options = {}) {
  const result = spawnSync(command, argv, { encoding: "utf8", ...options });
  if (result.status !== 0) {
    throw new Error(`${command} ${argv.join(" ")} failed (${result.status}): ${result.stderr || result.stdout}`);
  }
  return result.stdout;
}

function sign(file, privateKey) {
  run(process.execPath, [cli, "signer", "sign", file], {
    env: { ...process.env, TAURI_SIGNING_PRIVATE_KEY: privateKey, TAURI_SIGNING_PRIVATE_KEY_PASSWORD: "" },
  });
  return fs.readFileSync(`${file}.sig`, "utf8").trim();
}

function freePort() {
  return new Promise((resolve, reject) => {
    const server = net.createServer();
    server.listen(0, "127.0.0.1", () => {
      const { port } = server.address();
      server.close(() => resolve(port));
    });
    server.on("error", reject);
  });
}

function writeManifest(port, version, signature) {
  fs.writeFileSync(
    path.join(feedDir, "latest.json"),
    JSON.stringify(
      {
        version,
        notes: "update-feed-e2e",
        pub_date: new Date().toISOString(),
        platforms: {
          "windows-x86_64": {
            signature,
            url: `http://127.0.0.1:${port}/update.exe`,
          },
        },
      },
      null,
      2,
    ),
  );
}

function killTree(pid) {
  if (!Number.isFinite(pid)) return;
  if (process.platform === "win32") spawnSync("taskkill", ["/PID", String(pid), "/T", "/F"], { stdio: "ignore" });
  else {
    try {
      process.kill(-pid, "SIGKILL");
    } catch {
      try {
        process.kill(pid, "SIGKILL");
      } catch {
        // already gone
      }
    }
  }
}

function alive(pid) {
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    return error.code === "EPERM";
  }
}

async function connect(port) {
  const deadline = Date.now() + 180_000;
  let page;
  while (Date.now() < deadline) {
    try {
      const targets = await (await fetch(`http://127.0.0.1:${port}/json/list`)).json();
      page = targets.find((target) => target.type === "page" && target.webSocketDebuggerUrl && target.url.includes("localhost"));
      if (page) break;
    } catch {
      // not up yet
    }
    await sleep(300);
  }
  if (!page) {
    let targets = [];
    try {
      targets = await (await fetch(`http://127.0.0.1:${port}/json/list`)).json();
    } catch {
      // no endpoint either
    }
    throw new Error(
      `no CDP page on port ${port}; targets=${JSON.stringify(targets.map((target) => ({ type: target.type, url: target.url })))}`,
    );
  }
  const ws = new WebSocket(page.webSocketDebuggerUrl);
  await new Promise((resolve, reject) => {
    ws.addEventListener("open", resolve);
    ws.addEventListener("error", () => reject(new Error("CDP websocket failed")));
  });
  let seq = 0;
  const pending = new Map();
  ws.addEventListener("message", (event) => {
    const message = JSON.parse(event.data);
    const entry = pending.get(message.id);
    if (!entry) return;
    pending.delete(message.id);
    message.error ? entry.reject(new Error(message.error.message)) : entry.resolve(message.result ?? {});
  });
  const send = (method, params = {}) =>
    new Promise((resolve, reject) => {
      const id = ++seq;
      pending.set(id, { resolve, reject });
      ws.send(JSON.stringify({ id, method, params }));
    });
  await send("Runtime.enable");
  const evaluate = async (expression) => {
    const reply = await send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
    if (reply.exceptionDetails) {
      throw new Error(reply.exceptionDetails.exception?.description ?? reply.exceptionDetails.text);
    }
    return reply.result?.value;
  };
  const ready = Date.now() + 60_000;
  while (Date.now() < ready) {
    if ((await evaluate("typeof window.studio === 'object' && !!window.studio")) === true) {
      return { ws, evaluate, send };
    }
    await sleep(250);
  }
  throw new Error("window.studio never appeared");
}

async function launch(exePath) {
  const userData = fs.mkdtempSync(path.join(os.tmpdir(), "omp-studio-update-user-"));
  const agentDir = fs.mkdtempSync(path.join(os.tmpdir(), "omp-studio-update-agent-"));
  const port = fixedCdpPort || 9900 + Math.floor(Math.random() * 90);
  if (fixedCdpPort) await waitPortClosed(port);
  const child = spawn(exePath, [], {
    env: {
      ...process.env,
      STUDIO_USER_DATA: userData,
      PI_CODING_AGENT_DIR: agentDir,
      STUDIO_UPDATE_URL: feedDir,
      STUDIO_UPDATE_FEED_PORT: String(currentFeedPort),
      STUDIO_E2E_NO_AUTO_UPDATE: "1",
      STUDIO_E2E_NO_PET: "1",
      // 非提权：环境变量就够；提权（CI）：测试构建把同一端口经 WebView2 API 传进去。
      WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${port}`,
      STUDIO_E2E_WEBVIEW_CDP_PORT: String(port),
    },
    detached: process.platform !== "win32",
    stdio: ["ignore", "pipe", "pipe"],
  });
  const log = [];
  child.stdout.on("data", (chunk) => log.push(String(chunk)));
  child.stderr.on("data", (chunk) => log.push(String(chunk)));
  let page;
  try {
    page = await connect(port);
  } catch (error) {
    console.error(`[update-e2e] app log:\n${log.join("")}`);
    console.error(`[update-e2e] app alive=${alive(child.pid)} exitCode=${child.exitCode} signal=${child.signalCode}`);
    try {
      const logDir = path.join(userData, "logs");
      for (const name of fs.readdirSync(logDir).slice(-3)) {
        console.error(`[update-e2e] ${name}:\n${fs.readFileSync(path.join(logDir, name), "utf8").slice(-4000)}`);
      }
    } catch (logError) {
      console.error(`[update-e2e] no app logs: ${logError.message}`);
    }
    const webview2 = spawnSync(
      "reg",
      ["query", "HKLM\\SOFTWARE\\WOW6432Node\\Microsoft\\EdgeUpdate\\Clients\\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}", "/v", "pv"],
      { encoding: "utf8" },
    );
    console.error(`[update-e2e] webview2: ${webview2.status} ${(webview2.stdout || webview2.stderr || "").trim()}`);
    const processes = spawnSync(
      "powershell",
      [
        "-NoProfile",
        "-Command",
        "Get-Process omp-studio,msedgewebview2 -ErrorAction SilentlyContinue | Select-Object Id,ProcessName,SessionId,MainWindowHandle | Format-Table -AutoSize | Out-String",
      ],
      { encoding: "utf8" },
    );
    console.error(`[update-e2e] processes:\n${(processes.stdout || processes.stderr || "").trim()}`);
    const sessions = spawnSync("query", ["session"], { encoding: "utf8" });
    console.error(`[update-e2e] sessions:\n${(sessions.stdout || sessions.stderr || "").trim()}`);
    throw error;
  }
  console.log(`[update-e2e] app ${child.pid} cdp ${port}`);
  return { child, page, log, userData, agentDir, port };
}

async function waitPhase(page, wanted, timeoutMs = 90_000) {
  const deadline = Date.now() + timeoutMs;
  let state;
  while (Date.now() < deadline) {
    state = await page.evaluate("window.studio.getUpdateState()");
    if (wanted.includes(state?.phase)) return state;
    await sleep(250);
  }
  throw new Error(`update state never reached ${wanted.join("/")}: ${JSON.stringify(state)}`);
}

let currentFeedPort = 0;

try {
  fs.rmSync(marker, { force: true });
  if (!fs.existsSync(path.join(keysDir, "test.key.pub"))) {
    fs.mkdirSync(keysDir, { recursive: true });
    console.log("[update-e2e] generating test signing key");
    run(process.execPath, [cli, "signer", "generate", "-w", path.join(keysDir, "test.key"), "-p", "", "--ci"]);
  }
  const privateKey = fs.readFileSync(path.join(keysDir, "test.key"), "utf8").trim();
  const publicKey = fs.readFileSync(path.join(keysDir, "test.key.pub"), "utf8").trim();
  check(publicKey.length > 0, "有测试签名密钥");

  // dummy 安装器：被 updater 启动后写 marker 就退出（不装任何东西）。
  fs.mkdirSync(feedDir, { recursive: true });
  if (!fs.existsSync(path.join(feedDir, "update.exe"))) {
    const dummySource = path.join(work, "dummy.rs");
    fs.writeFileSync(
      dummySource,
      `fn main() { let _ = std::fs::write(r#"${marker}"#, b"installed"); }\n`,
    );
    const rustc = process.env.RUSTC ?? (fs.existsSync("D:\\Rust\\cargo\\bin\\rustc.exe") ? "D:\\Rust\\cargo\\bin\\rustc.exe" : "rustc");
    run(rustc, ["-O", "-o", path.join(feedDir, "update.exe"), dummySource]);
  }
  const signature = sign(path.join(feedDir, "update.exe"), privateKey);
  currentFeedPort = await freePort();
  writeManifest(currentFeedPort, updateVersion, signature);

  if (!fs.existsSync(exe)) {
    // 测试构建：测试公钥 + 本地 feed + 允许 http 回环；私有 target 目录，不覆盖用户安装。
    const pubkeyConfig = path.join(work, "pubkey.conf.json");
    fs.writeFileSync(pubkeyConfig, JSON.stringify({ plugins: { updater: { pubkey: publicKey } } }));
    console.log("[update-e2e] building test app (this takes a couple of minutes)");
    const env = { ...process.env, CARGO_TARGET_DIR: targetDir };
    if (fs.existsSync("D:\\Rust\\cargo\\bin")) {
      env.PATH = `D:\\Rust\\cargo\\bin;${env.PATH ?? ""}`;
    }
    run(
      process.execPath,
      [
        cli,
        "build",
        "--no-bundle",
        "--features",
        "update-e2e-cdp",
        "--config",
        path.join(repoRoot, "src-tauri/tauri.test.conf.json"),
        "--config",
        pubkeyConfig,
      ],
      { env, stdio: ["ignore", "inherit", "inherit"] },
    );
  }

  if (!fs.existsSync(exe)) throw new Error(`missing test binary: ${exe}`);
  if (!currentFeedPort) currentFeedPort = await freePort();

  console.log("[update-e2e] case: feed 404");
  {
    const app = await launch(exe);
    try {
      fs.rmSync(path.join(feedDir, "latest.json"), { force: true });
      await app.page.evaluate("window.studio.checkForUpdate()");
      const state = await waitPhase(app.page, ["error"]);
      check(String(state.error).length > 0, "feed 404 时进入 error 并给出原因", state.error);
      check(alive(app.child.pid), "检查失败不退出应用");
    } finally {
      killTree(app.child.pid);
    }
  }

  console.log("[update-e2e] case: 签名错误");
  {
    const app = await launch(exe);
    try {
      const other = path.join(work, "other.bin");
      fs.writeFileSync(other, "not the update");
      const wrongSignature = sign(other, fs.readFileSync(path.join(keysDir, "test.key"), "utf8").trim());
      writeManifest(currentFeedPort, updateVersion, wrongSignature);
      await app.page.evaluate("window.studio.checkForUpdate()");
      const state = await waitPhase(app.page, ["error"]);
      check(/signature/i.test(String(state.error)), "签名不对时下载被拒", state.error);
      check(alive(app.child.pid), "签名失败不退出应用");
    } finally {
      killTree(app.child.pid);
    }
  }

  console.log("[update-e2e] case: 下载 → 版本变化 → 安装失败恢复");
  const app = await launch(exe);
  try {
    // 恢复正确签名，下载成功。
    const signature = sign(path.join(feedDir, "update.exe"), fs.readFileSync(path.join(keysDir, "test.key"), "utf8").trim());
    writeManifest(currentFeedPort, updateVersion, signature);
    console.log("[update-e2e] state before check:", JSON.stringify(await app.page.evaluate("window.studio.getUpdateState()")));
    await app.page.evaluate("window.studio.checkForUpdate()");
    const downloaded = await waitPhase(app.page, ["downloaded", "error"]);
    check(downloaded.phase === "downloaded", "签名正确的更新下载完成", downloaded);
    check(downloaded.latestVersion === updateVersion, "状态里是新的版本号", downloaded.latestVersion);

    // 安装前 feed 变成另一个版本：拒绝安装，应用保持可用。
    writeManifest(currentFeedPort, newerVersion, signature);
    const installError = await app.page
      .evaluate("window.studio.installUpdate().then(() => null, (error) => String(error))");
    check(installError === null, "installUpdate 正常返回（错误走状态）", installError);
    const changed = await waitPhase(app.page, ["error"], 30_000);
    check(/now offers|no longer offers/.test(String(changed.error)), "feed 版本变化时拒绝安装", changed.error);
    check(alive(app.child.pid), "安装失败后应用仍在运行");
    const tasks = await app.page.evaluate("window.studio.listTasks()");
    check(Array.isArray(tasks), "安装失败后任务池可用");

    // 再检查一次并安装：dummy 安装器写 marker，应用按 updater 的 Windows 语义退出。
    // 已验签的包还在 pending 里。参考版手动检查在有 pending 包时直接跳过（保留“立即安装”），
    // 所以恢复 feed 后直接再安装；install 自己会重新核对 feed 版本。
    writeManifest(currentFeedPort, updateVersion, signature);
    // 先从应用自己的更新服务读一次：确认磁盘上的恢复真的可见，再触发安装。
    const served = await (async () => {
      const deadline = Date.now() + 10_000;
      let manifest = null;
      while (Date.now() < deadline) {
        try {
          manifest = await (await fetch(`http://127.0.0.1:${currentFeedPort}/latest.json?t=${Date.now()}`)).json();
        } catch {
          manifest = null;
        }
        if (manifest?.version === updateVersion) return manifest;
        writeManifest(currentFeedPort, updateVersion, signature);
        await sleep(250);
      }
      return manifest;
    })();
    console.error(`[update-e2e] feed after restore serves ${served?.version}`);
    // CI 上 feed 的落盘 / 读取有细微时序；安装按用户的方式重试几次，每次都重新核对 feed。
    for (let attempt = 0; attempt < 3 && !fs.existsSync(marker) && alive(app.child.pid); attempt += 1) {
      const retryError = await app.page.evaluate("window.studio.installUpdate().then(() => null, (error) => String(error))");
      console.error(`[update-e2e] install attempt ${attempt + 1}: ${retryError ?? "ok"}`);
      const retryDeadline = Date.now() + 5_000;
      while (Date.now() < retryDeadline && !fs.existsSync(marker) && alive(app.child.pid)) await sleep(200);
    }
    // 安装交接后应用会退出，安装器可能稍后才启动；标记的等待不能跟着进程存活结束。
    const markerDeadline = Date.now() + 30_000;
    while (Date.now() < markerDeadline && !fs.existsSync(marker)) await sleep(200);
    if (!fs.existsSync(marker)) {
      console.error(`[update-e2e] app log tail:\n${app.log.join("").slice(-4000)}`);
      try {
        const logDir = path.join(app.userData, "logs");
        for (const name of fs.readdirSync(logDir).slice(-2)) {
          console.error(`[update-e2e] own ${name}:\n${fs.readFileSync(path.join(logDir, name), "utf8").slice(-4000)}`);
        }
      } catch (logError) {
        console.error(`[update-e2e] no own logs: ${logError.message}`);
      }
      if (alive(app.child.pid)) {
        const state = await Promise.race([
          app.page.evaluate("window.studio.getUpdateState()").catch(() => null),
          sleep(5_000).then(() => null),
        ]);
        if (state) console.error(`[update-e2e] update state: ${JSON.stringify(state)}`);
      }
    }
    check(fs.existsSync(marker), "dummy 安装器被启动并写了 marker");
    const exitDeadline = Date.now() + 15_000;
    while (Date.now() < exitDeadline && alive(app.child.pid)) await sleep(200);
    check(!alive(app.child.pid), "安装交接后应用退出（updater 的 Windows 语义）");
  } finally {
    killTree(app.child.pid);
  }
} catch (error) {
  failures.push(error.message);
  console.error(`[update-e2e] error: ${error.message}`);
} finally {
  if (!keep) {
    try {
      fs.rmSync(work, { recursive: true, force: true, maxRetries: 5, retryDelay: 300 });
    } catch (error) {
      console.error(`[update-e2e] could not remove ${work}: ${error.message}`);
    }
  } else {
    console.log(`[update-e2e] kept ${work}`);
  }
}

if (failures.length) {
  console.error(`[update-e2e] ${failures.length} failure(s)`);
  process.exit(1);
}
console.log("[update-e2e] all checks passed");
