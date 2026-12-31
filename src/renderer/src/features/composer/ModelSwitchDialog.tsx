// 运行中选到和当前会话不同的模型：问是否立即应用。默认焦点在“否”（Enter 默认否）：
// 否 = 把新模型 / 档位留到当前轮结束后再生效，本轮继续用原模型；是 = 立即切当前会话（可能先触发压缩）；
// Esc / 点遮罩 = 取消，不改变任何选择。
import { useState } from "react";
import type { ModelOption } from "../../../../shared/ipc.ts";
import { useT } from "../../i18n/use-t.ts";
import { Button } from "../../ui/controls.tsx";
import { Dialog } from "../../ui/Dialog.tsx";

export interface ModelSwitchRequest {
  /** 每次询问一个递增 key，退出动画里再次询问也能重新挂载。 */
  id: number;
  fromName: string;
  to: ModelOption;
  /** 当前上下文已超过目标模型窗口，立即应用会触发 omp 预压缩。 */
  overContext: boolean;
}

export type ModelSwitchDecision = "apply" | "defer" | "cancel";

export function ModelSwitchDialog({
  request,
  onDecide,
}: {
  request: ModelSwitchRequest;
  onDecide(decision: ModelSwitchDecision): void;
}) {
  const t = useT();
  const [decision, setDecision] = useState<ModelSwitchDecision | null>(null);
  const decide = (next: ModelSwitchDecision) => {
    if (decision === null) setDecision(next);
  };
  return (
    <Dialog
      open={decision === null}
      onClose={() => decide("cancel")}
      onExited={() => onDecide(decision ?? "cancel")}
      title={t("composer.modelSwitchTitle")}
      desc={t("composer.modelSwitchBody", { from: request.fromName, to: request.to.name })}
      size="sm"
      hideClose
      testId="model-switch-confirm"
      footer={
        <>
          <Button data-autofocus="" onClick={() => decide("defer")} testId="model-switch-confirm-no">
            {t("composer.modelSwitchNo")}
          </Button>
          <Button variant="primary" onClick={() => decide("apply")} testId="model-switch-confirm-yes">
            {t("composer.modelSwitchYes")}
          </Button>
        </>
      }
    >
      <p className="model-switch-note">{t("composer.modelSwitchDeferNote")}</p>
      {request.overContext && (
        <p className="model-switch-warning" data-testid="model-switch-compaction-warning">
          {t("composer.modelSwitchOverContext")}
        </p>
      )}
    </Dialog>
  );
}
