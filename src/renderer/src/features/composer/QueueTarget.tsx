// 待发送队列里每条消息的模型 / 思考档位胶囊：工作流等待队列和 omp 排队区共用同一套外观。
// 模型名过长时 CSS 省略，悬停 title 给出完整 name · provider/modelId 与思考档位。
import type { DeferredPromptModel } from "../../../../shared/ipc.ts";
import type { TFunction } from "../../../../shared/i18n/index.ts";
import { useT } from "../../i18n/use-t.ts";
import { thinkingLabel } from "./thinking-levels.ts";

export interface QueueTargetModel {
  provider: string;
  modelId: string;
  name: string;
}

export interface QueueTargetDisplay {
  modelText: string | null;
  levelText: string | null;
  title: string;
}

/** 纯文本视图：模型名、思考档位、悬停完整说明；没有快照时返回 null（整颗胶囊不画）。 */
export function queueTargetDisplay(
  model: DeferredPromptModel | QueueTargetModel | null,
  thinkingLevel: string | null | undefined,
  t: TFunction,
): QueueTargetDisplay | null {
  const rawLevel = thinkingLevel === null || thinkingLevel === undefined ? null : thinkingLevel;
  const levelKey =
    rawLevel !== null && rawLevel !== "" && rawLevel in thinkingLabel
      ? thinkingLabel[rawLevel as keyof typeof thinkingLabel]
      : undefined;
  const levelText =
    rawLevel === null || rawLevel === "" ? null : levelKey !== undefined ? t(levelKey) : rawLevel;
  if (model === null && levelText === null) return null;
  const fullId =
    model === null
      ? null
      : model.provider !== ""
        ? `${model.provider}/${model.modelId}`
        : model.modelId;
  const modelText = model === null ? null : model.name || fullId;
  // 运行中新建任务的占位模型只有可读名（provider 为空、modelId 就是名字）：别把同一个名字写两遍。
  const modelTitle = modelText === fullId ? modelText : `${modelText} · ${fullId}`;
  const title = [
    model === null ? null : modelTitle,
    levelText === null ? null : `${t("model.thinking")}: ${levelText}`,
  ]
    .filter((part): part is string => part !== null)
    .join("\n");
  return { modelText, levelText, title };
}

export function QueueTarget({
  model,
  thinkingLevel,
  testId,
}: {
  model: DeferredPromptModel | QueueTargetModel | null;
  thinkingLevel: string | null | undefined;
  testId?: string | undefined;
}) {
  const t = useT();
  const display = queueTargetDisplay(model, thinkingLevel, t);
  if (display === null) return null;
  return (
    <span
      className="deferred-target tsp-queue-target"
      data-testid={testId}
      title={display.title}
    >
      {display.modelText !== null && (
        <span className="deferred-target-model">{display.modelText}</span>
      )}
      {display.levelText !== null && (
        <span className="deferred-target-thinking">{display.levelText}</span>
      )}
    </span>
  );
}
