// Dynamic workflow panel (right sidebar): same slot as the file/agents panels,
// so opening it closes the file preview; App closes the agents panel.
import type { TaskId } from "../../../../shared/ipc.ts";
import { useEffect, useState } from "react";
import { createStore, useStoreValue } from "../../store/create-store.ts";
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
 * 主进程读 omp 的插件登记文件，一个任务只问一次（插件是装 / 卸后才变，任务重开就会重新问）；还没答上来时不画。
 */
const available = new Map<TaskId, boolean>();

export function useWorkflowsAvailable(taskId: TaskId): boolean {
  const [value, setValue] = useState(available.get(taskId) ?? false);
  useEffect(() => {
    if (available.has(taskId)) return;
    let cancelled = false;
    window.studio.workflowsAvailable(taskId).then(
      (installed) => {
        available.set(taskId, installed);
        if (!cancelled) setValue(installed);
      },
      // 读不了登记文件（权限、格式变了）就当没装：按钮不出现，不报错。
      () => available.set(taskId, false),
    );
    return () => {
      cancelled = true;
    };
  }, [taskId]);
  return value;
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
