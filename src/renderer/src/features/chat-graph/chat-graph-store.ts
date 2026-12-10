// 项目级 Chat Graph 弹窗的开关：同一时间只为一个文件夹开着（项目头、任务行的悬浮按钮和任务菜单都能打开）。
import type { TaskId } from "../../../../shared/ipc.ts";
import { createStore, useStoreValue } from "../../store/create-store.ts";

export interface ChatGraphTarget {
  /** 项目目录（会话头里的 cwd 和它对齐）。 */
  cwd: string;
  /** 侧栏里的文件夹名（标题用）。 */
  label: string;
  /** 从这个任务行打开时把它的会话放在 lane 0；项目头打开时用当前选中任务。 */
  taskId?: TaskId | null;
  /** 从历史会话行打开时直接指定会话 id（没有任务可对应）；优先于 taskId。 */
  sessionId?: string | null;
}

const target = createStore<ChatGraphTarget | null>(null);

export function openChatGraph(
  cwd: string,
  label: string,
  focus: { taskId?: TaskId | null; sessionId?: string | null } = {},
): void {
  target.set({ cwd, label, taskId: focus.taskId ?? null, sessionId: focus.sessionId ?? null });
}

export function closeChatGraph(): void {
  target.set(null);
}

export function useChatGraph(): ChatGraphTarget | null {
  return useStoreValue(target, (value) => value);
}
