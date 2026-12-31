// 输入框 + 底部栈（门槽、编辑器建议条、队列条）。发送行为表见 spec 4.14，按键判定在 send-logic.ts。
import { memo, useCallback, useEffect, useMemo, useRef, useState, type KeyboardEvent } from "react";
import type { ModelOption, TaskId, TaskThinkingLevel } from "../../../../shared/ipc.ts";
import { useT } from "../../i18n/use-t.ts";
import { useOmpStatus, useSettings, useTask } from "../../store/index.ts";
import { onComposerText, onStudioCommand, refreshSlashCommands, useSlashCommands } from "../palette/index.ts";
import { sendDraft, stopAndRestore, type Delivery, type WorkflowSendChoice } from "./actions.ts";
import { DeferredQueue } from "./DeferredQueue.tsx";
import { WorkflowSendDialog } from "./WorkflowSendDialog.tsx";
import { hasRunningWorkflow } from "../../../../shared/workflows.ts";
import { describeError, reportError } from "../../ui/errors.ts";
import { ESC, isEscEcho, sendOmpKeys } from "../../ui/esc-guard.ts";
import { ApprovalChip } from "./ApprovalChip.tsx";
import { SessionTogglesMenu } from "../session-toggles/SessionTogglesMenu.tsx";
import { getDraft, setDraftText, useDraft } from "./draft-store.ts";
import { ModelChip } from "./ModelChip.tsx";
import { ModelSwitchDialog, type ModelSwitchDecision, type ModelSwitchRequest } from "./ModelSwitchDialog.tsx";
import { clearPendingModel, peekPendingModel, setPendingModel, usePendingModel } from "./pending-model-store.ts";
import {
  exceedsContextWindow,
  needsModelSwitchConfirm,
  pendingApplyPlan,
  sameModelKey,
  samePendingTarget,
} from "./model-switch.ts";
import { useSlashMenu } from "./use-slash-menu.ts";
import { SlashMenu } from "./SlashMenu.tsx";
import { ComposerTop } from "./ComposerTop.tsx";
import { ComposerInput, keepFieldFocus } from "./ComposerInput.tsx";
import { historyText, viewToText } from "./composer-tokens.ts";
import { decideEnter } from "./send-logic.ts";
import { localizeKeys, primaryMod } from "../../app/platform-keys.ts";
import { cycleHistory, isCycling, mergeEntries, resetHistoryCursor, shouldCycle } from "./input-history.ts";
import { recordHistory, useProjectHistory } from "./history-store.ts";
import { HistorySearch } from "./HistorySearch.tsx";
import { decideSlashSend } from "./slash-guard.ts";
import { withStudioSlash } from "./studio-slash.ts";
import { studioSlashCommands } from "./studio-slash-table.ts";
import { FileMenu } from "./FileMenu.tsx";
import { useFileMenu } from "./use-file-menu.ts";
import { SendStop } from "./SendStop.tsx";
import { useNewTaskDefault } from "./use-new-task-default.ts";
import { thinkingLevelOptions } from "../../../../shared/ui/new-task-default.ts";
import { SessionCost } from "./SessionCost.tsx";
import { TaskStatusLine } from "./ComposerStatus.tsx";
import { Reveal } from "../../ui/Reveal.tsx";
import { useHeld } from "./use-held.ts";
import { useAttach } from "./use-attach.ts";
import { useDraftView } from "./use-draft-view.ts";
import { useReclaimFocus } from "./use-reclaim-focus.ts";
import { useFirstPrompt } from "../tsp/first-prompt-store.ts";
import { ShellTag } from "./ShellTag.tsx";
import { peekGateButton, peekTspDocument, useTspDerived, useTspPanelOpen } from "../tsp/tsp-store.ts";
import { focusedAgentName } from "../../../../shared/tsp/agent-hub.ts";
import { ModeChip } from "./ModeChip.tsx";
import { userMessageTexts } from "../../../../shared/tsp/user-messages.ts";
import { GATE_ACTION_APPROVE, GATE_ACTION_DETAILS, TSP_APPROVAL_DIALOG_ID } from "../../../../shared/tsp/gate.ts";
import { Button } from "../../ui/controls.tsx";
import { EnhanceButton } from "./EnhanceButton.tsx";
import { usePromptEnhance } from "./use-prompt-enhance.ts";
import { queuedSubmitTarget } from "../../../../shared/tsp/queue-submit.ts";
import type { TspDocument } from "../../../../shared/tsp/document.ts";

const canSubmitQueue = (document: TspDocument): boolean => queuedSubmitTarget(document) !== null;

/** 立即切模型 / 档位时的乐观显示：omp 往返（几十到几百毫秒，偶尔更长）期间胶囊先显示用户选的目标。 */
interface OptimisticModelTarget {
  id: number;
  model: ModelOption;
  /** "keep" = 用户没选档位，沿用当前显示的档位；否则显示用户选的档位。 */
  thinkingLevel: TaskThinkingLevel | "keep";
}

export const Composer = memo(function Composer({ taskId, fromDraft = false }: { taskId: TaskId; fromDraft?: boolean }) {
  const t = useT();
  const task = useTask(taskId);
  // 运行中选模型选“否”：目标模型 / 档位暂存在这里，等这一轮结束（idle）再应用；当前轮仍用真实会话模型。
  const pendingModel = usePendingModel(taskId);
  // 新任务首发：omp 报出模型之前，模型胶囊先显示草稿页当时的模型（first-prompt-store.ts），不闪"未连接模型"。
  const firstPrompt = useFirstPrompt(taskId);
  // 起进程前（没启动 / 正在启动）任务状态里还没有模型：显示这个项目的新任务默认值（和草稿页、主进程随后报出的同源），
  // 切项目第一帧就是最终值，这个项目没读到过时是"模型…"，不经过全局默认值或"未连接模型"。
  const preStart =
    task !== null &&
    task.model === null &&
    firstPrompt === null &&
    (task.status === "stopped" || task.status === "starting");
  const projectDefault = useNewTaskDefault(task?.projectId ?? null, preStart).resolved;
  const sessionModel = task?.model ?? firstPrompt?.model ?? (preStart ? projectDefault.model : null);
  const [optimisticModel, setOptimisticModel] = useState<OptimisticModelTarget | null>(null);
  const optimisticSeq = useRef(0);
  const shownModel = optimisticModel?.model ?? pendingModel?.model ?? sessionModel;
  const baseThinking =
    pendingModel !== undefined
      ? pendingModel.thinkingLevel
      : task !== null && task.model !== null
        ? task.thinkingLevel
        : (firstPrompt?.thinkingLevel ?? task?.thinkingLevel ?? (preStart ? projectDefault.thinkingLevel : null));
  const shownThinking =
    optimisticModel !== null
      ? optimisticModel.thinkingLevel === "keep"
        ? baseThinking
        : optimisticModel.thinkingLevel
      : baseThinking;
  const [modelSwitch, setModelSwitch] = useState<ModelSwitchRequest | null>(null);
  const modelSwitchResolverRef = useRef<((decision: ModelSwitchDecision) => void) | null>(null);
  const modelSwitchSeq = useRef(0);
  const applyingPendingRef = useRef<string | null>(null);
  const [applyingPendingKey, setApplyingPendingKey] = useState<string | null>(null);
  const draft = useDraft(taskId);
  const view = useDraftView(draft);
  const omp = useOmpStatus();
  const settings = useSettings();
  const fieldRef = useRef<HTMLTextAreaElement>(null);
  useReclaimFocus(fieldRef);
  // 按任务记：切到别的任务不会继承"正在停止"。
  const [stoppingId, setStoppingId] = useState<TaskId | null>(null);
  const stopping = stoppingId === taskId;
  // omp 有排队消息或 Studio 待发送队列非空且主输入框空闲：空输入框按 Enter = 立即发送队列里的第一条。
  const nativeQueued = useTspDerived(taskId, canSubmitQueue, Object.is) === true;
  const queued = nativeQueued || (task?.deferredPrompts.length ?? 0) > 0;
  const ompCommands = useSlashCommands(taskId);
  // omp 的列表还没载入时保持空：守卫在空列表时一律放行（studio-slash 的命令发送时照样会被接管）。
  // studio 接管哪些命令、哪些交给 omp 由命令表按宿主（task / draft）定，见 studio-slash.ts。
  const commands = useMemo(
    () => (ompCommands.length === 0 ? ompCommands : withStudioSlash(ompCommands, studioSlashCommands, t)),
    [ompCommands, t],
  );
  // 刚用 ↑↓ 翻出来的历史文本：这段文本上不开斜杠/@ 菜单，免得抢走后面的 ↑↓。
  const [recalled, setRecalled] = useState<string | null>(null);
  const menusEnabled = recalled !== draft.text;
  const writeView = (next: string) => setDraftText(taskId, viewToText(next, getDraft(taskId)));
  // `@` 词和 `/` 词都是光标前的那个词，不会同时成立：两个菜单互斥。
  const fileMenu = useFileMenu({ kind: "task", taskId }, view.text, menusEnabled, fieldRef, writeView);
  const slash = useSlashMenu(
    commands,
    view.text,
    fileMenu.caret,
    menusEnabled,
    (next, caret) => {
      fileMenu.placeCaret(caret);
      writeView(next);
    },
    fieldRef,
  );
  // 用户开始敲 `/`：重新取一次命令表（项目里刚建的 skill / 自定义命令不用重启就出现）。
  const slashJustTyped = slash.token?.query === "";
  useEffect(() => {
    if (slashJustTyped) refreshSlashCommands(taskId);
  }, [slashJustTyped, taskId]);

  const running = task?.status === "running" || task?.status === "needs_you";
  // 运行中选模型选“否”的下一轮目标：等这一轮真正结束（status=idle）再切，绝不碰进行中的会话。
  useEffect(() => {
    if (pendingModel === undefined || task === null || task.status !== "idle") return;
    if (applyingPendingKey !== null || applyingPendingRef.current !== null) return;
    const plan = pendingApplyPlan(task.model?.key ?? null, task.thinkingLevel, pendingModel);
    if (!plan.applyModel && plan.applyThinking === null) {
      clearPendingModel(taskId);
      return;
    }
    const target = pendingModel;
    const key = `${target.model.key.provider}/${target.model.key.modelId}`;
    applyingPendingRef.current = key;
    setApplyingPendingKey(key);
    void (async () => {
      try {
        if (plan.applyModel) await window.studio.setTaskModel(taskId, target.model.key);
        if (plan.applyThinking !== null && samePendingTarget(peekPendingModel(taskId), target)) {
          await window.studio.setTaskThinkingLevel(taskId, plan.applyThinking);
        }
      } catch (error) {
        reportError(t, error);
      } finally {
        if (applyingPendingRef.current === key) applyingPendingRef.current = null;
        setApplyingPendingKey((current) => (current === key ? null : current));
        if (samePendingTarget(peekPendingModel(taskId), target)) clearPendingModel(taskId);
      }
    })();
  }, [taskId, task, pendingModel, applyingPendingKey, t]);

  // 目标模型已经落到会话上（例如下一轮发送时主进程先切了过来）：清掉暂存，不再显示“下一轮”徽标。
  useEffect(() => {
    if (!running || pendingModel === undefined || task?.model == null) return;
    if (sameModelKey(task.model.key, pendingModel.model.key)) clearPendingModel(taskId);
  }, [running, task?.model?.key.provider, task?.model?.key.modelId, pendingModel, taskId]);

  const askModelSwitch = (request: Omit<ModelSwitchRequest, "id">): Promise<ModelSwitchDecision> =>
    new Promise((resolve) => {
      modelSwitchResolverRef.current?.("cancel");
      modelSwitchResolverRef.current = resolve;
      setModelSwitch({ ...request, id: ++modelSwitchSeq.current });
    });

  const settleModelSwitch = (decision: ModelSwitchDecision) => {
    const resolve = modelSwitchResolverRef.current;
    modelSwitchResolverRef.current = null;
    setModelSwitch(null);
    resolve?.(decision);
  };

  // 任务状态追上乐观目标：模型一致（选了档位时档位也一致）就撤掉乐观覆盖，之后完全以 omp 报的为准。
  useEffect(() => {
    if (optimisticModel === null || task?.model == null) return;
    if (!sameModelKey(task.model.key, optimisticModel.model.key)) return;
    if (optimisticModel.thinkingLevel !== "keep" && task.thinkingLevel !== optimisticModel.thinkingLevel) return;
    setOptimisticModel((current) => (current !== null && current.id === optimisticModel.id ? null : current));
  }, [
    task?.model?.key.provider,
    task?.model?.key.modelId,
    task?.thinkingLevel,
    optimisticModel,
  ]);

  /** 立即切模型 / 档位：胶囊先乐观显示目标；omp 往返在后台按顺序完成，失败回退并抛给调用方报错。 */
  const applyTargetNow = async (
    option: ModelOption,
    level: TaskThinkingLevel | null,
    switchModel: boolean,
  ): Promise<void> => {
    const id = ++optimisticSeq.current;
    setOptimisticModel({ id, model: option, thinkingLevel: level ?? "keep" });
    try {
      if (switchModel) await window.studio.setTaskModel(taskId, option.key);
      if (level !== null) await window.studio.setTaskThinkingLevel(taskId, level);
      // 状态事件可能晚于 IPC 返回；正常由上面的 effect 在状态追上时撤销，兜底防止 omp 钳制档位后一直挂着乐观值。
      window.setTimeout(() => {
        setOptimisticModel((current) => (current !== null && current.id === id ? null : current));
      }, 1500);
    } catch (error) {
      setOptimisticModel((current) => (current !== null && current.id === id ? null : current));
      throw error;
    }
  };

  /** 输入框胶囊 / 选择器选模型：运行中选到和当前会话不同的模型时先问（默认否）；否 = 暂存到下一轮。 */
  const handleChooseModel = async (option: ModelOption, level: TaskThinkingLevel | null): Promise<void> => {
    const currentPending = peekPendingModel(taskId);
    if (currentPending !== undefined && sameModelKey(currentPending.model.key, option.key)) {
      // 胶囊/选择器当前显示的就是已暂存的模型：只更新下一轮的思考档位，不碰当前会话。
      if (level !== null && level !== currentPending.thinkingLevel) {
        setPendingModel(taskId, { model: currentPending.model, thinkingLevel: level });
      }
      return;
    }
    const sessionKey = task?.model?.key ?? null;
    if (!needsModelSwitchConfirm(running, sessionKey, option.key)) {
      clearPendingModel(taskId);
      const switchingModel = !sameModelKey(sessionKey, option.key);
      if (switchingModel || (level !== null && level !== task?.thinkingLevel)) {
        await applyTargetNow(option, level, switchingModel);
      }
      return;
    }
    const decision = await askModelSwitch({
      fromName: task?.model?.name ?? shownModel?.name ?? t("composer.noModel"),
      to: option,
      overContext: exceedsContextWindow(task?.contextUsage?.tokens, option.contextWindow),
    });
    if (decision === "apply") {
      clearPendingModel(taskId);
      await applyTargetNow(option, level, true);
    } else if (decision === "defer") {
      setPendingModel(taskId, { model: option, thinkingLevel: level });
    }
    // cancel = 不改任何选择；之前已暂存的目标（如果有）保持。
  };

  /** 胶囊上的思考强度：有暂存的下一轮模型时改暂存目标的档位，否则照旧立即设当前会话。 */
  const setThinkingForChip = (level: TaskThinkingLevel): Promise<void> => {
    const currentPending = peekPendingModel(taskId);
    if (currentPending !== undefined && running) {
      setPendingModel(taskId, { model: currentPending.model, thinkingLevel: level });
      return Promise.resolve();
    }
    return window.studio.setTaskThinkingLevel(taskId, level);
  };

  const gate = (task?.dialogs.length ?? 0) > 0;
  // TSP 任务：omp 正在画提问/审批（任务 needs_you，或有合成的 tsp-ask / tsp-approval 门）。提问要在过程区里回答，输入框这时不能发送；
  // 审批不拦：输入框里写的字发出去 = 拒绝并说明理由（omp 自己的行为），Ctrl+Enter 批准，Ctrl+O 看详情。
  const approval = task?.dialogs.some((dialog) => dialog.id === TSP_APPROVAL_DIALOG_ID) ?? false;
  const tspAsking = (task?.status === "needs_you" || gate) && !approval;
  // omp 的全屏面板（Agent Hub 等）开着：输入框不往主代理发（B5）。
  const screenOpen = useTspPanelOpen(taskId);
  const hasContent = draft.text.trim() !== "" || draft.images.length > 0 || draft.files.length > 0;
  const swapped = settings?.enterWhileRunning === "followUp";
  const tooOld = omp?.state === "ready" && omp.belowMinimum;
  // worktree 被删了：只能查看记录（和 omp 一致），输入框禁用，说明在对话流末尾的错误条里。
  const worktreeGone = task?.error?.kind === "worktree_missing";

  // 斜杠命令守卫（slash-guard.ts）：命令表（omp 的 + TUI 才有的 + studio 接管的）里没有的 /命令先提示一次，对同一段文字再发一次（或点按钮）才发出去。
  const [slashNotice, setSlashNotice] = useState<{ text: string; name: string } | null>(null);
  const shownNotice = slashNotice?.text === draft.text.trim() ? slashNotice : null;
  // 提示收起的动画期间内容不能先消失。
  const heldNotice = useHeld(shownNotice);
  // 工作流运行中发送消息的确认框：默认焦点在“是”；“否”交给 sendDraft 加入等待队列。
  const workflowResolverRef = useRef<((choice: WorkflowSendChoice) => void) | null>(null);
  const [workflowConfirm, setWorkflowConfirm] = useState(0);
  const askWorkflowSend = (): Promise<WorkflowSendChoice> =>
    new Promise((resolve) => {
      workflowResolverRef.current?.("cancel");
      workflowResolverRef.current = resolve;
      setWorkflowConfirm((value) => value + 1);
    });
  const settleWorkflowSend = (choice: WorkflowSendChoice) => {
    const resolve = workflowResolverRef.current;
    workflowResolverRef.current = null;
    setWorkflowConfirm(0);
    resolve?.(choice);
  };
  const allowSend = (): boolean => {
    const text = getDraft(taskId).text.trim();
    const guard = decideSlashSend(text, commands);
    if (guard.kind === "send" || slashNotice?.text === text) return true;
    setSlashNotice({ text, name: guard.name });
    return false;
  };
  const sendNow = (whenBusy: Delivery) => {
    resetHistoryCursor(taskId);
    setSlashNotice(null);
    const workflowRunning = hasRunningWorkflow(task?.workflows);
    // 有暂存的“下一轮”模型时：本轮进行中的插话 / 工作流立即发送不能被它带着切模型；
    // 普通 followUp 带着暂存快照进待发送队列，等本轮结束后再按该条快照发送。
    const usesCurrentTurnTarget =
      pendingModel !== undefined && running && (whenBusy === "steer" || workflowRunning);
    const targetModel = usesCurrentTurnTarget ? (task?.model ?? null) : shownModel;
    const targetThinking =
      usesCurrentTurnTarget ? (task?.model != null ? task.thinkingLevel : null) : shownThinking;
    void sendDraft(taskId, whenBusy, t, {
      confirmWorkflow: workflowRunning ? askWorkflowSend : undefined,
      target:
        targetModel === null
          ? null
          : { model: targetModel.key, modelName: targetModel.name, thinkingLevel: targetThinking },
      onSubmitted: () => {
        if (task !== null) recordHistory(task.projectId, historyText(getDraft(taskId)));
      },
    });
  };

  // 输入历史 = 会话里的用户消息 + 这个项目发过的（history-store.ts，studio 自己持久化）；↑ 翻看和 Ctrl+R 搜索用同一份。
  const projectHistory = useProjectHistory(task?.projectId ?? null);
  const historyEntries = () => mergeEntries(userMessageTexts(peekTspDocument(taskId)), projectHistory);
  const [historyOpen, setHistoryOpen] = useState(false);
  const pickHistory = (text: string) => {
    setHistoryOpen(false);
    resetHistoryCursor(taskId);
    setRecalled(text);
    setDraftText(taskId, text);
    fieldRef.current?.focus();
    fileMenu.placeCaret(text.length);
  };

  /** 点审批卡上动作名为 `act` 的按钮（和用鼠标点同一个 `action` 事件）；卡上没有这个按钮就什么都不做。 */
  const gateAction = (act: string) => {
    const button = peekGateButton(taskId, act);
    if (button === null) return;
    window.studio
      .sendTspEvent(taskId, { ev: "action", sf: button.sf, id: button.id, act })
      .catch((error: unknown) => reportError(t, error));
  };

  // omp 聚焦到某个子代理时（状态行上方有横幅），输入框发的话都是给它的：占位符写明是谁。
  const focusedAgent = useTspDerived(taskId, focusedAgentName, Object.is);
  const placeholder = worktreeGone
    ? t("error.worktreeMissing")
    : task?.error?.kind === "session_missing" || task?.error?.kind === "session_in_use"
      ? describeError(t, task.error)
      : screenOpen
        ? t("composer.placeholderScreen")
        : focusedAgent !== null
          ? t("modes.focus.placeholder", { name: focusedAgent })
          : tspAsking
            ? t("composer.placeholderAsk")
            : gate
              ? localizeKeys(t("composer.placeholderGate"))
              : running
                ? t("composer.placeholderRunning")
                : task !== null && task.title !== ""
                  ? t("composer.placeholder")
                  : t("composer.placeholderNew");

  useEffect(() => {
    if (slashNotice !== null && slashNotice.text !== draft.text.trim()) setSlashNotice(null);
  }, [draft.text, slashNotice]);

  // 命令面板里需要参数的斜杠命令：把文本放进草稿并聚焦。
  useEffect(
    () =>
      onComposerText((text) => {
        setDraftText(taskId, text);
        fieldRef.current?.focus();
      }),
    [taskId],
  );

  useEffect(() => {
    if (!running) setStoppingId(null);
  }, [running]);

  const stop = useCallback(() => {
    // 全屏面板开着时的"停止"只是把 Esc 交给 omp 关面板：不能当成停止主代理（也不记 stopRequested）。
    if (screenOpen) {
      sendOmpKeys(taskId, ESC).catch((error: unknown) => reportError(t, error));
      return;
    }
    if (!running || stopping) return;
    setStoppingId(taskId);
    // 请求结束（成功或失败）都复位，否则失败后按钮永远停在"正在停止"。
    void stopAndRestore(taskId, t).finally(() => {
      setStoppingId((current) => (current === taskId ? null : current));
      fieldRef.current?.focus();
    });
  }, [running, screenOpen, stopping, taskId, t]);

  // Esc 栈第 5 层：前面的层（菜单、门、弹层、进行中的提示词优化）会消耗掉 Esc（preventDefault），没人消耗才停止任务。
  useEffect(() => {
    const onKey = (event: globalThis.KeyboardEvent) => {
      if (event.key !== "Escape" || event.defaultPrevented) return;
      // 输入法组合中的 Esc 是取消候选字。
      if (event.isComposing || event.keyCode === 229) return;
      // TSP 过程区里的 Esc（关选择器、取消提问）是写给 omp 的按键，不是"停止任务"。
      if (event.target instanceof Element && event.target.closest('[data-testid="tsp-view"]') !== null) return;
      if (running || screenOpen) {
        event.preventDefault();
        if (!isEscEcho()) stop();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [stop, running, screenOpen]);

  useEffect(
    () =>
      onStudioCommand((command) => {
        if (command === "stop") stop();
      }),
    [stop],
  );

  const attach = useAttach(taskId, fieldRef, task?.model?.acceptsImages);
  // 提示词优化：smol / default 角色都没配时用这个任务正在用的模型（进程起来前是要起的那个）。
  const enhance = usePromptEnhance(
    taskId,
    { kind: "task", taskId },
    draft.text,
    (task?.model ?? firstPrompt?.model ?? (preStart ? projectDefault.model : null))?.key ?? null,
    fieldRef,
    worktreeGone,
  );

  const onKeyDown = (event: KeyboardEvent<HTMLTextAreaElement>) => {
    const composing = event.nativeEvent.isComposing || event.keyCode === 229;
    if (slash.onKeyDown(event)) return;
    if (fileMenu.onKeyDown(event)) return;
    // Ctrl+R：输入历史搜索（studio 自己持久化的历史）。焦点在输入框时 omp 自己的 Ctrl+R 到不了 omp（这里已处理，转发判定看 defaultPrevented）；
    // 焦点在过程区时照常转发给 omp，它的历史选择器选中的文字由主进程搬回这里（`composerPrefill`）。
    if (event.key.toLowerCase() === "r" && primaryMod(event) && !composing && !event.shiftKey && !event.altKey) {
      event.preventDefault();
      setHistoryOpen(true);
      return;
    }
    // 输入历史：菜单没抢走 ↑↓ 时，空输入框（或光标在最开头）按 ↑ 翻看这个项目里发过的消息。
    if (
      (event.key === "ArrowUp" || event.key === "ArrowDown") &&
      !composing &&
      !event.shiftKey &&
      !event.ctrlKey &&
      !event.metaKey &&
      !event.altKey
    ) {
      const field = event.currentTarget;
      const direction = event.key === "ArrowUp" ? "up" : "down";
      // 带附件 / 大段粘贴的草稿不翻历史：换掉文字会把它们一起丢掉。
      const entries = historyEntries();
      if (
        field.selectionStart === field.selectionEnd &&
        view.spans.length === 0 &&
        shouldCycle(direction, view.text, field.selectionStart, isCycling(taskId), entries.length > 0)
      ) {
        const next = cycleHistory(taskId, entries, draft.text, direction);
        if (next !== null) {
          event.preventDefault();
          setRecalled(next);
          fileMenu.placeCaret(next.length);
          setDraftText(taskId, next);
          return;
        }
      }
    }
    // 审批门：Ctrl+O = 键帽上的 Details（omp 的 `app.tools.expand`），输入框有焦点时 omp 收不到这个键。
    if (
      approval &&
      !composing &&
      primaryMod(event) &&
      !event.shiftKey &&
      !event.altKey &&
      event.key.toLowerCase() === "o"
    ) {
      event.preventDefault();
      gateAction(GATE_ACTION_DETAILS);
      return;
    }
    const action = decideEnter(
      {
        key: event.key,
        shiftKey: event.shiftKey,
        ctrlKey: event.ctrlKey,
        metaKey: event.metaKey,
        altKey: event.altKey,
        isComposing: event.nativeEvent.isComposing,
        keyCode: event.keyCode,
      },
      // `!` `/` 开头的文字原样发给 omp；门由 omp 画（tspAsking 时上面直接不发送）。
      { running, gate: approval, hasContent, swapped, queued },
    );
    if (action === "default") return;
    event.preventDefault();
    if (tspAsking) return;
    if ((tooOld || worktreeGone) && action !== "gatePrimary") return;
    // omp 的全屏面板（Agent Hub 等）开着：消息只会变成对主代理的插话，不发（主进程也拒绝，见 tsp-runner 的 #awaitComposer）。
    if (screenOpen && action !== "gatePrimary") return;
    if (action === "submitQueue") {
      if (nativeQueued) {
        void window.studio
          .submitQueuedMessages(taskId)
          .catch((error: unknown) => reportError(t, error, t("composer.queueSubmitFailed")));
      } else {
        const first = task?.deferredPrompts[0];
        if (first !== undefined) {
          void window.studio
            .sendDeferredPromptNow(taskId, first.id)
            .catch((error: unknown) => reportError(t, error, t("composer.queueSubmitFailed")));
        }
      }
    } else if (action === "gatePrimary") gateAction(GATE_ACTION_APPROVE);
    // TSP 审批：omp 收到消息就拒绝待批的调用并把消息当插话（approval-mode.md），不用另发 deny。
    else if (allowSend()) sendNow(action === "followUp" ? "followUp" : "steer");
  };

  if (!task) return null;
  return (
    <div className="composer-stack" data-testid="composer-stack" data-from-draft={fromDraft ? "" : undefined}>
      <DeferredQueue taskId={taskId} prompts={task.deferredPrompts} />
      <Reveal open={shownNotice !== null}>
        {heldNotice && (
          <div className="suggest" role="status" data-testid="slash-guard">
            <span>{t("slash.unknown", { name: heldNotice.name })}</span>
            <Button
              size="sm"
              disabled={tooOld === true || worktreeGone}
              onClick={() => {
                sendNow("steer");
                fieldRef.current?.focus();
              }}
            >
              {t("slash.sendAnyway")}
            </Button>
          </div>
        )}
      </Reveal>
      <ComposerTop task={task} />
      <div
        className="composer"
        data-composer-drop
        data-enhancing={enhance.busy ? "" : undefined}
        onDragOver={attach.onDragOver}
        onDrop={attach.onDrop}
        onMouseDown={(event) => keepFieldFocus(event, fieldRef.current)}
      >
        <SlashMenu
          id="slash-menu"
          open={slash.open}
          host="task"
          commands={slash.matches}
          active={slash.active}
          onHover={slash.setActive}
          onPick={slash.pick}
        />
        <HistorySearch
          open={historyOpen}
          entries={historyEntries()}
          onPick={pickHistory}
          onClose={() => {
            setHistoryOpen(false);
            fieldRef.current?.focus();
          }}
        />
        <FileMenu
          id="file-menu-list"
          open={fileMenu.open}
          files={fileMenu.files}
          active={fileMenu.active}
          onHover={fileMenu.setActive}
          onPick={fileMenu.pick}
        />
        <ComposerInput
          draftKey={taskId}
          draft={draft}
          view={view}
          fieldRef={fieldRef}
          placeholder={placeholder}
          disabled={worktreeGone}
          controls={slash.open ? "slash-menu" : fileMenu.open ? "file-menu-list" : undefined}
          activeDescendant={
            slash.open && slash.matches.length > 0
              ? `slash-menu-${slash.active}`
              : fileMenu.open
                ? `file-menu-list-${fileMenu.active}`
                : undefined
          }
          addFiles={attach.addFiles}
          refuseImages={attach.refuseImages}
          onEdit={(caret) => {
            fileMenu.trackCaret(caret);
            slash.reset();
            resetHistoryCursor(taskId);
          }}
          onCaret={fileMenu.trackCaret}
          onKeyDown={onKeyDown}
          streamingText={enhance.streamText}
          onCancelStream={enhance.cancel}
        />
        <div className="composer-tools">
          <ModelChip
            model={shownModel}
            thinkingLevel={shownThinking}
            thinkingLevels={thinkingLevelOptions(
              shownModel,
              pendingModel !== undefined || optimisticModel !== null ? null : task.thinkingLevels,
            )}
            running={running}
            pending={pendingModel !== undefined && running}
            projectId={task.projectId}
            loadModels={() => window.studio.listTaskModels(taskId)}
            setModel={(key) => window.studio.setTaskModel(taskId, key)}
            setThinking={setThinkingForChip}
            chooseTarget={handleChooseModel}
            taskId={taskId}
            fallbackModel={task.fallbackModel}
            speed={{
              fast: task.fastMode,
              slow: task.slowMode,
              setFast: (enabled) => window.studio.setTaskFastMode(taskId, enabled),
              setSlow: (enabled) => window.studio.setTaskSlowMode(taskId, enabled),
            }}
            // 起进程期间还不知道模型时和草稿一样写"模型…"，不写"未连接模型"
            {...(shownModel === null && (task.status === "starting" || (preStart && projectDefault.pending))
              ? { emptyLabel: t("composer.modelLoading") }
              : {})}
          />
          {/* 还没发过消息的任务（标题为空）不能发斜杠命令：第一次发送会拿它当标题 */}
          <ApprovalChip projectId={task.projectId} forgetTaskId={task.title === "" ? null : taskId} />
          <SessionTogglesMenu taskId={taskId} task={task} />
          <ModeChip taskId={taskId} task={task} />
          <ShellTag taskId={taskId} />
          <span className="composer-spacer" />
          {tooOld && <span className="composer-note">{t("composer.versionTooOld")}</span>}
          <SessionCost
            usage={task.sessionUsage}
            provider={task.model?.key.provider ?? null}
            credentialPins={task.credentialPins}
          />
          <EnhanceButton enhance={enhance} disabled={worktreeGone} isTask />
          <SendStop
            running={running}
            stopping={stopping}
            hasContent={hasContent}
            swapped={swapped}
            disabled={tooOld === true || worktreeGone || tspAsking || screenOpen}
            onSend={() => {
              if (allowSend()) sendNow("steer");
            }}
            onStop={stop}
          />
        </div>
      </div>
      <TaskStatusLine task={task} />
      {workflowConfirm > 0 && (
        <WorkflowSendDialog key={workflowConfirm} onDecide={settleWorkflowSend} />
      )}
      {modelSwitch !== null && (
        <ModelSwitchDialog key={modelSwitch.id} request={modelSwitch} onDecide={settleModelSwitch} />
      )}
    </div>
  );
});
