// 对话里每处模型调用的「调用署名」：模型可读名 · 思考档位。
// 设计口径照过程区的次级元信息（工具时间、用量脚注）：--fs-2xs / --text-3、不铺底色、不描边、不占胶囊，
// 悬停时给完整可读名、provider/modelId 和思考档位；模型名过长省略，档位始终完整。
import { createContext, useContext } from "react";
import { useT } from "../../i18n/use-t.ts";
import { queueTargetDisplay } from "../composer/QueueTarget.tsx";
import type { CallModelInfo, CallModelLookup } from "./call-model.ts";

const NO_LOOKUP: CallModelLookup = {
  assistant: new Map(),
  tools: new Map(),
  modelNames: {},
};

const CallModelLookupContext = createContext<CallModelLookup>(NO_LOOKUP);
export const CallModelLookupProvider = CallModelLookupContext.Provider;

export function useCallModelLookup(): CallModelLookup {
  return useContext(CallModelLookupContext);
}

/** 助手列把自己那次调用的模型传给列内的思考行（思考行不知道父列 id）。 */
export const AssistantCallModelContext = createContext<CallModelInfo | null>(null);
export const AssistantCallModelProvider = AssistantCallModelContext.Provider;

export function useAssistantCallModel(): CallModelInfo | null {
  return useContext(AssistantCallModelContext);
}

/** 这个助手列有没有每轮用量行（omp 实时发的或 studio 补的）：有的话回答的调用署名并入那条页脚，不单独占一行。 */
const AssistantUsageFooterContext = createContext(false);
export const AssistantUsageFooterProvider = AssistantUsageFooterContext.Provider;

export function useAssistantUsageFooter(): boolean {
  return useContext(AssistantUsageFooterContext);
}

/** 任务当前模型 / 思考档位（运行中还没落盘的最后一条回复的兜底）。 */
export function liveCallModel(
  model: { provider: string; modelId: string; name: string } | null,
  thinkingLevel: string | null,
): CallModelInfo | null {
  if (model === null && (thinkingLevel === null || thinkingLevel === "")) return null;
  return {
    provider: model?.provider ?? "",
    modelId: model?.modelId ?? "",
    modelName: model?.name !== undefined && model.name !== "" ? model.name : null,
    thinkingLevel,
  };
}

function targetOf(model: CallModelInfo) {
  const hasModel = model.modelId !== "" || model.modelName !== null || model.provider !== "";
  if (!hasModel) return null;
  return {
    provider: model.provider,
    modelId: model.modelId,
    name: model.modelName ?? model.modelId,
  };
}

export function CallModelMeta({
  model,
  extraModels = [],
  testId = "tsp-call-meta",
}: {
  model: CallModelInfo | null | undefined;
  /** 连续工具组里除主模型外的其他模型 / 档位组合：同行只写 `+N`，悬停里逐行给出完整信息。 */
  extraModels?: readonly CallModelInfo[];
  testId?: string;
}) {
  const t = useT();
  if (model === null || model === undefined) return null;
  const display = queueTargetDisplay(targetOf(model), model.thinkingLevel, t);
  if (display === null) return null;
  const title = [
    display.title,
    ...extraModels.flatMap((extra) => {
      const shown = queueTargetDisplay(targetOf(extra), extra.thinkingLevel, t);
      return shown === null ? [] : [shown.title];
    }),
  ].join("\n");
  const fullId =
    model.provider !== ""
      ? `${model.provider}/${model.modelId}`
      : model.modelId !== ""
        ? model.modelId
        : undefined;
  return (
    <span
      className="tsp-call-meta"
      data-testid={testId}
      data-level={model.thinkingLevel ?? undefined}
      data-model={fullId}
      title={title}
      aria-label={title}
    >
      {display.modelText !== null && <span className="tsp-call-meta-name">{display.modelText}</span>}
      {display.levelText !== null && <span className="tsp-call-meta-level">{display.levelText}</span>}
      {extraModels.length > 0 && (
        <span className="tsp-call-meta-more" data-testid={`${testId}-more`}>
          +{extraModels.length}
        </span>
      )}
    </span>
  );
}
