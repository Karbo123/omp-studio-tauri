// 项目级 Chat Graph：90vw × 90vh 的曲线画布。宏观看分支曲线，选中分支后在鼠标附近显示轮次刻度；
// 点击刻度锁定消息卡片，卡片里做分叉、改写提问、就地回退、标签、复制。所有操作仍走既有 IPC，不写 ~/.omp。
import { useCallback, useEffect, useMemo, useRef, useState, type CSSProperties } from "react";
import type { ForkMode, ProjectChatGraphNode, ProjectChatGraphView, TaskId } from "../../../../shared/ipc.ts";
import type {
  ProjectChatGraphCurveAdjustment,
  ProjectChatGraphLayout,
  ProjectChatGraphLayoutNode,
} from "../../../../shared/project-chat-graph-layout.ts";
import {
  filterProjectGraphComponent,
  layoutProjectChatGraph,
  projectGraphSessionTitle,
} from "../../../../shared/project-chat-graph-layout.ts";
import { selectTask, useSelectedTaskId, useTasks } from "../../store/index.ts";
import { Search } from "../../icons.tsx";
import { useT } from "../../i18n/use-t.ts";
import { Button, TextField } from "../../ui/controls.tsx";
import { Dialog } from "../../ui/Dialog.tsx";
import { reportError } from "../../ui/errors.ts";
import { appendToDraft } from "../composer/draft-store.ts";
import { restoredDraftFromSessionText } from "../composer/session-draft.ts";
import { requestMessageFocus } from "../conversation/focus-message.ts";
import { branchToNodeAt } from "../conversation/fork-actions.ts";
import { refreshHistorySessions } from "../sidebar/use-history-sessions.ts";
import { loadCurveAdjustments, saveCurveAdjustments } from "./chat-graph-adjustments.ts";
import { closeChatGraph, useChatGraph, type ChatGraphTarget } from "./chat-graph-store.ts";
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
          : `${sessionTitleOf(hovered.sessionId)} · #${hovered.turn} ${hovered.text}`}
      </span>
    </p>
  );
}

/** 搜索时用的"全展开"：不用每次新建 Set，layout 的 memo 依赖才不会每帧变化。 */
const noCollapsed: ReadonlySet<string> = new Set();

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
  const [busyLabel, setBusyLabel] = useState<string | null>(null);
  const [fitToken, setFitToken] = useState(0);
  const [adjustments, setAdjustments] = useState(() => loadCurveAdjustments(target.cwd));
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
  }, [open, target.cwd, target.sessionId, target.taskId]);

  const focusedTaskId = target.taskId ?? selectedTaskId;
  const focusSessionId =
    target.sessionId != null && displayView?.sessions.some((session) => session.id === target.sessionId)
      ? target.sessionId
      : focusedTaskId === null
        ? null
        : (displayView?.sessions.find((session) => session.taskId === focusedTaskId)?.id ?? null);
  const currentSessionId = focusSessionId;
  // 默认只看当前会话所在的连通图；勾选“显示全部”才把同一文件夹里其他孤立图也画出来。
  const filteredView = useMemo(
    () =>
      displayView === null
        ? null
        : showAll || focusSessionId === null
          ? displayView
          : filterProjectGraphComponent(displayView, focusSessionId),
    [displayView, focusSessionId, showAll],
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
    failure: "tree.forkFailed" | "tree.chatGraphOpenFailed" | "tree.branchFailed",
    label: string | null = null,
  ) => {
    if (busy) return;
    setBusy(true);
    setBusyLabel(label);
    job()
      .catch((reason: unknown) => reportError(t, reason, (detail) => t(failure, { message: detail })))
      .finally(() => {
        setBusy(false);
        setBusyLabel(null);
      });
  };

  const fork = (node: ProjectChatGraphLayoutNode, include: boolean) => {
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
          <p className="chat-graph-note" data-testid="chat-graph-empty">
            {t("tree.chatGraphEmpty")}
          </p>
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
            onAdjust={adjust}
            onAdjustCommit={commitAdjustments}
            onFork={fork}
            onOpen={openNode}
            onBranch={branch}
            onLabel={label}
            onToggleCollapse={toggleCollapse}
          />
        )}
        <ChatGraphHint matched={matched} skipped={view?.skippedSessions ?? 0} sessionTitleOf={sessionTitleOf} />
      </div>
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
