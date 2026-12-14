// 归档 + 8 秒撤销（任务和历史会话统一走这里）。主进程的 archiveTask / archiveSession 会关进程并移出列表，没有"取消归档"的接口，
// 所以先在界面里把任务 / 会话藏起来，8 秒内没撤销才真正调主进程；窗口关闭时立刻补调，不丢归档。
// 批量归档共用一条撤销 toast：撤销恢复整批；到点逐项归档，失败的按条 toast 并在该项完成后取消隐藏。
import { reportError } from "../../ui/errors.ts";
import type { TFunction } from "../../../../shared/i18n/index.ts";
import type { TaskId } from "../../../../shared/ipc.ts";
import type { SidebarItem } from "../../../../shared/ui/sidebar-model.ts";
import { createStore, useStoreValue } from "../../store/create-store.ts";
import { clearSelection } from "../../store/index.ts";
import { pushToast } from "../dialogs/index.ts";
import { refreshHistorySessions } from "./use-history-sessions.ts";

const archiveUndoMs = 8000;

const hiddenTasksStore = createStore<ReadonlySet<TaskId>>(new Set());
const hiddenSessionsStore = createStore<ReadonlySet<string>>(new Set());

function updateHiddenTasks(update: (draft: Set<TaskId>) => void): void {
  const next = new Set(hiddenTasksStore.get());
  update(next);
  hiddenTasksStore.set(next);
}

function updateHiddenSessions(update: (draft: Set<string>) => void): void {
  const next = new Set(hiddenSessionsStore.get());
  update(next);
  hiddenSessionsStore.set(next);
}

export type ArchiveEntry = { kind: "task"; taskId: TaskId } | { kind: "session"; sessionId: string };

const entryKey = (entry: ArchiveEntry): string =>
  entry.kind === "task" ? `task:${entry.taskId}` : `session:${entry.sessionId}`;

interface PendingBatch {
  timer: number;
  entries: ArchiveEntry[];
}

const batches = new Map<number, PendingBatch>();
/** 正在等待撤销的条目（entryKey → 批次号）：重复归档同一个条目不叠新定时器。 */
const pending = new Map<string, number>();
let serial = 0;

/** 正在等待撤销、侧栏里应该藏起来的任务。 */
export function useHiddenTasks(): ReadonlySet<TaskId> {
  return useStoreValue(hiddenTasksStore, (state) => state);
}

/** 正在等待撤销、侧栏里应该藏起来的历史会话 id。 */
export function useHiddenSessions(): ReadonlySet<string> {
  return useStoreValue(hiddenSessionsStore, (state) => state);
}

function hideEntry(entry: ArchiveEntry): void {
  if (entry.kind === "task") updateHiddenTasks((draft) => draft.add(entry.taskId));
  else updateHiddenSessions((draft) => draft.add(entry.sessionId));
}

function unhideEntry(entry: ArchiveEntry): void {
  if (entry.kind === "task") updateHiddenTasks((draft) => draft.delete(entry.taskId));
  else updateHiddenSessions((draft) => draft.delete(entry.sessionId));
}

async function archiveEntry(entry: ArchiveEntry): Promise<void> {
  if (entry.kind === "task") await window.studio.archiveTask(entry.taskId);
  else await window.studio.archiveSession(entry.sessionId);
}

async function commitBatch(batchId: number, t: TFunction): Promise<void> {
  const batch = batches.get(batchId);
  if (batch === undefined) return;
  batches.delete(batchId);
  for (const entry of batch.entries) pending.delete(entryKey(entry));
  let anySucceeded = false;
  // 逐项归档：一个失败不拦其余项；失败按条 toast 并立刻让它回到列表。成功的先保持隐藏，等列表刷新后再取消隐藏，
  // 避免会话在 archived 标记刷新回来之前闪一下。
  for (const entry of batch.entries) {
    try {
      await archiveEntry(entry);
      anySucceeded = true;
    } catch (error) {
      reportError(t, error);
      unhideEntry(entry);
    }
  }
  if (anySucceeded) await refreshHistorySessions();
  for (const entry of batch.entries) unhideEntry(entry);
}

function undoBatch(batchId: number): void {
  const batch = batches.get(batchId);
  if (batch === undefined) return;
  window.clearTimeout(batch.timer);
  batches.delete(batchId);
  for (const entry of batch.entries) {
    pending.delete(entryKey(entry));
    unhideEntry(entry);
  }
}

/** 归档一组任务 / 历史会话（统一 8 秒撤销）。选中的任务被归档时清掉当前选中。 */
export function archiveEntriesWithUndo(
  entries: readonly ArchiveEntry[],
  selectedTaskId: TaskId | null,
  t: TFunction,
): void {
  const fresh: ArchiveEntry[] = [];
  const seen = new Set<string>();
  for (const entry of entries) {
    const key = entryKey(entry);
    if (pending.has(key) || seen.has(key)) continue;
    seen.add(key);
    fresh.push(entry);
  }
  if (fresh.length === 0) return;
  for (const entry of fresh) hideEntry(entry);
  if (fresh.some((entry) => entry.kind === "task" && entry.taskId === selectedTaskId)) clearSelection();
  const batchId = ++serial;
  for (const entry of fresh) pending.set(entryKey(entry), batchId);
  const timer = window.setTimeout(() => void commitBatch(batchId, t), archiveUndoMs);
  batches.set(batchId, { timer, entries: fresh });
  pushToast({
    level: "info",
    message:
      fresh.length === 1 ? t("task.archived") : t("sidebar.batchArchived", { n: fresh.length }),
    durationMs: archiveUndoMs,
    action: {
      label: t("task.undo"),
      run: () => undoBatch(batchId),
    },
  });
}

/** 侧栏批量 / 单任务菜单的归档入口：把 SidebarItem 转成归档目标。 */
export function archiveItemsWithUndo(
  items: readonly SidebarItem[],
  selectedTaskId: TaskId | null,
  t: TFunction,
): void {
  const entries = items.map((item): ArchiveEntry =>
    item.kind === "task" ? { kind: "task", taskId: item.task.id } : { kind: "session", sessionId: item.session.id },
  );
  archiveEntriesWithUndo(entries, selectedTaskId, t);
}

/** 现有单任务归档动作：走同一套隐藏 + 撤销 + 提交流程。 */
export function archiveWithUndo(taskId: TaskId, selectedTaskId: TaskId | null, t: TFunction): void {
  archiveEntriesWithUndo([{ kind: "task", taskId }], selectedTaskId, t);
}

// 窗口关闭或重载时，还没到点的归档立刻提交（IPC 请求已发出，主进程会处理完）。
window.addEventListener("pagehide", () => {
  for (const batch of batches.values()) {
    window.clearTimeout(batch.timer);
    for (const entry of batch.entries) {
      if (entry.kind === "task") void window.studio.archiveTask(entry.taskId);
      else void window.studio.archiveSession(entry.sessionId);
    }
  }
  batches.clear();
  pending.clear();
});
