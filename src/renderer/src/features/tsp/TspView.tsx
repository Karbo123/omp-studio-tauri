// TSP 任务的"过程区"：画 omp 发来的活 surface。输入框不在这里：下面紧接着的是 studio 的 Composer（App.tsx），
// omp 自己的输入框卡片（role omp.editor）不画（TspChildren.tsx）。
//   inline（omp.session）：main 在可滚动的对话区（贴底跟随，用户上滚后不跟随），dock（HUD、排队、提问/审批）紧跟在对话后面
//   （对话长过视口时停在底部、Composer 正上方），
//   layer 是盖在整块上的浮层容器（选择器等）；
//   screen（如 /settings）：盖住整个过程区（连 dock，不含 Composer），自己的 main 自己滚。
// 对话列宽度按等宽字符数算成列数，变化时通知 omp（resize）。
import {
  memo,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
  type RefObject,
} from "react";
import type { TaskId } from "../../../../shared/ipc.ts";
import { scrollTopAfter } from "../../../../shared/tsp/scroll-op.ts";
import { CodePreviewCtx, type PreviewKind } from "../../markdown/code-preview.ts";
import { CodeQuoteCtx } from "../../markdown/code-quote.ts";
import { quoteCodeIntoDraft } from "../composer/insert-into-draft.ts";
import { openSnippetPreview } from "../file-preview/index.ts";
import { useT } from "../../i18n/use-t.ts";
import { reportErrorNow } from "../../ui/errors.ts";
import { sendOmpKeys } from "../../ui/esc-guard.ts";
import { OverlayScrollbar } from "../../ui/OverlayScrollbar.tsx";
import { usePresence } from "../../ui/presence.ts";
import { useStickToBottom } from "../conversation/use-stick-to-bottom.ts";
import { ColumnResizer } from "./ColumnResizer.tsx";
import { onPaneMotionSettled, paneMotionHeld } from "../../ui/pane-motion.ts";
import { watchLayoutTransitions } from "./layout-transition.ts";
import { ConversationFind } from "./ConversationFind.tsx";
import { ConversationLine } from "./ConversationLine.tsx";
import type { TspContext } from "./node-props.ts";
import { TspMenuHost } from "./TspHosts.tsx";
import { showHrefContextMenu } from "./actions.ts";
import { TspChildren } from "./TspChildren.tsx";
import { MainFlow } from "./MainFlow.tsx";
import { PreCompactionHistory } from "./PreCompactionHistory.tsx";
import { PlanNotice } from "./PlanNotice.tsx";
import { useSettings, useTaskValue } from "../../store/index.ts";
import { GoalStrip } from "../goal/GoalStrip.tsx";
import { TspCtx, TspEndedAtCtx, TspParkedCtx } from "./tsp-context.ts";
import {
  ensureTspDocument,
  useTspHasUserMessage,
  useTspNode,
  useTspNoVisibleChild,
  useTspSurface,
  useTspSurfaces,
  useTspDerived,
  useTspDrive,
  useTspTurnCount,
} from "./tsp-store.ts";
import { useForwardOmpKeys } from "./use-forward-omp-keys.ts";
import { useTaskCommands } from "./use-task-commands.ts";
import { clearFirstPrompt, useFirstPrompt } from "./first-prompt-store.ts";
import { refreshSessionExtras } from "./session-extras-store.ts";
import { refreshFigures } from "./figure-source-store.ts";
import type { TspDocument } from "../../../../shared/tsp/document.ts";
import type { NodeDeps } from "../../../../shared/tsp/node-watch.ts";
import "./tsp.css";

// 新增助手列 / 工具卡时重新读一次会话附加内容：助手 API 调用落盘比 TSP 节点晚一点，所以多补一次延时读取。
const CALL_REFRESH_NODES: NodeDeps = {
  kinds: ["tool"],
  roles: ["omp.assistant", "omp.assistant.rewound"],
};
const sameRefreshString = (a: string, b: string): boolean => a === b;
function callRefreshSignature(doc: TspDocument): string {
  const out: string[] = [];
  for (const surface of doc.surfaces.values()) {
    if (!doc.live.has(surface.id)) continue;
    for (const node of surface.nodes.values()) {
      const role = typeof node.p.role === "string" ? node.p.role : "";
      if (node.k === "tool") out.push(`t:${surface.id}:${node.id}`);
      else if (role === "omp.assistant" || role === "omp.assistant.rewound") {
        out.push(`a:${surface.id}:${node.id}:${typeof node.p.at === "number" ? node.p.at : ""}`);
      }
    }
  }
  return out.join("|");
}

// ───────── 列数 ─────────

const lastCols = new Map<TaskId, number>();
const charWidths = new Map<string, number>();

/** 等宽字（--font-mono，--fs-code）一个字符的宽度。 */
function monoCharWidth(el: HTMLElement): number {
  const style = getComputedStyle(el);
  const mono = style.getPropertyValue("--font-mono").trim() || "monospace";
  let size = style.getPropertyValue("--fs-code").trim();
  // 不支持 @property 的 WebView（较旧的 macOS WKWebView / Linux WebKitGTK）读到的是 calc(...) 原文：
  // 用临时元素让浏览器算出实际 px，列数才不会按错误字宽算（WebView2 读到已算好的 px，不走这里）。
  if (size === "" || /calc\(|var\(/.test(size)) {
    const probe = document.createElement("span");
    probe.style.cssText = "position: absolute; visibility: hidden; pointer-events: none";
    probe.style.fontFamily = mono;
    probe.style.fontSize = "var(--fs-code)";
    el.appendChild(probe);
    size = getComputedStyle(probe).fontSize || "13px";
    probe.remove();
  }
  const font = `${size} ${mono}`;
  const cached = charWidths.get(font);
  if (cached !== undefined) return cached;
  const context = document.createElement("canvas").getContext("2d");
  if (!context) return 8;
  context.font = font;
  const width = context.measureText("0".repeat(40)).width / 40;
  if (width > 0) charWidths.set(font, width);
  return width > 0 ? width : 8;
}

/**
 * 量 column 的宽度算列数，写进 --tsp-cw，变化时 resizeTsp。拖对话列宽度、侧栏 / 右栏开合期间不发，结束后量一次（omp 每次都整篇重排）。
 * 改对话字号时等宽字变宽变窄、列宽不变，也要重量（界面字号是整页缩放，字和列宽一起变，列数不变）。
 */
function useColumns(
  taskId: TaskId,
  column: RefObject<HTMLElement | null>,
  surface: RefObject<HTMLElement | null>,
  inactive: boolean,
): void {
  const settings = useSettings();
  const chatFont = settings?.chatFontSize ?? settings?.fontSize;
  const measured = useRef(false);
  const measuredFont = useRef(chatFont);
  useLayoutEffect(() => {
    if (inactive) return;
    const el = column.current;
    const root = surface.current;
    if (!el || !root) return;
    let frame = 0;
    const measure = (): void => {
      frame = 0;
      // 侧栏 / 右栏开合期间主区逐帧变宽，不逐帧量字宽和列数；动画结束 onPaneMotionSettled 会再调一次。
      if (paneMotionHeld()) return;
      const cw = monoCharWidth(el);
      root.style.setProperty("--tsp-cw", `${cw}px`);
      const cols = Math.max(20, Math.floor(el.clientWidth / cw));
      if (lastCols.get(taskId) === cols) return;
      lastCols.set(taskId, cols);
      window.studio.resizeTsp(taskId, cols).catch((error: unknown) => reportErrorNow(error));
    };
    // 切回缓存视图（display:none → flex）时不在这里同步量字宽 / 列数：monoCharWidth 的 getComputedStyle 会当场强迫
    // 整棵对话树重算样式（实测 8ms+），把切标签的点击处理拖到 20ms 以上。第一次激活、或改了对话字号才同步量；
    // 其余情况交给 ResizeObserver 在本帧排版后回调（宽度没变时只比较列数，不发 resize）。
    const fontChanged = measuredFont.current !== chatFont;
    measuredFont.current = chatFont;
    if (!measured.current || fontChanged) {
      measure();
      measured.current = true;
      // 对话字号的倍数由 App 的 effect 写到根上，比这里晚：下一帧再量一次（列数没变时不发）。
      frame = requestAnimationFrame(measure);
    }
    const observer = new ResizeObserver(() => {
      if (paneMotionHeld()) return;
      if (frame === 0) frame = requestAnimationFrame(measure);
    });
    observer.observe(el);
    const unsubscribe = onPaneMotionSettled(measure);
    return () => {
      observer.disconnect();
      unsubscribe();
      if (frame !== 0) cancelAnimationFrame(frame);
    };
  }, [taskId, column, surface, chatFont, inactive]);
}

// ───────── reveal ─────────

/** 程序要求把某个节点滚进视野（reveal 操作）：滚过去以后不清，靠 seq 判断是不是新的。 */
function useReveal(taskId: TaskId, sf: string, root: RefObject<HTMLElement | null>): void {
  const view = useTspSurface(taskId, sf);
  const seen = useRef(view?.reveal?.seq ?? 0);
  const reveal = view?.reveal ?? null;
  useEffect(() => {
    if (!reveal || reveal.seq <= seen.current) return;
    seen.current = reveal.seq;
    const frame = requestAnimationFrame(() => {
      const target = root.current?.querySelector(`[data-id="${CSS.escape(reveal.id)}"]`);
      target?.scrollIntoView({
        block: reveal.where === "start" ? "start" : reveal.where === "end" ? "end" : "nearest",
      });
    });
    return () => cancelAnimationFrame(frame);
  }, [reveal, root]);
}

/** 节点自己或最近的、真的能竖着滚的祖先（overflow-y auto / scroll 且内容比可见区域高）。 */
function scrollerOf(element: Element): HTMLElement | null {
  for (let at: Element | null = element; at !== null; at = at.parentElement) {
    if (!(at instanceof HTMLElement) || at.scrollHeight <= at.clientHeight) continue;
    const overflow = getComputedStyle(at).overflowY;
    if (overflow === "auto" || overflow === "scroll") return at;
  }
  return null;
}

function lineHeightOf(element: HTMLElement): number {
  const style = getComputedStyle(element);
  const line = Number.parseFloat(style.lineHeight);
  return Number.isFinite(line) && line > 0 ? line : Number.parseFloat(style.fontSize) * 1.2 || 16;
}

/**
 * 程序转发的键盘滚动（scroll 操作，hello 声明 `scroll` 才有）：把节点所在的滚动容器移一行 / 一屏 / 到两端。
 * 只执行挂载之后来的（seq 比见过的大），一帧里连发几步就依次执行；立即跳到位（键盘滚动，不放动画）。
 */
function useScrollOps(taskId: TaskId, sf: string, root: RefObject<HTMLElement | null>): void {
  const view = useTspSurface(taskId, sf);
  const scrolls = view?.scrolls;
  const seen = useRef(scrolls?.at(-1)?.seq ?? 0);
  useEffect(() => {
    for (const op of scrolls ?? []) {
      if (op.seq <= seen.current) continue;
      seen.current = op.seq;
      const target = root.current?.querySelector(`[data-id="${CSS.escape(op.id)}"]`);
      const scroller = target ? scrollerOf(target) : null;
      if (!scroller) continue;
      scroller.scrollTop = scrollTopAfter(op.by, {
        scrollTop: scroller.scrollTop,
        scrollHeight: scroller.scrollHeight,
        clientHeight: scroller.clientHeight,
        line: lineHeightOf(scroller),
      });
    }
  }, [scrolls, root]);
}

// ───────── surface ─────────

function useSurfaceContext(taskId: TaskId, sf: string): TspContext {
  return useMemo(
    () => ({
      taskId,
      sf,
      send: (event) => {
        window.studio.sendTspEvent(taskId, event).catch((error: unknown) => reportErrorNow(error));
      },
      keys: (data) => {
        sendOmpKeys(taskId, data).catch((error: unknown) => reportErrorNow(error));
      },
    }),
    [taskId, sf],
  );
}

interface SurfaceParts {
  taskId: TaskId;
  sf: string;
  ctx: TspContext;
  scroller: RefObject<HTMLDivElement | null>;
  column: RefObject<HTMLDivElement | null>;
  surface: RefObject<HTMLDivElement | null>;
  jump?: ReactNode;
  /** 盖在对话区右侧的对话线（只有 inline 有）。 */
  line?: ReactNode;
  /** 右上角的对话内查找条（只有 inline 有）。 */
  find?: ReactNode;
  /** 对话列右缘的宽度拖拽条（只有 inline 有）。 */
  resizer?: ReactNode;
  /** 把 conversation 的覆盖式滚动条挂到主区面板（只有当前可见的 inline 有）。 */
  scrollbarHost?: HTMLElement | null;
  /** main 前面、对话列最开头的内容（压缩前的历史区）。 */
  head?: ReactNode;
  /** main 后面、对话列末尾的内容（首发气泡，omp 回显前占位）。 */
  tail?: ReactNode;
  mode: "inline" | "screen";
}

const NO_IDS: readonly string[] = [];

/** layer：盖在整块上的浮层容器；子代理面板驱动期间不画。 */
function Layer({ taskId, sf, ctx }: { taskId: TaskId; sf: string; ctx: TspContext }) {
  const node = useTspNode(taskId, sf, "layer");
  const driving = useTspDrive(taskId) !== null;
  const modelSwitching = useTaskValue(taskId, (task) => task?.modelSwitching === true) ?? false;
  const layerCtx = useMemo(
    () => (modelSwitching ? { ...ctx, hideModelPicker: true } : ctx),
    [ctx, modelSwitching],
  );
  if (node === null || driving) return null;
  return <TspChildren node={node} ctx={layerCtx} />;
}

/** dock：没有可显示的子节点（全是 hidden 或空 col）时整块收起（data-blank），免得留一条空的间距。 */
function Dock({ taskId, sf, ctx }: { taskId: TaskId; sf: string; ctx: TspContext }) {
  const node = useTspNode(taskId, sf, "dock");
  const blank = useTspNoVisibleChild(taskId, sf, node?.c ?? NO_IDS, "dock") || node === null;
  return (
    <div className="tsp-dock" data-blank={blank ? "" : undefined}>
      <div className="tsp-dock-in">{node !== null && <TspChildren node={node} ctx={ctx} />}</div>
    </div>
  );
}

function SurfaceBody({
  taskId,
  sf,
  ctx,
  scroller,
  column,
  surface,
  jump,
  line,
  find,
  resizer,
  scrollbarHost,
  head,
  tail,
  mode,
}: SurfaceParts) {
  const t = useT();
  const main = useTspNode(taskId, sf, "main");
  // 子代理面板在后台驱动 omp 的 Agent Hub（插话 / 结束 / 恢复）：期间过程区压暗（聚焦模式里它暂时显示那个子代理的记录）。
  const driving = useTspDrive(taskId)?.kind === "hub";
  const role = typeof main?.p.role === "string" ? main.p.role : undefined;
  useReveal(taskId, sf, surface);
  useScrollOps(taskId, sf, surface);
  return (
    <TspCtx.Provider value={ctx}>
      <div
        ref={surface}
        className="tsp-surface"
        data-mode={mode}
        data-testid={`tsp-surface-${mode}`}
        data-sf={sf}
        data-driving={driving ? "" : undefined}
      >
        <div ref={scroller} className="tsp-scroller" role="log" aria-label={t("tsp.layoutRegion")} tabIndex={0}>
          <div ref={column} className="tsp-column tsp-main" data-role={role}>
            {head}
            <MainFlow taskId={taskId} sf={sf} ctx={ctx} chunked={mode === "inline"} />
            {tail}
            <div className="tsp-column-end" />
          </div>
        </div>
        <OverlayScrollbar target={scroller} portalHost={scrollbarHost ?? null} />
        <Dock taskId={taskId} sf={sf} ctx={ctx} />
        <div className="tsp-layer">
          <Layer taskId={taskId} sf={sf} ctx={ctx} />
        </div>
        {resizer}
        {line}
        {find}
        {jump}
      </div>
    </TspCtx.Provider>
  );
}

/** 版式照抄 omp 回显的用户消息：前面两个 sm 间隔、正文按 Markdown 段落排，换上真节点时气泡不跳。 */
function PendingUser({ text }: { text: string }) {
  return (
    <>
      <div className="tsp-spacer tsp-sz-sm" aria-hidden="true" />
      <div className="tsp-spacer tsp-sz-sm" aria-hidden="true" />
      <div className="tsp-card nohead" data-role="omp.user" data-pending="" data-testid="tsp-pending-user">
        <div className="tsp-card-body">
          <div className="tsp-md">
            <div className="md">
              <div className="md-block">
                <p>{text}</p>
              </div>
            </div>
          </div>
        </div>
      </div>
    </>
  );
}

/** `sf` 为 null：omp 还没建 surface，只画刚发出的那句话（版式和有 surface 时一致）。 */
function InlineSurface({
  taskId,
  sf,
  pendingText,
  showLine,
  showPanelScrollbar,
  inactive,
}: {
  taskId: TaskId;
  sf: string | null;
  pendingText?: string | undefined;
  /** 只有当前显示着的任务对话才把对话线 portal 到主区面板，hidden / 设置页里的缓存视图不画。 */
  showLine: boolean;
  /** 当前显示着的 inline 对话把覆盖式滚动条也挂到主区面板，和对话线一样跨过输入框。 */
  showPanelScrollbar: boolean;
  /** 非当前任务（缓存视图 display:none）：停掉只对可见对话有意义的观察和 resize。 */
  inactive: boolean;
}) {
  const t = useT();
  const surfaceId = sf ?? "";
  const ctx = useSurfaceContext(taskId, surfaceId);
  const scroller = useRef<HTMLDivElement>(null);
  const column = useRef<HTMLDivElement>(null);
  const surface = useRef<HTMLDivElement>(null);
  const [scrollbarHost, setScrollbarHost] = useState<HTMLElement | null>(null);
  useLayoutEffect(() => {
    if (!showPanelScrollbar) {
      setScrollbarHost(null);
      return;
    }
    setScrollbarHost(document.querySelector<HTMLElement>('[data-testid="main-panel"]'));
  }, [showPanelScrollbar]);
  // 一轮结束的时刻（lastTurn 每个事件都是新对象，取它的数字）。
  const lastTurnAt = useTaskValue(taskId, (task) => task?.lastTurn?.endedAt ?? null);
  const sessionFile = useTaskValue(taskId, (task) => task?.sessionFile ?? null);
  const taskModelName = useTaskValue(taskId, (task) => task?.model?.name ?? "");
  const hasUser = useTspHasUserMessage(taskId, surfaceId);
  const { showJump, scrollToBottom } = useStickToBottom(taskId, scroller, column, !inactive);
  const jumpPresence = usePresence(showJump, "pop");
  useColumns(taskId, column, surface, inactive);
  // 恢复会话时 omp 不重发的用量脚注和回顾、回复里 svg 图的源码：挂载时取一次，一轮结束或新增一轮时再取。
  const turnCount = useTspTurnCount(taskId, surfaceId);
  const callSignature = useTspDerived(taskId, callRefreshSignature, sameRefreshString, CALL_REFRESH_NODES) ?? "";
  useEffect(() => {
    refreshSessionExtras(taskId);
    refreshFigures(taskId);
  }, [taskId, lastTurnAt, turnCount]);
  useEffect(() => {
    if (callSignature === "") return;
    refreshSessionExtras(taskId);
    const timer = window.setTimeout(() => refreshSessionExtras(taskId), 180);
    return () => window.clearTimeout(timer);
  }, [taskId, callSignature]);
  // 打开历史会话时模型目录比附加内容晚到：目录给出可读模型名后再取一次，胶囊从裸 modelId 换成可读名。
  useEffect(() => {
    if (taskModelName !== "") refreshSessionExtras(taskId);
  }, [taskId, taskModelName]);
  // omp 回显了用户消息：首发的文字用完了。
  useEffect(() => {
    if (hasUser) clearFirstPrompt(taskId);
  }, [taskId, hasUser]);
  const refreshKey = `${sessionFile ?? ""}:${lastTurnAt ?? 0}:${turnCount}`;
  return (
    <SurfaceBody
      taskId={taskId}
      sf={surfaceId}
      ctx={ctx}
      scroller={scroller}
      column={column}
      surface={surface}
      mode="inline"
      head={
        <>
          <PlanNotice taskId={taskId} refreshKey={refreshKey} />
          <PreCompactionHistory taskId={taskId} refreshKey={refreshKey} />
        </>
      }
      tail={pendingText !== undefined && !hasUser ? <PendingUser text={pendingText} /> : null}
      line={showLine ? <ConversationLine taskId={taskId} scroller={scroller} /> : null}
      scrollbarHost={showPanelScrollbar ? scrollbarHost : null}
      find={<ConversationFind taskId={taskId} scroller={scroller} column={column} />}
      resizer={<ColumnResizer column={column} scroller={scroller} />}
      jump={
        jumpPresence.mounted && (
          <button
            type="button"
            className="tsp-jump"
            onClick={scrollToBottom}
            data-testid="jump-latest"
            {...jumpPresence.exitProps}
          >
            {t("scroll.latest")}
          </button>
        )
      }
    />
  );
}

function ScreenSurface({ taskId, sf, inactive }: { taskId: TaskId; sf: string; inactive: boolean }) {
  const ctx = useSurfaceContext(taskId, sf);
  const scroller = useRef<HTMLDivElement>(null);
  const column = useRef<HTMLDivElement>(null);
  const surface = useRef<HTMLDivElement>(null);
  useColumns(taskId, column, surface, inactive);
  return (
    <SurfaceBody
      taskId={taskId}
      sf={sf}
      ctx={ctx}
      scroller={scroller}
      column={column}
      surface={surface}
      mode="screen"
    />
  );
}

/** 进程不在了（ended）的时刻：第一次看到时记下，再起进程时清掉。 */
function useEndedAt(ended: boolean): number | null {
  const [at, setAt] = useState(() => (ended ? Date.now() : null));
  useLayoutEffect(() => {
    setAt((current) => (ended ? (current ?? Date.now()) : null));
  }, [ended]);
  return ended ? at : null;
}

/** parked：设置页盖着当前任务（spec §4.19）：节点和 effect 都留着、只停画（content-visibility），键盘和 omp 的弹层、通知不再作用。
 *  inactive：非当前任务的缓存对话区；仍保持挂载（不卸载订阅、不重跑节点 effect），只 display:none + 停掉尺寸观察，
 *  切回来只改 CSS 状态，不用把上千个节点重新订阅 / 重排。 */
// memo：App 每次重渲染（切任务、开关面板）时，留着的几个对话区 props 没变就不重渲染（props 只有 id 和布尔值）。
export const TspView = memo(function TspView({
  taskId,
  parked,
  active,
  inactive,
}: {
  taskId: TaskId;
  parked: boolean;
  /** 当前选中的任务且显示着对话页：只有它把对话线 / 大纲挂到主区面板上。 */
  active: boolean;
  /** 非当前任务，缓存视图隐藏（display:none）；parked 也会是 true，键盘 / 弹层 / 通知都停用。 */
  inactive: boolean;
}) {
  const surfaces = useTspSurfaces(taskId);
  const firstPrompt = useFirstPrompt(taskId);
  const status = useTaskValue(taskId, (task) => task?.status);
  const endedAt = useEndedAt(status === "error" || status === "stopped");
  useEffect(() => ensureTspDocument(taskId), [taskId]);
  useForwardOmpKeys(taskId, parked);
  useTaskCommands(taskId, parked);
  // 任务出错 / 退出：首发的文字不再等 omp 回显。
  useEffect(() => {
    if (status === "error" || status === "stopped") clearFirstPrompt(taskId);
  }, [taskId, status]);
  // 回答里代码块的"引用到输入框"（CodeBlock）：只在任务的对话区里有。
  const quoteCode = useCallback((code: string, lang: string) => quoteCodeIntoDraft(taskId, code, lang), [taskId]);
  // 回答里 html / svg / mermaid / markdown 代码块的"在侧栏预览"：放进这个任务的文件面板。
  const previewCode = useCallback(
    (code: string, kind: PreviewKind) => openSnippetPreview(taskId, kind, code),
    [taskId],
  );

  const root = useRef<HTMLDivElement>(null);
  useEffect(() => (root.current === null ? undefined : watchLayoutTransitions(root.current)), []);
  // 会话本体是最后一个 inline surface（关掉以后留着的也画，对话还要能读）；screen 只画活的，盖在上面。
  const inline = surfaces.findLast((s) => s.mode === "inline");
  const firstInline = surfaces.find((s) => s.mode === "inline");
  const screen = surfaces.findLast((s) => s.mode === "screen" && s.live);
  // 还没有 inline surface 但有刚发出的话：画和最终一样的版式（标题块 + 气泡），surface 出现时同一个组件原地接上，不重挂载。
  const showInline = inline !== undefined || firstPrompt !== undefined;
  const inlineKey = inline === undefined || inline.id === firstInline?.id ? "first" : inline.id;
  return (
    <div
      ref={root}
      className="tsp-view"
      data-testid="tsp-view"
      data-text-scale="chat"
      data-task-id={taskId}
      data-covered={screen ? "" : undefined}
      // 隐藏的缓存视图只靠 data-inactive（display:none）藏；不挂 data-parked——它的 visibility:hidden 是继承属性，
      // 切任务时摘掉会把整棵上千节点的样式重算一遍（实测 20ms+）。
      data-parked={parked && !inactive ? "" : undefined}
      data-inactive={inactive ? "" : undefined}
      data-ended={endedAt !== null ? "" : undefined}
      onContextMenuCapture={(event) => {
        if (!(event.target instanceof Element)) return;
        const link = event.target.closest("a[data-href], a.md-link[href], a.md-image-frame[href]");
        if (!link || !event.currentTarget.contains(link)) return;
        const href = link.getAttribute("data-href") ?? link.getAttribute("href");
        if (href !== null) showHrefContextMenu(event, href, { taskId });
      }}
    >
      <TspParkedCtx.Provider value={parked}>
        <TspEndedAtCtx.Provider value={endedAt}>
          <CodeQuoteCtx.Provider value={quoteCode}>
            <CodePreviewCtx.Provider value={previewCode}>
              {/* 目标条（`/goal`）：数据是主进程从输入框卡片上的"Goal …"行和会话文件得到的 TaskState.goal；omp 自己的输入框卡片（含那一行）不画。 */}
              <GoalStrip key={`goal:${taskId}`} taskId={taskId} />
              {showInline ? (
                <InlineSurface
                  key={`${taskId}:${inlineKey}`}
                  taskId={taskId}
                  sf={inline?.id ?? null}
                  pendingText={firstPrompt?.text}
                  showLine={active && !parked}
                  showPanelScrollbar={active && !parked && screen === undefined}
                  inactive={inactive}
                />
              ) : (
                <div className="tsp-empty" role="status" />
              )}
              {screen && (
                <ScreenSurface key={`${taskId}:${screen.id}`} taskId={taskId} sf={screen.id} inactive={inactive} />
              )}
              <TspMenuHost />
            </CodePreviewCtx.Provider>
          </CodeQuoteCtx.Provider>
        </TspEndedAtCtx.Provider>
      </TspParkedCtx.Provider>
    </div>
  );
});
