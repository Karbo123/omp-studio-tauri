// 运行中暂存模型 / 思考档位的判定（纯函数，单测直接覆盖）：运行中改设置只写待应用目标，不碰进行中的会话；
// 用户点输入框旁的“立即应用”按钮才应用，否则等这一轮结束（idle）再应用。切模型时若上下文超过目标窗口，omp 会先预压缩。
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

/** 暂存目标跟当前会话设置是否还有差别：有差别 = 需要应用（“立即应用”按钮可点 / 下一轮还要切）。 */
export function hasPendingChange(
  currentKey: ModelKey | null | undefined,
  currentThinking: TaskThinkingLevel | null | undefined,
  pending: PendingTarget,
): boolean {
  const plan = pendingApplyPlan(currentKey ?? null, currentThinking ?? null, pending);
  return plan.applyModel || plan.applyThinking !== null;
}
