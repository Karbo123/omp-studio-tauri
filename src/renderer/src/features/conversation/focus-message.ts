// Chat Graph 的「打开并定位」：把要定位的那轮用户消息原文交给对话线，等 TSP 消息加载好后滚过去。
// 会话条目 id 和 TSP 节点 id 不是同一套 id（会话文件 vs omp.user 卡片），所以按原文匹配；压缩点之前的消息可能已经不在 TSP 里。
import type { TaskId } from "../../../../shared/ipc.ts";

const pending = new Map<TaskId, string>();
const listeners = new Set<(taskId: TaskId) => void>();

/** 请求某个任务的对话线滚到这段用户消息；任务还没加载时先记着。 */
export function requestMessageFocus(taskId: TaskId, text: string): void {
  const needle = text.trim();
  if (needle === "") return;
  pending.set(taskId, needle);
  for (const listener of listeners) listener(taskId);
}

/** 对话线当前待定位的原文；没有为 null。 */
export function pendingMessageFocus(taskId: TaskId): string | null {
  return pending.get(taskId) ?? null;
}

/** 对话线尝试过（找到或确认找不到）后清掉，避免之后加载新消息时突然乱跳。 */
export function clearMessageFocus(taskId: TaskId): void {
  pending.delete(taskId);
}

export function onMessageFocusRequest(listener: (taskId: TaskId) => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}
