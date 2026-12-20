// Dynamic workflow runs (omp-dynamic-workflows run records) as the renderer sees
// them. Pure data: the main process reads the on-disk records and maps them here.
import { isRecord } from "./type-guards.ts";

export type WorkflowRunStatus = "pending" | "running" | "paused" | "completed" | "failed" | "aborted";
export type WorkflowAgentStatus = "queued" | "running" | "done" | "error" | "skipped";
export type WorkflowHistoryRole = "user" | "assistant" | "tool";
export type WorkflowHistoryKind = "text" | "thinking" | "toolCall" | "toolResult" | "error";

/** One compacted transcript entry from a workflow subagent. */
export interface WorkflowHistoryEntry {
  role: WorkflowHistoryRole;
  kind: WorkflowHistoryKind;
  text: string;
  toolName: string | null;
  /** Provider/tool call id; null on old records, which pair call/result by adjacent tool name. */
  toolCallId?: string | null;
  /** Structured tool arguments (trimmed by the plugin); null on old records. */
  arguments?: Record<string, unknown> | null;
  /** Structured tool-result details (diff / filePath / exitCode / …); null on old records. */
  details?: Record<string, unknown> | null;
  path: string | null;
  diff: string | null;
  isError: boolean;
  timestamp: number | null;
}

export type WorkflowGraphNodeKind = "work" | "decision";
export type WorkflowGraphEdgeKind = "flow" | "loop";

/** Agent-centric logic graph declared by a workflow's meta.graph. */
export interface WorkflowGraphNodeView {
  id: string;
  label: string;
  kind: WorkflowGraphNodeKind;
  phase: string | null;
  /** Optional meta.graph node model / thinking defaults (shown before runtime resolves the agent). */
  model?: string | null;
  thinkingLevel?: string | null;
}

export interface WorkflowGraphEdgeView {
  id: string;
  from: string;
  to: string;
  label: string | null;
  kind: WorkflowGraphEdgeKind;
}

export interface WorkflowGraphView {
  nodes: readonly WorkflowGraphNodeView[];
  edges: readonly WorkflowGraphEdgeView[];
}

export interface WorkflowAgentView {
  id: number;
  label: string;
  phase: string | null;
  /** meta.graph node id, when the agent call declared one. */
  graphId: string | null;
  prompt: string;
  status: WorkflowAgentStatus;
  model: string | null;
  /** Effective configured thinking level for this subagent (auto / off / minimal / … / max). */
  thinkingLevel?: string | null;
  tokens: number | null;
  startedAt: string | null;
  endedAt: string | null;
  error: string | null;
  resultPreview: string | null;
  /** Live compacted transcript; absent on old records and before the first event. */
  history: readonly WorkflowHistoryEntry[];
}

export interface WorkflowRunView {
  runId: string;
  name: string;
  status: WorkflowRunStatus;
  /** 这条 run 是否归当前会话负责（祖先的终态历史为 false，只读、不占运行状态）。 */
  owned: boolean;
  phase: string | null;
  phases: readonly string[];
  /** Agent graph from meta.graph; null for legacy/undeclared workflows. */
  graph: WorkflowGraphView | null;
  agents: readonly WorkflowAgentView[];
  startedAt: string;
  updatedAt: string;
  completedAt: string | null;
  durationMs: number | null;
  tokens: number;
  cost: number;
}

/** run 是否还占着任务：pending / running 都算在跑（与重启判断、托盘 / 任务栏的“运行中”一致）。 */
export function hasRunningWorkflow(
  runs: readonly WorkflowRunView[] | null | undefined,
): boolean {
  return (
    runs?.some((run) => run.owned !== false && (run.status === "running" || run.status === "pending")) ?? false
  );
}

/** 退出 / 重启前需要确认的任务数：主会话在跑、等你确认，或者挂着一个正在运行的工作流（任务本身可能是 idle）。 */
export function countInterruptibleTasks(
  tasks: readonly { status: string; workflows?: readonly WorkflowRunView[] | null }[],
): number {
  return tasks.filter(
    (task) =>
      task.status === "starting" ||
      task.status === "running" ||
      task.status === "needs_you" ||
      hasRunningWorkflow(task.workflows),
  ).length;
}

const RUN_STATUSES: Readonly<Record<WorkflowRunStatus, true>> = {
  pending: true,
  running: true,
  paused: true,
  completed: true,
  failed: true,
  aborted: true,
};

const AGENT_STATUSES: Readonly<Record<WorkflowAgentStatus, true>> = {
  queued: true,
  running: true,
  done: true,
  error: true,
  skipped: true,
};

function str(value: unknown): string | null {
  return typeof value === "string" && value !== "" ? value : null;
}

function num(value: unknown): number | null {
  return typeof value === "number" && Number.isFinite(value) ? value : null;
}

function record(value: unknown): Record<string, unknown> | null {
  return isRecord(value) ? value : null;
}

function runStatus(value: unknown): WorkflowRunStatus {
  return typeof value === "string" && Object.hasOwn(RUN_STATUSES, value) ? (value as WorkflowRunStatus) : "running";
}

function agentStatus(value: unknown): WorkflowAgentStatus {
  return typeof value === "string" && Object.hasOwn(AGENT_STATUSES, value) ? (value as WorkflowAgentStatus) : "queued";
}

/** How a workflow turn can be armed; mirrors the plugin's `triggerMode`. */
export const WORKFLOW_TRIGGER_MODES = ["keyword", "heuristic", "semantic", "hybrid"] as const;
export type WorkflowTriggerMode = (typeof WORKFLOW_TRIGGER_MODES)[number];

/** The trigger section of `~/.omp/workflows/settings.json`, flattened for the settings popover. */
export interface WorkflowTriggerSettings {
  /** keywordTriggerEnabled. */
  enabled: boolean;
  /** triggerMode. */
  mode: WorkflowTriggerMode;
  /** keywordTriggerWords (fallback: [keywordTriggerWord] or ["workflow"]). */
  words: string[];
  /** semanticTrigger.model; null = pick the small tier automatically. */
  semanticModel: string | null;
  /** semanticTrigger.threshold, clamped to [0.1, 0.95]. */
  semanticThreshold: number;
  /** heuristicTrigger.minChars, clamped to [1, 2000]. */
  heuristicMinChars: number;
}

const HISTORY_ROLES: Readonly<Record<WorkflowHistoryRole, true>> = { user: true, assistant: true, tool: true };
const HISTORY_KINDS: Readonly<Record<WorkflowHistoryKind, true>> = {
  text: true,
  thinking: true,
  toolCall: true,
  toolResult: true,
  error: true,
};

function historyEntry(value: unknown): WorkflowHistoryEntry | null {
  if (!isRecord(value)) return null;
  const role = value["role"];
  const kind = value["kind"];
  const text = str(value["text"]);
  if (
    role === undefined ||
    kind === undefined ||
    text === null ||
    typeof role !== "string" ||
    typeof kind !== "string" ||
    !Object.hasOwn(HISTORY_ROLES, role) ||
    !Object.hasOwn(HISTORY_KINDS, kind)
  ) {
    return null;
  }
  return {
    role: role as WorkflowHistoryRole,
    kind: kind as WorkflowHistoryKind,
    text,
    toolName: str(value["toolName"]),
    toolCallId: str(value["toolCallId"]),
    arguments: record(value["arguments"]),
    details: record(value["details"]),
    path: str(value["path"]),
    diff: str(value["diff"]),
    isError: value["isError"] === true,
    timestamp: num(value["timestamp"]),
  };
}

function agentView(value: unknown, fallbackId: number): WorkflowAgentView | null {
  if (!isRecord(value)) return null;
  const label = str(value["label"]);
  if (label === null) return null;
  const usage = isRecord(value["tokenUsage"]) ? value["tokenUsage"] : null;
  const tokens = num(value["tokens"]) ?? num(usage?.["total"]);
  const history = Array.isArray(value["history"])
    ? value["history"]
        .map((entry) => historyEntry(entry))
        .filter((entry): entry is WorkflowHistoryEntry => entry !== null)
    : [];
  return {
    id: num(value["id"]) ?? fallbackId,
    label,
    phase: str(value["phase"]),
    graphId: str(value["graphId"]),
    prompt: str(value["prompt"]) ?? "",
    status: agentStatus(value["status"]),
    model: str(value["model"]),
    thinkingLevel: str(value["thinkingLevel"]),
    tokens,
    startedAt: str(value["startedAt"]),
    endedAt: str(value["endedAt"]),
    error: str(value["error"]),
    resultPreview: str(value["resultPreview"]),
    history,
  };
}

function graphNode(value: unknown): WorkflowGraphNodeView | null {
  if (!isRecord(value)) return null;
  const id = str(value["id"]);
  if (id === null) return null;
  return {
    id,
    label: str(value["label"]) ?? id,
    kind: value["kind"] === "decision" ? "decision" : "work",
    phase: str(value["phase"]),
    model: str(value["model"]),
    thinkingLevel: str(value["thinkingLevel"]),
  };
}

function graphView(value: unknown): WorkflowGraphView | null {
  if (!isRecord(value)) return null;
  if (!Array.isArray(value["nodes"]) || value["nodes"].length === 0) return null;
  const nodes: WorkflowGraphNodeView[] = [];
  const ids = new Set<string>();
  for (const raw of value["nodes"]) {
    const node = graphNode(raw);
    if (node === null || ids.has(node.id)) continue;
    ids.add(node.id);
    nodes.push(node);
  }
  if (nodes.length === 0) return null;
  const edges: WorkflowGraphEdgeView[] = [];
  if (Array.isArray(value["edges"])) {
    for (const raw of value["edges"]) {
      if (!isRecord(raw)) continue;
      const from = str(raw["from"]);
      const to = str(raw["to"]);
      if (from === null || to === null || !ids.has(from) || !ids.has(to)) continue;
      edges.push({
        id: `${from}->${to}#${edges.length}`,
        from,
        to,
        label: str(raw["label"]),
        kind: raw["kind"] === "loop" ? "loop" : "flow",
      });
    }
  }
  return { nodes, edges };
}

/** Map one on-disk `PersistedRunState` to the renderer view; null when it is not a run record. */
export function workflowRunView(value: unknown): WorkflowRunView | null {
  if (!isRecord(value)) return null;
  const runId = str(value["runId"]);
  const name = str(value["workflowName"]);
  const startedAt = str(value["startedAt"]);
  if (runId === null || name === null || startedAt === null) return null;
  const agents = Array.isArray(value["agents"])
    ? value["agents"]
        .map((agent, index) => agentView(agent, index))
        .filter((agent): agent is WorkflowAgentView => agent !== null)
    : [];
  const usage = isRecord(value["tokenUsage"]) ? value["tokenUsage"] : null;
  const rawPhases = Array.isArray(value["phases"]) ? value["phases"] : [];
  const phases = rawPhases.filter((phase): phase is string => typeof phase === "string" && phase !== "");
  const tokens = num(usage?.["total"]) ?? agents.reduce((sum, agent) => sum + (agent.tokens ?? 0), 0);
  const updatedAt = str(value["updatedAt"]) ?? startedAt;
  const completedAt = str(value["completedAt"]);
  const durationMs =
    num(value["durationMs"]) ??
    (completedAt === null ? null : Math.max(0, Date.parse(updatedAt) - Date.parse(startedAt)));
  return {
    runId,
    name,
    status: runStatus(value["status"]),
    owned: value["owned"] !== false,
    phase: str(value["currentPhase"]),
    phases,
    graph: graphView(value["graph"]),
    agents,
    startedAt,
    updatedAt,
    completedAt,
    durationMs,
    tokens,
    cost: num(usage?.["cost"]) ?? 0,
  };
}

/** The session id a persisted run belongs to (undefined on legacy records). */
export function workflowRunSessionId(value: unknown): string | null {
  return isRecord(value) ? str(value["sessionId"]) : null;
}
