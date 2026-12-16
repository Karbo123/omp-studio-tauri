// 后台任务收据（omp.fleet.receipt）的纯逻辑：分清是后台命令还是子代理、动作该映射成什么 Studio 操作、
// 以及从对话里找到某条后台命令原来的工具卡与命令文本。
// Studio 不声明 omp 的 `tray` 特性（见 docs/architecture/tsp-real-omp-probes.md），所以收据上的
// `tray.open` / `tray.thread` / `tray.retry` 不能原样交给 omp；这里提供本地可做的映射。
import type { MessageKey } from "../../../../shared/i18n/index.ts";
import { plainText, treeNodes, type DocNode, type DocSurface } from "../../../../shared/tsp/document.ts";

export type ReceiptKind = "job" | "agent" | "other";
export type ReceiptActionRole = "show-job" | "show-agent" | "retry-job" | "retry-agent" | "other";

const JOB_THREAD_PREFIXES = ["tray.thread=", "fleet.thread="] as const;
const AGENT_OPEN_PREFIXES = ["tray.open=", "fleet.open="] as const;
const RETRY_PREFIXES = ["tray.retry=", "fleet.retry="] as const;

function hasPrefix(click: string, prefixes: readonly string[]): boolean {
  return prefixes.some((prefix) => click.startsWith(prefix));
}

/** 由收据动作判断它描述的是后台命令还是子代理：job 的 Show 是 tray.thread=，agent 的 Show 是 tray.open=。 */
export function receiptKindFromActionClicks(clicks: readonly string[]): ReceiptKind {
  let agent = false;
  for (const click of clicks) {
    if (hasPrefix(click, JOB_THREAD_PREFIXES)) return "job";
    if (hasPrefix(click, AGENT_OPEN_PREFIXES)) agent = true;
  }
  return agent ? "agent" : "other";
}

/** 收据按钮的语义；`show-job` 由 Studio 在文档里定位原工具卡，`show-agent` 打开右栏子代理面板。 */
export function receiptActionRole(click: string, kind: ReceiptKind): ReceiptActionRole {
  if (hasPrefix(click, JOB_THREAD_PREFIXES)) return "show-job";
  if (hasPrefix(click, AGENT_OPEN_PREFIXES)) return "show-agent";
  if (hasPrefix(click, RETRY_PREFIXES)) return kind === "agent" ? "retry-agent" : "retry-job";
  return "other";
}

export function receiptActionRef(click: string): string | null {
  for (const prefix of [...JOB_THREAD_PREFIXES, ...AGENT_OPEN_PREFIXES, ...RETRY_PREFIXES]) {
    if (!click.startsWith(prefix)) continue;
    const ref = click.slice(prefix.length);
    return ref === "" ? null : ref;
  }
  return null;
}

export function receiptKindLabelKey(kind: ReceiptKind): MessageKey {
  if (kind === "job") return "tsp.receiptKindJob";
  if (kind === "agent") return "tsp.receiptKindAgent";
  return "tsp.receiptKind";
}

export function receiptKindTitleKey(kind: ReceiptKind): MessageKey {
  if (kind === "job") return "tsp.receiptKindTitleJob";
  if (kind === "agent") return "tsp.receiptKindTitleAgent";
  return "tsp.receiptKindTitle";
}

export interface ReceiptActionCopy {
  readonly labelKey: MessageKey;
  readonly titleKey: MessageKey;
}

/**
 * 动作的 Studio 文案；返回 null 的语义没有可做的本地动作，不渲染成死按钮。
 * 失败子代理的 `tray.retry` 需要 omp tray 会话，Studio 无法调用，等有可用入口前不显示。
 */
export function receiptActionCopy(role: ReceiptActionRole): ReceiptActionCopy | null {
  switch (role) {
    case "show-job":
      return { labelKey: "tsp.receiptShowJob", titleKey: "tsp.receiptShowJobTitle" };
    case "show-agent":
      return { labelKey: "tsp.receiptShowAgent", titleKey: "tsp.receiptShowAgentTitle" };
    case "retry-job":
      return { labelKey: "tsp.receiptRetryJob", titleKey: "tsp.receiptRetryJobTitle" };
    case "retry-agent":
    case "other":
      return null;
  }
}

/** 说明行前缀：后台命令是「用途」（omp 给的是 bash intent），子代理是「结果」。 */
export function receiptLineLabelKey(kind: ReceiptKind): MessageKey | null {
  if (kind === "job") return "tsp.receiptJobPurpose";
  if (kind === "agent") return "tsp.receiptAgentResult";
  return null;
}

const DURATION_PART = /^\d+(?:\.\d+)?(?:ms|s|m|h)(?:\s*\d+(?:\.\d+)?(?:ms|s|m|h))*$/;

/** 收据头里的 omp 元信息（`14.8s · exit 1`）按界面语言改写时间与退出码。 */
export function receiptMetaText(meta: string, t: (key: MessageKey, params?: Record<string, string>) => string): string {
  return meta
    .split(" · ")
    .map((part) => {
      const exit = /^exit (\d+)$/.exec(part);
      if (exit) return t("tsp.receiptExitCode", { code: exit[1] ?? "" });
      if (DURATION_PART.test(part)) return t("tsp.receiptDuration", { time: part });
      return part;
    })
    .join(" · ");
}

function mentionsJobRef(text: string, ref: string): boolean {
  const needle = `Job ${ref}`;
  let from = 0;
  while (true) {
    const at = text.indexOf(needle, from);
    if (at < 0) return false;
    const after = text[at + needle.length] ?? "";
    if (after === "" || !/[A-Za-z0-9_-]/.test(after)) return true;
    from = at + needle.length;
  }
}

function subtreeMentionsJob(surface: DocSurface, node: DocNode, ref: string): boolean {
  if (node.k === "text" && mentionsJobRef(plainText(node), ref)) return true;
  for (const id of node.c) {
    const child = surface.nodes.get(id);
    if (child !== undefined && subtreeMentionsJob(surface, child, ref)) return true;
  }
  return false;
}

export interface JobCardLookup {
  /** 收据说明行（后台命令的用途 / intent）；超时失败的作业卡片已经不再带 `Job <id>` facts，用它回退定位。 */
  readonly summary?: string;
  /** 收据节点 id：回退时只找它之前的工具卡，避免匹配到后来同用途的调用。 */
  readonly nodeId?: string;
}

function collapseSpaces(text: string): string {
  return text.replace(/\s+/g, " ").trim();
}

function sameReceiptLine(candidate: string, summary: string): boolean {
  const a = collapseSpaces(candidate);
  const b = collapseSpaces(summary);
  if (a === "" || b === "") return false;
  if (a === b) return true;
  if (a.endsWith("…")) return b.startsWith(a.slice(0, -1));
  return b.endsWith("…") && a.startsWith(b.slice(0, -1));
}

function toolMatchesSummary(node: DocNode, summary: string): boolean {
  const candidates = [node.p.intent, node.p.target];
  for (const candidate of candidates) {
    if (typeof candidate !== "string") continue;
    if (sameReceiptLine(candidate, summary)) return true;
  }
  return false;
}

/**
 * 对话里启动后台作业 `ref` 的原工具卡：
 * 优先按 `omp.run.facts` 里的 `Job <ref>`；拿不到时（超时失败的命令卡片已把 facts 换成 Timed out）
 * 按收据说明行匹配收据之前的工具卡用途。
 */
export function jobToolCardId(surface: DocSurface, ref: string, lookup: JobCardLookup = {}): string | null {
  if (ref === "") return null;
  for (const node of treeNodes(surface, "main")) {
    if (node.k !== "tool") continue;
    if (subtreeMentionsJob(surface, node, ref)) return node.id;
  }
  const summary = collapseSpaces(lookup.summary ?? "");
  if (summary === "") return null;
  let matched: string | null = null;
  for (const node of treeNodes(surface, "main")) {
    if (lookup.nodeId !== undefined && node.id === lookup.nodeId) return matched;
    if (node.k === "tool" && toolMatchesSummary(node, summary)) matched = node.id;
  }
  return matched;
}

function usefulCommand(value: unknown): string | null {
  if (typeof value !== "string") return null;
  const text = value.trim();
  return text === "" || text === "…" ? null : text;
}

/** 从后台作业的工具卡里读原命令：优先命令代码块，再退到卡片参数。 */
export function jobCommandFromCard(surface: DocSurface, cardId: string): string | null {
  const card = surface.nodes.get(cardId);
  if (card === undefined) return null;
  for (const node of treeNodes(surface, cardId)) {
    if (node.id === cardId) continue;
    const role = node.p.role;
    if (typeof role !== "string" || !role.endsWith(".command")) continue;
    const command = usefulCommand(plainText(node));
    if (command !== null) return command;
  }
  const command = usefulCommand(card.p.command);
  if (command !== null) return command;
  if (card.p.targetKind === "command") return usefulCommand(card.p.target);
  return null;
}
