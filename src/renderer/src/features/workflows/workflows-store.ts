// Dynamic workflow panel (right sidebar): same slot as the file/agents panels,
// so opening it closes the file preview; App closes the agents panel.
import type { TaskId } from "../../../../shared/ipc.ts";
import { useEffect, useState } from "react";
import { createStore, useStoreValue } from "../../store/create-store.ts";
import { useSettings } from "../../store/settings-store.ts";
import { closeFilePreview } from "../file-preview/preview-store.ts";

interface WorkflowsPanelState {
  taskId: TaskId;
  /** Selected run id; null = follow the newest run. */
  selected: string | null;
}

const store = createStore<WorkflowsPanelState | null>(null);
let returnFocus: HTMLElement | null = null;

function rememberFocus(): void {
  if (store.get() !== null) return;
  const active = document.activeElement;
  returnFocus = active instanceof HTMLElement && active !== document.body ? active : null;
}

function openWorkflowsPanel(taskId: TaskId, runId?: string): void {
  const current = store.get();
  closeFilePreview();
  rememberFocus();
  const selected = runId ?? (current?.taskId === taskId ? current.selected : null);
  if (current?.taskId === taskId && current.selected === selected) return;
  store.set({ taskId, selected });
}

export function toggleWorkflowsPanel(taskId: TaskId): void {
  if (store.get()?.taskId === taskId) closeWorkflowsPanel();
  else openWorkflowsPanel(taskId);
}

export function selectWorkflowRun(runId: string): void {
  const current = store.get();
  if (current === null || current.selected === runId) return;
  store.set({ ...current, selected: runId });
}

export function closeWorkflowsPanel(restoreFocus = true): void {
  if (store.get() === null) return;
  store.set(null);
  const target = returnFocus;
  returnFocus = null;
  if (restoreFocus && target?.isConnected) target.focus();
}

export function useWorkflowsPanel(): WorkflowsPanelState | null {
  return useStoreValue(store, (state) => state);
}

/**
 * 这个任务的项目装了 omp-dynamic-workflows 插件吗：右上角的 workflow 入口只在装了以后出现（没装时面板永远是空的）。
 * 主进程读 omp 的插件登记文件，一个任务只问一次（插件是装 / 卸后才变，任务重开或改设置时重新问）；还没答上来时不画。
 */
const available = new Map<TaskId, boolean>();

/**
 * 设置里的 Dynamic Workflow 开关（默认关）：关了就不画入口、不问插件，也不留旧任务的答案。
 * 设置页不在对话视图里，入口组件这时是卸载的，所以改设置的地方用 applyDynamicWorkflowSetting 先作废缓存。
 */
export function useDynamicWorkflowEnabled(): boolean {
  return useSettings()?.dynamicWorkflowEnabled ?? false;
}

/**
 * 用户在设置里拨了 Dynamic Workflow：每个任务的“装没装”缓存作废（否则开了插件还会读到旧的 false）；
 * 关掉时把开着的工作流面板立即收起。设置页在对话视图外，右上角入口这时是卸载的，所以关面板不能只靠 WorkflowsToggle。
 */
export function applyDynamicWorkflowSetting(enabled: boolean): void {
  available.clear();
  if (!enabled) closeWorkflowsPanel(false);
}

export function useWorkflowsAvailable(taskId: TaskId): boolean {
  const enabled = useDynamicWorkflowEnabled();
  const [value, setValue] = useState(() => available.get(taskId) ?? false);
  useEffect(() => {
    if (!enabled) {
      // 关掉时清空缓存：再打开时插件可能刚装上，不能复用旧的 false。
      available.clear();
      setValue(false);
      return;
    }
    const cached = available.get(taskId);
    if (cached !== undefined) {
      setValue(cached);
      return;
    }
    let cancelled = false;
    window.studio.workflowsAvailable(taskId).then(
      (installed) => {
        if (cancelled) return;
        available.set(taskId, installed);
        setValue(installed);
      },
      // 读不了登记文件（权限、格式变了）就当没装：按钮不出现，不报错。
      () => {
        if (cancelled) return;
        available.set(taskId, false);
        setValue(false);
      },
    );
    return () => {
      cancelled = true;
    };
  }, [taskId, enabled]);
  return enabled && value;
}

/**
 * 面板里的 Web 控制台地址：插件按会话把带 token 的地址写在 run record 旁边。
 * `refreshKey` 用 run 的 updatedAt，run 一动就再读一次；读不到时按钮不出现，地址还在时不闪。
 */
export function useWorkflowWebConsole(taskId: TaskId, refreshKey: string | null): string | null {
  const [url, setUrl] = useState<string | null>(null);
  useEffect(() => {
    let cancelled = false;
    window.studio.getWorkflowWebConsole(taskId).then(
      (value) => {
        if (!cancelled) setUrl(value);
      },
      () => {
        if (!cancelled) setUrl(null);
      },
    );
    return () => {
      cancelled = true;
    };
  }, [taskId, refreshKey]);
  return url;
}
