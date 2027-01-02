// 自然语言 Studio 命令的执行层：只被用户输入框的发送路径调用（actions.ts 的 sendDraft / DraftComposer.send）。
// 不暴露为 omp 工具，也不从 TSP 节点 / 模型输出进入；执行全部走已有的类型化 IPC。
import type {
  ApprovalMode,
  ModelKey,
  ModelOption,
  ProjectId,
  TaskId,
  TaskMode,
  TaskState,
  TaskThinkingLevel,
} from "../../../../shared/ipc.ts";
import type { MessageKey, TFunction } from "../../../../shared/i18n/index.ts";
import type { TaskCommand } from "../../../../shared/omp-output/index.ts";
import { parseToggleToast, SAVED_TO_CONFIG } from "../../../../shared/omp-output/toggles.ts";
import {
  resolveNewTaskDefault,
  thinkingLevelOptions,
} from "../../../../shared/ui/new-task-default.ts";
import { getSettingsSnapshot, getTask } from "../../store/index.ts";
import { pushToast } from "../dialogs/index.ts";
import { emitStudioCommand } from "../palette/studio-command.ts";
import { loadOmpConfig } from "../settings/config-store.ts";
import { confirmStudioCommand } from "./command-confirm.tsx";
import { chooseDraftModel, getDraftModelChoice, type DraftModelChoice } from "./draft-model-choice.ts";
import { sameModel } from "./model-groups.ts";
import {
  resolveApprovalAlias,
  resolveThinkingAlias,
  type NaturalCommand,
  type NaturalToggleName,
} from "./natural-command.ts";
import { resolveModelCommand, type SwitchModelCommand } from "./slash-args.ts";
import { clearPendingModel, peekPendingModel } from "./pending-model-store.ts";
import { stageModelChoiceWhileRunning, stageThinkingWhileRunning } from "./stage-model.ts";

export type NaturalCommandTarget =
  | { kind: "task"; taskId: TaskId }
  | { kind: "draft"; key: TaskId; projectId: ProjectId | null };

export type NaturalCommandOutcome = "done" | "cancelled";

/** 预期内的用户可读错误：发送路径直接把它作为 toast 正文，不走 describeError 的通用句。 */
export class NaturalCommandError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "NaturalCommandError";
  }
}

export function isNaturalCommandError(error: unknown): error is NaturalCommandError {
  return error instanceof NaturalCommandError;
}

const APPROVAL_MODE_KEY: Record<ApprovalMode, MessageKey> = {
  "always-ask": "approval.alwaysAsk",
  "always-ask-cached": "approval.alwaysAskCached",
  write: "approval.write",
  yolo: "approval.yolo",
};

const EFFORT_KEY: Record<TaskThinkingLevel, MessageKey> = {
  auto: "thinking.auto",
  off: "thinking.off",
  minimal: "thinking.minimal",
  low: "thinking.low",
  medium: "thinking.medium",
  high: "thinking.high",
  xhigh: "thinking.xhigh",
  max: "thinking.max",
  persistent: "thinking.persistent",
};

const TOGGLE_KEY: Record<NaturalToggleName, MessageKey> = {
  skillful: "toggles.skillful",
  extendedContext: "toggles.extendedContext",
  advisor: "toggles.advisor",
  computer: "toggles.computer",
};

function approvalName(t: TFunction, mode: ApprovalMode | null): string {
  return mode === null ? "?" : t(APPROVAL_MODE_KEY[mode]);
}

function effortName(t: TFunction, level: TaskThinkingLevel): string {
  return t(EFFORT_KEY[level]);
}

function requireTask(taskId: TaskId, t: TFunction): TaskState {
  const task = getTask(taskId);
  if (task === null) throw new NaturalCommandError(t("natural.taskMissing"));
  return task;
}

async function delay(ms: number): Promise<void> {
  const { promise, resolve } = Promise.withResolvers<void>();
  setTimeout(resolve, ms);
  return promise;
}

async function waitTaskMode(
  taskId: TaskId,
  predicate: (mode: TaskMode | null) => boolean,
  timeoutMs = 1200,
): Promise<boolean> {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (predicate(getTask(taskId)?.composerMode ?? null)) return true;
    await delay(40);
  }
  return false;
}

async function resolveProjectModel(
  projectId: ProjectId | null,
  choice: DraftModelChoice,
): Promise<{ model: ModelOption | null; levels: TaskThinkingLevel[] }> {
  const [models, defaults, omp] = await Promise.all([
    window.studio.listModels(true),
    window.studio.getModelDefaults(projectId),
    window.studio.getDefaultModel(),
  ]);
  const combined = {
    model: choice.model === null ? defaults.model : `${choice.model.provider}/${choice.model.modelId}`,
    thinkingLevel: choice.thinkingLevel ?? defaults.thinkingLevel,
  };
  const resolved = resolveNewTaskDefault(combined, omp, models);
  return { model: resolved.model, levels: resolved.levels };
}

// ───────── 模型 / 思考强度 ─────────

async function applyModelAction(
  action: SwitchModelCommand,
  models: readonly ModelOption[],
  t: TFunction,
): Promise<{ model: ModelOption | null; key: ModelKey; label: string; level: TaskThinkingLevel | null }> {
  const model = models.find((option) => sameModel(option.key, action.key)) ?? null;
  const label = model?.name ?? `${action.key.provider}/${action.key.modelId}`;
  if (action.level !== null) {
    const levels = thinkingLevelOptions(model, null);
    if (!levels.includes(action.level)) {
      throw new NaturalCommandError(
        t("natural.effortUnavailable", {
          name: effortName(t, action.level),
          levels:
            levels.length > 0
              ? levels.map((level) => effortName(t, level)).join(", ")
              : t("natural.effortNoSupport"),
        }),
      );
    }
  }
  return { model, key: action.key, label, level: action.level };
}

async function switchTaskModel(taskId: TaskId, target: string, t: TFunction): Promise<NaturalCommandOutcome> {
  const task = requireTask(taskId, t);
  const models = await window.studio.listTaskModels(taskId);
  const action = resolveModelCommand(target, models);
  if (action.kind === "omp") throw new NaturalCommandError(t("natural.modelNotFound", { name: target }));
  if (action.kind === "picker") {
    emitStudioCommand("model", action.request);
    pushToast({ level: "info", message: t("natural.modelAmbiguous", { name: target }) });
    return "done";
  }
  const chosen = await applyModelAction(action, models, t);
  const same = task.model !== null && sameModel(task.model.key, chosen.key);
  if (same && chosen.level === null) {
    pushToast({ message: t("natural.modelAlready", { model: chosen.label }) });
    return "done";
  }
  const option = chosen.model ?? models.find((model) => sameModel(model.key, chosen.key)) ?? null;
  if (option !== null && stageModelChoiceWhileRunning(taskId, option, chosen.level)) {
    pushToast({
      message:
        peekPendingModel(taskId) === undefined
          ? t("natural.modelAlready", { model: chosen.label })
          : chosen.level === null
            ? t("natural.modelStaged", { model: chosen.label })
            : t("natural.modelStagedEffort", { model: chosen.label, level: effortName(t, chosen.level) }),
    });
    return "done";
  }
  clearPendingModel(taskId);
  if (!same) await window.studio.setTaskModel(taskId, chosen.key);
  if (chosen.level !== null) await window.studio.setTaskThinkingLevel(taskId, chosen.level);
  pushToast({
    message:
      chosen.level === null
        ? t("natural.modelSet", { model: chosen.label })
        : t("natural.modelSetEffort", { model: chosen.label, level: effortName(t, chosen.level) }),
  });
  return "done";
}

async function switchDraftModel(
  key: TaskId,
  target: string,
  t: TFunction,
): Promise<NaturalCommandOutcome> {
  const models = await window.studio.listModels(true);
  const action = resolveModelCommand(target, models);
  if (action.kind === "omp") throw new NaturalCommandError(t("natural.modelNotFound", { name: target }));
  if (action.kind === "picker") {
    emitStudioCommand("model", action.request);
    pushToast({ level: "info", message: t("natural.modelAmbiguous", { name: target }) });
    return "done";
  }
  const chosen = await applyModelAction(action, models, t);
  const existing = getDraftModelChoice(key);
  const levels = thinkingLevelOptions(chosen.model, null);
  if (existing.model !== null && sameModel(existing.model, chosen.key) && chosen.level === null) {
    pushToast({ message: t("natural.modelAlready", { model: chosen.label }) });
    return "done";
  }
  let nextLevel: TaskThinkingLevel | null | undefined = chosen.level;
  if (nextLevel === undefined || nextLevel === null) {
    if (existing.thinkingLevel !== null && !levels.includes(existing.thinkingLevel)) nextLevel = null;
    else nextLevel = undefined;
  }
  chooseDraftModel(key, {
    model: chosen.key,
    ...(nextLevel !== undefined ? { thinkingLevel: nextLevel } : {}),
  });
  pushToast({
    message:
      chosen.level === null
        ? t("natural.modelSet", { model: chosen.label })
        : t("natural.modelSetEffort", { model: chosen.label, level: effortName(t, chosen.level) }),
  });
  return "done";
}

async function setTaskEffort(taskId: TaskId, requested: string, t: TFunction): Promise<NaturalCommandOutcome> {
  const task = requireTask(taskId, t);
  let model = task.model;
  let levels = thinkingLevelOptions(model, task.thinkingLevels);
  if (model === null) {
    const fallback = await resolveProjectModel(task.projectId, { model: null, thinkingLevel: null });
    model = fallback.model;
    levels = fallback.levels;
  }
  if (levels.length === 0) throw new NaturalCommandError(t("natural.effortNoSupport"));
  const wanted = resolveThinkingAlias(requested);
  if (wanted === null || !levels.includes(wanted)) {
    throw new NaturalCommandError(
      t("natural.effortUnavailable", {
        name: wanted === null ? requested : effortName(t, wanted),
        levels: levels.map((level) => effortName(t, level)).join(", "),
      }),
    );
  }
  if (stageThinkingWhileRunning(taskId, wanted)) {
    pushToast({
      message:
        peekPendingModel(taskId) === undefined
          ? t("natural.effortSet", { level: effortName(t, wanted) })
          : t("natural.effortStaged", { level: effortName(t, wanted) }),
    });
    return "done";
  }
  clearPendingModel(taskId);
  await window.studio.setTaskThinkingLevel(taskId, wanted);
  pushToast({ message: t("natural.effortSet", { level: effortName(t, wanted) }) });
  return "done";
}

async function setDraftEffort(
  key: TaskId,
  projectId: ProjectId | null,
  requested: string,
  t: TFunction,
): Promise<NaturalCommandOutcome> {
  const { levels } = await resolveProjectModel(projectId, getDraftModelChoice(key));
  if (levels.length === 0) throw new NaturalCommandError(t("natural.effortNoSupport"));
  const wanted = resolveThinkingAlias(requested);
  if (wanted === null || !levels.includes(wanted)) {
    throw new NaturalCommandError(
      t("natural.effortUnavailable", {
        name: wanted === null ? requested : effortName(t, wanted),
        levels: levels.map((level) => effortName(t, level)).join(", "),
      }),
    );
  }
  chooseDraftModel(key, { thinkingLevel: wanted });
  pushToast({ message: t("natural.effortSet", { level: effortName(t, wanted) }) });
  return "done";
}

// ───────── Plan / Build 模式 ─────────

async function enterPlanMode(taskId: TaskId, t: TFunction): Promise<NaturalCommandOutcome> {
  const task = requireTask(taskId, t);
  if (task.goal !== null) throw new NaturalCommandError(t("modes.blocked.goal"));
  let mode = task.composerMode;
  if (mode?.kind === "plan") {
    if (!mode.paused) {
      pushToast({ message: t("natural.modePlanAlready") });
      return "done";
    }
    // Plan (paused) -> 关闭 -> 再开启，保证最终是 Plan 而不是暂停态。
    await window.studio.runTaskCommand(taskId, { kind: "plan" });
    const disabled = await waitTaskMode(taskId, (current) => current?.kind !== "plan");
    if (!disabled) {
      pushToast({ message: t("natural.modePending") });
      return "done";
    }
    mode = getTask(taskId)?.composerMode ?? null;
  }
  // omp 的模式互斥：退出当前其它模式后进入 Plan。
  if (mode?.kind === "vibe") {
    await window.studio.runTaskCommand(taskId, { kind: "vibe" });
    await waitTaskMode(taskId, (current) => current?.kind !== "vibe");
  } else if (mode?.kind === "loop") {
    await window.studio.runTaskCommand(taskId, { kind: "loopStop" });
    await waitTaskMode(taskId, (current) => current?.kind !== "loop");
  } else if (mode?.kind === "prewalk") {
    await window.studio.runTaskCommand(taskId, { kind: "prewalk", op: "off" });
    await waitTaskMode(taskId, (current) => current?.kind !== "prewalk");
  }
  await window.studio.runTaskCommand(taskId, { kind: "plan" });
  const active = await waitTaskMode(
    taskId,
    (current) => current?.kind === "plan" && !current.paused,
    1500,
  );
  pushToast({ message: active ? t("natural.modePlanOn") : t("natural.modePending") });
  return "done";
}

async function enterBuildMode(taskId: TaskId, t: TFunction): Promise<NaturalCommandOutcome> {
  const task = requireTask(taskId, t);
  const mode = task.composerMode;
  if (mode === null) {
    pushToast({ message: t("natural.modeBuildAlready") });
    return "done";
  }
  if (mode.kind === "plan") {
    // Plan 开：一次 /plan 到 paused（无已有计划时）；已有计划时 omp 可能先弹确认。
    await window.studio.runTaskCommand(taskId, { kind: "plan" });
    const paused = await waitTaskMode(
      taskId,
      (current) => !(current?.kind === "plan" && !current.paused),
    );
    if (!paused) {
      pushToast({ message: t("natural.modePending") });
      return "done";
    }
    const next = getTask(taskId)?.composerMode ?? null;
    if (next?.kind === "plan" && next.paused) {
      await window.studio.runTaskCommand(taskId, { kind: "plan" });
      const off = await waitTaskMode(taskId, (current) => current?.kind !== "plan");
      if (!off) {
        pushToast({ message: t("natural.modePending") });
        return "done";
      }
    }
  } else if (mode.kind === "vibe") {
    await window.studio.runTaskCommand(taskId, { kind: "vibe" });
    const off = await waitTaskMode(taskId, (current) => current?.kind !== "vibe");
    if (!off) {
      pushToast({ message: t("natural.modePending") });
      return "done";
    }
  } else if (mode.kind === "loop") {
    await window.studio.runTaskCommand(taskId, { kind: "loopStop" });
    const off = await waitTaskMode(taskId, (current) => current?.kind !== "loop");
    if (!off) {
      pushToast({ message: t("natural.modePending") });
      return "done";
    }
  } else if (mode.kind === "prewalk") {
    await window.studio.runTaskCommand(taskId, { kind: "prewalk", op: "off" });
    const off = await waitTaskMode(taskId, (current) => current?.kind !== "prewalk");
    if (!off) {
      pushToast({ message: t("natural.modePending") });
      return "done";
    }
  }
  const after = getTask(taskId)?.composerMode ?? null;
  if (after?.kind === "plan") {
    pushToast({ message: t("natural.modePending") });
    return "done";
  }
  pushToast({ message: t("natural.modeBuildOn") });
  return "done";
}

// ───────── 审批模式（omp tools.approvalMode）─────────

async function setApprovalMode(
  projectId: ProjectId | null,
  requested: string,
  t: TFunction,
): Promise<NaturalCommandOutcome> {
  const target = resolveApprovalAlias(requested);
  if (target === null) {
    throw new NaturalCommandError(t("natural.approvalUnknown", { name: requested }));
  }
  const current = await window.studio.getApprovalMode(projectId);
  if (current.source === "project") throw new NaturalCommandError(t("natural.approvalProjectLocked"));
  if (current.mode === target) {
    pushToast({ message: t("natural.approvalAlready", { mode: approvalName(t, target) }) });
    return "done";
  }
  if (target === "yolo" && getSettingsSnapshot()?.yoloConfirmed !== true) {
    const ok = await confirmStudioCommand({
      title: t("approval.yoloConfirmTitle"),
      body: t("approval.yoloConfirmBody"),
      confirmLabel: t("approval.yoloConfirmYes"),
      danger: true,
      testId: "natural-yolo-confirm",
    });
    if (!ok) return "cancelled";
    await window.studio.setYoloConfirmed();
  }
  const result = await window.studio.setOmpConfig("tools.approvalMode", JSON.stringify(target));
  if (result.overriddenBy || result.fallbackEnv) {
    throw new NaturalCommandError(
      t("natural.approvalOverride", {
        source: result.overriddenBy ?? `${t("approval.sourceGlobal")} (${result.fallbackEnv})`,
      }),
    );
  }
  await loadOmpConfig(true);
  const after = await window.studio.getApprovalMode(projectId);
  if (after.mode !== target) {
    throw new NaturalCommandError(t("natural.approvalMismatch", { mode: approvalName(t, after.mode) }));
  }
  pushToast({
    level: target === "yolo" ? "warning" : "info",
    message: t("natural.approvalSet", { mode: approvalName(t, target) }),
  });
  return "done";
}

// ───────── Studio 设置：Dynamic Workflow ─────────

async function setDynamicWorkflow(on: boolean, t: TFunction): Promise<NaturalCommandOutcome> {
  const current = getSettingsSnapshot()?.dynamicWorkflowEnabled;
  if (current === on) {
    pushToast({ message: t(on ? "natural.dynamicWorkflowAlreadyOn" : "natural.dynamicWorkflowAlreadyOff") });
    return "done";
  }
  await window.studio.setDynamicWorkflowEnabled(on);
  pushToast({ message: t(on ? "natural.dynamicWorkflowOn" : "natural.dynamicWorkflowOff") });
  return "done";
}

// ───────── 会话开关（skillful / extendedContext / advisor / computer）─────────

async function setSessionToggle(
  taskId: TaskId,
  name: NaturalToggleName,
  on: boolean,
  t: TFunction,
): Promise<NaturalCommandOutcome> {
  const task = requireTask(taskId, t);
  if (name === "computer" && on && task.sessionToggles.computer !== true) {
    const ok = await confirmStudioCommand({
      title: t("toggles.computerConfirmTitle"),
      body: t("toggles.computerConfirmBody"),
      confirmLabel: t("toggles.computerConfirmYes"),
      testId: "natural-computer-confirm",
    });
    if (!ok) return "cancelled";
  }
  const command: TaskCommand = { kind: "toggle", name, on };
  const { text } = await window.studio.runTaskCommand(taskId, command);
  if (SAVED_TO_CONFIG.has(name)) await loadOmpConfig();
  if (text.trim() !== "" && parseToggleToast(text) === null) {
    pushToast({ level: "info", message: text });
  } else {
    pushToast({
      message: t(on ? "natural.toggleOn" : "natural.toggleOff", { name: t(TOGGLE_KEY[name]) }),
    });
  }
  return "done";
}

export async function executeNaturalCommand(
  command: NaturalCommand,
  target: NaturalCommandTarget,
  t: TFunction,
): Promise<NaturalCommandOutcome> {
  switch (command.kind) {
    case "model":
      return target.kind === "task"
        ? switchTaskModel(target.taskId, command.target, t)
        : switchDraftModel(target.key, command.target, t);
    case "effort":
      return target.kind === "task"
        ? setTaskEffort(target.taskId, command.requested, t)
        : setDraftEffort(target.key, target.projectId, command.requested, t);
    case "mode":
      if (target.kind !== "task") throw new NaturalCommandError(t("natural.taskOnly"));
      return command.mode === "plan" ? enterPlanMode(target.taskId, t) : enterBuildMode(target.taskId, t);
    case "approval":
      return setApprovalMode(target.kind === "task" ? requireTask(target.taskId, t).projectId : target.projectId, command.requested, t);
    case "dynamicWorkflow":
      return setDynamicWorkflow(command.on, t);
    case "sessionToggle":
      if (target.kind !== "task") throw new NaturalCommandError(t("natural.taskOnly"));
      return setSessionToggle(target.taskId, command.name, command.on, t);
  }
}
