// 压缩前历史（设置里"显示压缩前历史"）：主聊天区和右侧对话线共用一份数据，同一个任务只读一次会话文件。
// 只在真的出现过压缩点时由 PreCompactionHistory 触发读取；没压缩过的会话这里永远是空的、不发 IPC。
import { useEffect, useSyncExternalStore } from "react";
import type { PreCompactionNode, TaskId } from "../../../../shared/ipc.ts";

const empty: readonly PreCompactionNode[] = [];
interface CacheEntry {
  refreshKey: string;
  nodes: readonly PreCompactionNode[];
}
const cache = new Map<TaskId, CacheEntry>();
const inflight = new Map<TaskId, { refreshKey: string; job: Promise<void> }>();
const listeners = new Set<() => void>();

/** 缓存里的压缩前历史（没读过就是空数组，引用稳定）。 */
function readPreCompactionNodes(taskId: TaskId): readonly PreCompactionNode[] {
  return cache.get(taskId)?.nodes ?? empty;
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

function notify(): void {
  for (const listener of listeners) listener();
}

/** 任务移除 / 设置关掉 / 会话文件换了：丢掉旧数据，别让对话线继续读上一个会话的刻度。 */
export function clearPreCompactionCache(taskId: TaskId): void {
  const had = cache.delete(taskId) || inflight.delete(taskId);
  if (had) notify();
}

/** 重新读一次（同一任务同时只发一个请求）；读失败按空处理，绝不挡住主对话。 */
function refreshPreCompaction(taskId: TaskId, refreshKey: string): Promise<void> {
  const running = inflight.get(taskId);
  if (running?.refreshKey === refreshKey) return running.job;
  const cached = cache.get(taskId);
  if (cached !== undefined && cached.refreshKey !== refreshKey) {
    cache.delete(taskId);
    notify();
  }
  const job = window.studio
    .getPreCompactionHistory(taskId)
    .then((history) => {
      if (inflight.get(taskId)?.refreshKey !== refreshKey) return;
      cache.set(taskId, { refreshKey, nodes: history.nodes });
    })
    .catch(() => {
      if (inflight.get(taskId)?.refreshKey !== refreshKey) return;
      cache.set(taskId, { refreshKey, nodes: empty });
    })
    .finally(() => {
      if (inflight.get(taskId)?.refreshKey !== refreshKey) return;
      inflight.delete(taskId);
      notify();
    });
  inflight.set(taskId, { refreshKey, job });
  return job;
}

/** 订阅缓存（只读，不触发读取）：对话线用它把压缩前的用户消息并进刻度列表。 */
export function usePreCompactionNodesCached(taskId: TaskId): readonly PreCompactionNode[] {
  return useSyncExternalStore(
    subscribe,
    () => readPreCompactionNodes(taskId),
    () => empty,
  );
}

/**
 * 订阅并读取：`enabled` 为 false（没开设置 / 文档里没有压缩点）时既不读也不返回内容。
 * `refreshKey` 变化（新的一轮、压缩点数量变了）时重读。
 */
export function usePreCompactionNodes(
  taskId: TaskId,
  enabled: boolean,
  refreshKey: string,
): readonly PreCompactionNode[] {
  const nodes = usePreCompactionNodesCached(taskId);
  useEffect(() => {
    if (!enabled) {
      clearPreCompactionCache(taskId);
      return;
    }
    void refreshPreCompaction(taskId, refreshKey);
  }, [enabled, taskId, refreshKey]);
  return enabled ? nodes : empty;
}
