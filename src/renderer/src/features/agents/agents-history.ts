// 子代理面板的列表只在 TSP 文档里还有 agent 卡片时才有：omp 聚焦到某个子代理、或压缩把旧卡片删掉，
// 列表就空了 / 少了（实测 hub-steer 录制）。这里按任务记住见过的子代理：实时项覆盖历史，消失的保留，
// 列表不会往回缩。消失时还在跑的按结束算——卡片消失只发生在结束后的压缩 / 聚焦切换。
import type { TaskId } from "../../../../shared/ipc.ts";
import type { HubAgent } from "../../../../shared/tsp/agent-hub.ts";

/** 每个任务记住的子代理上限（一次任务里远用不到）。 */
const MAX_PER_TASK = 200;

const seen = new Map<TaskId, Map<string, HubAgent>>();

const isActive = (agent: HubAgent): boolean => agent.status === "running" || agent.status === "pending";

/** 任务移除时清掉它的历史，别让 `seen` 随任务数一直涨。 */
export function clearAgentHistory(taskId: TaskId): void {
  seen.delete(taskId);
}

/**
 * 合并实时列表和历史：先实时项（新数据），再消失的历史项。
 *
 * `authoritative = false` 用于实时列表本来就不完整的时候（omp 聚焦到某个子代理、首帧还没拿到文档）：
 * 这时「不在 live 里」不代表子代理结束了，保留 known 里的原始状态，别把还在跑的永久折成 done。
 */
export function mergeAgentHistory(taskId: TaskId, live: readonly HubAgent[], authoritative = true): HubAgent[] {
  let known = seen.get(taskId);
  if (known === undefined) {
    known = new Map();
    seen.set(taskId, known);
  }
  const liveNames = new Set<string>();
  for (const agent of live) {
    liveNames.add(agent.name);
    known.set(agent.name, agent);
  }
  const merged = [...live];
  for (const [name, agent] of known) {
    if (liveNames.has(name)) continue;
    if (!authoritative) {
      merged.push(agent);
    } else if (isActive(agent)) {
      const done: HubAgent = { ...agent, status: "done" };
      known.set(name, done);
      merged.push(done);
    } else {
      merged.push(agent);
    }
  }
  if (known.size > MAX_PER_TASK) {
    for (const name of known.keys()) {
      if (known.size <= MAX_PER_TASK) break;
      if (!liveNames.has(name)) known.delete(name);
    }
  }
  return merged;
}
