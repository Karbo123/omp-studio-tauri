// 输入框的几个动作：发送、停止并取回排队消息。Composer 和命令面板的事件都走这里。
import { reportError } from "../../ui/errors.ts";
import type { DeferPromptInput, ModelKey, PromptInput, TaskId, TaskThinkingLevel } from "../../../../shared/ipc.ts";
import type { TFunction } from "../../../../shared/i18n/index.ts";
import { pushToast } from "../dialogs/index.ts";
import { requestStickToBottom } from "../conversation/scroll-bus.ts";
import { appendToDraft, clearDraft, getDraft, restoreDraft } from "./draft-store.ts";
import { buildSubmission } from "./composer-tokens.ts";
import { stopToasts } from "./stop-outcome.ts";
import { findStudioSlash, handledCommands, type SlashRunResult } from "./studio-slash.ts";
import { studioSlashCommands } from "./studio-slash-table.ts";
import { recordSubmittedSlashCommands } from "./slash-usage.ts";
import { parseNaturalCommand } from "./natural-command.ts";
import { executeNaturalCommand, isNaturalCommandError } from "./natural-command-runner.ts";

export type Delivery = "steer" | "followUp";
export type WorkflowSendChoice = "send" | "defer" | "cancel";

export interface PromptTargetSnapshot {
  model: ModelKey;
  modelName: string;
  thinkingLevel: TaskThinkingLevel | null;
}

export interface SendDraftOptions {
  /** 工作流运行中：发送前询问用户；返回 send 立即发送、defer 排队等工作流和前面的工作结束、cancel 保留草稿。 */
  confirmWorkflow?: (() => Promise<WorkflowSendChoice>) | undefined;
  /** 用户确认提交（普通发送或加入等待工作流的队列）时调用一次；此时草稿还没有被清空。 */
  onSubmitted?: (() => void) | undefined;
  /** 按下发送键时输入框里的模型 / 思考档位，工作流运行中“否”加入队列时一起记住。 */
  target?: PromptTargetSnapshot | null | undefined;
}

/**
 * 发送草稿。先清空输入框（乐观），发送失败再放回去并提示；发送后强制吸底。
 * studio 接管的斜杠命令（studio-slash-table.ts）不发给 omp；别的 `/` `!` 开头的文字原样交给 omp（它自己处理并在过程区里画界面）。
 */
export async function sendDraft(
  taskId: TaskId,
  whenBusy: Delivery,
  t: TFunction,
  options: SendDraftOptions = {},
): Promise<void> {
  const draft = getDraft(taskId);
  // 粘贴占位符换回原文、图片占位符按出现的编号重排（和 omp 提交时一样，composer-tokens.ts）。
  const submission = buildSubmission(draft);
  const text = submission.text.trim();
  if (text === "" && submission.images.length === 0 && submission.files.length === 0) return;
  const studio = submission.images.length === 0 ? findStudioSlash(text, handledCommands(studioSlashCommands)) : null;
  const noAttachments = submission.images.length === 0 && submission.files.length === 0;
  // 用户自然语言命令：只在用户提交整条输入时解析；带附件 / 斜杠命令 / 模型输出都不走这里。
  const natural = studio === null && noAttachments ? parseNaturalCommand(text) : null;
  let cleared = false;
  let recorded = false;
  const markSubmitted = () => {
    if (recorded) return;
    recorded = true;
    options.onSubmitted?.();
  };
  if (studio !== null) {
    markSubmitted();
    clearDraft(taskId);
    cleared = true;
    let outcome: SlashRunResult | void;
    try {
      outcome = await studio.command.run(taskId, studio.args, t);
    } catch (error) {
      restoreDraft(taskId, draft);
      reportError(t, error);
      return;
    }
    // studio 认得这条命令的参数就办完了；不认得（"omp"）时原文照常发给 omp。
    if (outcome !== "omp") {
      // 只在执行成功后记频率（Tab 补全不记；失败会把草稿放回去，再发一次才算一次）。
      recordSubmittedSlashCommands(text, studioSlashCommands);
      return;
    }
  }
  if (natural !== null) {
    markSubmitted();
    clearDraft(taskId);
    cleared = true;
    try {
      const outcome = await executeNaturalCommand(natural, { kind: "task", taskId }, t);
      if (outcome === "cancelled") restoreDraft(taskId, draft);
    } catch (error) {
      restoreDraft(taskId, draft);
      if (isNaturalCommandError(error)) pushToast({ level: "error", message: error.message });
      else reportError(t, error);
    }
    return;
  }
  const decision = options.confirmWorkflow === undefined ? "send" : await options.confirmWorkflow();
  if (decision === "cancel") {
    if (cleared) restoreDraft(taskId, draft);
    return;
  }
  if (!cleared) {
    markSubmitted();
    clearDraft(taskId);
    cleared = true;
  }
  requestStickToBottom(taskId);
  const input: PromptInput = {
    text,
    ...(submission.images.length > 0 ? { images: submission.images } : {}),
    ...(submission.files.length > 0 ? { fileIds: submission.files.map((file) => file.id) } : {}),
    whenBusy,
  };
  try {
    if (decision === "defer") {
      const queued: DeferPromptInput = {
        ...input,
        ...(options.target !== null && options.target !== undefined
          ? {
              model: {
                provider: options.target.model.provider,
                modelId: options.target.model.modelId,
                name: options.target.modelName,
              },
              ...(options.target.thinkingLevel !== null ? { thinkingLevel: options.target.thinkingLevel } : {}),
            }
          : {}),
      };
      await window.studio.deferPrompt(taskId, queued);
      pushToast({ message: t("composer.workflowQueued") });
    } else {
      await window.studio.sendPrompt(taskId, input);
    }
    // 发给 omp 的 `/命令`（含正文里的 `/skill:名字`）也只在这里记一次：studio 接管的那条在上面已经 return 了。
    recordSubmittedSlashCommands(text, studioSlashCommands);
  } catch (error) {
    restoreDraft(taskId, draft);
    reportError(t, error, t("msg.sendFailed"));
  }
}

/** 停止：撤回排队消息并中止；返回的消息按原文追加回草稿。 */
export async function stopAndRestore(taskId: TaskId, t: TFunction): Promise<void> {
  try {
    const restored = await window.studio.stopTask(taskId);
    const queued = [...restored.steering, ...restored.followUp];
    if (queued.length > 0) appendToDraft(taskId, queued);
    for (const toast of stopToasts(restored)) {
      const message = toast.count === undefined ? t(toast.key) : t(toast.key, { count: toast.count });
      pushToast(toast.level ? { level: toast.level, message } : { message });
    }
  } catch (error) {
    reportError(t, error);
  }
}
