// 运行中手动切模型的判定（纯函数，单测直接覆盖）：选到和当前会话不同的模型才需要先问；
// 选“否”后暂存到下一轮，等会话空闲后再应用。上下文超过目标模型窗口时，立即应用会触发 omp 预压缩。
import type { ModelKey, TaskThinkingLevel } from "../../../../shared/ipc.ts";

export interface PendingTarget {
  model: { key: ModelKey };
  thinkingLevel: TaskThinkingLevel | null;
}

export function sameModelKey(
  a: ModelKey | null | undefined,
  b: ModelKey | null | undefined,
): boolean {
  return a != null && b != null && a.provider === b.provider && a.modelId === b.modelId;
}

/** 运行中选到和当前会话模型不同的模型，才弹确认框；选回当前模型或空闲时直接生效。 */
export function needsModelSwitchConfirm(
  running: boolean,
  sessionKey: ModelKey | null | undefined,
  targetKey: ModelKey,
): boolean {
  return running && !sameModelKey(sessionKey, targetKey);
}

/** 当前上下文 token 数已超过目标模型窗口：omp 会在切换前先用当前模型压缩。 */
export function exceedsContextWindow(
  tokens: number | null | undefined,
  contextWindow: number | null | undefined,
): boolean {
  return tokens != null && contextWindow != null && contextWindow > 0 && tokens > contextWindow;
}

/** 空闲后应用暂存目标时要做哪些事：模型是否要切、切完是否还要设档位（切模型时即使档位与旧模型相同也要重设）。 */
export function pendingApplyPlan(
  currentKey: ModelKey | null,
  currentThinking: TaskThinkingLevel | null,
  pending: PendingTarget,
): { applyModel: boolean; applyThinking: TaskThinkingLevel | null } {
  const applyModel = !sameModelKey(currentKey, pending.model.key);
  const applyThinking =
    pending.thinkingLevel !== null && (applyModel || currentThinking !== pending.thinkingLevel)
      ? pending.thinkingLevel
      : null;
  return { applyModel, applyThinking };
}

export function samePendingTarget(a: PendingTarget | undefined, b: PendingTarget | undefined): boolean {
  if (a === undefined || b === undefined) return false;
  return sameModelKey(a.model.key, b.model.key) && a.thinkingLevel === b.thinkingLevel;
}
