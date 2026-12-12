// /context 的分类在界面上的六类视图：omp 的明细类别（systemPrompt / systemTools / messages ...）合并成
// 系统提示词、系统工具、记忆文件、技能、消息、自定义 agents 六类；明细里不再单独列出被合并的子类别。
// 概览横条、列表和详情面板用同一套 key，颜色也按这套 key 取（composer.css）。
import type { ContextDetailCategory, ContextReportRow } from "../../../../shared/ipc.ts";

/** 六类的固定顺序；没有内容的类别也保留一行 0 token，分类和设计稿一致。 */
const CONTEXT_GROUPS = [
  { key: "systemPrompt", label: "System prompt" },
  { key: "systemTools", label: "System tools" },
  { key: "memoryFiles", label: "Memory files" },
  { key: "skills", label: "Skills" },
  { key: "messages", label: "Messages" },
  { key: "customAgents", label: "Custom agents" },
] as const;

export type ContextGroupKey = (typeof CONTEXT_GROUPS)[number]["key"];
const GROUP_KEYS = new Set<string>(CONTEXT_GROUPS.map((group) => group.key));
export const isContextGroupKey = (key: string): key is ContextGroupKey => GROUP_KEYS.has(key);

/** omp 19.x 在 toolOutput / toolCalls 聚合行后列出的每个工具分项；只用于拆解，不单独展示。 */
export function isContextBreakdownKey(key: string): boolean {
  const normalized = key.replace(/%2f/gi, "/");
  return normalized.startsWith("toolOutput/") || normalized.startsWith("toolCalls/");
}

/** omp 的明细类别 -> 六类视图的 key；不是六类（未来的类别）返回 null。 */
export function contextGroupOf(key: string): ContextGroupKey | null {
  return GROUP_OF[key] ?? (isContextGroupKey(key) ? key : null);
}

/** omp 的明细类别 -> 六类视图的 key；systemContext 是额外的系统提示词块，并进系统提示词。
 * 18.13 的列表把工具 / 消息拆成 builtInTools、customTools、userMessages 等，这里并回系统工具和消息。 */
const GROUP_OF: Readonly<Record<string, ContextGroupKey>> = {
  systemPrompt: "systemPrompt",
  systemContext: "systemPrompt",
  systemTools: "systemTools",
  builtInTools: "systemTools",
  customTools: "systemTools",
  instructionFiles: "memoryFiles",
  skills: "skills",
  messages: "messages",
  userMessages: "messages",
  assistantMessages: "messages",
  assistantThinking: "messages",
  toolCalls: "messages",
  toolOutput: "messages",
  customAgents: "customAgents",
};

/**
 * 概览行合并成六类视图；六类按固定顺序，其余（free / buffer / 未来类别）按 omp 的顺序跟在后面。
 * `includeEmpty` 为 false 时只保留 omp 实际给出的类别（新任务草稿没有会话，不补六行 0）。
 */
export function groupContextRows(rows: readonly ContextReportRow[], includeEmpty = true): ContextReportRow[] {
  const byKey = new Map<string, ContextReportRow>();
  for (const row of rows) {
    if (isContextBreakdownKey(row.key)) continue;
    const key = GROUP_OF[row.key] ?? row.key;
    const existing = byKey.get(key);
    if (existing !== undefined) {
      existing.tokens += row.tokens;
      continue;
    }
    byKey.set(key, { ...row, key });
  }
  const grouped = includeEmpty
    ? CONTEXT_GROUPS.map((group) => byKey.get(group.key) ?? { key: group.key, label: group.label, tokens: 0 })
    : [];
  for (const row of byKey.values()) {
    if (!includeEmpty || !isContextGroupKey(row.key)) grouped.push(row);
  }
  return grouped;
}

/** 详情里同一类的条目合并到六类视图；token 相加，条目按 omp 的顺序拼接。 */
export function groupContextDetail(categories: readonly ContextDetailCategory[]): ContextDetailCategory[] {
  const grouped: ContextDetailCategory[] = [];
  const byKey = new Map<string, ContextDetailCategory>();
  for (const category of categories) {
    if (isContextBreakdownKey(category.key)) continue;
    const key = GROUP_OF[category.key] ?? category.key;
    const existing = byKey.get(key);
    if (existing !== undefined) {
      existing.tokens += category.tokens;
      existing.entries.push(...category.entries);
      continue;
    }
    const next = { ...category, key, entries: [...category.entries] };
    byKey.set(key, next);
    grouped.push(next);
  }
  return grouped;
}
