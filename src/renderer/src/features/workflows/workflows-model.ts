// Display mapping for dynamic workflow runs: status dots/labels and the
// done/total count shown in the run list.
import type { MessageKey } from "../../../../shared/i18n/index.ts";
import type {
  WorkflowAgentStatus,
  WorkflowAgentView,
  WorkflowHistoryEntry,
  WorkflowRunStatus,
  WorkflowRunView,
} from "../../../../shared/workflows.ts";
import type { Step, ToolStep, Turn, TurnUser } from "../conversation/model.ts";

export type WorkflowDotStatus = "running" | "failed" | "aborted" | "completed";

const RUN_STATUS_KEY: Record<WorkflowRunStatus, MessageKey> = {
  pending: "workflows.statusPending",
  running: "workflows.statusRunning",
  paused: "workflows.statusPaused",
  completed: "workflows.statusCompleted",
  failed: "workflows.statusFailed",
  aborted: "workflows.statusAborted",
};

const AGENT_STATUS_KEY: Record<WorkflowAgentStatus, MessageKey> = {
  queued: "workflows.agentQueued",
  running: "workflows.agentRunning",
  done: "workflows.agentDone",
  error: "workflows.agentError",
  skipped: "workflows.agentSkipped",
};

export const runStatusKey = (status: WorkflowRunStatus): MessageKey => RUN_STATUS_KEY[status];
export const agentStatusKey = (status: WorkflowAgentStatus): MessageKey => AGENT_STATUS_KEY[status];

const THINKING_LEVEL_KEY: Readonly<Record<string, MessageKey>> = {
  auto: "thinking.auto",
  off: "thinking.off",
  minimal: "thinking.minimal",
  low: "thinking.low",
  medium: "thinking.medium",
  high: "thinking.high",
  xhigh: "thinking.xhigh",
  max: "thinking.max",
};

/** i18n key for a workflow thinking level; null for unknown values (caller shows the raw level). */
export function workflowThinkingKey(level: string | null | undefined): MessageKey | null {
  return level === null || level === undefined ? null : (THINKING_LEVEL_KEY[level] ?? null);
}

export function runDotStatus(status: WorkflowRunStatus): WorkflowDotStatus {
  if (status === "running" || status === "pending") return "running";
  if (status === "failed") return "failed";
  if (status === "aborted") return "aborted";
  return "completed";
}

export function agentDotStatus(status: WorkflowAgentStatus): WorkflowDotStatus {
  if (status === "running" || status === "queued") return "running";
  if (status === "error") return "failed";
  if (status === "skipped") return "aborted";
  return "completed";
}

export function runCounts(run: WorkflowRunView): { done: number; total: number; running: number } {
  let done = 0;
  let running = 0;
  for (const agent of run.agents) {
    if (agent.status === "done") done += 1;
    else if (agent.status === "running") running += 1;
  }
  return { done, total: run.agents.length, running };
}

export function runActive(run: WorkflowRunView): boolean {
  return run.owned !== false && (run.status === "running" || run.status === "pending");
}

interface HistoryItem {
  key: string;
  entry: WorkflowHistoryEntry;
}

/** Tool arguments: structured when the plugin sent them, else the JSON envelope old records used. */
function toolArgs(entry: WorkflowHistoryEntry): unknown {
  if (entry.arguments !== undefined && entry.arguments !== null) return entry.arguments;
  if (entry.text !== "") {
    try {
      return JSON.parse(entry.text);
    } catch {
      // write calls carry the file body, not JSON; fall through to the path.
    }
  }
  return entry.path === null ? null : { path: entry.path };
}

/** Rebuild the shape ProcessDetails already understands (`{ content, details }`) from one result entry. */
function toolResult(entry: WorkflowHistoryEntry): unknown {
  const details: Record<string, unknown> = { ...entry.details };
  if (entry.diff !== null) details["diff"] = entry.diff;
  if (entry.path !== null && details["filePath"] === undefined) details["filePath"] = entry.path;
  return { content: [{ type: "text", text: entry.text }], details };
}

function toolStep(
  call: WorkflowHistoryEntry,
  result: WorkflowHistoryEntry | null,
  key: string,
  live: boolean,
): ToolStep {
  const failed = result !== null && (result.isError || result.kind === "error");
  return {
    kind: "tool",
    key,
    name: call.toolName ?? result?.toolName ?? "tool",
    intent: null,
    args: toolArgs(call),
    status: result === null ? (live ? "running" : "done") : failed ? "error" : "done",
    output: result?.text ?? null,
    result: result === null ? undefined : toolResult(result),
  };
}

/** A result whose call fell outside the compacted budget: still worth showing as its own row. */
function orphanResult(entry: WorkflowHistoryEntry, key: string): ToolStep {
  return {
    kind: "tool",
    key,
    name: entry.toolName ?? "tool",
    intent: null,
    args: entry.path === null ? null : { path: entry.path },
    status: entry.isError || entry.kind === "error" ? "error" : "done",
    output: entry.text,
    result: toolResult(entry),
  };
}

/** A standalone error (assistant failure) reuses the tool row so the failure styling comes for free. */
function errorStep(entry: WorkflowHistoryEntry, key: string): ToolStep {
  return {
    kind: "tool",
    key,
    name: entry.toolName ?? "error",
    intent: null,
    args: null,
    status: "error",
    output: entry.text,
    result: undefined,
  };
}

function buildSteps(items: readonly HistoryItem[], live: boolean, answerKey: string | null): Step[] {
  const resultsById = new Map<string, HistoryItem>();
  const resultsByName = new Map<string, HistoryItem[]>();
  for (const item of items) {
    const { entry } = item;
    if (entry.role !== "tool" || (entry.kind !== "toolResult" && entry.kind !== "error")) continue;
    const id = entry.toolCallId ?? null;
    if (id !== null) {
      resultsById.set(id, item);
      continue;
    }
    const name = entry.toolName ?? "";
    const queue = resultsByName.get(name);
    if (queue === undefined) resultsByName.set(name, [item]);
    else queue.push(item);
  }

  const consumed = new Set<string>();
  const steps: Step[] = [];
  for (const item of items) {
    const { entry } = item;
    if (entry.kind === "thinking") {
      if (entry.text.trim() !== "") steps.push({ kind: "thinking", key: item.key, text: entry.text });
      continue;
    }
    if (entry.kind === "toolCall") {
      const id = entry.toolCallId ?? null;
      let result = id === null ? null : (resultsById.get(id) ?? null);
      if (result === null && id === null) {
        // Old records have no call id: pair the next unconsumed result with the same tool name.
        for (const candidate of resultsByName.get(entry.toolName ?? "") ?? []) {
          if (consumed.has(candidate.key)) continue;
          result = candidate;
          break;
        }
      }
      if (result !== null) consumed.add(result.key);
      steps.push(toolStep(entry, result?.entry ?? null, item.key, live));
      continue;
    }
    if (entry.role === "tool" && (entry.kind === "toolResult" || entry.kind === "error")) {
      if (!consumed.has(item.key)) {
        consumed.add(item.key);
        steps.push(orphanResult(entry, item.key));
      }
      continue;
    }
    if (entry.kind === "error") {
      steps.push(errorStep(entry, item.key));
      continue;
    }
    if (entry.kind === "text" && entry.role === "assistant" && item.key !== answerKey && entry.text.trim() !== "") {
      steps.push({ kind: "narration", key: item.key, text: entry.text.trim() });
    }
  }
  return steps;
}

interface TurnGroup {
  key: string;
  user: TurnUser | null;
  items: HistoryItem[];
}

/**
 * Workflow subagent history → the shared main-chat turn shape. The prompt opens
 * the first turn unless history[0] already repeats it (the plugin stores the
 * user message too). Thinking/tool calls/results become steps; the last
 * assistant text is the answer, with resultPreview as the fallback on runs
 * whose final text never made it into the compacted history.
 */
export function buildWorkflowTurns(agent: WorkflowAgentView): Turn[] {
  const prompt = agent.prompt.trim();
  const first = agent.history[0];
  const promptIsFirst =
    prompt !== "" &&
    first !== undefined &&
    first.role === "user" &&
    first.kind === "text" &&
    first.text.trim() === prompt;

  const groups: TurnGroup[] = [];
  let current: TurnGroup | null = null;
  const open = (key: string, user: TurnUser | null): TurnGroup => {
    current = { key, user, items: [] };
    groups.push(current);
    return current;
  };
  if (prompt !== "") open("wf:prompt", { kind: "user", text: agent.prompt });

  agent.history.forEach((entry, index) => {
    if (index === 0 && promptIsFirst) return;
    if (entry.role === "user" && entry.kind === "text") {
      open(`wf:${index}`, { kind: "user", text: entry.text });
      return;
    }
    const group = current ?? open("wf:start", null);
    group.items.push({ key: `wf:${index}`, entry });
  });

  return groups.map((group, index) => {
    const answerEntry = group.items.findLast(
      (item) => item.entry.role === "assistant" && item.entry.kind === "text" && item.entry.text.trim() !== "",
    );
    let answer = answerEntry?.entry.text.trim() ?? null;
    if (answer === null && index === groups.length - 1) {
      const preview = agent.resultPreview?.trim() ?? "";
      if (preview !== "") answer = preview;
    }
    return {
      key: group.key,
      user: group.user,
      steps: buildSteps(group.items, agent.status === "running", answerEntry?.key ?? null),
      answer,
    };
  });
}
