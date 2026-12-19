// 右侧预览标签「展开到主区域」的状态：只记当前展开的是哪个任务键的哪个预览标签。
// 单独成文件，让 ui-store（切换任务 / 进设置时收起）不用依赖整个预览 store。
import type { TerminalKey } from "../../../../shared/ipc.ts";
import { createStore, useStoreValue } from "../../store/create-store.ts";

export interface ExpandedPreview {
  key: TerminalKey;
  tabId: number;
}

const store = createStore<ExpandedPreview | null>(null);

export function getExpandedPreview(): ExpandedPreview | null {
  return store.get();
}

export function expandPreview(key: TerminalKey, tabId: number): void {
  store.set({ key, tabId });
}

export function collapseExpandedPreview(): void {
  if (store.get() !== null) store.set(null);
}

export function useExpandedPreview(): ExpandedPreview | null {
  return useStoreValue(store, (state) => state);
}
