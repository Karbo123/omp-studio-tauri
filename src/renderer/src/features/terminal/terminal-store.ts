// 终端面板的界面状态：按任务 / 草稿记打开状态、终端标签页列表和当前标签；只在内存里，重启应用后 shell 本来就没了。
// 主进程的终端不受它影响（隐藏面板、切标签都不结束 shell；关标签才关那个标签的 pty）。
import {
  terminalSlotBase,
  terminalSlotKey,
  terminalSlotTab,
  type DraftKey,
  type TaskId,
  type TerminalKey,
  type TerminalSlotKey,
} from "../../../../shared/ipc.ts";
import { createStore, useStoreValue } from "../../store/create-store.ts";

export interface TerminalTab {
  /** 标签 id：同一基础键下单调递增的序号字符串（"1"、"2"…），切标签 / 关别的标签不变。 */
  id: string;
  /** 这个标签在主进程的键：`<任务 / 草稿键>\u001f<标签 id>`。 */
  slotKey: TerminalSlotKey;
}

interface TerminalUiState {
  open: ReadonlySet<TerminalKey>;
  tabs: ReadonlyMap<TerminalKey, readonly TerminalTab[]>;
  active: ReadonlyMap<TerminalKey, string>;
  /** 用户刚点开、新建或切换标签，期待焦点进这个标签的终端；面板挂载后取走。 */
  focusRequest: TerminalSlotKey | null;
}

const EMPTY_TABS: readonly TerminalTab[] = [];
const store = createStore<TerminalUiState>({
  open: new Set(),
  tabs: new Map(),
  active: new Map(),
  focusRequest: null,
});

function nextTabId(tabs: readonly TerminalTab[]): string {
  let max = 0;
  for (const tab of tabs) {
    const id = Number.parseInt(tab.id, 10);
    if (Number.isFinite(id) && id > max) max = id;
  }
  return String(max + 1);
}

function makeTab(key: TerminalKey, id: string): TerminalTab {
  return { id, slotKey: terminalSlotKey(key, id) };
}

export function isTerminalOpen(key: TerminalKey): boolean {
  return store.get().open.has(key);
}

export function terminalTabs(key: TerminalKey | null): readonly TerminalTab[] {
  return key === null ? EMPTY_TABS : (store.get().tabs.get(key) ?? EMPTY_TABS);
}

export function activeTerminalSlot(key: TerminalKey | null): TerminalSlotKey | null {
  if (key === null) return null;
  const state = store.get();
  const tabs = state.tabs.get(key) ?? EMPTY_TABS;
  const active = state.active.get(key);
  const tab = tabs.find((candidate) => candidate.id === active) ?? tabs[0];
  return tab?.slotKey ?? null;
}

/** 打开 / 收起整体面板。打开时没有标签就建第一个；收起只隐藏面板，不杀 shell、不丢标签。 */
export function setTerminalOpen(key: TerminalKey, open: boolean, options: { focus?: boolean } = {}): void {
  const state = store.get();
  let tabs = state.tabs.get(key) ?? EMPTY_TABS;
  let activeId = state.active.get(key) ?? null;
  let nextTabs = state.tabs;
  let nextActive = new Map(state.active);
  if (open && tabs.length === 0) {
    const tab = makeTab(key, "1");
    tabs = [tab];
    activeId = tab.id;
    nextTabs = new Map(state.tabs).set(key, tabs);
    nextActive.set(key, tab.id);
  }
  if (open && activeId !== null && !tabs.some((tab) => tab.id === activeId)) {
    activeId = tabs[0]?.id ?? null;
    if (activeId === null) nextActive.delete(key);
    else nextActive.set(key, activeId);
  }
  const nextOpen = new Set(state.open);
  if (open) nextOpen.add(key);
  else nextOpen.delete(key);
  let focusRequest = state.focusRequest;
  const activeTab = tabs.find((tab) => tab.id === activeId);
  if (open && options.focus === true && activeTab !== undefined) focusRequest = activeTab.slotKey;
  if (!open && focusRequest !== null && terminalSlotBase(focusRequest) === key) focusRequest = null;
  store.set({ open: nextOpen, tabs: nextTabs, active: nextActive, focusRequest });
}

/** 加一个终端标签并选中（默认把焦点放进去）；返回新标签。 */
export function addTerminalTab(key: TerminalKey, options: { focus?: boolean } = {}): TerminalTab {
  const state = store.get();
  const tabs = state.tabs.get(key) ?? EMPTY_TABS;
  const tab = makeTab(key, nextTabId(tabs));
  const nextTabs = new Map(state.tabs).set(key, [...tabs, tab]);
  const nextActive = new Map(state.active).set(key, tab.id);
  const nextOpen = new Set(state.open).add(key);
  const focusRequest = options.focus === false ? state.focusRequest : tab.slotKey;
  store.set({ ...state, open: nextOpen, tabs: nextTabs, active: nextActive, focusRequest });
  return tab;
}

/** 面板挂载 / 打开时的保险：至少有一个标签；已有标签时不动当前标签。 */
export function ensureTerminalTab(key: TerminalKey): TerminalTab {
  const state = store.get();
  const tabs = state.tabs.get(key) ?? EMPTY_TABS;
  if (tabs.length > 0) {
    const activeId = state.active.get(key);
    return tabs.find((tab) => tab.id === activeId) ?? tabs[0]!;
  }
  return addTerminalTab(key, { focus: false });
}

/** 切换当前标签；默认把焦点交给新标签的终端。 */
export function setActiveTerminalTab(key: TerminalKey, tabId: string, options: { focus?: boolean } = {}): void {
  const state = store.get();
  const tabs = state.tabs.get(key) ?? EMPTY_TABS;
  const tab = tabs.find((candidate) => candidate.id === tabId);
  if (tab === undefined) return;
  const nextActive = new Map(state.active).set(key, tabId);
  const nextOpen = new Set(state.open).add(key);
  const focusRequest = options.focus === false ? state.focusRequest : tab.slotKey;
  store.set({ ...state, open: nextOpen, active: nextActive, focusRequest });
}

/** 从界面状态移除一个标签（主进程的 closeTerminal(slotKey) 由动作层调用）。最后一个标签关掉时面板收起。 */
export function removeTerminalTab(key: TerminalKey, tabId: string): void {
  const state = store.get();
  const tabs = state.tabs.get(key) ?? EMPTY_TABS;
  const index = tabs.findIndex((tab) => tab.id === tabId);
  if (index < 0) return;
  const removed = tabs[index]!;
  const next = tabs.filter((tab) => tab.id !== tabId);
  const nextTabs = new Map(state.tabs);
  if (next.length === 0) nextTabs.delete(key);
  else nextTabs.set(key, next);
  const nextActive = new Map(state.active);
  const previousActive = state.active.get(key);
  const activeRemoved = previousActive === tabId || previousActive === undefined;
  if (next.length === 0) nextActive.delete(key);
  else if (activeRemoved) nextActive.set(key, next[Math.min(index, next.length - 1)]!.id);
  const nextOpen = new Set(state.open);
  if (next.length === 0) nextOpen.delete(key);
  let focusRequest = state.focusRequest;
  const nextActiveId = nextActive.get(key);
  if (state.focusRequest === removed.slotKey || (activeRemoved && nextActiveId !== undefined)) {
    focusRequest = nextActiveId === undefined ? null : terminalSlotKey(key, nextActiveId);
  }
  if (!nextOpen.has(key) && focusRequest !== null && terminalSlotBase(focusRequest) === key) focusRequest = null;
  store.set({ open: nextOpen, tabs: nextTabs, active: nextActive, focusRequest });
}

/** 草稿的终端交给了新建的任务：打开状态、标签列表、当前标签和待聚焦标签一起搬到任务键下。 */
export function rekeyTerminalOpen(from: DraftKey, to: TaskId): void {
  const state = store.get();
  const nextOpen = new Set(state.open);
  if (nextOpen.delete(from)) nextOpen.add(to);
  const nextTabs = new Map(state.tabs);
  const fromTabs = nextTabs.get(from);
  if (fromTabs !== undefined) {
    nextTabs.delete(from);
    const moved = fromTabs.map((tab) => ({ id: tab.id, slotKey: terminalSlotKey(to, tab.id) }));
    const existing = nextTabs.get(to) ?? EMPTY_TABS;
    nextTabs.set(to, [...existing, ...moved]);
  }
  const nextActive = new Map(state.active);
  const fromActive = nextActive.get(from);
  if (fromActive !== undefined) {
    nextActive.delete(from);
    nextActive.set(to, fromActive);
  }
  let focusRequest = state.focusRequest;
  if (focusRequest !== null && terminalSlotBase(focusRequest) === from) {
    const tabId = terminalSlotTab(focusRequest);
    focusRequest = tabId === null ? null : terminalSlotKey(to, tabId);
  }
  store.set({ open: nextOpen, tabs: nextTabs, active: nextActive, focusRequest });
}

/** 丢掉一个基础键的全部界面状态（任务移除 / 草稿清理 / 关闭整组终端）。 */
export function clearTerminalState(key: TerminalKey): void {
  const state = store.get();
  const nextOpen = new Set(state.open);
  nextOpen.delete(key);
  const nextTabs = new Map(state.tabs);
  nextTabs.delete(key);
  const nextActive = new Map(state.active);
  nextActive.delete(key);
  const focusRequest =
    state.focusRequest !== null && terminalSlotBase(state.focusRequest) === key ? null : state.focusRequest;
  store.set({ open: nextOpen, tabs: nextTabs, active: nextActive, focusRequest });
}

/** 面板挂载时调用：这次打开是不是用户主动要求的（是才抢焦点，切换任务时挂载的不抢）。只能取一次。 */
export function takeFocusRequest(slotKey: TerminalSlotKey): boolean {
  const state = store.get();
  if (state.focusRequest !== slotKey) return false;
  store.set({ ...state, focusRequest: null });
  return true;
}

export function useTerminalOpen(key: TerminalKey | null): boolean {
  return useStoreValue(store, (state) => key !== null && state.open.has(key));
}

/** 订阅一个任务 / 草稿的终端标签列表和当前标签 id。 */
export function useTerminalTabs(key: TerminalKey | null): { tabs: readonly TerminalTab[]; activeId: string | null } {
  const tabs = useStoreValue(store, (state) => (key === null ? EMPTY_TABS : (state.tabs.get(key) ?? EMPTY_TABS)));
  const activeId = useStoreValue(store, (state) => (key === null ? null : (state.active.get(key) ?? null)));
  return { tabs, activeId };
}

// 任务归档或移除：主进程已经结束了它的终端（全部标签），面板状态也丢掉。
window.studio.onTaskRemoved((taskId) => clearTerminalState(taskId));
