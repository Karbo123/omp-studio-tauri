// 运行中切换模型 / 思考档位：只把“待应用目标”写进 pending-model-store，不调 setTaskModel / setTaskThinkingLevel，
// 正在进行的会话保持原设置；输入框模型旁的“立即应用”按钮可点时才由 Composer 真正应用，否则本轮结束（idle）自动应用。
// 斜杠命令（/model、/effort）和自然语言命令也走这里，避免绕过按钮直接切了进行中的会话。
import type { ModelOption, TaskId, TaskState, TaskThinkingLevel } from "../../../../shared/ipc.ts";
import { getTask } from "../../store/index.ts";
import { hasPendingChange, sameModelKey } from "./model-switch.ts";
import { clearPendingModel, peekPendingModel, setPendingModel } from "./pending-model-store.ts";

function isRunningTask(task: TaskState | null | undefined): task is TaskState {
  return task != null && (task.status === "running" || task.status === "needs_you");
}

/**
 * 运行中选模型（含模型选择器里同时选的思考档位）：暂存目标并返回 true；不在运行返回 false，调用方照常立即应用。
 * 选回当前会话的模型 / 档位时清掉暂存；点的是已暂存的同一模型且没指定新档位则保持不动。
 */
export function stageModelChoiceWhileRunning(
  taskId: TaskId,
  option: ModelOption,
  level: TaskThinkingLevel | null,
): boolean {
  const task = getTask(taskId);
  if (!isRunningTask(task)) return false;
  const pending = peekPendingModel(taskId);
  if (pending !== undefined && sameModelKey(pending.model.key, option.key) && level === null) return true;
  const target = { model: option, thinkingLevel: level };
  if (!hasPendingChange(task.model?.key ?? null, task.thinkingLevel, target)) clearPendingModel(taskId);
  else setPendingModel(taskId, target);
  return true;
}

/**
 * 运行中改思考档位：暂存到当前暂存模型（或正在用的会话模型）并返回 true；不在运行 / 还没有模型返回 false。
 * 改回会话当前档位时清掉暂存目标。
 */
export function stageThinkingWhileRunning(taskId: TaskId, level: TaskThinkingLevel): boolean {
  const task = getTask(taskId);
  if (!isRunningTask(task)) return false;
  const pending = peekPendingModel(taskId);
  const model = pending?.model ?? task.model;
  if (model === null) return false;
  const target = { model, thinkingLevel: level };
  if (!hasPendingChange(task.model?.key ?? null, task.thinkingLevel, target)) clearPendingModel(taskId);
  else setPendingModel(taskId, target);
  return true;
}
