// 输入框模型胶囊右边的“立即应用”按钮（spec 4.14 工具行）：平时灰色禁用；运行中的会话暂存了不同的模型 /
// 思考档位时点亮成强调色，按下才把当前设置应用到进行中的主会话；应用成功后没有差异，恢复灰色禁用。
import { useT } from "../../i18n/use-t.ts";
import { Send } from "../../icons.tsx";
import { IconButton } from "../../ui/controls.tsx";

export function ModelApplyButton({
  active,
  applying,
  onClick,
}: {
  /** 运行中且暂存目标跟当前会话仍有差别。 */
  active: boolean;
  /** 正在调用 setTaskModel / setTaskThinkingLevel，防重复点击并显示转圈。 */
  applying: boolean;
  onClick(): void;
}) {
  const t = useT();
  return (
    <IconButton
      label={t("composer.applyModel")}
      tip={active ? t("composer.applyModelTip") : t("composer.applyModelDisabledTip")}
      className="model-apply-btn"
      testId="model-apply-button"
      data-active={active || undefined}
      disabled={!active || applying}
      loading={applying}
      onClick={onClick}
    >
      <Send />
    </IconButton>
  );
}
