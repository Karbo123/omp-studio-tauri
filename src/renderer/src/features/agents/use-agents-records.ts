// Activity 页和时间线页的数据：每个子代理的记录（IPC getTspSubagentRecord，和详情里的"对话记录"同一份），
// 由两页各自算成活动流（shared/tsp/agent-activity.ts）或时间线（shared/tsp/agent-timeline.ts）。
// 只重读"变了"的子代理：缓存键 = 状态 + 工具调用数（每多一次工具调用、运行 → 结束各读一次，同详情的记录）；消失的子代理从缓存里丢掉。
// 缓存按 taskId 放在模块级：Activity / 时间线两个页签切换时直接复用，不再重复 IPC 和几 MB 的记录读取。
// 过期的响应（切了任务、又来了新一轮）丢弃；某个子代理读失败时跳过它、其余照常显示，下一轮变化时重试。
import { useEffect, useRef, useState } from "react";
import type { TaskId } from "../../../../shared/ipc.ts";
import type { AgentMessage } from "../../../../shared/omp-wire/rpc-wire.generated.ts";
import type { HubAgent } from "../../../../shared/tsp/agent-hub.ts";

export interface AgentRecordEntry {
  name: string;
  /** 读不到（还没读、读失败、没有记录）为 null。 */
  messages: AgentMessage[] | null;
}

export interface AgentsRecordsState {
  /** 和 agents 同顺序。 */
  records: AgentRecordEntry[];
  /** 还没有读完第一遍。 */
  loading: boolean;
}

interface Cached {
  key: string;
  messages: AgentMessage[] | null;
}

const caches = new Map<TaskId, Map<string, Cached>>();

/** 任务移除时清掉它的记录缓存，别让已结束任务占着几 MB 的对话记录。 */
export function clearAgentsRecordsCache(taskId: TaskId): void {
  caches.delete(taskId);
}

const cacheKey = (agent: HubAgent): string => `${agent.status}:${agent.stats.tools ?? 0}:${agent.revived ?? ""}`;

export function useAgentsRecords(taskId: TaskId, agents: readonly HubAgent[]): AgentsRecordsState {
  const [state, setState] = useState<AgentsRecordsState>({ records: [], loading: true });
  const latest = useRef(0);
  const signature = agents.map((agent) => `${agent.name}:${cacheKey(agent)}`).join("|");

  useEffect(() => {
    let cache = caches.get(taskId);
    if (cache === undefined) {
      cache = new Map();
      caches.set(taskId, cache);
    }
    const request = ++latest.current;
    const names = new Set(agents.map((agent) => agent.name));
    for (const name of cache.keys()) if (!names.has(name)) cache.delete(name);
    const stale = agents.filter((agent) => cache.get(agent.name)?.key !== cacheKey(agent));
    const publish = () => {
      setState({
        records: agents.map((agent) => ({
          name: agent.name,
          messages: cache.get(agent.name)?.messages ?? null,
        })),
        loading: false,
      });
    };
    if (stale.length === 0) {
      publish();
      return;
    }
    void Promise.all(
      stale.map(async (agent) => {
        try {
          const record = await window.studio.getTspSubagentRecord(taskId, agent.name);
          if (request === latest.current) cache.set(agent.name, { key: cacheKey(agent), messages: record.messages });
        } catch {
          // 这个子代理这一轮读不到：留着旧的（没有就没有），缓存键不更新，下次变化再试。
        }
      }),
    ).then(() => {
      if (request === latest.current) publish();
    });
    // signature 代表 agents 里和读取有关的全部内容。
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [taskId, signature]);

  useEffect(
    () => () => {
      latest.current += 1;
    },
    [],
  );

  return state;
}
