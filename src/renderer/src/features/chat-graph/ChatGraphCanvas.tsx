// Chat Graph 的曲线画布：宏观只画分支曲线；选中一条后只在鼠标附近画轮次刻度，点击刻度锁定消息卡片。
// 画布自己处理滚轮缩放、左键框选多选、空格 / 中键拖拽平移、右键画布菜单、端点拖拽长度；
// 曲线几何和弧长参数化在 shared/project-chat-graph-layout.ts。
import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type CSSProperties,
  type MouseEvent as ReactMouseEvent,
  type PointerEvent as ReactPointerEvent,
} from "react";

import type { ChatGraphCompressionMode } from "../../../../shared/ipc.ts";
import {
  clampCurveAdjustment,
  projectGraphCurveIntersectsRect,
  projectGraphCurvePath,
  projectGraphNearestTickOnCurve,
  projectGraphPointAtLength,
  projectGraphSummaryReveal,
  projectGraphTickEnvelope,
  type ProjectChatGraphCurve,
  type ProjectChatGraphCurveAdjustment,
  type ProjectChatGraphCurveTick,
  type ProjectChatGraphAdjustments,
  type ProjectChatGraphLayout,
  type ProjectChatGraphLayoutNode,
  type ProjectChatGraphPoint,
} from "../../../../shared/project-chat-graph-layout.ts";
import { Branch, Close, SelectAll, Sparkle, Trash, Undo } from "../../icons.tsx";
import { useT } from "../../i18n/use-t.ts";
import { Menu, type MenuAnchor, type MenuEntry } from "../../ui/Menu.tsx";
import { ChatGraphCard } from "./ChatGraphCard.tsx";
import { setHoveredNode } from "./chat-graph-hover.ts";

const tickSnap = 24;
/**
 * 端点热区半径（屏幕像素）：可见圆点小、热区大。悬停判定和按下判定必须用同一个半径，
 * 否则 16–24px 这一圈会出现"看着能拖、按下却变成平移"的环带。
 */
const handleHitRadius = 18;
const minZoom = 0.1;
const maxZoom = 4;

interface Viewport {
  x: number;
  y: number;
  zoom: number;
}

interface HandleDrag {
  curveId: string;
  end: "start" | "end";
  clientX: number;
  clientY: number;
  base: ProjectChatGraphCurveAdjustment;
}

function clamp(value: number, min: number, max: number): number {
  return Math.min(max, Math.max(min, value));
}

function distance(a: ProjectChatGraphPoint, b: ProjectChatGraphPoint): number {
  return Math.hypot(a.x - b.x, a.y - b.y);
}

/** 色相来自 session id 哈希；明度/彩度沿用主题的 chart-1，保证不同主题风格一致。 */
function sessionColor(hue: number): string {
  return `oklch(from var(--chart-1) l c ${hue})`;
}

/** 标题的屏幕字号：随缩放亚线性阻尼，避免放大后过大、缩小后不可读。 */
function titleScreenFontSize(zoom: number): number {
  return clamp(12 * zoom ** 0.3, 10, 13.5);
}

let titleMeasureContext: CanvasRenderingContext2D | null | undefined;
let titleFontFamilyCache: string | null = null;
const titleWidthCache = new Map<string, number>();

function titleFontFamily(): string {
  if (titleFontFamilyCache !== null) return titleFontFamilyCache;
  const value =
    typeof document === "undefined"
      ? ""
      : getComputedStyle(document.documentElement).getPropertyValue("--font-sans").trim();
  titleFontFamilyCache = value || "sans-serif";
  return titleFontFamilyCache;
}

function measureTitleWidth(text: string, screenFontSize: number): number {
  const family = titleFontFamily();
  const key = `${family}|${screenFontSize}|${text}`;
  const cached = titleWidthCache.get(key);
  if (cached !== undefined) return cached;
  if (titleMeasureContext === undefined) {
    titleMeasureContext = typeof document === "undefined" ? null : document.createElement("canvas").getContext("2d");
  }
  const context = titleMeasureContext;
  if (context === null) return [...text].length * screenFontSize * 0.6;
  context.font = `500 ${screenFontSize}px ${family}`;
  const width = context.measureText(text).width;
  if (titleWidthCache.size > 4096) titleWidthCache.clear();
  titleWidthCache.set(key, width);
  return width;
}

/** 按屏幕像素宽度裁剪标题；低于最小可读宽度时返回空字符串。 */
function truncateTitle(title: string, maxWidth: number, screenFontSize: number): string {
  if (maxWidth < 32 || title === "") return "";
  if (measureTitleWidth(title, screenFontSize) <= maxWidth) return title;
  const ellipsis = "…";
  if (measureTitleWidth(ellipsis, screenFontSize) > maxWidth) return "";
  const chars = [...title];
  let low = 0;
  let high = chars.length;
  let best = 0;
  while (low <= high) {
    const middle = (low + high) >> 1;
    const candidate = `${chars.slice(0, middle).join("")}${ellipsis}`;
    if (measureTitleWidth(candidate, screenFontSize) <= maxWidth) {
      best = middle;
      low = middle + 1;
    } else {
      high = middle - 1;
    }
  }
  return best === 0 ? "" : `${chars.slice(0, best).join("")}${ellipsis}`;
}

export interface ChatGraphCanvasProps {
  layout: ProjectChatGraphLayout;
  matched: ReadonlySet<string> | null;
  collapsed: ReadonlySet<string>;
  busy: boolean;
  /** 正在进行的操作文案（"正在分叉…" / "正在摘要…"）；空闲时为 null。 */
  busyLabel: string | null;
  fitToken: number;
  adjustments: ProjectChatGraphAdjustments;
  sessionTitleOf(sessionId: string): string;
  onAdjust(curveId: string, adjustment: ProjectChatGraphCurveAdjustment): void;
  /** 拖拽结束（松手）：调用方把当前拖拽偏移落盘。 */
  onAdjustCommit(): void;
  onFork(node: ProjectChatGraphLayoutNode, include: boolean): void;
  onOpen(node: ProjectChatGraphLayoutNode): void;
  onBranch(node: ProjectChatGraphLayoutNode, include: boolean, summarize: boolean): void;
  onLabel(node: ProjectChatGraphLayoutNode, label: string | null): Promise<void>;
  onToggleCollapse(nodeKey: string): void;
  /** 画布本地保存的已移除线条节点数（0 = 没有恢复项）。 */
  hiddenCount: number;
  onDeleteCurves(curves: readonly ProjectChatGraphCurve[]): void;
  onMergeCurves(curves: readonly ProjectChatGraphCurve[]): void;
  onCompressCurves(curves: readonly ProjectChatGraphCurve[], mode: ChatGraphCompressionMode): void;
  onRestoreHidden(): void;
}

export function ChatGraphCanvas(props: ChatGraphCanvasProps) {
  const t = useT();
  const container = useRef<HTMLDivElement>(null);
  const [viewport, setViewport] = useState<Viewport>({ x: 0, y: 0, zoom: 1 });
  const [hoverTick, setHoverTick] = useState<string | null>(null);
  const [hoverHandle, setHoverHandle] = useState<{ curveId: string; end: "start" | "end" } | null>(null);
  // 多选集合：一条时仍进入原来的“跟随鼠标波包 + 卡片”状态；多条时只做画布选择，不弹卡片。
  const [selectedCurveIds, setSelectedCurveIds] = useState<ReadonlySet<string>>(() => new Set());
  const selectedCurve = selectedCurveIds.size === 1 ? ([...selectedCurveIds][0] ?? null) : null;
  const [selectedTick, setSelectedTick] = useState<string | null>(null);
  const [cardHeight, setCardHeight] = useState(0);
  const cardRef = useRef<HTMLDivElement>(null);
  /** 端点按下后是否真的拖动过：小于 3px 的位移算点击，不算拖拽。 */
  const handleDragMoved = useRef(false);
  const [dragging, setDragging] = useState(false);
  const [handleDrag, setHandleDrag] = useState<HandleDrag | null>(null);
  const [size, setSize] = useState({ width: 0, height: 0 });
  const pan = useRef<{ clientX: number; clientY: number; view: Viewport; moved: boolean } | null>(null);
  const [marqueeRect, setMarqueeRect] = useState<{
    left: number;
    top: number;
    width: number;
    height: number;
  } | null>(null);
  const marquee = useRef<{
    clientX: number;
    clientY: number;
    base: ReadonlySet<string>;
    additive: boolean;
    moved: boolean;
  } | null>(null);
  const [contextMenu, setContextMenu] = useState<{ anchor: MenuAnchor; kind: "canvas" | "compress" } | null>(
    null,
  );
  const [spaceHeld, setSpaceHeld] = useState(false);
  const spaceHeldRef = useRef(false);
  const layoutRef = useRef(props.layout);
  layoutRef.current = props.layout;

  const nodeByKey = useMemo(
    () => new Map(props.layout.nodes.map((node) => [node.nodeKey, node])),
    [props.layout.nodes],
  );
  const summaryLabel = t("tree.roleSummary");
  const summaryPillScreenWidth = Math.max(44, measureTitleWidth(summaryLabel, 10) + 18);
  // 缩得很小时摘要胶囊按固定屏幕尺寸显得过大：按曲线屏幕长度与胶囊宽度的比例淡出；
  // 同时把不可见的摘要刻度从悬停命中里排除，避免画布上点不到却弹出摘要卡片。
  const hiddenSummaryKeys = useMemo(() => {
    const hidden = new Set<string>();
    for (const curve of props.layout.curves) {
      const curveScreenSpan = (curve.p1.x - curve.p0.x) * viewport.zoom;
      if (projectGraphSummaryReveal(curveScreenSpan, summaryPillScreenWidth) > 0.02) continue;
      for (const tick of curve.ticks) {
        if (nodeByKey.get(tick.nodeKey)?.kind === "summary") hidden.add(tick.nodeKey);
      }
    }
    return hidden;
  }, [nodeByKey, props.layout.curves, summaryPillScreenWidth, viewport.zoom]);
  const selectedCurves = useMemo(
    () => props.layout.curves.filter((curve) => selectedCurveIds.has(curve.id)),
    [props.layout.curves, selectedCurveIds],
  );
  const selected = props.layout.curves.find((curve) => curve.id === selectedCurve) ?? null;
  const activeTick = selected?.ticks.find((tick) => tick.nodeKey === (selectedTick ?? hoverTick)) ?? null;
  const activeNode = activeTick === null ? null : (nodeByKey.get(activeTick.nodeKey) ?? null);

  // 卡片真实高度随消息/按钮变化；测量后再选位置，避免估计值让卡片压到曲线上。
  useEffect(() => {
    const element = cardRef.current;
    if (element === null) {
      setCardHeight(0);
      return;
    }
    const observer = new ResizeObserver(() => setCardHeight(element.offsetHeight));
    observer.observe(element);
    setCardHeight(element.offsetHeight);
    return () => observer.disconnect();
  }, [activeTick?.nodeKey]);

  useEffect(() => {
    const element = container.current;
    if (element === null) return;
    const observer = new ResizeObserver(() => {
      setSize({ width: element.clientWidth, height: element.clientHeight });
    });
    observer.observe(element);
    setSize({ width: element.clientWidth, height: element.clientHeight });
    return () => observer.disconnect();
  }, []);

  const fit = useCallback(() => {
    const element = container.current;
    if (element === null) return;
    const { width, height } = layoutRef.current;
    if (width <= 0 || height <= 0) return;
    const pad = 32;
    const zoom = clamp(
      Math.min((element.clientWidth - pad * 2) / width, (element.clientHeight - pad * 2) / height),
      minZoom,
      maxZoom,
    );
    setViewport({
      zoom,
      x: (element.clientWidth - width * zoom) / 2,
      y: (element.clientHeight - height * zoom) / 2,
    });
  }, []);

  const graphOf = useCallback(
    (clientX: number, clientY: number): ProjectChatGraphPoint => {
      const rect = container.current?.getBoundingClientRect();
      if (rect === undefined) return { x: 0, y: 0 };
      return {
        x: (clientX - rect.left - viewport.x) / viewport.zoom,
        y: (clientY - rect.top - viewport.y) / viewport.zoom,
      };
    },
    [viewport.x, viewport.y, viewport.zoom],
  );

  /**
   * 指针在曲线附近时定位最近的刻度；超过 maxDistance（图坐标）视为没命中。
   * 先把指针投影到曲线上再找刻度，避免稀疏曲线（压缩 / 合并后）在刻度之间的长线段上悬浮无反应。
   */
  const nearestTickOnCurve = useCallback(
    (curve: ProjectChatGraphCurve, graph: ProjectChatGraphPoint, maxDistance: number): string | null => {
      if (hiddenSummaryKeys.size === 0 || !curve.ticks.some((tick) => hiddenSummaryKeys.has(tick.nodeKey))) {
        return projectGraphNearestTickOnCurve(curve, graph, maxDistance);
      }
      return projectGraphNearestTickOnCurve(
        { samples: curve.samples, ticks: curve.ticks.filter((tick) => !hiddenSummaryKeys.has(tick.nodeKey)) },
        graph,
        maxDistance,
      );
    },
    [hiddenSummaryKeys],
  );

  /**
   * 选中曲线并把本次指针位置换算成悬停刻度：点击曲线或轻点端点后立刻进入"跟随鼠标的波包"状态，
   * 不必再挪一下鼠标才出刻度。
   */
  const activateCurveAt = useCallback(
    (curve: ProjectChatGraphCurve, clientX: number, clientY: number) => {
      setSelectedCurveIds(new Set([curve.id]));
      setSelectedTick(null);
      setHoverHandle(null);
      setHoverTick(nearestTickOnCurve(curve, graphOf(clientX, clientY), tickSnap / viewport.zoom));
    },
    [graphOf, nearestTickOnCurve, viewport.zoom],
  );

  useEffect(() => {
    fit();
    // 缩放/适配会整体改变曲线坐标：清掉按旧坐标算出的悬停残影，下一次 pointermove 重新算。
    setHoverTick(null);
    setHoverHandle(null);
  }, [fit, props.fitToken]);

  useEffect(() => {
    const valid = new Set(props.layout.curves.map((curve) => curve.id));
    setSelectedCurveIds((current) => {
      const next = new Set([...current].filter((id) => valid.has(id)));
      return next.size === current.size ? current : next;
    });
    if (selectedCurve !== null && !valid.has(selectedCurve)) setSelectedTick(null);
    if (selectedTick !== null && !props.layout.nodes.some((node) => node.nodeKey === selectedTick)) {
      setSelectedTick(null);
    }
  }, [props.layout.curves, props.layout.nodes, selectedCurve, selectedTick]);

  useEffect(() => {
    if (selectedCurve === null) {
      setHoverTick(null);
      setSelectedTick(null);
    }
  }, [selectedCurve]);

  useEffect(() => {
    setHoveredNode(activeNode);
  }, [activeNode]);
  useEffect(() => () => setHoveredNode(null), []);

  useEffect(() => {
    if (
      selectedCurveIds.size === 0 &&
      selectedTick === null &&
      hoverTick === null
    ) {
      return;
    }
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return;
      // 有打开的下拉菜单时 Esc 先交给菜单自己：只关菜单，不连带关掉卡片/曲线选中。
      if (document.querySelector("[role='menu']") !== null) return;
      const target = event.target;
      // 卡片里的输入框自己处理 Esc（取消编辑标签），别抢。
      if (target instanceof Element && target.closest("input, textarea, [contenteditable='true']") !== null) return;
      event.preventDefault();
      event.stopImmediatePropagation();
      // 卡片开着（锁定或仅悬停）时，Esc 先关卡片，而不是直接关掉整个弹窗；再按一次才取消曲线选中。
      if (selectedTick !== null || hoverTick !== null) {
        setSelectedTick(null);
        setHoverTick(null);
      } else if (selectedCurveIds.size > 0) {
        setSelectedCurveIds(new Set());
      }
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [selectedCurveIds.size, selectedTick, hoverTick]);

  // Ctrl/Cmd+A：选中画布上的全部线条（卡片输入框里仍然是全选文字）。
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (!(event.ctrlKey || event.metaKey) || event.key.toLowerCase() !== "a") return;
      if (event.altKey || props.layout.curves.length === 0) return;
      if (document.querySelector("[role='menu']") !== null) return;
      const target = event.target;
      if (target instanceof Element && target.closest("input, textarea, [contenteditable='true']") !== null) return;
      event.preventDefault();
      event.stopImmediatePropagation();
      setSelectedCurveIds(new Set(props.layout.curves.map((curve) => curve.id)));
      setSelectedTick(null);
      setHoverTick(null);
      setHoverHandle(null);
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [props.layout.curves]);

  // 空格按住进入平移态（与中键拖动画布一起，避免抢走左键框选）。
  useEffect(() => {
    const isTyping = (target: EventTarget | null) =>
      target instanceof Element &&
      target.closest("input, textarea, [contenteditable='true'], button, a, select, [role='menuitem']") !== null;
    const release = () => {
      spaceHeldRef.current = false;
      setSpaceHeld(false);
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.code !== "Space" && event.key !== " ") return;
      if (isTyping(event.target) || document.querySelector("[role='menu']") !== null) return;
      event.preventDefault();
      if (event.repeat) return;
      spaceHeldRef.current = true;
      setSpaceHeld(true);
    };
    const onKeyUp = (event: KeyboardEvent) => {
      if (event.code !== "Space" && event.key !== " ") return;
      if (isTyping(event.target)) return;
      release();
    };
    window.addEventListener("keydown", onKeyDown);
    window.addEventListener("keyup", onKeyUp);
    window.addEventListener("blur", release);
    return () => {
      window.removeEventListener("keydown", onKeyDown);
      window.removeEventListener("keyup", onKeyUp);
      window.removeEventListener("blur", release);
    };
  }, [contextMenu]);

  const layoutCurves = props.layout.curves;
  const { onAdjust, onAdjustCommit } = props;
  const adjustFrame = useRef<number | null>(null);
  const pendingAdjust = useRef<{ curveId: string; adjustment: ProjectChatGraphCurveAdjustment } | null>(null);
  const discardAdjust = useCallback(() => {
    if (adjustFrame.current !== null) cancelAnimationFrame(adjustFrame.current);
    adjustFrame.current = null;
    pendingAdjust.current = null;
  }, []);
  /** 每帧最多提交一次拖拽偏移：指针事件比屏幕刷新密，逐条 setState 会把整张图重排多次。 */
  const queueAdjust = useCallback(
    (curveId: string, adjustment: ProjectChatGraphCurveAdjustment) => {
      pendingAdjust.current = { curveId, adjustment };
      if (adjustFrame.current !== null) return;
      adjustFrame.current = requestAnimationFrame(() => {
        adjustFrame.current = null;
        const pending = pendingAdjust.current;
        pendingAdjust.current = null;
        if (pending !== null) onAdjust(pending.curveId, pending.adjustment);
      });
    },
    [onAdjust],
  );
  const flushAdjust = useCallback(() => {
    if (adjustFrame.current !== null) cancelAnimationFrame(adjustFrame.current);
    adjustFrame.current = null;
    const pending = pendingAdjust.current;
    pendingAdjust.current = null;
    if (pending !== null) onAdjust(pending.curveId, pending.adjustment);
  }, [onAdjust]);
  useEffect(() => () => discardAdjust(), [discardAdjust]);
  useEffect(() => {
    if (handleDrag === null) return;
    const onMove = (event: PointerEvent) => {
      const curve = layoutCurves.find((item) => item.id === handleDrag.curveId);
      if (curve === undefined) return;
      // 端点热区半径 18px：小于 3px 的抖动算点击，不算拖动，避免"点一下端点把曲线拉歪"。
      if (!handleDragMoved.current) {
        if (Math.abs(event.clientX - handleDrag.clientX) + Math.abs(event.clientY - handleDrag.clientY) <= 3) return;
        handleDragMoved.current = true;
      }
      const dx = (event.clientX - handleDrag.clientX) / viewport.zoom;
      const dy = (event.clientY - handleDrag.clientY) / viewport.zoom;
      const base = handleDrag.base;
      if (handleDrag.end === "end") {
        queueAdjust(
          curve.id,
          clampCurveAdjustment(curve, { ...base, endDx: (base.endDx ?? 0) + dx, endDy: (base.endDy ?? 0) + dy }),
        );
      } else if (curve.parentCurveId === null) {
        queueAdjust(
          curve.id,
          clampCurveAdjustment(curve, {
            ...base,
            startDx: (base.startDx ?? 0) + dx,
            startDy: (base.startDy ?? 0) + dy,
          }),
        );
      } else {
        // 子曲线起点必须留在父曲线锚点上：拖首端改为反向调整终点跨度。
        queueAdjust(curve.id, clampCurveAdjustment(curve, { ...base, endDx: (base.endDx ?? 0) - dx }));
      }
    };
    // 拖拽过程中只改内存里的视图状态，松手才落盘（每帧写 localStorage 会拖慢拖动）。
    const onUp = (event: PointerEvent) => {
      const moved = handleDragMoved.current;
      handleDragMoved.current = false;
      setHandleDrag(null);
      setDragging(false);
      if (moved) {
        flushAdjust();
        onAdjustCommit();
        return;
      }
      // 纯点击端点（没移动）：和点击曲线一样选中曲线并立刻显示波包刻度，不能悄悄把选中态清掉。
      const curve = layoutCurves.find((item) => item.id === handleDrag.curveId);
      if (curve === undefined) return;
      activateCurveAt(curve, event.clientX, event.clientY);
    };
    const onCancel = () => {
      discardAdjust();
      handleDragMoved.current = false;
      setHandleDrag(null);
      setDragging(false);
    };
    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", onUp);
    window.addEventListener("pointercancel", onCancel);
    // 拖出窗口后松手收不到 pointerup：失焦也要退出拖拽态。
    window.addEventListener("blur", onCancel);
    return () => {
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
      window.removeEventListener("pointercancel", onCancel);
      window.removeEventListener("blur", onCancel);
    };
  }, [
    handleDrag,
    layoutCurves,
    onAdjustCommit,
    viewport.zoom,
    activateCurveAt,
    queueAdjust,
    flushAdjust,
    discardAdjust,
  ]);

  const screenOf = useCallback(
    (point: ProjectChatGraphPoint): ProjectChatGraphPoint => ({
      x: point.x * viewport.zoom + viewport.x,
      y: point.y * viewport.zoom + viewport.y,
    }),
    [viewport.x, viewport.y, viewport.zoom],
  );

  const selectSingleCurve = (curveId: string) => {
    if (selectedCurveIds.size !== 1 || selectedCurve !== curveId) {
      setSelectedCurveIds(new Set([curveId]));
      setSelectedTick(null);
      setHoverTick(null);
      setHoverHandle(null);
    }
  };

  const toggleCurveSelection = (curveId: string) => {
    setSelectedCurveIds((current) => {
      const next = new Set(current);
      if (next.has(curveId)) next.delete(curveId);
      else next.add(curveId);
      return next;
    });
    setSelectedTick(null);
    setHoverTick(null);
    setHoverHandle(null);
  };

  const curveSelectionOnClick = (curve: ProjectChatGraphCurve, event: ReactMouseEvent) => {
    if (event.shiftKey || event.ctrlKey || event.metaKey) {
      toggleCurveSelection(curve.id);
      return;
    }
    activateCurveAt(curve, event.clientX, event.clientY);
  };

  const selectTick = (curve: ProjectChatGraphCurve, tick: ProjectChatGraphCurveTick) => {
    setSelectedCurveIds(new Set([curve.id]));
    setHoverHandle(null);
    setSelectedTick((current) => (current === tick.nodeKey ? null : tick.nodeKey));
  };

  const clearCanvasSelection = () => {
    setSelectedCurveIds(new Set());
    setSelectedTick(null);
    setHoverTick(null);
    setHoverHandle(null);
  };

  /** 关卡片：解锁刻度同时清掉悬停刻度，否则指针还停在卡片上时会立刻按 hoverTick 重新弹出来。 */
  const closeCard = () => {
    setSelectedTick(null);
    setHoverTick(null);
  };

  const onWheel = useCallback(
    (event: WheelEvent) => {
      event.preventDefault();
      const rect = container.current?.getBoundingClientRect();
      if (rect === undefined) return;
      const mx = event.clientX - rect.left;
      const my = event.clientY - rect.top;
      const nextZoom = clamp(viewport.zoom * Math.exp(-event.deltaY * 0.0015), minZoom, maxZoom);
      const graphX = (mx - viewport.x) / viewport.zoom;
      const graphY = (my - viewport.y) / viewport.zoom;
      setViewport({ zoom: nextZoom, x: mx - graphX * nextZoom, y: my - graphY * nextZoom });
      // 缩放后刻度的屏幕位置全变了：丢掉按旧坐标算出的悬停残影，下一次 pointermove 重新算。
      setHoverTick(null);
      setHoverHandle(null);
    },
    [viewport.x, viewport.y, viewport.zoom],
  );

  // React 的 onWheel 是 passive 的，preventDefault 会被 Chromium 警告并忽略；自己挂非 passive 监听。
  useEffect(() => {
    const element = container.current;
    if (element === null) return;
    element.addEventListener("wheel", onWheel, { passive: false });
    return () => element.removeEventListener("wheel", onWheel);
  }, [onWheel]);

  const marqueeSelectionAt = (
    clientX: number,
    clientY: number,
    origin: { clientX: number; clientY: number; base: ReadonlySet<string>; additive: boolean },
  ): { screen: { left: number; top: number; width: number; height: number }; hits: ReadonlySet<string> } | null => {
    const rect = container.current?.getBoundingClientRect();
    if (rect === undefined) return null;
    const sx = origin.clientX - rect.left;
    const sy = origin.clientY - rect.top;
    const ex = clientX - rect.left;
    const ey = clientY - rect.top;
    const left = Math.min(sx, ex);
    const top = Math.min(sy, ey);
    const width = Math.abs(ex - sx);
    const height = Math.abs(ey - sy);
    const graphRect = {
      left: (left - viewport.x) / viewport.zoom,
      top: (top - viewport.y) / viewport.zoom,
      right: (left + width - viewport.x) / viewport.zoom,
      bottom: (top + height - viewport.y) / viewport.zoom,
    };
    const hits = new Set<string>();
    if (origin.additive) for (const id of origin.base) hits.add(id);
    for (const curve of props.layout.curves) {
      if (projectGraphCurveIntersectsRect(curve, graphRect)) hits.add(curve.id);
    }
    return { screen: { left, top, width, height }, hits };
  };

  const onPointerDown = (event: ReactPointerEvent<HTMLDivElement>) => {
    if ((event.target as Element).closest("[data-graph-interactive], [role='menu'], .chat-graph-card-anchor") !== null) {
      return;
    }
    const panRequested = event.button === 1 || (event.button === 0 && spaceHeldRef.current);
    if (panRequested) {
      event.preventDefault();
      event.currentTarget.setPointerCapture(event.pointerId);
      pan.current = { clientX: event.clientX, clientY: event.clientY, view: viewport, moved: false };
      setDragging(true);
      return;
    }
    if (event.button !== 0) return;
    event.currentTarget.setPointerCapture(event.pointerId);
    setSelectedTick(null);
    setHoverTick(null);
    setHoverHandle(null);
    setContextMenu(null);
    const additive = event.shiftKey || event.ctrlKey || event.metaKey;
    marquee.current = {
      clientX: event.clientX,
      clientY: event.clientY,
      base: additive ? new Set(selectedCurveIds) : new Set(),
      additive,
      moved: false,
    };
    setMarqueeRect(null);
  };

  const onPointerMove = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (handleDrag !== null) return;
    if (pan.current !== null) {
      const dx = event.clientX - pan.current.clientX;
      const dy = event.clientY - pan.current.clientY;
      if (Math.abs(dx) + Math.abs(dy) > 3) pan.current.moved = true;
      setViewport({ ...pan.current.view, x: pan.current.view.x + dx, y: pan.current.view.y + dy });
      return;
    }
    if (marquee.current !== null) {
      const dx = event.clientX - marquee.current.clientX;
      const dy = event.clientY - marquee.current.clientY;
      if (!marquee.current.moved) {
        if (Math.abs(dx) + Math.abs(dy) <= 3) return;
        marquee.current.moved = true;
      }
      const next = marqueeSelectionAt(event.clientX, event.clientY, marquee.current);
      if (next === null) return;
      setMarqueeRect(next.screen);
      setSelectedCurveIds(next.hits);
      return;
    }
    const graph = graphOf(event.clientX, event.clientY);
    // 指针在卡片上：保持当前悬停刻度与卡片（卡片锚在刻度上，清掉 hoverTick 会把它直接卸载）。
    // 用 DOM contains 实时判断，不依赖 onPointerLeave——卡片卸载时浏览器不会补发 leave，布尔状态会永久卡死。
    const card = cardRef.current;
    if (card !== null && event.target instanceof Node && card.contains(event.target)) {
      if (hoverHandle !== null) setHoverHandle(null);
      return;
    }
    // 卡片的 ⋯ / SplitAction 菜单通过 Portal 挂在 body 下（React 事件仍从卡片冒泡到画布）：
    // 指针移进菜单项时也算“还在卡片上”，否则清掉 hoverTick 会把卡片和菜单一起卸载。
    if (event.target instanceof Element && event.target.closest("[role='menu']") !== null) {
      if (hoverHandle !== null) setHoverHandle(null);
      return;
    }
    let nextHandle: { curveId: string; end: "start" | "end" } | null = null;
    let bestHandle = handleHitRadius / viewport.zoom;
    for (const curve of props.layout.curves) {
      for (const end of ["start", "end"] as const) {
        const point = end === "start" ? curve.p0 : curve.p1;
        const distanceToHandle = distance(graph, point);
        if (distanceToHandle <= bestHandle) {
          bestHandle = distanceToHandle;
          nextHandle = { curveId: curve.id, end };
        }
      }
    }
    setHoverHandle((current) =>
      current?.curveId === nextHandle?.curveId && current?.end === nextHandle?.end ? current : nextHandle,
    );
    if (selectedCurve === null) {
      setHoverTick(null);
      return;
    }
    const curve = props.layout.curves.find((item) => item.id === selectedCurve);
    if (curve === undefined) return;
    const best = nearestTickOnCurve(curve, graph, tickSnap / viewport.zoom);
    setHoverTick((current) => (current === best ? current : best));
  };

  const onPointerUp = (event: ReactPointerEvent<HTMLDivElement>) => {
    const current = pan.current;
    pan.current = null;
    const selected = marquee.current;
    marquee.current = null;
    setMarqueeRect(null);
    setDragging(false);
    if (event.currentTarget.hasPointerCapture(event.pointerId))
      event.currentTarget.releasePointerCapture(event.pointerId);
    if (selected !== null && !selected.moved) {
      // 空白处点击：先关卡片，再清掉当前选择（按住 Shift/Ctrl 时保留多选）。
      if (selectedTick !== null) {
        setSelectedTick(null);
        setHoverTick(null);
      } else if (!selected.additive) {
        setSelectedCurveIds(new Set());
      }
      return;
    }
    if (current !== null && !current.moved) {
      if (selectedTick !== null) {
        setSelectedTick(null);
        // 解锁时指针可能还停在刻度上：留着 hoverTick 会立刻按悬停态把卡片又弹出来。
        setHoverTick(null);
      } else if (selectedCurveIds.size > 0) setSelectedCurveIds(new Set());
    }
  };

  /** 指针被系统抢走（触摸中断、窗口失焦）：只做清理，不把这次交互当成"点击空白"。 */
  const onPointerCancel = (event: ReactPointerEvent<HTMLDivElement>) => {
    pan.current = null;
    marquee.current = null;
    setMarqueeRect(null);
    discardAdjust();
    handleDragMoved.current = false;
    setDragging(false);
    setHandleDrag(null);
    if (event.currentTarget.hasPointerCapture(event.pointerId))
      event.currentTarget.releasePointerCapture(event.pointerId);
  };

  const onPointerLeave = () => {
    if (pan.current !== null || handleDrag !== null || marquee.current !== null) return;
    setHoverTick(null);
    setHoverHandle(null);
  };

  const onLostPointerCapture = () => {
    pan.current = null;
    marquee.current = null;
    setMarqueeRect(null);
    discardAdjust();
    setDragging(false);
  };

  const startHandle = (
    event: ReactPointerEvent<SVGCircleElement>,
    curve: ProjectChatGraphCurve,
    end: "start" | "end",
  ) => {
    if (event.button !== 0) return;
    event.preventDefault();
    event.stopPropagation();
    handleDragMoved.current = false;
    setHandleDrag({
      curveId: curve.id,
      end,
      clientX: event.clientX,
      clientY: event.clientY,
      base: props.adjustments[curve.id] ?? {},
    });
    setDragging(true);
  };

  const curveOrder = useMemo(
    () =>
      [...props.layout.curves].sort((a, b) => {
        const selectedRank = Number(selectedCurveIds.has(a.id)) - Number(selectedCurveIds.has(b.id));
        if (selectedRank !== 0) return selectedRank;
        return Number(a.id === selectedCurve) - Number(b.id === selectedCurve);
      }),
    [props.layout.curves, selectedCurve, selectedCurveIds],
  );

  const visibleTicks = useMemo(() => {
    if (selected === null) return [];
    // 波包按“刻度序号”衰减，不按屏幕像素距离：鼠标停在第 k 个刻度时，
    // 第 k±n 个刻度的高度是 exp(-0.5*(n/8)^2)，所以固定覆盖约 8 个相邻刻度。
    const anchorKey = hoverTick ?? selectedTick;
    const centerIndex = anchorKey === null ? -1 : selected.ticks.findIndex((tick) => tick.nodeKey === anchorKey);
    return selected.ticks.flatMap((tick, index) => {
      const node = nodeByKey.get(tick.nodeKey);
      if (node?.kind === "summary") return [];
      const always = tick.nodeKey === selectedTick || node?.label != null || props.matched?.has(tick.nodeKey) === true;
      // 鼠标没停在选中曲线上时，不显示普通刻度；标签 / 搜索命中 / 已锁定刻度仍常驻。
      if (centerIndex < 0 && !always) return [];
      const envelope = centerIndex < 0 ? 0 : projectGraphTickEnvelope(Math.abs(index - centerIndex), 8);
      return [{ tick, node, alpha: 1, heightFactor: always ? 1 : 0.12 + 0.88 * envelope }];
    });
  }, [nodeByKey, hoverTick, props.matched, selected, selectedTick]);

  const searchTicks = useMemo(() => {
    if (props.matched === null) return [];
    return props.layout.curves.flatMap((curve) =>
      curve.id === selectedCurve
        ? []
        : curve.ticks
            .filter((tick) => {
              const node = nodeByKey.get(tick.nodeKey);
              return node?.kind !== "summary" && props.matched?.has(tick.nodeKey) === true;
            })
            .map((tick) => ({ curve, tick, node: nodeByKey.get(tick.nodeKey) })),
    );
  }, [nodeByKey, props.layout.curves, props.matched, selectedCurve]);

  const cardPosition = useMemo(() => {
    if (activeTick === null || activeNode === null || size.width <= 0) return null;
    const screen = screenOf(activeTick.point);
    const width = Math.min(360, size.width - 24);
    const height = cardHeight > 0 ? cardHeight : 190;
    // 摘要胶囊悬在曲线外侧（标题对侧），卡片要给胶囊让出垂直空间，不能压住它。
    const gap = activeNode.kind === "summary" ? 30 : 16;
    const bounds = { left: 8, top: 8, right: size.width - 8, bottom: size.height - 8 };
    const candidates = [
      { left: screen.x + gap, top: screen.y - height - gap },
      { left: screen.x + gap, top: screen.y + gap },
      { left: screen.x - width - gap, top: screen.y - height - gap },
      { left: screen.x - width - gap, top: screen.y + gap },
    ].map((candidate) => ({
      left: clamp(candidate.left, bounds.left, Math.max(bounds.left, bounds.right - width)),
      top: clamp(candidate.top, bounds.top, Math.max(bounds.top, bounds.bottom - height)),
    }));
    const overlaps = (rect: { left: number; top: number }) => {
      const area = {
        left: rect.left - 8,
        top: rect.top - 8,
        right: rect.left + width + 8,
        bottom: rect.top + height + 8,
      };
      const inside = (point: ProjectChatGraphPoint) =>
        point.x >= area.left && point.x <= area.right && point.y >= area.top && point.y <= area.bottom;
      let score = 0;
      for (const curve of props.layout.curves) {
        if (curve.length > 0) {
          for (let index = 0; index <= 16; index += 1) {
            if (inside(screenOf(projectGraphPointAtLength(curve, (curve.length * index) / 16)))) score += 2;
          }
        }
        for (const tick of curve.ticks) if (inside(screenOf(tick.point))) score += 1;
      }
      return score;
    };
    let best = candidates[0]!;
    let bestScore = overlaps(best);
    for (const candidate of candidates.slice(1)) {
      const score = overlaps(candidate);
      if (score < bestScore) {
        best = candidate;
        bestScore = score;
      }
    }
    return { left: best.left, top: best.top, width };
  }, [activeNode, activeTick, cardHeight, props.layout.curves, screenOf, size.height, size.width]);

  // 标题在渲染层再避让一次：布局用的是估算宽度，实际 measureText 会随缩放变宽变窄。
  // 激活分支优先；撞了先翻到曲线另一侧，两侧都撞才隐藏，绝不压到别的标题上。
  const titlePlacement = useMemo(() => {
    const boxes: { left: number; right: number; top: number; bottom: number }[] = [];
    const placement = new Map<string, { above: boolean; hidden: boolean }>();
    const fontSize = titleScreenFontSize(viewport.zoom);
    const order = [...props.layout.curves].sort((a, b) => Number(b.active) - Number(a.active) || a.lane - b.lane);
    const boxOf = (curve: (typeof order)[number], above: boolean, width: number) => {
      const left = curve.titleStartX * viewport.zoom + viewport.x;
      const top = (curve.p1.y + (above ? -10 : 10)) * viewport.zoom + viewport.y - (above ? fontSize : 0);
      return { left, right: left + width, top, bottom: top + fontSize + 2 };
    };
    const collides = (box: { left: number; right: number; top: number; bottom: number }) =>
      boxes.some(
        (other) => box.left < other.right && box.right > other.left && box.top < other.bottom && box.bottom > other.top,
      );
    for (const curve of order) {
      const display = curve.titleHidden
        ? ""
        : truncateTitle(curve.titleFull, curve.titleMaxWidth * viewport.zoom, fontSize);
      if (display === "") {
        placement.set(curve.id, { above: curve.titleAbove, hidden: true });
        continue;
      }
      const width = measureTitleWidth(display, fontSize);
      const primary = boxOf(curve, curve.titleAbove, width);
      if (!collides(primary)) {
        boxes.push(primary);
        placement.set(curve.id, { above: curve.titleAbove, hidden: false });
        continue;
      }
      const flipped = boxOf(curve, !curve.titleAbove, width);
      if (!collides(flipped)) {
        boxes.push(flipped);
        placement.set(curve.id, { above: !curve.titleAbove, hidden: false });
        continue;
      }
      placement.set(curve.id, { above: curve.titleAbove, hidden: true });
    }
    return placement;
  }, [props.layout.curves, viewport.x, viewport.y, viewport.zoom]);

  const dotStyle: CSSProperties = {
    backgroundImage: "radial-gradient(circle, var(--border) 1px, transparent 1px)",
    backgroundSize: `${18 * viewport.zoom}px ${18 * viewport.zoom}px`,
    backgroundPosition: `${viewport.x}px ${viewport.y}px`,
  };

  const onContextMenu = (event: ReactMouseEvent<HTMLDivElement>) => {
    const target = event.target as Element;
    if (target.closest(".chat-graph-card-anchor") !== null || target.closest("[role='menu']") !== null) return;
    event.preventDefault();
    const curveId =
      target.closest("[data-testid='chat-graph-curve']")?.getAttribute("data-curve-id") ?? null;
    if (curveId !== null && !selectedCurveIds.has(curveId)) {
      setSelectedCurveIds(new Set([curveId]));
    }
    setSelectedTick(null);
    setHoverTick(null);
    setHoverHandle(null);
    setContextMenu({
      kind: "canvas",
      anchor: { x: event.clientX, y: event.clientY, returnFocus: container.current },
    });
  };

  const applySelectionAction = (action: (curves: readonly ProjectChatGraphCurve[]) => void) => {
    const curves = selectedCurves;
    clearCanvasSelection();
    action(curves);
  };

  const busyReason = props.busy ? t("tree.chatGraphBusy") : undefined;
  const noneSelectedReason = busyReason ?? (selectedCurves.length === 0 ? t("tree.chatGraphSelectLinesFirst") : undefined);
  const mergeDisabledReason =
    busyReason ??
    (selectedCurves.length === 0
      ? t("tree.chatGraphSelectLinesFirst")
      : selectedCurves.length < 2
        ? t("tree.chatGraphMergeNeedsTwo")
        : undefined);
  const anchor = contextMenu?.anchor ?? null;
  const canvasMenuItems: MenuEntry[] = [
    {
      id: "merge-curves",
      label: t("tree.chatGraphMergeLines"),
      note: t("tree.chatGraphMergeLinesNote"),
      icon: <Branch size={14} />,
      disabledReason: mergeDisabledReason,
      testId: "chat-graph-merge",
      onSelect: () => applySelectionAction(props.onMergeCurves),
    },
    {
      id: "compress-curves",
      label: t("tree.chatGraphCompressEntry"),
      icon: <Sparkle size={14} />,
      disabledReason: noneSelectedReason,
      testId: "chat-graph-compress",
      onSelect: () => {
        if (anchor === null) return;
        setContextMenu({ kind: "compress", anchor });
      },
    },
    { kind: "separator", id: "sep-edit" },
    {
      id: "delete-curves",
      label: t("tree.chatGraphDeleteLines"),
      note: t("tree.chatGraphDeleteLinesNote"),
      icon: <Trash size={14} />,
      tone: "danger",
      disabledReason: noneSelectedReason,
      testId: "chat-graph-delete-lines",
      onSelect: () => applySelectionAction(props.onDeleteCurves),
    },
    { kind: "separator", id: "sep-select" },
    {
      id: "select-all",
      label: t("tree.chatGraphSelectAll"),
      icon: <SelectAll size={14} />,
      shortcut: "Ctrl+A",
      disabled: props.layout.curves.length === 0,
      testId: "chat-graph-select-all",
      onSelect: () => {
        setSelectedCurveIds(new Set(props.layout.curves.map((curve) => curve.id)));
        setSelectedTick(null);
        setHoverTick(null);
        setHoverHandle(null);
      },
    },
    {
      id: "clear-selection",
      label: t("tree.chatGraphClearSelection"),
      icon: <Close size={14} />,
      shortcut: "Esc",
      disabled: selectedCurves.length === 0,
      testId: "chat-graph-clear-selection",
      onSelect: clearCanvasSelection,
    },
    {
      id: "restore-hidden",
      label: t("tree.chatGraphRestoreHidden"),
      icon: <Undo size={14} />,
      disabled: props.hiddenCount === 0,
      testId: "chat-graph-restore-hidden",
      onSelect: props.onRestoreHidden,
    },
  ];
  const compressMethods: readonly {
    mode: ChatGraphCompressionMode;
    label: string;
    note: string;
    testId: string;
  }[] = [
    {
      mode: "auto",
      label: t("tree.chatGraphCompressionAuto"),
      note: t("tree.chatGraphCompressionAutoNote"),
      testId: "chat-graph-compress-auto",
    },
    {
      mode: "soft",
      label: t("tree.chatGraphCompressionSoft"),
      note: t("tree.chatGraphCompressionSoftNote"),
      testId: "chat-graph-compress-soft",
    },
    {
      mode: "remote",
      label: t("tree.chatGraphCompressionRemote"),
      note: t("tree.chatGraphCompressionRemoteNote"),
      testId: "chat-graph-compress-remote",
    },
    {
      mode: "snapcompact",
      label: t("tree.chatGraphCompressionSnapcompact"),
      note: t("tree.chatGraphCompressionSnapcompactNote"),
      testId: "chat-graph-compress-snapcompact",
    },
    {
      mode: "handoff",
      label: t("tree.chatGraphCompressionHandoff"),
      note: t("tree.chatGraphCompressionHandoffNote"),
      testId: "chat-graph-compress-handoff",
    },
  ];
  const compressMenuItems: MenuEntry[] = [
    { kind: "label", id: "compress-title", label: t("tree.chatGraphCompressionPickTitle") },
    ...compressMethods.map((method) => ({
      id: `compress-${method.mode}`,
      label: method.label,
      note: method.note,
      icon: <Sparkle size={14} />,
      disabledReason: busyReason,
      testId: method.testId,
      onSelect: () => applySelectionAction((curves) => props.onCompressCurves(curves, method.mode)),
    })),
    { kind: "separator" as const, id: "sep-compress" },
    {
      id: "compress-cancel",
      label: t("common.cancel"),
      icon: <Close size={14} />,
      testId: "chat-graph-compress-cancel",
      onSelect: () => undefined,
    },
  ];

  return (
    <div
      ref={container}
      className="chat-graph-canvas"
      data-dragging={dragging || undefined}
      data-pan-ready={spaceHeld || undefined}
      style={dotStyle}
      onPointerDown={onPointerDown}
      onPointerMove={onPointerMove}
      onPointerUp={onPointerUp}
      onPointerCancel={onPointerCancel}
      onPointerLeave={onPointerLeave}
      onLostPointerCapture={onLostPointerCapture}
      onContextMenu={onContextMenu}
    >
      <svg className="chat-graph-svg" width="100%" height="100%" aria-label={t("tree.chatGraphCanvas")}>
        <g transform={`translate(${viewport.x} ${viewport.y}) scale(${viewport.zoom})`}>
          {curveOrder.map((curve) => {
            const isSelected = selectedCurveIds.has(curve.id);
            const isFocused = curve.id === selectedCurve;
            const selectionActive = selectedCurveIds.size > 0;
            const curveMatches =
              props.matched === null || curve.nodeKeys.some((key) => props.matched?.has(key) === true);
            const dimmed = props.matched !== null && !curveMatches;
            const opacity = isSelected
              ? 1
              : selectionActive
                ? dimmed
                  ? 0.12
                  : 0.25
                : dimmed
                  ? 0.2
                  : 0.85;
            const path = projectGraphCurvePath(curve);
            return (
              <g
                key={curve.id}
                data-graph-interactive
                data-testid="chat-graph-curve"
                data-curve-id={curve.id}
                data-selected={isSelected || undefined}
                data-focused={isFocused || undefined}
                data-active={curve.active || undefined}
                data-color-hue={curve.colorHue}
              >
                <path
                  d={path}
                  fill="none"
                  stroke="transparent"
                  strokeWidth={18 / viewport.zoom}
                  pointerEvents="stroke"
                  cursor="pointer"
                  onPointerDown={(event) => event.stopPropagation()}
                  onClick={(event) => {
                    event.stopPropagation();
                    // 点击曲线（包括已选中的那条）都按本次坐标重新定位刻度：
                    // 已锁定的卡片会解锁，立刻回到跟随鼠标的波包态；Shift/Ctrl 点击切换多选。
                    curveSelectionOnClick(curve, event);
                  }}
                />
                {isSelected &&
                  curve.segments.map((segment, index) => (
                    <path
                      key={`glow-${index}`}
                      d={segment.path}
                      fill="none"
                      stroke={sessionColor(curve.colorHue)}
                      strokeWidth={9 / viewport.zoom}
                      strokeLinecap="butt"
                      strokeDasharray={segment.active ? undefined : `${6 / viewport.zoom} ${5 / viewport.zoom}`}
                      opacity={isFocused ? 0.16 : 0.12}
                      pointerEvents="none"
                    />
                  ))}
                {curve.segments.map((segment, index) => (
                  <path
                    key={`segment-${index}`}
                    d={segment.path}
                    fill="none"
                    stroke={sessionColor(curve.colorHue)}
                    strokeWidth={(isSelected ? (isFocused ? 3.5 : 3) : 2) / viewport.zoom}
                    strokeLinecap="butt"
                    strokeDasharray={segment.active ? undefined : `${6 / viewport.zoom} ${5 / viewport.zoom}`}
                    opacity={opacity}
                    pointerEvents="none"
                    className="chat-graph-curve"
                    data-testid="chat-graph-segment"
                    data-active={segment.active || undefined}
                    data-from={segment.fromNodeKey ?? undefined}
                    data-to={segment.toNodeKey ?? undefined}
                  />
                ))}
                {(() => {
                  const placed = titlePlacement.get(curve.id);
                  if (placed === undefined || placed.hidden) return null;
                  const screenFontSize = titleScreenFontSize(viewport.zoom);
                  const displayTitle = truncateTitle(
                    curve.titleFull,
                    curve.titleMaxWidth * viewport.zoom,
                    screenFontSize,
                  );
                  if (displayTitle === "") return null;
                  const gap = 7 + (isSelected ? 6 : 0);
                  const titleY = curve.p1.y + (placed.above ? -gap : gap) / viewport.zoom;
                  return (
                    <text
                      className="chat-graph-session-title"
                      x={curve.titleStartX}
                      y={titleY}
                      fontSize={screenFontSize / viewport.zoom}
                      dominantBaseline={placed.above ? "text-after-edge" : "text-before-edge"}
                      fill={sessionColor(curve.colorHue)}
                      stroke="var(--bg-sunken)"
                      strokeWidth={3 / viewport.zoom}
                      strokeLinejoin="round"
                      paintOrder="stroke"
                      opacity={opacity}
                      aria-label={curve.titleFull}
                      data-testid="chat-graph-session-title"
                      data-session-id={curve.sessionId}
                      data-graph-interactive
                      style={{ cursor: "pointer" }}
                      onPointerDown={(event) => event.stopPropagation()}
                      onClick={(event) => {
                        event.stopPropagation();
                        if (event.shiftKey || event.ctrlKey || event.metaKey) toggleCurveSelection(curve.id);
                        else selectSingleCurve(curve.id);
                      }}
                    >
                      {displayTitle}
                    </text>
                  );
                })()}
                {curve.ticks.map((tick, index) => {
                  const node = nodeByKey.get(tick.nodeKey);
                  if (node === undefined || node.label === null) return null;
                  // 标签常驻在刻度旁：用短引线把文字挂到线的一侧；同一曲线上下交替，避开 session 标题。
                  const above = curve.titleAbove ? index % 2 === 1 : index % 2 === 0;
                  const labelY = tick.point.y + (above ? -12 : 12) / viewport.zoom;
                  const labelChars = [...node.label];
                  const label = labelChars.length > 14 ? `${labelChars.slice(0, 13).join("")}…` : node.label;
                  // 热区覆盖整段标签文字（文字以刻度右侧 3px 为中心居中），不再只有中间 28px 能点。
                  const labelHitWidth = Math.max(28, measureTitleWidth(label, 10) + 10) / viewport.zoom;
                  return (
                    <g
                      key={`label-${tick.nodeKey}`}
                      data-graph-interactive
                      data-testid="chat-graph-node-label"
                      data-node-kind={node.kind}
                    >
                      <line
                        x1={tick.point.x}
                        y1={tick.point.y}
                        x2={tick.point.x}
                        y2={labelY}
                        stroke={sessionColor(curve.colorHue)}
                        strokeWidth={1 / viewport.zoom}
                        opacity={0.7}
                        pointerEvents="none"
                      />
                      <circle
                        cx={tick.point.x}
                        cy={tick.point.y}
                        r={2.5 / viewport.zoom}
                        fill={sessionColor(curve.colorHue)}
                        stroke="var(--bg-sunken)"
                        strokeWidth={1 / viewport.zoom}
                        pointerEvents="none"
                        data-testid="chat-graph-label-dot"
                      />
                      <text
                        x={tick.point.x + 3 / viewport.zoom}
                        y={labelY}
                        textAnchor="middle"
                        dominantBaseline="middle"
                        fontSize={10 / viewport.zoom}
                        fill={sessionColor(curve.colorHue)}
                        stroke="var(--bg-sunken)"
                        strokeWidth={3 / viewport.zoom}
                        strokeLinejoin="round"
                        paintOrder="stroke"
                        pointerEvents="none"
                        aria-label={node.label}
                      >
                        {label}
                      </text>
                      <rect
                        x={tick.point.x + 3 / viewport.zoom - labelHitWidth / 2}
                        y={Math.min(tick.point.y, labelY) - 8 / viewport.zoom}
                        width={labelHitWidth}
                        height={Math.abs(labelY - tick.point.y) + 16 / viewport.zoom}
                        fill="transparent"
                        pointerEvents="all"
                        cursor="pointer"
                        onPointerDown={(event) => event.stopPropagation()}
                        onClick={(event) => {
                          event.stopPropagation();
                          selectTick(curve, tick);
                        }}
                      />
                    </g>
                  );
                })}
                {curve.ticks.map((tick) => {
                  const node = nodeByKey.get(tick.nodeKey);
                  if (node === undefined || node.kind !== "summary") return null;
                  const pillWidth = summaryPillScreenWidth / viewport.zoom;
                  const pillHeight = 20 / viewport.zoom;
                  const selectedSummary = selectedTick === tick.nodeKey;
                  const reveal = projectGraphSummaryReveal(
                    (curve.p1.x - curve.p0.x) * viewport.zoom,
                    summaryPillScreenWidth,
                  );
                  const pillHidden = reveal <= 0.02;
                  // 胶囊是固定屏幕尺寸；缩小时若仍压在线上，会盖住端点圆点和标题。
                  // 放到标题的对侧、离曲线留 8px 的短引线，既避开端点和标题，也不和别的线挤在同一高度。
                  const placedTitle = titlePlacement.get(curve.id);
                  const pillAbove =
                    placedTitle === undefined || placedTitle.hidden ? !curve.titleAbove : !placedTitle.above;
                  const summaryGap = 8 / viewport.zoom;
                  const pillCenterY = tick.point.y + (pillAbove ? -1 : 1) * (pillHeight / 2 + summaryGap);
                  const leaderEndY = tick.point.y + (pillAbove ? -1 : 1) * summaryGap;
                  return (
                    <g
                      key={`summary-${tick.nodeKey}`}
                      className="chat-graph-summary"
                      data-graph-interactive
                      data-testid="chat-graph-summary-node"
                      data-node-key={tick.nodeKey}
                      data-node-kind="summary"
                      data-selected={selectedSummary || undefined}
                      data-pill-side={pillAbove ? "above" : "below"}
                      data-visible={!pillHidden || undefined}
                      aria-hidden={pillHidden || undefined}
                      style={
                        {
                          cursor: pillHidden ? "default" : "pointer",
                          opacity: opacity * reveal,
                          // 减少动效下由 chat-graph.css 的规则把 --summary-y 归零。
                          "--summary-y": `${((pillAbove ? 1 : -1) * (1 - reveal) * 4) / viewport.zoom}px`,
                          pointerEvents: pillHidden ? "none" : "auto",
                        } as CSSProperties
                      }
                      onPointerDown={(event) => event.stopPropagation()}
                      onClick={(event) => {
                        event.stopPropagation();
                        setSelectedCurveIds(new Set([curve.id]));
                        setSelectedTick(tick.nodeKey);
                        setHoverHandle(null);
                        setHoverTick(null);
                      }}
                    >
                      <line
                        x1={tick.point.x}
                        y1={tick.point.y}
                        x2={tick.point.x}
                        y2={leaderEndY}
                        stroke={sessionColor(curve.colorHue)}
                        strokeWidth={1 / viewport.zoom}
                        opacity={0.7}
                        pointerEvents="none"
                      />
                      <rect
                        x={tick.point.x - pillWidth / 2}
                        y={pillCenterY - pillHeight / 2}
                        width={pillWidth}
                        height={pillHeight}
                        rx={pillHeight / 2}
                        fill="var(--bg-overlay)"
                        stroke={sessionColor(curve.colorHue)}
                        strokeWidth={(selectedSummary ? 2 : 1.2) / viewport.zoom}
                      />
                      <text
                        x={tick.point.x}
                        y={pillCenterY}
                        textAnchor="middle"
                        dominantBaseline="central"
                        fontSize={10 / viewport.zoom}
                        fontWeight="500"
                        fill={sessionColor(curve.colorHue)}
                        pointerEvents="none"
                      >
                        {summaryLabel}
                      </text>
                    </g>
                  );
                })}
                {(["start", "end"] as const).map((end) => {
                  const point = end === "start" ? curve.p0 : curve.p1;
                  const hot = hoverHandle?.curveId === curve.id && hoverHandle.end === end;
                  const cursor = end === "start" && curve.parentCurveId !== null ? "ew-resize" : "grab";
                  return (
                    <g key={`handle-${curve.id}-${end}`} opacity={opacity}>
                      <circle
                        cx={point.x}
                        cy={point.y}
                        r={(hot ? 6 : 4.5) / viewport.zoom}
                        fill="var(--bg-overlay)"
                        stroke={sessionColor(curve.colorHue)}
                        strokeWidth={2 / viewport.zoom}
                        pointerEvents="none"
                        data-testid="chat-graph-handle"
                        data-curve-id={curve.id}
                        data-end={end}
                      />
                      {/* 透明热区比圆点大：按下即进入端点拖拽，不再落到画布平移。 */}
                      <circle
                        cx={point.x}
                        cy={point.y}
                        r={handleHitRadius / viewport.zoom}
                        fill="transparent"
                        pointerEvents="all"
                        data-graph-interactive
                        data-testid="chat-graph-handle-hit"
                        data-curve-id={curve.id}
                        data-end={end}
                        style={{ cursor }}
                        onPointerDown={(event) => startHandle(event, curve, end)}
                      />
                    </g>
                  );
                })}
              </g>
            );
          })}

          {searchTicks.map(({ curve, tick, node }) =>
            node === undefined ? null : (
              <g key={`search-${curve.id}-${tick.nodeKey}`} data-graph-interactive data-testid="chat-graph-search-tick">
                <line
                  x1={tick.point.x - tick.normal.x * (7 / viewport.zoom)}
                  y1={tick.point.y - tick.normal.y * (7 / viewport.zoom)}
                  x2={tick.point.x + tick.normal.x * (7 / viewport.zoom)}
                  y2={tick.point.y + tick.normal.y * (7 / viewport.zoom)}
                  stroke="var(--accent)"
                  strokeWidth={2 / viewport.zoom}
                  strokeLinecap="round"
                  pointerEvents="none"
                />
                <line
                  x1={tick.point.x - tick.normal.x * (8 / viewport.zoom)}
                  y1={tick.point.y - tick.normal.y * (8 / viewport.zoom)}
                  x2={tick.point.x + tick.normal.x * (8 / viewport.zoom)}
                  y2={tick.point.y + tick.normal.y * (8 / viewport.zoom)}
                  stroke="transparent"
                  strokeWidth={12 / viewport.zoom}
                  pointerEvents="stroke"
                  cursor="pointer"
                  onPointerDown={(event) => event.stopPropagation()}
                  onClick={(event) => {
                    event.stopPropagation();
                    setSelectedCurveIds(new Set([curve.id]));
                    setHoverHandle(null);
                    setHoverTick(null);
                    setSelectedTick(tick.nodeKey);
                  }}
                />
              </g>
            ),
          )}

          {visibleTicks.map(({ tick, alpha, heightFactor }) => {
            const hot = hoverTick === tick.nodeKey;
            const locked = selectedTick === tick.nodeKey;
            const matched = props.matched?.has(tick.nodeKey) === true;
            const length = ((locked ? 22 : hot || matched ? 20 : 12) * heightFactor) / viewport.zoom;
            const width = (locked ? 2.5 : hot || matched ? 2 : 1.5) / viewport.zoom;
            const color = locked
              ? sessionColor(selected?.colorHue ?? 0)
              : matched
                ? "var(--accent)"
                : hot
                  ? "var(--text)"
                  : "var(--text-3)";
            return (
              <g
                key={`tick-${tick.nodeKey}`}
                data-graph-interactive
                data-testid="chat-graph-tick"
                data-node-key={tick.nodeKey}
                data-tick-length={length}
                data-tick-envelope={heightFactor}
              >
                <line
                  x1={tick.point.x - tick.normal.x * (length / 2)}
                  y1={tick.point.y - tick.normal.y * (length / 2)}
                  x2={tick.point.x + tick.normal.x * (length / 2)}
                  y2={tick.point.y + tick.normal.y * (length / 2)}
                  stroke={color}
                  strokeWidth={width}
                  strokeLinecap="round"
                  opacity={alpha}
                  pointerEvents="none"
                />
                <line
                  x1={tick.point.x - tick.normal.x * (10 / viewport.zoom)}
                  y1={tick.point.y - tick.normal.y * (10 / viewport.zoom)}
                  x2={tick.point.x + tick.normal.x * (10 / viewport.zoom)}
                  y2={tick.point.y + tick.normal.y * (10 / viewport.zoom)}
                  stroke="transparent"
                  strokeWidth={14 / viewport.zoom}
                  pointerEvents="stroke"
                  cursor="pointer"
                  onPointerDown={(event) => event.stopPropagation()}
                  onClick={(event) => {
                    event.stopPropagation();
                    if (selected !== null) selectTick(selected, tick);
                  }}
                />
              </g>
            );
          })}

          {props.layout.nodes
            .filter((node) => node.collapsed)
            .map((node) => (
              <g
                key={`collapsed-${node.nodeKey}`}
                data-graph-interactive
                data-testid="chat-graph-collapsed"
                aria-label={t("tree.chatGraphExpandChildren", { count: node.hidden })}
                data-node-key={node.nodeKey}
                style={{ cursor: "pointer" }}
                onPointerDown={(event) => event.stopPropagation()}
                onClick={(event) => {
                  event.stopPropagation();
                  props.onToggleCollapse(node.nodeKey);
                }}
              >
                <circle
                  cx={node.x}
                  cy={node.y}
                  r={9 / viewport.zoom}
                  fill="var(--accent)"
                  stroke="var(--bg-sunken)"
                  strokeWidth={2 / viewport.zoom}
                />
                <text
                  x={node.x}
                  y={node.y}
                  fill="var(--text-on-accent)"
                  fontSize={10 / viewport.zoom}
                  fontWeight="600"
                  textAnchor="middle"
                  dominantBaseline="central"
                >
                  +{node.hidden}
                </text>
              </g>
            ))}
        </g>
      </svg>
      {marqueeRect !== null && (
        <div
          className="chat-graph-marquee"
          data-testid="chat-graph-marquee"
          style={{
            left: marqueeRect.left,
            top: marqueeRect.top,
            width: marqueeRect.width,
            height: marqueeRect.height,
          }}
        />
      )}
      {props.busy && props.busyLabel !== null && cardPosition === null && (
        <div className="chat-graph-busy-pill" data-testid="chat-graph-busy" role="status" aria-live="polite">
          <span className="chat-graph-busy-spin" aria-hidden="true" />
          <span>{props.busyLabel}</span>
        </div>
      )}
      {selectedCurveIds.size > 0 &&
        !(props.busy && props.busyLabel !== null && cardPosition === null) && (
        <div className="chat-graph-selection-pill" data-testid="chat-graph-selection-pill">
          <span>{t("tree.chatGraphSelectedCount", { count: selectedCurveIds.size })}</span>
          <span className="chat-graph-selection-pill-hint">
            {t("tree.chatGraphClearSelection")} · Esc
          </span>
        </div>
      )}
      {cardPosition !== null && activeNode !== null && activeTick !== null && (
        <div
          ref={cardRef}
          className="chat-graph-card-anchor"
          data-graph-interactive
          data-testid="chat-graph-card-anchor"
          style={{ left: cardPosition.left, top: cardPosition.top, width: cardPosition.width }}
          onPointerDown={(event) => event.stopPropagation()}
          onWheel={(event) => event.stopPropagation()}
        >
          <ChatGraphCard
            key={activeNode.nodeKey}
            node={activeNode}
            sessionTitle={props.sessionTitleOf(activeNode.sessionId)}
            selected={selectedTick === activeNode.nodeKey}
            busy={props.busy}
            busyLabel={props.busyLabel}
            collapsed={props.collapsed.has(activeNode.nodeKey)}
            onClose={closeCard}
            onFork={props.onFork}
            onOpen={props.onOpen}
            onBranch={props.onBranch}
            onLabel={props.onLabel}
            onToggleCollapse={props.onToggleCollapse}
          />
        </div>
      )}
      {contextMenu?.kind === "canvas" && (
        <Menu
          key="chat-graph-canvas-menu"
          anchor={contextMenu.anchor}
          label={t("tree.chatGraphCanvasMenuLabel")}
          testId="chat-graph-menu"
          items={canvasMenuItems}
          onClose={() => setContextMenu(null)}
        />
      )}
      {contextMenu?.kind === "compress" && (
        <Menu
          key="chat-graph-compress-menu"
          anchor={contextMenu.anchor}
          label={t("tree.chatGraphCompressionPickTitle")}
          testId="chat-graph-compress-menu"
          items={compressMenuItems}
          onClose={() => setContextMenu(null)}
        />
      )}
    </div>
  );
}
