// 运行中切模型选“否”：新模型 / 档位先暂存在这里（按任务，只在渲染进程内存里），不碰正在进行的 omp 会话；
// 等任务回到 idle 再应用，或下一次发送带着目标模型由主进程先切再发。选“是”时立即调用 setTaskModel。
import type { ModelOption, TaskId, TaskThinkingLevel } from "../../../../shared/ipc.ts";
import { createStore, useStoreValue } from "../../store/create-store.ts";

export interface PendingModelTarget {
  model: ModelOption;
  thinkingLevel: TaskThinkingLevel | null;
}

const pendingTargets = createStore<Readonly<Record<string, PendingModelTarget>>>({});

export function usePendingModel(taskId: TaskId): PendingModelTarget | undefined {
  return useStoreValue(pendingTargets, (state) => state[taskId]);
}

export function peekPendingModel(taskId: TaskId): PendingModelTarget | undefined {
  return pendingTargets.get()[taskId];
}

export function setPendingModel(taskId: TaskId, target: PendingModelTarget): void {
  const state = pendingTargets.get();
  pendingTargets.set({ ...state, [taskId]: target });
}

export function clearPendingModel(taskId: TaskId): void {
  const state = pendingTargets.get();
  if (!(taskId in state)) return;
  const next = { ...state };
  delete next[taskId];
  pendingTargets.set(next);
}
