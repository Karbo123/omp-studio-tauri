// 项目级 Chat Graph：90vw × 90vh 的曲线画布。宏观看分支曲线，框选多条线后可在右键菜单里删除 / 合并 / 压缩；
// 点击刻度锁定消息卡片，卡片里做分叉、改写提问、就地回退、标签、复制。默认只新建派生会话或改本地画布隐藏集；
// 只有选中线条覆盖了这些会话的全部节点，且用户在确认框显式勾选时，才经 omp 删除整个会话文件（边界见 docs/architecture/omp-boundaries.md 例外 6）。
import { useCallback, useEffect, useMemo, useRef, useState, type CSSProperties } from "react";
import type {
  ChatGraphCompressionMode,
  ChatGraphLineRef,
  ForkMode,
  ProjectChatGraphNode,
  ProjectChatGraphView,
  TaskId,
} from "../../../../shared/ipc.ts";
import type {
  ProjectChatGraphCurve,
  ProjectChatGraphCurveAdjustment,
  ProjectChatGraphLayout,
  ProjectChatGraphLayoutNode,
} from "../../../../shared/project-chat-graph-layout.ts";
import {
  deletableGraphSessionIds,
  filterProjectGraphComponent,
  filterProjectGraphHiddenNodes,
  layoutProjectChatGraph,
  projectGraphSessionTitle,
} from "../../../../shared/project-chat-graph-layout.ts";
import { selectTask, useSelectedTaskId, useTasks } from "../../store/index.ts";
import { Search } from "../../icons.tsx";
import { useT } from "../../i18n/use-t.ts";
import { Button, Checkbox, TextField } from "../../ui/controls.tsx";
import { Dialog } from "../../ui/Dialog.tsx";
import { explainError, reportError } from "../../ui/errors.ts";
import { errorDetail } from "../../../../shared/ui/errors.ts";
import { pushToast } from "../dialogs/toast-store.ts";
import { appendToDraft } from "../composer/draft-store.ts";
import { restoredDraftFromSessionText } from "../composer/session-draft.ts";
import { requestMessageFocus } from "../conversation/focus-message.ts";
import { branchToNodeAt } from "../conversation/fork-actions.ts";
import { refreshHistorySessions } from "../sidebar/use-history-sessions.ts";
import { loadCurveAdjustments, saveCurveAdjustments } from "./chat-graph-adjustments.ts";
import { closeChatGraph, useChatGraph, type ChatGraphTarget } from "./chat-graph-store.ts";
import { loadHiddenNodeKeys, saveHiddenNodeKeys } from "./chat-graph-workspace.ts";
import { ChatGraphCanvas } from "./ChatGraphCanvas.tsx";
import { setHoveredNode, useHoveredNode } from "./chat-graph-hover.ts";
import "./chat-graph.css";

/** 底部提示条：只订阅悬停节点，鼠标滑过刻度时不重渲染整个弹窗。 */
function ChatGraphHint({
  matched,
  skipped,
  sessionTitleOf,
}: {
  matched: ReadonlySet<string> | null;
  skipped: number;
  sessionTitleOf(sessionId: string): string;
}) {
  const t = useT();
  const hovered = useHoveredNode();
  return (
    <p className="chat-graph-hint" data-testid="chat-graph-hint">
      {matched !== null && matched.size === 0 && (
        <span className="chat-graph-skipped" data-testid="chat-graph-no-match">
          {t("tree.noMatch")}
        </span>
      )}
      {skipped > 0 && <span className="chat-graph-skipped">{t("tree.chatGraphSkipped", { count: skipped })}</span>}
      <span className="chat-graph-hint-text">
        {hovered === null
          ? t("tree.chatGraphHint")
          : hovered.kind === "summary"
            ? `${sessionTitleOf(hovered.sessionId)} · ${t("tree.roleSummary")} · ${hovered.text}`
            : `${sessionTitleOf(hovered.sessionId)} · #${hovered.turn} ${hovered.text}`}
      </span>
    </p>
  );
}

/** 搜索时用的"全展开"：不用每次新建 Set，layout 的 memo 依赖才不会每帧变化。 */
const noCollapsed: ReadonlySet<string> = new Set();

type PendingGraphAction =
  | { kind: "delete"; curves: ProjectChatGraphCurve[] }
  | { kind: "merge"; curves: ProjectChatGraphCurve[] }
  | { kind: "compress"; curves: ProjectChatGraphCurve[]; mode: ChatGraphCompressionMode };

/** 画布线条的删除 / 合并 / 压缩确认：默认只改画布；只有完整选中会话时才允许显式勾选彻底删除会话文件。 */
function GraphActionConfirm({
  action,
  fullView,
  sessionTitleOf,
  onCancel,
  onConfirm,
}: {
  action: PendingGraphAction;
  /** 完整图（未折叠、未隐藏、未按连通分量过滤）；用于判断是否真的选中了整个会话文件。 */
  fullView: ProjectChatGraphView | null;
  sessionTitleOf(sessionId: string): string;
  onCancel(): void;
  onConfirm(deleteFiles: boolean): void;
}) {
  const t = useT();
  const [deleteFiles, setDeleteFiles] = useState(false);
  const [decision, setDecision] = useState<"confirm" | "cancel" | null>(null);
  const decide = (next: "confirm" | "cancel") => {
    if (decision === null) setDecision(next);
  };
  const canDeleteFiles = fullView !== null && deletableGraphSessionIds(fullView, action.curves).length > 0;
  const isDelete = action.kind === "delete";
  const destructive = isDelete ? true : canDeleteFiles && deleteFiles;
  const methodLabel = (mode: ChatGraphCompressionMode): string => {
    switch (mode) {
      case "auto":
        return t("tree.chatGraphCompressionAuto");
      case "soft":
        return t("tree.chatGraphCompressionSoft");
      case "remote":
        return t("tree.chatGraphCompressionRemote");
      case "snapcompact":
        return t("tree.chatGraphCompressionSnapcompact");
      case "handoff":
        return t("tree.chatGraphCompressionHandoff");
    }
  };
  const lineCount = action.curves.length;
  const sessionCount = new Set(action.curves.map((curve) => curve.sessionId)).size;
  const selectedSessionLines = isDelete
    ? [...action.curves
        .reduce((map, curve) => {
          map.set(curve.sessionId, (map.get(curve.sessionId) ?? 0) + 1);
          return map;
        }, new Map<string, number>())
        .entries()]
        .map(([sessionId, lines]) => ({ sessionId, title: sessionTitleOf(sessionId), lines }))
    : [];
  const title = isDelete
    ? t("tree.chatGraphConfirmDeleteTitle")
    : action.kind === "merge"
      ? t("tree.chatGraphConfirmMergeTitle")
      : t("tree.chatGraphConfirmCompressTitle");
  const desc = isDelete
    ? t("tree.chatGraphConfirmDeleteDesc", { lines: lineCount, sessions: sessionCount })
    : action.kind === "merge"
      ? t("tree.chatGraphConfirmMergeDesc", { lines: lineCount })
      : t("tree.chatGraphConfirmCompressDesc", { lines: lineCount, method: methodLabel(action.mode) });
  const testId = isDelete
    ? "chat-graph-delete-dialog"
    : action.kind === "merge"
      ? "chat-graph-merge-dialog"
      : "chat-graph-compress-dialog";
  const checkboxLabel = t("tree.chatGraphConfirmDeleteSources");
  const checkedNote = t("tree.chatGraphConfirmDeleteSourcesNote");
  const uncheckedNote = t("tree.chatGraphConfirmKeepSourcesNote");
  const confirmLabel = isDelete
    ? canDeleteFiles
      ? t("tree.chatGraphConfirmDeleteWhole")
      : t("tree.chatGraphConfirmDeletePrecise")
    : action.kind === "merge"
      ? destructive
        ? t("tree.chatGraphConfirmMergeDelete")
        : t("tree.chatGraphConfirmMerge")
      : destructive
        ? t("tree.chatGraphConfirmCompressDelete")
        : t("tree.chatGraphConfirmCompress");
  return (
    <Dialog
      open={decision === null}
      onClose={() => decide("cancel")}
      onExited={() => {
        if (decision === "confirm") onConfirm(isDelete ? false : destructive);
        else onCancel();
      }}
      title={title}
      desc={desc}
      size="sm"
      hideClose
      role={destructive ? "alertdialog" : "dialog"}
      testId={testId}
      footer={
        <>
          <Button data-autofocus="" onClick={() => decide("cancel")} testId={`${testId}-cancel`}>
            {t("common.cancel")}
          </Button>
          <Button
            variant={destructive ? "danger-solid" : "primary"}
            onClick={() => decide("confirm")}
            testId={`${testId}-confirm`}
          >
            {confirmLabel}
          </Button>
        </>
      }
    >
      {isDelete ? (
        <div className="chat-graph-confirm-option">
          {selectedSessionLines.length > 0 && (
            <ul className="chat-graph-confirm-sessions" data-testid={`${testId}-sessions`}>
              {selectedSessionLines.map((session) => (
                <li className="chat-graph-confirm-session" key={session.sessionId}>
                  <span className="chat-graph-confirm-session-title" title={session.title}>
                    {session.title}
                  </span>
                  <span className="chat-graph-confirm-session-count">
                    {t("tree.chatGraphConfirmSessionLines", { count: session.lines })}
                  </span>
                </li>
              ))}
            </ul>
          )}
          <p className="chat-graph-confirm-note" data-testid={`${testId}-note`}>
            {canDeleteFiles
              ? t("tree.chatGraphConfirmDeleteWholeNote")
              : t("tree.chatGraphConfirmDeletePreciseNote")}
          </p>
        </div>
      ) : canDeleteFiles ? (
        <div className="chat-graph-confirm-option">
          <Checkbox checked={deleteFiles} onChange={setDeleteFiles} testId={`${testId}-files`}>
            {checkboxLabel}
          </Checkbox>
          <p className="chat-graph-confirm-note">{destructive ? checkedNote : uncheckedNote}</p>
        </div>
      ) : (
        <div className="chat-graph-confirm-option">
          <p className="chat-graph-confirm-note" data-testid={`${testId}-partial`}>
            {t("tree.chatGraphConfirmPartialNote")}
          </p>
        </div>
      )}
    </Dialog>
  );
}

function ChatGraphDialog({ target, open, onExited }: { target: ChatGraphTarget; open: boolean; onExited(): void }) {
  const t = useT();
  const selectedTaskId = useSelectedTaskId();
  const [view, setView] = useState<ProjectChatGraphView | null>(null);
  const tasks = useTasks();
  // 会话文件里的 title 可能为空，或者 Studio 改名后还没写回文件；任务标题是实时更新的，
  // 在 Chat Graph 里优先用它，任务标题变化时布局和卡片标题一起重算。
  const displayView = useMemo<ProjectChatGraphView | null>(() => {
    if (view === null) return null;
    const taskTitles = new Map(tasks.map((task) => [task.id, task.title] as const));
    let changed = false;
    const sessions = view.sessions.map((session) => {
      if (session.taskId === null) return session;
      const title = taskTitles.get(session.taskId);
      if (title === undefined || title.trim() === "" || title === session.title) return session;
      changed = true;
      return { ...session, title };
    });
    return changed ? { ...view, sessions } : view;
  }, [view, tasks]);
  const [error, setError] = useState<unknown>(null);
  const [showAll, setShowAll] = useState(false);
  const [query, setQuery] = useState("");
  const [collapsed, setCollapsed] = useState<ReadonlySet<string>>(new Set());
  const [busy, setBusy] = useState(false);
  const busyRef = useRef(false);
  const [busyLabel, setBusyLabel] = useState<string | null>(null);
  const [pendingAction, setPendingAction] = useState<PendingGraphAction | null>(null);
  const [fitToken, setFitToken] = useState(0);
  const [adjustments, setAdjustments] = useState(() => loadCurveAdjustments(target.cwd));
  const [hidden, setHidden] = useState<ReadonlySet<string>>(() => loadHiddenNodeKeys(target.cwd));
  const [display, setDisplay] = useState(() => ({ width: window.screen.width, height: window.screen.height }));

  useEffect(() => {
    if (!open) return;
    const update = () => setDisplay({ width: window.screen.width, height: window.screen.height });
    update();
    window.addEventListener("resize", update);
    window.addEventListener("focus", update);
    return () => {
      window.removeEventListener("resize", update);
      window.removeEventListener("focus", update);
    };
  }, [open]);

  useEffect(() => {
    setAdjustments(loadCurveAdjustments(target.cwd));
  }, [target.cwd]);

  // 拖拽过程中每帧都会改 adjustments；只有松手（onAdjustCommit）才写 localStorage，拖动不会被磁盘同步拖慢。
  const adjustmentsRef = useRef(adjustments);
  adjustmentsRef.current = adjustments;
  const commitAdjustments = useCallback(() => {
    saveCurveAdjustments(target.cwd, adjustmentsRef.current);
  }, [target.cwd]);

  // 连续切目标时只认最后一次请求的结果，慢的那次回来不能覆盖新目标的图。
  const loadSeq = useRef(0);
  const load = useCallback(
    async (fit = true) => {
      const seq = loadSeq.current + 1;
      loadSeq.current = seq;
      setError(null);
      try {
        const next = await window.studio.getProjectChatGraph(target.cwd);
        if (seq !== loadSeq.current) return;
        setView(next);
        if (fit) setFitToken((token) => token + 1);
      } catch (reason: unknown) {
        if (seq !== loadSeq.current) return;
        setError(reason);
        setView(null);
      }
    },
    [target.cwd],
  );

  useEffect(() => {
    if (open) void load();
  }, [open, load]);

  // 换目标（另一个项目 / 另一条会话）时清掉上一个目标的搜索、收起和选中状态。
  useEffect(() => {
    if (!open) return;
    setShowAll(false);
    setQuery("");
    setCollapsed(new Set());
    setHoveredNode(null);
    setPendingAction(null);
    setHidden(loadHiddenNodeKeys(target.cwd));
  }, [open, target.cwd, target.sessionId, target.taskId]);

  // 从画布移除的源线节点只记在 Studio 本地隐藏集里；只有完整选中会话并显式勾选时才会另外删除会话文件。
  const workspaceView = useMemo(
    () => (displayView === null ? null : filterProjectGraphHiddenNodes(displayView, hidden)),
    [displayView, hidden],
  );
  const focusedTaskId = target.taskId ?? selectedTaskId;
  const focusSessionId =
    target.sessionId != null && workspaceView?.sessions.some((session) => session.id === target.sessionId)
      ? target.sessionId
      : focusedTaskId === null
        ? null
        : (workspaceView?.sessions.find((session) => session.taskId === focusedTaskId)?.id ?? null);
  const currentSessionId = focusSessionId;
  // 默认只看当前会话所在的连通图；勾选“显示全部”才把同一文件夹里其他孤立图也画出来。
  const filteredView = useMemo(
    () =>
      workspaceView === null
        ? null
        : showAll || focusSessionId === null
          ? workspaceView
          : filterProjectGraphComponent(workspaceView, focusSessionId),
    [workspaceView, focusSessionId, showAll],
  );

  // 搜索命中藏在收起的分叉点下面时，只把那几个分叉点临时展开；用户随后手动收起的仍然收起。
  const [searchExpanded, setSearchExpanded] = useState<ReadonlySet<string>>(noCollapsed);
  // 用 ref 读 collapsed：只在命中集合变化时重算，用户手动收起的不会被下一次渲染又展开。
  const collapsedRef = useRef(collapsed);
  collapsedRef.current = collapsed;
  const layoutCollapsed = useMemo(() => {
    if (searchExpanded.size === 0) return collapsed;
    const next = new Set(collapsed);
    for (const key of searchExpanded) next.delete(key);
    return next;
  }, [collapsed, searchExpanded]);
  const layout = useMemo<ProjectChatGraphLayout | null>(
    () =>
      filteredView === null
        ? null
        : layoutProjectChatGraph({ ...filteredView, currentSessionId }, layoutCollapsed, adjustments),
    [filteredView, currentSessionId, layoutCollapsed, adjustments],
  );

  const titles = useMemo(
    () =>
      new Map(
        (filteredView?.sessions ?? []).map((session) => [
          session.id,
          projectGraphSessionTitle(session.title, session.id.slice(0, 8)).toLocaleLowerCase(),
        ]),
      ),
    [filteredView],
  );
  // 搜索覆盖全部节点（含收起分支），命中后上面的 layoutCollapsed 会把它们画出来。
  const matched = useMemo(() => {
    if (filteredView === null) return null;
    const needle = query.trim().toLocaleLowerCase();
    if (needle === "") return null;
    return new Set(
      filteredView.nodes
        .filter(
          (node) =>
            (node.fullText ?? node.text).toLocaleLowerCase().includes(needle) ||
            (node.label ?? "").toLocaleLowerCase().includes(needle) ||
            (titles.get(node.sessionId) ?? "").includes(needle),
        )
        .map((node) => node.nodeKey),
    );
  }, [filteredView, query, titles]);

  // 命中集合变了：沿父链往上，把挡住命中的收起分叉点临时展开。
  useEffect(() => {
    const current = collapsedRef.current;
    if (matched === null || matched.size === 0 || current.size === 0 || filteredView === null) {
      setSearchExpanded(noCollapsed);
      return;
    }
    const byKey = new Map(filteredView.nodes.map((node) => [node.nodeKey, node] as const));
    const parentSessionOf = new Map(filteredView.sessions.map((session) => [session.id, session.parentId] as const));
    const parentKeyOf = (node: ProjectChatGraphNode): string | null => {
      if (node.parentEntryId !== null) return `${node.sessionId}:${node.parentEntryId}`;
      const parentSession = parentSessionOf.get(node.sessionId) ?? null;
      return node.crossSessionFrom !== null && parentSession !== null
        ? `${parentSession}:${node.crossSessionFrom}`
        : null;
    };
    const expanded = new Set<string>();
    for (const key of matched) {
      let node = byKey.get(key);
      let guard = 0;
      while (node !== undefined && guard < 4096) {
        if (current.has(node.nodeKey)) expanded.add(node.nodeKey);
        const parentKey = parentKeyOf(node);
        node = parentKey === null ? undefined : byKey.get(parentKey);
        guard += 1;
      }
    }
    setSearchExpanded(expanded);
  }, [filteredView, matched]);

  const run = (
    job: () => Promise<void>,
    failure:
      | "tree.forkFailed"
      | "tree.chatGraphOpenFailed"
      | "tree.branchFailed"
      | "tree.chatGraphDeleteFailed"
      | "tree.chatGraphMergeFailed"
      | "tree.chatGraphCompressFailed",
    label: string | null = null,
    showDetail = false,
  ) => {
    if (busyRef.current) return;
    busyRef.current = true;
    setBusy(true);
    setBusyLabel(label);
    job()
      .catch((reason: unknown) => {
        if (showDetail) {
          pushToast({
            level: "error",
            message: t(failure, { message: explainError(t, reason) }),
            title: errorDetail(reason),
          });
          return;
        }
        reportError(t, reason, (detail) => t(failure, { message: detail }));
      })
      .finally(() => {
        busyRef.current = false;
        setBusy(false);
        setBusyLabel(null);
      });
  };

  const fork = (node: ProjectChatGraphLayoutNode, include: boolean) => {
    if (node.kind === "summary") return;
    // User 节点只能回到这条消息之前（omp 的 /tree 没有 leaf=user 入口，"包含"会落到 AI 回答上）。
    const mode: ForkMode = node.kind === "user" ? "before-user" : include ? "at-entry" : "before-entry";
    run(
      async () => {
        const result =
          node.taskId !== null
            ? await window.studio.forkTask(node.taskId, node.entryId, mode)
            : await window.studio.forkSession(node.sessionId, node.entryId, mode);
        if (result.text !== "") {
          appendToDraft(result.task.id, [await restoredDraftFromSessionText(result.task.id, result.text)]);
        }
        refreshHistorySessions();
        await selectTask(result.task.id);
        closeChatGraph();
      },
      "tree.forkFailed",
      t("tree.forking"),
    );
  };

  const openNode = (node: ProjectChatGraphLayoutNode) => {
    run(async () => {
      let taskId: TaskId;
      if (node.taskId !== null) {
        taskId = node.taskId;
        await selectTask(taskId);
      } else {
        const task = await window.studio.resumeSession(node.sessionId);
        taskId = task.id;
        await selectTask(taskId);
      }
      if (node.kind === "summary") {
        closeChatGraph();
        return;
      }
      // AI Output 可能由多段正常文本合并而成；用第一段定位到对应的 TSP 回答卡片。
      const focusText =
        node.kind === "assistant"
          ? ((node.fullText ?? node.text).split("\n\n")[0] ?? node.text)
          : (node.fullText ?? node.text);
      requestMessageFocus(taskId, focusText);
      closeChatGraph();
    }, "tree.chatGraphOpenFailed");
  };

  const branch = (node: ProjectChatGraphLayoutNode, include: boolean, summarize: boolean) => {
    const taskId = node.taskId;
    if (taskId === null) return;
    run(
      async () => {
        await branchToNodeAt(taskId, node.entryId, include, summarize);
        await selectTask(taskId);
        closeChatGraph();
      },
      "tree.branchFailed",
      summarize ? t("tree.summarizing") : null,
    );
  };

  const label = async (node: ProjectChatGraphLayoutNode, next: string | null) => {
    const taskId = node.taskId;
    if (taskId === null) throw new Error("history session needs a task first");
    try {
      await window.studio.labelTreeEntry(taskId, node.entryId, next);
      await load(false);
    } catch (reason: unknown) {
      reportError(t, reason, (message) => t("tree.labelFailed", { message }));
      throw reason;
    }
  };

  const toggleCollapse = useCallback((nodeKey: string) => {
    setHoveredNode(null);
    // 手动收起优先：先去掉搜索时临时展开的记号。
    setSearchExpanded((current) => {
      if (!current.has(nodeKey)) return current;
      const next = new Set(current);
      next.delete(nodeKey);
      return next;
    });
    setCollapsed((current) => {
      const next = new Set(current);
      if (next.has(nodeKey)) next.delete(nodeKey);
      else next.add(nodeKey);
      return next;
    });
    setFitToken((token) => token + 1);
  }, []);

  const sessionTitleMap = useMemo(
    () =>
      new Map(
        (filteredView?.sessions ?? []).map(
          (session) => [session.id, projectGraphSessionTitle(session.title, session.id.slice(0, 8))] as const,
        ),
      ),
    [filteredView],
  );
  const sessionTitleOf = useCallback(
    (sessionId: string) => sessionTitleMap.get(sessionId) ?? sessionId.slice(0, 8),
    [sessionTitleMap],
  );

  const adjust = useCallback((curveId: string, adjustment: ProjectChatGraphCurveAdjustment) => {
    // 同步更新 ref：松手提交时最后一帧还没进 React 状态，不能丢。
    const next = { ...adjustmentsRef.current, [curveId]: adjustment };
    adjustmentsRef.current = next;
    setAdjustments(next);
  }, []);

  /** 自动布局：清掉所有手动拖拽偏移，按紧凑无重叠的规则重排并居中适应屏幕。 */
  const autoLayout = () => {
    setAdjustments({});
    saveCurveAdjustments(target.cwd, {});
    setFitToken((token) => token + 1);
  };

  const hideNodeKeys = useCallback(
    (keys: readonly string[]) => {
      setHidden((current) => {
        const next = new Set(current);
        let changed = false;
        for (const key of keys) {
          if (key !== "" && !next.has(key)) {
            next.add(key);
            changed = true;
          }
        }
        if (!changed) return current;
        saveHiddenNodeKeys(target.cwd, next);
        return next;
      });
    },
    [target.cwd],
  );

  const restoreHidden = useCallback(() => {
    setHidden((current) => {
      if (current.size === 0) return current;
      saveHiddenNodeKeys(target.cwd, new Set());
      return new Set();
    });
    setHoveredNode(null);
    setFitToken((token) => token + 1);
  }, [target.cwd]);

  const curveLeafEntryId = (curve: ProjectChatGraphCurve): string | null => {
    const lastKey = curve.nodeKeys.at(-1);
    if (lastKey === undefined || layout === null) return null;
    return layout.nodes.find((node) => node.nodeKey === lastKey)?.entryId ?? null;
  };

  const deleteSessionsById = async (sessionIds: readonly string[]) => {
    const deleted: string[] = [];
    const failures: string[] = [];
    for (const sessionId of sessionIds) {
      try {
        await window.studio.deleteSession(sessionId);
        deleted.push(sessionId);
      } catch (reason: unknown) {
        failures.push(`${sessionTitleOf(sessionId)}: ${errorDetail(reason) ?? String(reason)}`);
      }
    }
    return { deleted, failures };
  };

  const completeSelectionSessions = (curves: readonly ProjectChatGraphCurve[]): string[] => {
    if (displayView === null) return [];
    return deletableGraphSessionIds(displayView, curves);
  };

  const deleteCurves = (curves: readonly ProjectChatGraphCurve[]) => {
    if (curves.length === 0) return;
    run(
      async () => {
        // 删除前重新拉取完整图：既防止画布打开后会话文件变化删掉未选中的新分支，
        // 也拿完整（未折叠、未隐藏、未按连通分量过滤）的曲线列表来生成精确的保留列表。
        const freshView = await window.studio.getProjectChatGraph(target.cwd);
        const freshLayout = layoutProjectChatGraph({ ...freshView, currentSessionId }, noCollapsed);
        const freshByKey = new Map(freshLayout.curves.map((curve) => [curve.id, curve]));
        const entryIdByNodeKey = new Map(freshLayout.nodes.map((node) => [node.nodeKey, node.entryId]));
        const selectedIds = new Set<string>();
        const selectedLines: ChatGraphLineRef[] = [];
        for (const curve of curves) {
          const full = freshByKey.get(curve.id);
          if (
            full === undefined ||
            full.sessionId !== curve.sessionId ||
            full.nodeKeys.length !== curve.nodeKeys.length ||
            full.nodeKeys.some((key, index) => key !== curve.nodeKeys[index])
          ) {
            // 选中线条被折叠 / 隐藏截断，或画布打开后图已变化：拒绝精确删除，不做任何修改。
            throw new Error(t("tree.chatGraphDeleteIncomplete"));
          }
          const leafKey = full.nodeKeys.at(-1);
          const leafEntryId = leafKey === undefined ? undefined : entryIdByNodeKey.get(leafKey);
          if (leafEntryId === undefined) throw new Error(t("tree.chatGraphDeleteIncomplete"));
          selectedIds.add(full.id);
          selectedLines.push({ sessionId: full.sessionId, leafEntryId });
        }
        const selectedSessionIds = new Set(selectedLines.map((line) => line.sessionId));
        const remainingLines: ChatGraphLineRef[] = [];
        for (const curve of freshLayout.curves) {
          if (!selectedSessionIds.has(curve.sessionId) || selectedIds.has(curve.id)) continue;
          const leafKey = curve.nodeKeys.at(-1);
          const leafEntryId = leafKey === undefined ? undefined : entryIdByNodeKey.get(leafKey);
          if (leafEntryId === undefined) throw new Error(t("tree.chatGraphDeleteIncomplete"));
          remainingLines.push({ sessionId: curve.sessionId, leafEntryId });
        }
        const result = await window.studio.deleteChatGraphLines(target.cwd, selectedLines, remainingLines);
        const failures = result.results
          .filter((item) => !item.ok)
          .map((item) => `${sessionTitleOf(item.sessionId)}: ${item.error ?? t("tree.chatGraphDeleteUnknownError")}`);
        const deletedWhole = new Set(
          result.results.filter((item) => item.ok && item.mode === "deleted").map((item) => item.sessionId),
        );
        const succeeded = new Set(result.results.filter((item) => item.ok).map((item) => item.sessionId));
        const removedKeys = new Set<string>();
        for (const curve of curves) {
          if (succeeded.has(curve.sessionId)) for (const key of curve.nodeKeys) removedKeys.add(key);
        }
        setHidden((current) => {
          let changed = false;
          const next = new Set(current);
          for (const key of next) {
            const separator = key.indexOf(":");
            const sessionId = separator === -1 ? key : key.slice(0, separator);
            if (removedKeys.has(key) || deletedWhole.has(sessionId)) {
              next.delete(key);
              changed = true;
            }
          }
          if (!changed) return current;
          saveHiddenNodeKeys(target.cwd, next);
          return next;
        });
        setHoveredNode(null);
        refreshHistorySessions();
        await load(true);
        if (failures.length > 0) throw new Error(failures.join("; "));
      },
      "tree.chatGraphDeleteFailed",
      t("tree.chatGraphDeleting"),
      true,
    );
  };

  const mergeCurves = (curves: readonly ProjectChatGraphCurve[], deleteSources: boolean) => {
    if (curves.length < 2) return;
    const ordered = [...curves].sort(
      (a, b) => a.lane - b.lane || a.p0.x - b.p0.x || a.id.localeCompare(b.id),
    );
    const prepared = ordered.flatMap((curve) => {
      const leafEntryId = curveLeafEntryId(curve);
      if (leafEntryId === null) return [];
      return [{ curve, line: { sessionId: curve.sessionId, leafEntryId } satisfies ChatGraphLineRef }];
    });
    if (prepared.length < 2) return;
    const lines = prepared.map((entry) => entry.line);
    const sourceCurves = prepared.map((entry) => entry.curve);
    const sourceKeys = sourceCurves.flatMap((curve) => curve.nodeKeys);
    const sourceSessionIds = deleteSources ? completeSelectionSessions(sourceCurves) : [];
    const firstTitle = sessionTitleOf(prepared[0]!.curve.sessionId);
    run(
      async () => {
        await window.studio.mergeChatGraphLines(
          target.cwd,
          lines,
          t("tree.chatGraphMergedTitle", { title: firstTitle }),
        );
        let failures: string[] = [];
        let graphChanged = false;
        if (sourceSessionIds.length > 0) {
          const freshView = await window.studio.getProjectChatGraph(target.cwd);
          const freshIds = new Set(deletableGraphSessionIds(freshView, sourceCurves));
          if (sourceSessionIds.every((sessionId) => freshIds.has(sessionId))) {
            const deletion = await deleteSessionsById(sourceSessionIds);
            failures = deletion.failures;
          } else {
            graphChanged = true;
            hideNodeKeys(sourceKeys);
          }
        } else {
          hideNodeKeys(sourceKeys);
        }
        refreshHistorySessions();
        await load(true);
        if (graphChanged) {
          pushToast({ level: "warning", message: t("tree.chatGraphSelectionChanged") });
        }
        if (failures.length > 0) throw new Error(failures.join("; "));
      },
      "tree.chatGraphMergeFailed",
      t("tree.chatGraphMerging"),
      true,
    );
  };

  const compressCurves = (curves: readonly ProjectChatGraphCurve[], mode: ChatGraphCompressionMode, deleteSources: boolean) => {
    const prepared: { curve: ProjectChatGraphCurve; line: ChatGraphLineRef }[] = [];
    for (const curve of curves) {
      const leafEntryId = curveLeafEntryId(curve);
      if (leafEntryId === null) continue;
      prepared.push({
        curve,
        line: {
          sessionId: curve.sessionId,
          leafEntryId,
          title: t("tree.chatGraphSummaryTitle", { title: sessionTitleOf(curve.sessionId) }),
        },
      });
    }
    if (prepared.length === 0) return;
    const lines = prepared.map((entry) => entry.line);
    const sourceCurves = prepared.map((entry) => entry.curve);
    const curveByLine = new Map(
      prepared.map((entry) => [`${entry.line.sessionId}\u0000${entry.line.leafEntryId}`, entry.curve] as const),
    );
    const selectedBySession = new Map<string, number>();
    for (const entry of prepared) {
      selectedBySession.set(entry.line.sessionId, (selectedBySession.get(entry.line.sessionId) ?? 0) + 1);
    }
    const fullSourceSessionIds = deleteSources ? completeSelectionSessions(sourceCurves) : [];
    run(
      async () => {
        const result = await window.studio.compressChatGraphLines(target.cwd, lines, mode);
        const succeededKeysBySession = new Map<string, string[]>();
        const succeededBySession = new Map<string, number>();
        const failures: string[] = [];
        for (const item of result.results) {
          if (item.ok) {
            const curve = curveByLine.get(`${item.sessionId}\u0000${item.leafEntryId}`);
            if (curve !== undefined) {
              const keys = succeededKeysBySession.get(item.sessionId);
              if (keys === undefined) succeededKeysBySession.set(item.sessionId, [...curve.nodeKeys]);
              else keys.push(...curve.nodeKeys);
            }
            succeededBySession.set(item.sessionId, (succeededBySession.get(item.sessionId) ?? 0) + 1);
          } else {
            failures.push(item.error ?? t("tree.chatGraphCompressNone"));
          }
        }
        if (result.results.length === 0) failures.push(t("tree.chatGraphCompressNone"));
        const deleted = new Set<string>();
        let graphChanged = false;
        if (fullSourceSessionIds.length > 0) {
          const freshView = await window.studio.getProjectChatGraph(target.cwd);
          const freshComplete = new Set(deletableGraphSessionIds(freshView, sourceCurves));
          if (!fullSourceSessionIds.every((sessionId) => freshComplete.has(sessionId))) {
            graphChanged = true;
          } else {
            const deletable = fullSourceSessionIds.filter(
              (sessionId) => (succeededBySession.get(sessionId) ?? 0) >= (selectedBySession.get(sessionId) ?? Infinity),
            );
            if (deletable.length > 0) {
              const deletion = await deleteSessionsById(deletable);
              for (const sessionId of deletion.deleted) deleted.add(sessionId);
              failures.push(...deletion.failures);
            }
          }
        }
        // 只有整个源会话文件真的被删掉时才不隐藏线条；部分选中、压缩失败或删文件失败的会话保留文件，
        // 但已成功生成摘要的选中线条要从画布隐藏，避免出现重复的源线。
        const keysToHide: string[] = [];
        for (const [sessionId, keys] of succeededKeysBySession) {
          if (!deleted.has(sessionId)) keysToHide.push(...keys);
        }
        if (keysToHide.length > 0) hideNodeKeys(keysToHide);
        if (succeededBySession.size > 0) {
          refreshHistorySessions();
          await load(true);
        }
        if (graphChanged) pushToast({ level: "warning", message: t("tree.chatGraphSelectionChanged") });
        if (failures.length > 0) throw new Error(failures.join("; "));
      },
      "tree.chatGraphCompressFailed",
      t("tree.chatGraphCompressing"),
      true,
    );
  };

  // 头部轮次计数按全部节点算，不受收起 / 搜索影响。
  const count = useMemo(
    () =>
      filteredView === null
        ? null
        : t("tree.chatGraphCount", {
            sessions: filteredView.sessions.length,
            turns: filteredView.nodes.filter((node) => node.kind === "user").length,
          }),
    [filteredView, t],
  );

  return (
    <Dialog
      open={open}
      onClose={closeChatGraph}
      size="lg"
      title={t("tree.chatGraphTitle", { project: target.label })}
      desc={count ?? undefined}
      testId="chat-graph-dialog"
      className="chat-graph-dialog"
      style={
        {
          "--chat-graph-screen-w": `${display.width}px`,
          "--chat-graph-screen-h": `${display.height}px`,
        } as CSSProperties
      }
      lockHeight
      onExited={onExited}
    >
      <div className="chat-graph-body">
        <div className="chat-graph-toolbar">
          <TextField
            size="sm"
            width="100%"
            className="chat-graph-search"
            testId="chat-graph-search"
            value={query}
            placeholder={t("tree.chatGraphSearchPlaceholder")}
            aria-label={t("tree.chatGraphSearchLabel")}
            leading={<Search size={14} />}
            onChange={setQuery}
          />
          <Button
            variant={focusSessionId === null || showAll ? undefined : "quiet"}
            size="sm"
            testId="chat-graph-show-all"
            aria-pressed={focusSessionId === null ? true : showAll}
            disabled={focusSessionId === null}
            onClick={() => {
              setShowAll((current) => !current);
              setHoveredNode(null);
              setFitToken((token) => token + 1);
            }}
          >
            {t("tree.chatGraphShowAll")}
          </Button>
          <Button
            variant="quiet"
            size="sm"
            testId="chat-graph-fit"
            disabled={layout === null || layout.curves.length === 0}
            onClick={() => setFitToken((token) => token + 1)}
          >
            {t("tree.chatGraphFit")}
          </Button>
          <Button
            variant="quiet"
            size="sm"
            testId="chat-graph-auto-layout"
            disabled={layout === null || layout.curves.length === 0}
            onClick={autoLayout}
          >
            {t("tree.chatGraphAutoLayout")}
          </Button>
          <Button
            variant="quiet"
            size="sm"
            testId="chat-graph-expand-all"
            disabled={collapsed.size === 0}
            onClick={() => {
              setCollapsed(new Set());
              setFitToken((token) => token + 1);
            }}
          >
            {t("tree.chatGraphExpandAll")}
          </Button>
          {hidden.size > 0 && (
            <Button variant="quiet" size="sm" testId="chat-graph-restore-hidden" onClick={restoreHidden}>
              {t("tree.chatGraphRestoreHidden")}
            </Button>
          )}
        </div>
        {error !== null ? (
          <div className="chat-graph-note" role="alert" data-testid="chat-graph-error">
            {t("tree.chatGraphFailed", { message: String((error as Error).message ?? error) })}
            <Button variant="quiet" size="sm" onClick={() => void load()}>
              {t("common.retry")}
            </Button>
          </div>
        ) : filteredView === null ? (
          <p className="chat-graph-note">{t("tree.chatGraphLoading")}</p>
        ) : layout === null || layout.curves.length === 0 ? (
          <div className="chat-graph-note" data-testid="chat-graph-empty">
            <span>{hidden.size > 0 ? t("tree.chatGraphAllHidden") : t("tree.chatGraphEmpty")}</span>
            {hidden.size > 0 && (
              <Button variant="quiet" size="sm" testId="chat-graph-empty-restore" onClick={restoreHidden}>
                {t("tree.chatGraphRestoreHidden")}
              </Button>
            )}
          </div>
        ) : (
          <ChatGraphCanvas
            layout={layout}
            matched={matched}
            collapsed={collapsed}
            busy={busy}
            busyLabel={busyLabel}
            fitToken={fitToken}
            adjustments={adjustments}
            sessionTitleOf={sessionTitleOf}
            hiddenCount={hidden.size}
            onAdjust={adjust}
            onAdjustCommit={commitAdjustments}
            onFork={fork}
            onOpen={openNode}
            onBranch={branch}
            onLabel={label}
            onToggleCollapse={toggleCollapse}
            onDeleteCurves={(curves) => setPendingAction({ kind: "delete", curves: [...curves] })}
            onMergeCurves={(curves) => setPendingAction({ kind: "merge", curves: [...curves] })}
            onCompressCurves={(curves, mode) =>
              setPendingAction({ kind: "compress", curves: [...curves], mode })
            }
            onRestoreHidden={restoreHidden}
          />
        )}
        <ChatGraphHint matched={matched} skipped={view?.skippedSessions ?? 0} sessionTitleOf={sessionTitleOf} />
      </div>
      {pendingAction !== null && (
        <GraphActionConfirm
          action={pendingAction}
          fullView={displayView}
          sessionTitleOf={sessionTitleOf}
          onCancel={() => setPendingAction(null)}
          onConfirm={(deleteFiles) => {
            const action = pendingAction;
            setPendingAction(null);
            if (action.kind === "delete") deleteCurves(action.curves);
            else if (action.kind === "merge") mergeCurves(action.curves, deleteFiles);
            else compressCurves(action.curves, action.mode, deleteFiles);
          }}
        />
      )}
    </Dialog>
  );
}

/** 全局挂载点：第一次打开后保持挂载，关闭时放完 Dialog 的退出动画再卸载。 */
export function ChatGraphHost() {
  const target = useChatGraph();
  const [shown, setShown] = useState<ChatGraphTarget | null>(target);
  if (target !== null && target !== shown) setShown(target);
  return shown === null ? null : (
    <ChatGraphDialog target={shown} open={target !== null} onExited={() => setShown(null)} />
  );
}
