#!/usr/bin/env node
// 参考版（Electron）与 Rust 版的可重复对照。
//
// 做三件事：
// 1. 比对 src/renderer、src/shared、docs/design、fixtures 的相对路径和内容哈希（CRLF 规范化）；
// 2. 比对两份 src/shared/ipc.ts 的 invokeNames / eventNames 键集合；
// 3. 扫描 src-tauri/src 的分发字面量和事件 emit 字面量，报告 ipc.ts 里没有对应 Rust 处理的命令/事件，
//    以及 Rust 有而 ipc.ts 没有的名字。
//
// 输出 test/parity/audit.json（生成物，已 gitignore）；存在未批准差异时退出码 1。脚本只读源码，不改工作树。
// 用法：node test/parity/audit.mjs [--write]（--write 才写审计 JSON；默认只打印摘要）
import fs from "node:fs";
import path from "node:path";
import crypto from "node:crypto";
import { fileURLToPath } from "node:url";

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");
const referenceRoot = path.resolve(
  process.env.STUDIO_REFERENCE_ROOT ?? path.join(repoRoot, "../omp-studio-reference"),
);
const outPath = path.join(repoRoot, "test/parity/audit.json");
const allowlistPath = path.join(repoRoot, "test/parity/allowlist.json");
const writeOutput = process.argv.includes("--write");

const SECTIONS = [
  { key: "renderer", ref: "src/renderer", ours: "src/renderer" },
  { key: "shared", ref: "src/shared", ours: "src/shared" },
  { key: "design", ref: "docs/design", ours: "docs/design" },
  { key: "fixtures", ref: "fixtures", ours: "fixtures" },
];

function walkFiles(root, relative = "", out = new Map()) {
  const dir = relative ? path.join(root, relative) : root;
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const next = relative ? `${relative}/${entry.name}` : entry.name;
    if (entry.isDirectory()) walkFiles(root, next, out);
    else if (entry.isFile()) out.set(next, path.join(root, next));
  }
  return out;
}

function hashFile(file) {
  const buffer = fs.readFileSync(file);
  const isText = !buffer.includes(0);
  const content = isText ? buffer.toString("utf8").replace(/\r\n/g, "\n") : buffer;
  return crypto.createHash("sha256").update(content).digest("hex");
}

function compareSection(section) {
  const refRoot = path.join(referenceRoot, section.ref);
  const ourRoot = path.join(repoRoot, section.ours);
  const result = { counts: { reference: 0, tauri: 0 }, onlyReference: [], onlyTauri: [], changed: [] };
  if (!fs.existsSync(refRoot)) {
    result.error = `reference path missing: ${section.ref}`;
    return result;
  }
  if (!fs.existsSync(ourRoot)) {
    result.error = `tauri path missing: ${section.ours}`;
    return result;
  }
  const ref = walkFiles(refRoot);
  const ours = walkFiles(ourRoot);
  result.counts = { reference: ref.size, tauri: ours.size };
  for (const [relative, file] of ref) {
    if (!ours.has(relative)) result.onlyReference.push(relative);
    else if (hashFile(file) !== hashFile(ours.get(relative))) result.changed.push(relative);
  }
  for (const relative of ours.keys()) if (!ref.has(relative)) result.onlyTauri.push(relative);
  result.onlyReference.sort();
  result.onlyTauri.sort();
  result.changed.sort();
  return result;
}

// 从 ipc.ts 里取出 `export const <key> = { ... }` 对象块的顶层键。
function exportBlock(source, key, file) {
  const marker = `export const ${key} = {`;
  const start = source.indexOf(marker);
  if (start < 0) throw new Error(`${file}: 找不到 ${marker}`);
  let depth = 0;
  const open = source.indexOf("{", start);
  for (let i = open; i < source.length; i++) {
    if (source[i] === "{") depth++;
    else if (source[i] === "}") {
      depth--;
      if (depth === 0) return source.slice(open, i + 1);
    }
  }
  throw new Error(`${file}: ${key} 对象块没有闭合`);
}

function exportKeys(source, key, file) {
  const block = exportBlock(source, key, file);
  const keys = [...block.matchAll(/^\s*([A-Za-z][A-Za-z0-9_]*)\s*:\s*true\s*,/gm)].map((m) => m[1]);
  if (!keys.length) throw new Error(`${file}: ${key} 没有解析出键`);
  return keys;
}

function readIpcNames(root) {
  const file = path.join(root, "src/shared/ipc.ts");
  const source = fs.readFileSync(file, "utf8");
  return {
    invoke: exportKeys(source, "invokeNames", file),
    event: exportKeys(source, "eventNames", file),
  };
}

function setDiff(reference, ours) {
  const ref = new Set(reference);
  const our = new Set(ours);
  return {
    counts: { reference: ref.size, tauri: our.size },
    onlyReference: [...ref].filter((name) => !our.has(name)).sort(),
    onlyTauri: [...our].filter((name) => !ref.has(name)).sort(),
  };
}

// 从 `fn dispatch(...) { ... }` 的函数体里取 match 分支的字面量。
function dispatchBody(source, startIndex) {
  let depth = 0;
  const open = source.indexOf("{", startIndex);
  for (let i = open; i < source.length; i++) {
    if (source[i] === "{") depth++;
    else if (source[i] === "}") {
      depth--;
      if (depth === 0) return source.slice(open, i + 1);
    }
  }
  return source.slice(open);
}

function collectRustCommands(rustRoot) {
  const names = new Set();
  const files = [];
  for (const [relative, file] of walkFiles(rustRoot)) {
    if (!relative.endsWith(".rs")) continue;
    const source = fs.readFileSync(file, "utf8");
    const signature = /fn dispatch\s*[(<]/.exec(source);
    if (!signature) continue;
    files.push(relative);
    const body = dispatchBody(source, signature.index);
    const arms = /^\s*"([A-Za-z][A-Za-z0-9_]*)"(?:\s*\|\s*"[A-Za-z][A-Za-z0-9_]*")*\s*=>/gm;
    for (const match of body.matchAll(arms)) names.add(match[1]);
    // `"a" | "b" => ...` 只捕获了第一个；单独收齐每个字面量。
    for (const line of body.matchAll(/^\s*((?:"[A-Za-z][A-Za-z0-9_]*"\s*\|\s*)+"[A-Za-z][A-Za-z0-9_]*")\s*=>/gm)) {
      for (const literal of line[1].matchAll(/"([A-Za-z][A-Za-z0-9_]*)"/g)) names.add(literal[1]);
    }
  }
  return { names: [...names].sort(), files };
}

function collectRustEvents(rustRoot) {
  const names = new Set();
  for (const [relative, file] of walkFiles(rustRoot)) {
    if (!relative.endsWith(".rs")) continue;
    const source = fs.readFileSync(file, "utf8");
    for (const match of source.matchAll(
      /events::emit\s*\(\s*[^,()]{0,80}?,\s*"([A-Za-z][A-Za-z0-9_]*)"/gs,
    )) {
      names.add(match[1]);
    }
    for (const match of source.matchAll(/\.emit\(\s*"studio:event:([A-Za-z][A-Za-z0-9_]*)"/g)) {
      names.add(match[1]);
    }
    if (relative.endsWith("events.rs")) {
      for (const match of source.matchAll(/\bemit\s*\(\s*app\s*,\s*"([A-Za-z][A-Za-z0-9_]*)"/g)) {
        names.add(match[1]);
      }
    }
  }
  return [...names].sort();
}

function readJson(file, fallback) {
  if (!fs.existsSync(file)) return fallback;
  try {
    return JSON.parse(fs.readFileSync(file, "utf8"));
  } catch (error) {
    throw new Error(`${file}: ${error.message}`);
  }
}

const allowlist = readJson(allowlistPath, { files: {}, invoke: {}, events: {} });

const report = {
  generatedAt: new Date().toISOString(),
  baseline: {
    tauriHead: process.env.STUDIO_TAURI_HEAD ?? null,
    referenceHead: process.env.STUDIO_REFERENCE_HEAD ?? null,
    referenceRoot: path.relative(repoRoot, referenceRoot).replaceAll("\\", "/"),
  },
  files: {},
  ipc: {},
  rust: {},
  allowlist: { approved: [], unapproved: [] },
};

let referenceNames;
let tauriNames;
try {
  referenceNames = readIpcNames(referenceRoot);
  tauriNames = readIpcNames(repoRoot);
} catch (error) {
  console.error(`[audit] ipc.ts 解析失败：${error.message}`);
  process.exit(2);
}

for (const section of SECTIONS) report.files[section.key] = compareSection(section);

report.ipc.invoke = setDiff(referenceNames.invoke, tauriNames.invoke);
report.ipc.event = setDiff(referenceNames.event, tauriNames.event);

const rustRoot = path.join(repoRoot, "src-tauri/src");
const rustCommands = collectRustCommands(rustRoot);
const rustEvents = collectRustEvents(rustRoot);
const rustCommandSet = new Set(rustCommands.names);
const rustEventSet = new Set(rustEvents);

report.rust = {
  dispatchFiles: rustCommands.files,
  commandCount: rustCommands.names.length,
  eventCount: rustEvents.length,
  commandsMissingInRust: tauriNames.invoke.filter((name) => !rustCommandSet.has(name)).sort(),
  commandsNotInIpc: rustCommands.names.filter((name) => !tauriNames.invoke.includes(name)).sort(),
  eventsMissingInRust: tauriNames.event.filter((name) => !rustEventSet.has(name)).sort(),
  eventsNotInIpc: rustEvents.filter((name) => !tauriNames.event.includes(name)).sort(),
};

// 未批准差异：allowlist 里的路径/名字视为已批准，其余全部算差异。
function judge(kind, values) {
  for (const value of values) {
    if (allowlist[kind]?.[value]) report.allowlist.approved.push({ kind, value, reason: allowlist[kind][value] });
    else report.allowlist.unapproved.push({ kind, value });
  }
}

for (const section of SECTIONS) {
  const files = report.files[section.key];
  const prefix = section.key === "renderer" || section.key === "shared" ? `${section.key}/` : "";
  judge("files", files.onlyReference.map((file) => prefix + file));
  judge("files", files.onlyTauri.map((file) => prefix + file));
  judge("files", files.changed.map((file) => prefix + file));
}
judge("invoke", report.ipc.invoke.onlyReference);
judge("invoke", report.ipc.invoke.onlyTauri);
judge("invoke", report.rust.commandsMissingInRust);
judge("invoke", report.rust.commandsNotInIpc);
judge("events", report.ipc.event.onlyReference);
judge("events", report.ipc.event.onlyTauri);
judge("events", report.rust.eventsMissingInRust);
judge("events", report.rust.eventsNotInIpc);

report.ok = report.allowlist.unapproved.length === 0;

const summary = [
  `reference: ${report.baseline.referenceRoot}${report.baseline.referenceHead ? ` @ ${report.baseline.referenceHead}` : ""}`,
  ...SECTIONS.map((section) => {
    const files = report.files[section.key];
    return `${section.key}: ref ${files.counts.reference} / tauri ${files.counts.tauri} / changed ${files.changed.length} / onlyRef ${files.onlyReference.length} / onlyTauri ${files.onlyTauri.length}`;
  }),
  `invoke: ref ${report.ipc.invoke.counts.reference} / tauri ${report.ipc.invoke.counts.tauri} / onlyRef ${report.ipc.invoke.onlyReference.length} / onlyTauri ${report.ipc.invoke.onlyTauri.length}`,
  `events: ref ${report.ipc.event.counts.reference} / tauri ${report.ipc.event.counts.tauri} / onlyRef ${report.ipc.event.onlyReference.length} / onlyTauri ${report.ipc.event.onlyTauri.length}`,
  `rust: commands ${report.rust.commandCount} / events ${report.rust.eventCount} / missing ${report.rust.commandsMissingInRust.length} / notInIpc ${report.rust.commandsNotInIpc.length} / eventsMissing ${report.rust.eventsMissingInRust.length} / eventsNotInIpc ${report.rust.eventsNotInIpc.length}`,
  `allowlist: approved ${report.allowlist.approved.length} / unapproved ${report.allowlist.unapproved.length}`,
];
console.log(summary.join("\n"));
for (const item of report.allowlist.unapproved) console.log(`[diff] ${item.kind}: ${item.value}`);

if (writeOutput) {
  fs.mkdirSync(path.dirname(outPath), { recursive: true });
  fs.writeFileSync(outPath, `${JSON.stringify(report, null, 2)}\n`);
  console.log(`[audit] wrote ${path.relative(repoRoot, outPath)}`);
}

process.exit(report.ok ? 0 : 1);
