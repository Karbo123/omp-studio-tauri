// 工作流运行中尝试发送消息时的确认框：默认焦点在“是”（立即发送）；“否”把消息加入待发送队列，
// 等工作流和前面的工作都结束后自动发送；Esc / 点遮罩取消并保留草稿。
import { useState } from "react";
import { useT } from "../../i18n/use-t.ts";
import { Button } from "../../ui/controls.tsx";
import { Dialog } from "../../ui/Dialog.tsx";

export type WorkflowSendDecision = "send" | "defer" | "cancel";

export function WorkflowSendDialog({ onDecide }: { onDecide(decision: WorkflowSendDecision): void }) {
  const t = useT();
  const [decision, setDecision] = useState<WorkflowSendDecision | null>(null);
  const decide = (next: WorkflowSendDecision) => {
    if (decision === null) setDecision(next);
  };
  return (
    <Dialog
      open={decision === null}
      onClose={() => decide("cancel")}
      onExited={() => onDecide(decision ?? "cancel")}
      title={t("composer.workflowRunningTitle")}
      desc={t("composer.workflowRunningBody")}
      size="sm"
      hideClose
      testId="workflow-send-confirm"
      footer={
        <>
          <Button onClick={() => decide("defer")} testId="workflow-send-confirm-queue">
            {t("composer.workflowSendNo")}
          </Button>
          <Button
            variant="primary"
            data-autofocus=""
            onClick={() => decide("send")}
            testId="workflow-send-confirm-send"
          >
            {t("composer.workflowSendYes")}
          </Button>
        </>
      }
    />
  );
}
