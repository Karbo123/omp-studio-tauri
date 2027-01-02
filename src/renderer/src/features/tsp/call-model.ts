// 把会话文件里的助手调用（provider / model / 实际思考档位 / toolCallId / timestamp）对到 TSP 节点：
// 助手列按 `at` = message.timestamp 对，工具卡按 `p.key` = toolCall.id 对；运行中的最后一条助手列在会话文件
// 落盘前先用任务当前的模型 / 思考档位兜底，落盘后会话文件的数据覆盖它。纯函数，方便单测。
import type { TspAssistantCall } from "../../../../shared/ipc.ts";
import { thinkingLevelFromToken } from "../../../../shared/tsp/agent-hub.ts";

const THINKING_SUFFIXES: ReadonlySet<string> = new Set([
  "off",
  "minimal",
  "low",
  "medium",
  "high",
  "xhigh",
  "max",
]);

export interface CallModelInfo {
  provider: string;
  modelId: string;
  /** 模型目录里的可读名；目录里没有这个模型时 null（界面退回 modelId）。 */
  modelName: string | null;
  /** 实际思考档位；没有记录时 null。 */
  thinkingLevel: string | null;
}

/** main 里的有序节点摘要：只带解析调用归属要用的字段。 */
export interface CallModelNode {
  kind: "assistant" | "tool" | "other";
  id: string;
  /** 助手列的 `p.at`（毫秒）。 */
  at?: number | null;
  /** 工具卡的 `p.key`（omp 的 toolCall.id）。 */
  key?: string | null;
  /** 其他节点的 role；用户卡片会截断上一条助手调用的兜底。 */
  role?: string | null;
}

export interface CallModelLookup {
  /** 助手列节点 id → 那次调用的模型。 */
  assistant: ReadonlyMap<string, CallModelInfo>;
  /** 工具卡节点 id → 产出它的那次调用的模型。 */
  tools: ReadonlyMap<string, CallModelInfo>;
  modelNames: Readonly<Record<string, string>>;
}

export interface CallModelLookupInput {
  nodes: readonly CallModelNode[];
  calls: readonly TspAssistantCall[];
  modelNames: Readonly<Record<string, string>>;
  /** 任务当前模型 / 思考档位；只在最后一条助手列还没写进会话文件时兜底。 */
  live: CallModelInfo | null;
  /** 聚焦子代理时主对话的调用不能拿父任务模型兜底。 */
  allowLiveFallback: boolean;
}

export function resolveModelName(
  provider: string,
  modelId: string,
  modelNames: Readonly<Record<string, string>>,
): string | null {
  return (
    (provider !== "" ? modelNames[`${provider}/${modelId}`] : undefined) ??
    modelNames[modelId] ??
    null
  );
}

export function callModelInfo(call: TspAssistantCall, modelNames: Readonly<Record<string, string>>): CallModelInfo {
  return {
    provider: call.provider,
    modelId: call.model,
    modelName: resolveModelName(call.provider, call.model, modelNames),
    thinkingLevel: call.thinkingLevel,
  };
}

/** 子代理卡片 / 工作流节点只给 `provider/model` 字符串（可能带 `:thinking` 后缀）和 thinking token；拆成同一份显示信息。 */
export function modelInfoFromSpec(
  spec: string | null | undefined,
  thinking: unknown,
  modelNames: Readonly<Record<string, string>>,
): CallModelInfo | null {
  let raw = typeof spec === "string" ? spec.trim() : "";
  let level: string | null =
    typeof thinking === "string" ? (thinkingLevelFromToken(thinking) ?? thinking) : null;
  if (raw !== "") {
    const colon = raw.lastIndexOf(":");
    if (colon > 0 && THINKING_SUFFIXES.has(raw.slice(colon + 1))) {
      if (level === null) level = raw.slice(colon + 1);
      raw = raw.slice(0, colon);
    }
  }
  if (raw === "" && (level === null || level === "")) return null;
  const slash = raw.indexOf("/");
  const provider = slash > 0 ? raw.slice(0, slash) : "";
  const modelId = slash > 0 ? raw.slice(slash + 1) : raw;
  return {
    provider,
    modelId,
    modelName: resolveModelName(provider, modelId, modelNames),
    thinkingLevel: level === "" ? null : level,
  };
}

export function buildCallModelLookup(input: CallModelLookupInput): CallModelLookup {
  const { nodes, calls, modelNames, live, allowLiveFallback } = input;
  const assistant = new Map<string, CallModelInfo>();
  const tools = new Map<string, CallModelInfo>();
  const infos = calls.map((call) => callModelInfo(call, modelNames));
  const byToolKey = new Map<string, CallModelInfo>();
  infos.forEach((info, index) => {
    for (const id of calls[index]?.toolCallIds ?? []) {
      if (id !== "") byToolKey.set(id, info);
    }
  });
  const byTimestamp = new Map<number, number[]>();
  calls.forEach((call, index) => {
    if (call.timestamp === null) return;
    const list = byTimestamp.get(call.timestamp);
    if (list === undefined) byTimestamp.set(call.timestamp, [index]);
    else list.push(index);
  });
  const used = new Set<number>();
  const assistantIndices = nodes.flatMap((node, index) => (node.kind === "assistant" ? [index] : []));
  const lastAssistantIndex = assistantIndices[assistantIndices.length - 1] ?? -1;
  let ordinal = 0;
  let lastInfo: CallModelInfo | null = null;

  for (let index = 0; index < nodes.length; index += 1) {
    const node = nodes[index]!;
    if (node.kind === "assistant") {
      const currentOrdinal = ordinal;
      ordinal += 1;
      let info: CallModelInfo | null = null;
      let matched = -1;
      if (node.at !== null && node.at !== undefined) {
        const candidates = byTimestamp.get(node.at) ?? [];
        matched = candidates.find((candidate) => !used.has(candidate)) ?? candidates[0] ?? -1;
      }
      if (matched < 0) {
        // 老 omp 的助手列没有 `at`：按助手列顺序对；有 `at` 但对不上时只接受同序号且没有时间戳的记录。
        const candidate = calls[currentOrdinal];
        if (
          candidate !== undefined &&
          !used.has(currentOrdinal) &&
          ((node.at === null || node.at === undefined) || candidate.timestamp === null)
        ) {
          matched = currentOrdinal;
        }
      }
      if (matched >= 0) {
        used.add(matched);
        info = infos[matched] ?? null;
      } else if (allowLiveFallback && live !== null && index === lastAssistantIndex) {
        info = live;
      }
      if (info !== null) {
        assistant.set(node.id, info);
        lastInfo = info;
      } else {
        lastInfo = null;
      }
      continue;
    }
    if (node.kind === "tool") {
      const key = node.key ?? "";
      const info =
        (key !== "" ? byToolKey.get(key) : undefined) ??
        lastInfo ??
        (allowLiveFallback && live !== null ? live : null);
      if (info !== null) tools.set(node.id, info);
      continue;
    }
    const role = node.role ?? "";
    if (role === "omp.user" || role.startsWith("omp.user.")) lastInfo = null;
  }
  return { assistant, tools, modelNames };
}
