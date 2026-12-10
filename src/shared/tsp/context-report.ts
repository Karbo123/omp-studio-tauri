// omp 的 `/context` 报告（点输入框上的上下文 meter：`actions.click` = `status.context`）。layer 里一个 modal 弹窗，
// overlay role `omp.overlay.report`，正文 `omp.context`，底栏一个 `omp.btn`（Close），`actions.click` 是关闭动作。
// 每类一行的写法 omp 改过一次，两种都认（PATH 上的 omp 版本不由 studio 定）：
// - omp 18.12.6（fixtures/tsp/context-report.jsonl）：`omp.context.cats` 下每类一行 role `omp.context.cat`，节点 id 末段是
//   类别 id（systemPrompt / systemTools / systemContext / skills / messages），之后是 `omp.context.cat.free`、有预留时
//   `omp.context.cat.buffer`；title `<名称> · <token 数，en-US 千分位> tokens` 是精确值。
// - omp 18.13.2（fixtures/tsp/context-report-18.13.jsonl）：一个 id 以 `/categories` 结尾的 `list`，每类一个 `item`，id 末段是
//   连字符写法的类别 id（system-prompt / skills / built-in-tools / custom-tools / user-messages / assistant-messages /
//   assistant-thinking / tool-calls / tool-output），最后 `buffer`、`free`；label 第二段是名称，value 是 `3.1K · 0.3%`
//   （omp 自己也只显示这个缩写）。已用取 `omp.context.used` 的第一段（`8.2K`），不是各类缩写之和。
// role 和 id 是 omp 自己的命名，不在 TSP 规范里：omp 改名这条规则就失效，所以判断集中在这里。
import type { ContextDetailEntry, ContextReport, ContextReportRow } from "../ipc.ts";
import { isRecord } from "../type-guards.ts";
import { parseTokenCount } from "./composer-state.ts";
import { findNode, liveSurfaces, nodeRole, type DocNode, type DocSurface, type TspDocument } from "./document.ts";

export const ACTION_CONTEXT_REPORT = "status.context";
const REPORT_ROLE = "omp.overlay.report";
const CONTEXT_ROLE = "omp.context";
const CATS_ROLE = "omp.context.cats";
const ROW_ROLE = "omp.context.cat";
const USED_ROLE = "omp.context.used";
const CATEGORIES_SUFFIX = "/categories";
const BUTTON_ROLE = "omp.btn";
const NON_CATEGORY = new Set(["free", "buffer"]);
const ROW_TITLE = /^(.+) · ([\d,]+) tokens$/;

export interface OmpContextReport {
  sf: string;
  /** 底栏 Close 按钮（`action` 事件的 id / act）；没有为 null。 */
  close: { id: string; act: string } | null;
  report: ContextReport;
  /** 概览里分类列表的节点和每类 item 的 key(和 report.rows 同序);omp 18.12 的旧报告没有列表为 null。 */
  overview: { id: string; items: string[] } | null;
}

/** 文档里 omp 的 /context 报告；没打开、行还没画全（没有剩余空间那一行）时为 null。 */
export function findContextReport(doc: TspDocument): OmpContextReport | null {
  for (const surface of liveSurfaces(doc)) {
    if (!surface.nodes.has("layer")) continue;
    const overlay = findNode(surface, (node) => node.k === "overlay" && nodeRole(node) === REPORT_ROLE, "layer");
    if (!overlay) continue;
    const body = findNode(surface, (node) => nodeRole(node) === CONTEXT_ROLE, overlay.id);
    if (!body) continue;
    const parsed = catRows(surface, body) ?? listRows(surface, body);
    if (!parsed?.rows.some((row) => row.key === "free")) continue;
    const { rows } = parsed;
    const used = parsed.used ?? rows.reduce((sum, row) => (NON_CATEGORY.has(row.key) ? sum : sum + row.tokens), 0);
    const total = used + rows.reduce((sum, row) => (NON_CATEGORY.has(row.key) ? sum + row.tokens : sum), 0);
    const button = findNode(surface, (node) => nodeRole(node) === BUTTON_ROLE, overlay.id);
    const actions = button?.p["actions"];
    const act = isRecord(actions) && typeof actions["click"] === "string" ? actions["click"] : null;
    return {
      sf: surface.id,
      close: button && act !== null ? { id: button.id, act } : null,
      report: { rows, used, window: total > used ? total : null },
      overview: parsed.overview,
    };
  }
  return null;
}

interface ParsedRows {
  rows: ContextReportRow[];
  /** omp 写出来的已用；没有时按类别相加。 */
  used: number | null;
  /** 分类列表节点和每类 item 的 key（和 rows 同序）。 */
  overview: { id: string; items: string[] } | null;
}

/** omp 18.12：`omp.context.cats` 下的行，title 里是精确的 token 数。 */
function catRows(surface: DocSurface, body: DocNode): ParsedRows | null {
  const cats = findNode(surface, (node) => nodeRole(node) === CATS_ROLE, body.id);
  if (!cats) return null;
  const rows: ContextReportRow[] = [];
  const items: string[] = [];
  for (const id of cats.c) {
    const node = surface.nodes.get(id);
    const role = node ? nodeRole(node) : null;
    if (!node || (role !== ROW_ROLE && !role?.startsWith(`${ROW_ROLE}.`))) continue;
    const match = typeof node.p["title"] === "string" ? ROW_TITLE.exec(node.p["title"]) : null;
    if (!match) continue;
    rows.push({ key: lastSegment(node.id), label: match[1]!, tokens: Number(match[2]!.replaceAll(",", "")) });
    items.push(lastSegment(node.id));
  }
  return { rows, used: null, overview: { id: cats.id, items } };
}

/** omp 18.13：`…/categories` 列表的 item，value 是 `3.1K · 0.3%` 这样的缩写。 */
function listRows(surface: DocSurface, body: DocNode): ParsedRows | null {
  const list = findNode(surface, (node) => node.k === "list" && node.id.endsWith(CATEGORIES_SUFFIX), body.id);
  if (!list) return null;
  const rows: ContextReportRow[] = [];
  const items: string[] = [];
  for (const id of list.c) {
    const node = surface.nodes.get(id);
    if (node?.k !== "item") continue;
    // label 是 [色块 `■ `, 名称]。
    const spans = node.p["label"];
    const label = spansText(Array.isArray(spans) && spans.length > 1 ? spans.slice(1) : spans).trim();
    const tokens = parseTokenCount(spansText(node.p["value"]).split(" · ")[0] ?? "");
    if (label === "" || tokens === null) continue;
    rows.push({ key: camelCase(lastSegment(node.id)), label, tokens });
    items.push(lastSegment(node.id));
  }
  const usedNode = findNode(surface, (node) => nodeRole(node) === USED_ROLE, body.id);
  const usedSpans = usedNode?.p["spans"];
  const first = Array.isArray(usedSpans) && isRecord(usedSpans[0]) ? usedSpans[0]["t"] : undefined;
  return { rows, used: typeof first === "string" ? parseTokenCount(first) : null, overview: { id: list.id, items } };
}

/** `text` 的 spans（或直接是字符串）连成纯文字。 */
function spansText(value: unknown): string {
  if (typeof value === "string") return value;
  if (!Array.isArray(value)) return "";
  return value.map((span) => (isRecord(span) && typeof span["t"] === "string" ? span["t"] : "")).join("");
}

function lastSegment(id: string): string {
  return id.slice(id.lastIndexOf("/") + 1);
}

/** omp 18.13 的连字符 id 换成 18.12 的写法（`built-in-tools` -> `builtInTools`），界面按同一套 key 起名、上色。 */
function camelCase(id: string): string {
  return id.replace(/-([a-z])/g, (_, letter: string) => letter.toUpperCase());
}

/** omp 的 /context 选择器当前停在某一类 / 某一条时的内容。 */
export interface OmpContextCategoryView {
  sf: string;
  entries: OmpContextEntry[];
  /** 返回概览的按钮；不在分类 / 条目视图时为 null。 */
  back: { id: string; act: string } | null;
  close: { id: string; act: string } | null;
}

/** 分类视图里的一条：预览之外还带着"打开这一条"的动作（omp 给整行挂的 dblclick = `open-entry`）。 */
export interface OmpContextEntry extends ContextDetailEntry {
  open?: { id: string; act: string };
}

/** /context 查看器还开着（概览、分类、单条都算）。 */
export function hasContextViewer(doc: TspDocument): boolean {
  return contextViewer(doc) !== null;
}

/** 文档里的 /context 查看器根（概览、分类、单条三种状态都有）。 */
function contextViewer(
  doc: TspDocument,
): { sf: string; root: DocNode; close: { id: string; act: string } | null } | null {
  for (const surface of liveSurfaces(doc)) {
    if (!surface.nodes.has("layer")) continue;
    const root = findNode(surface, (node) => nodeRole(node) === CONTEXT_ROLE, "layer");
    if (root) return { sf: surface.id, root, close: buttonAction(surface, root, "close") };
  }
  return null;
}

/**
 * omp 的 /context 当前分类 / 单条视图里的条目：分类视图读 `…/entries` 列表里的 `col`（head + preview）；
 * 一类只有一条时 omp 直接打开单条，读根下的文字。概览 / 没打开时为 null。
 */
export function findContextCategory(doc: TspDocument): OmpContextCategoryView | null {
  const viewer = contextViewer(doc);
  if (!viewer) return null;
  const surface = doc.surfaces.get(viewer.sf);
  if (!surface) return null;
  const list = findNode(surface, (node) => node.k === "list" && node.id.endsWith("/entries"), viewer.root.id);
  if (list) {
    const entries: OmpContextEntry[] = [];
    // 分类列表在 omp 19 里是 `entries` -> `content` 行 -> `list` 列 -> 每条一个 col；
    // 直接子节点只有包装层，所以遍历整棵子树，只挑有 head / preview 的 col。
    for (const node of descendants(surface, list)) {
      if (node.k !== "col") continue;
      const texts = node.c
        .map((child) => surface.nodes.get(child))
        .filter((child): child is DocNode => child?.k === "text");
      const head = texts.find((text) => text.id.endsWith("/head"));
      const preview = texts.find((text) => text.id.endsWith("/preview"));
      if (!head && !preview) continue;
      const hint = texts.find((text) => text.id.endsWith("/hint"));
      const label = head ? entryLabel(nodeText(head)) : "";
      const body = preview
        ? cleanEntryText(nodeText(preview))
        : texts
            .filter((text) => text !== head && text !== hint)
            .map((text) => cleanEntryText(nodeText(text)))
            .join("\n");
      // 整行挂着 dblclick = open-entry：能打开就记下来，预览被终端高度截断时由主进程读全文。
      const actions = node.p["actions"];
      const openAct = isRecord(actions) && typeof actions["dblclick"] === "string" ? actions["dblclick"] : null;
      const open = openAct === null ? undefined : { id: node.id, act: openAct };
      // 正文为空但有标题 / 能打开：不再整条丢掉，先给标题，正文由 open-entry 补。
      if (body === "" && open === undefined && head === undefined) continue;
      const truncated =
        (hint !== undefined && /more|view content/i.test(nodeText(hint))) || (body === "" && open !== undefined);
      entries.push({
        label: label || "Content",
        text: body === "" && head !== undefined ? nodeText(head) : body,
        ...(truncated ? { truncated: true } : {}),
        ...(open === undefined ? {} : { open }),
      });
    }
    return {
      sf: viewer.sf,
      entries,
      back: buttonAction(surface, viewer.root, "back"),
      close: buttonAction(surface, viewer.root, "close"),
    };
  }
  // 一类只有一条：omp 直接进入单条视图，没有 entries 列表。
  const back = buttonAction(surface, viewer.root, "back");
  if (!back) return null;
  const texts = descendants(surface, viewer.root)
    .filter((node) => node.k === "text")
    .map((node) => nodeText(node).trim())
    .filter((text) => text !== "");
  if (texts.length === 0) return null;
  return {
    sf: viewer.sf,
    entries: [{ label: entryLabel(texts[0]!), text: texts.slice(1).join("\n\n") }],
    back,
    close: buttonAction(surface, viewer.root, "close"),
  };
}

/**
 * omp 的 /context 单条视图（分类里的一条被 `open-entry` 打开后）：`entry-<id>` 那个 col 下的全部文字。
 * 条目预览在终端里被高度截断时，主进程靠它读到全文；不在单条视图时为 null。
 */
export function findContextEntry(doc: TspDocument): OmpContextEntryView | null {
  const viewer = contextViewer(doc);
  if (!viewer) return null;
  const surface = doc.surfaces.get(viewer.sf);
  if (!surface) return null;
  const entry = descendants(surface, viewer.root).find(
    (node) => node.k === "col" && (node.id.startsWith("entry-") || node.id.includes("/entry-")),
  );
  if (!entry) return null;
  const lines: string[] = [];
  const visit = (id: string) => {
    const node = surface.nodes.get(id);
    if (!node) return;
    if (node.k === "text") {
      const text = nodeText(node).replace(/^ {2}/gm, "");
      if (text.trim() !== "") lines.push(text);
      return;
    }
    // 按钮文案（Back / Close / Copy）不算条目正文。
    if (node.k === "button" || nodeRole(node) === BUTTON_ROLE) return;
    for (const child of node.c) visit(child);
  };
  for (const child of entry.c) visit(child);
  const text = lines.join("\n").trim();
  if (text === "") return null;
  return {
    sf: viewer.sf,
    label: entryLabel(lines[0] ?? ""),
    text,
    back: buttonAction(surface, viewer.root, "back"),
    close: buttonAction(surface, viewer.root, "close"),
  };
}

/** 单条视图读到的全文（`findContextEntry` 的结果）。 */
export interface OmpContextEntryView {
  sf: string;
  label: string;
  text: string;
  /** 回分类视图的按钮；不在单条视图时为 null。 */
  back: { id: string; act: string } | null;
  close: { id: string; act: string } | null;
}

function descendants(surface: DocSurface, root: DocNode): DocNode[] {
  const out: DocNode[] = [];
  const visit = (id: string) => {
    const node = surface.nodes.get(id);
    if (!node) return;
    out.push(node);
    for (const child of node.c) visit(child);
  };
  for (const child of root.c) visit(child);
  return out;
}

function buttonAction(surface: DocSurface, root: DocNode, label: "back" | "close"): { id: string; act: string } | null {
  const node = findNode(
    surface,
    (candidate) =>
      nodeRole(candidate) === BUTTON_ROLE &&
      (nodeText(candidate).trim().toLowerCase() === label ||
        (isRecord(candidate.p["actions"]) && candidate.p["actions"]["click"] === label)),
    root.id,
  );
  if (!node) return null;
  const actions = node.p["actions"];
  const act = isRecord(actions) && typeof actions["click"] === "string" ? actions["click"] : null;
  return act === null ? null : { id: node.id, act };
}

function nodeText(node: DocNode): string {
  const spans = node.p["spans"];
  if (Array.isArray(spans)) return spansText(spans);
  return typeof node.p["text"] === "string" ? node.p["text"] : "";
}

/** `[System Block 1] 3,623 tokens` / `[X] 1 token` → 方括号里的名称；别的标题原样。 */
function entryLabel(text: string): string {
  const match = /^\[(.+?)\]\s+[\d,]+ tokens?$/.exec(text.trim());
  return match?.[1] ?? text.trim();
}

/** omp 的条目预览缩进两格：去掉每行开头的两个空格，保留换行。 */
function cleanEntryText(text: string): string {
  return text.replace(/^ {2}/gm, "").trim();
}
