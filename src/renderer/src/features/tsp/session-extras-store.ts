// 会话文件和 history.db 里 omp 恢复会话时不重发的内容（getTspSessionExtras）：每轮的用量脚注、最后一条空闲回顾、
// 每次助手调用的模型 / 思考档位和模型可读名。
// 挂载时取一次，一轮结束（lastTurn 变）或新增助手列 / 工具卡时再取。
// 组件按选择器取自己要的那一份（某一轮的脚注、模型表）：新取回的内容里没变的部分沿用旧对象，不重画。
import { useMemo, useSyncExternalStore } from "react";
import type { TaskId, TspSessionExtras } from "../../../../shared/ipc.ts";

const EMPTY: TspSessionExtras = { turns: [], calls: [], modelNames: {} };
const extras = new Map<TaskId, TspSessionExtras>();
const requests = new Map<TaskId, number>();
const listeners = new Map<TaskId, Set<() => void>>();
/** 取回调用记录但模型可读名还空着（runner 目录 / 启动缓存还没就绪）时的重试次数，最多补两次。 */
const nameRetries = new Map<TaskId, number>();

function sameNames(a: Readonly<Record<string, string>>, b: Readonly<Record<string, string>>): boolean {
  const keys = Object.keys(a);
  if (keys.length !== Object.keys(b).length) return false;
  for (const key of keys) {
    if (!Object.prototype.hasOwnProperty.call(b, key) || a[key] !== b[key]) return false;
  }
  return true;
}

/** 新取回的轮里内容和旧的一样的沿用旧对象（每轮几项数字，按 JSON 比）；整份都没变返回旧的那份。 */
function share(previous: TspSessionExtras | undefined, next: TspSessionExtras): TspSessionExtras {
  const nextTurns = next.turns ?? [];
  const nextCalls = next.calls ?? [];
  const nextNames = next.modelNames ?? {};
  if (previous === undefined) return { turns: nextTurns, calls: nextCalls, modelNames: nextNames };
  let same = previous.turns.length === nextTurns.length;
  const turns = nextTurns.map((turn, index) => {
    const old = previous.turns[index];
    if (old !== undefined && JSON.stringify(old) === JSON.stringify(turn)) return old;
    same = false;
    return turn;
  });
  const sameCalls =
    previous.calls !== undefined && JSON.stringify(previous.calls) === JSON.stringify(nextCalls);
  const calls = sameCalls ? previous.calls : nextCalls;
  if (!sameCalls) same = false;
  const namesEqual = previous.modelNames !== undefined && sameNames(previous.modelNames, nextNames);
  const modelNames = namesEqual ? previous.modelNames : nextNames;
  if (!namesEqual) same = false;
  return same ? previous : { turns, calls, modelNames };
}

function maybeRetryModelNames(taskId: TaskId, next: TspSessionExtras): void {
  const calls = next.calls ?? [];
  if ((next.modelNames !== undefined && Object.keys(next.modelNames).length > 0) || calls.length === 0) {
    nameRetries.delete(taskId);
    return;
  }
  const attempts = nameRetries.get(taskId) ?? 0;
  if (attempts >= 2) return;
  nameRetries.set(taskId, attempts + 1);
  window.setTimeout(
    () => {
      if (extras.has(taskId)) refreshSessionExtras(taskId);
    },
    attempts === 0 ? 1200 : 2500,
  );
}

export function refreshSessionExtras(taskId: TaskId): void {
  const request = (requests.get(taskId) ?? 0) + 1;
  requests.set(taskId, request);
  window.studio.getTspSessionExtras(taskId).then(
    (next) => {
      if (requests.get(taskId) !== request) return;
      maybeRetryModelNames(taskId, next);
      const previous = extras.get(taskId);
      const shared = share(previous, next);
      if (shared === previous) return;
      extras.set(taskId, shared);
      for (const listener of listeners.get(taskId) ?? []) listener();
    },
    (error: unknown) => console.warn("getTspSessionExtras 失败", error),
  );
}

// 任务被移除：丢掉它的缓存；还在路上的请求回来时 requests 里已没有它，会被忽略。
window.studio.onTaskRemoved((taskId) => {
  extras.delete(taskId);
  requests.delete(taskId);
  nameRetries.delete(taskId);
});

/** 取这个任务会话附加内容里的一份；select 的结果（Object.is）没变就不重画，所以要返回原值或基本类型，不要现拼对象。 */
export function useSessionExtras<T>(taskId: TaskId, select: (extras: TspSessionExtras) => T): T {
  const subscribe = useMemo(
    () => (listener: () => void) => {
      let set = listeners.get(taskId);
      if (!set) listeners.set(taskId, (set = new Set()));
      set.add(listener);
      return () => {
        set.delete(listener);
        if (set.size === 0) listeners.delete(taskId);
      };
    },
    [taskId],
  );
  return useSyncExternalStore(subscribe, () => select(extras.get(taskId) ?? EMPTY));
}
