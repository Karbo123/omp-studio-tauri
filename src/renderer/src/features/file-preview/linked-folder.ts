// A folder opened from a conversation path link, per terminal key. The file
// tree still reads through the main process with a `path` target; this store
// only remembers which folder to show and lets the user return to the task
// workspace without mutating the task's `/add-dir` list.
import type { TerminalKey } from "../../../../shared/ipc.ts";
import { createStore, useStoreValue } from "../../store/create-store.ts";

const store = createStore<ReadonlyMap<TerminalKey, string>>(new Map());

export function showLinkedFolder(key: TerminalKey, folder: string): void {
  if (store.get().get(key) === folder) return;
  store.set(new Map(store.get()).set(key, folder));
}

export function clearLinkedFolder(key: TerminalKey): void {
  const current = store.get();
  if (!current.has(key)) return;
  const next = new Map(current);
  next.delete(key);
  store.set(next);
}

export function useLinkedFolder(key: TerminalKey): string | null {
  return useStoreValue(store, (state) => state.get(key) ?? null);
}

if (typeof window !== "undefined" && "studio" in window) {
  window.studio.onTaskRemoved((taskId) => {
    const key = taskId as string as TerminalKey;
    if (!store.get().has(key)) return;
    const next = new Map(store.get());
    next.delete(key);
    store.set(next);
  });
}
