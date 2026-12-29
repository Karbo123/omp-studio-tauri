// 压缩前历史的懒挂载块注册表：对话线 / 大纲 / 会话图定位要跳到尚未挂载的历史消息时，
// 先按 entryId 找到它所在的分块，强制挂载并拿占位块节点当滚动锚点；块挂出来后调用方
// 再按真实卡片把目标消息对到视口顶部（见 ConversationLine 的 jump）。
import type { TaskId } from "../../../../shared/ipc.ts";

export interface HistoryReveal {
  element: HTMLElement;
  mount(): void;
}

const registry = new Map<TaskId, Map<string, HistoryReveal>>();

/** 登记一个历史分块；返回反注册函数（分块重建 / 卸载时清理）。 */
export function registerHistoryChunk(
  taskId: TaskId,
  entryIds: readonly string[],
  reveal: HistoryReveal,
): () => void {
  let entries = registry.get(taskId);
  if (entries === undefined) {
    entries = new Map();
    registry.set(taskId, entries);
  }
  const forTask = entries;
  for (const entryId of entryIds) forTask.set(entryId, reveal);
  return () => {
    for (const entryId of entryIds) {
      if (forTask.get(entryId) === reveal) forTask.delete(entryId);
    }
    if (forTask.size === 0) registry.delete(taskId);
  };
}

/** `messageId` 是对话线的消息 id（`history:<entryId>`）；不是历史消息或没挂载时返回 null。 */
export function revealHistoryEntry(taskId: TaskId, messageId: string): HistoryReveal | null {
  const prefix = "history:";
  if (!messageId.startsWith(prefix)) return null;
  return registry.get(taskId)?.get(messageId.slice(prefix.length)) ?? null;
}
