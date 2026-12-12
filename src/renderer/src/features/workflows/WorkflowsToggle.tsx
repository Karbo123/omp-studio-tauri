// Top-bar button to the left of the subagents toggle, as requested.
// Shown only when Dynamic Workflow is enabled in settings and the main process finds omp-dynamic-workflows
// installed for this task (the panel has no data without it).
import { useEffect } from "react";
import type { TaskId } from "../../../../shared/ipc.ts";
import { useT } from "../../i18n/use-t.ts";
import { WorkflowIcon } from "../../icons.tsx";
import { IconButton } from "../../ui/controls.tsx";
import {
  closeWorkflowsPanel,
  toggleWorkflowsPanel,
  useDynamicWorkflowEnabled,
  useWorkflowsAvailable,
  useWorkflowsPanel,
} from "./workflows-store.ts";

export function WorkflowsToggle({ taskId }: { taskId: TaskId }) {
  const t = useT();
  const enabled = useDynamicWorkflowEnabled();
  const open = useWorkflowsPanel()?.taskId === taskId;
  const installed = useWorkflowsAvailable(taskId);
  // 设置里关掉：入口马上消失，已经打开的面板也马上收起（不抢焦点）。
  useEffect(() => {
    if (!enabled) closeWorkflowsPanel(false);
  }, [enabled]);
  if (!enabled || !installed) return null;
  return (
    <IconButton
      label={t("workflows.panelLabel")}
      pressed={open}
      expanded={open}
      testId="topbar-workflows"
      onClick={() => toggleWorkflowsPanel(taskId)}
    >
      <WorkflowIcon size={16} />
    </IconButton>
  );
}
