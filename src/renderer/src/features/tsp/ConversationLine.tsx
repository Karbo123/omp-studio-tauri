// 过程区右侧的对话线（spec §4.15"对话线"）：会话里每条用户消息一个刻度，从上到下按发送顺序；点刻度把那条消息滚到视口顶部。
// 视口里正在读的那一轮（最后一条顶边在视口上 1/3 以上的消息）的刻度加深、加长。少于 2 条消息不画。
// 消息来自 TSP 文档（omp.user 卡片，shared/tsp/user-messages.ts），页面里按 `[data-id]` 找到卡片：每次消息列表变化后各找一次，
// 元素换掉（重挂载）了再找；滚动时按顶边二分（卡片在页面里按发送顺序排，顶边递增），每帧只读 O(log n) 个矩形。
// 消息过密时的缩并（owner request，2026-12-27，算法见 conversation-line-groups.ts）：合法显示高度是轨道的 75% 并竖直居中；
// 全部短横线放得下就不分组；溢出时优先压缩最旧历史（天 → 周 → 月），按组内消息数分高度，圆角矩形不少于短横线粗细的 5 倍；
// 所有相邻块之间的间距统一（owner request，2026-12-28，短横线本体 2px + 统一 10px 间距，见 RAIL_TICK_GAP）；
// 悬停圆角矩形只看组内消息，悬停短横线只看所在连续短横线区间（没有圆角矩形时是全部）；点圆角矩形按纵向位置跳到组内对应消息。
// 大纲（2026-11-09）：悬停或键盘聚焦对话线时，刻度左边展开一张大纲，每条消息一行（序号 + 第一行文字），点行同点刻度；
// 大纲高亮跟随鼠标当前指向的刻度 / 圆角矩形，面板竖直位置也贴近鼠标（靠边夹回主区面板内；命令面板打开时保持居中）；
// 离开 300ms 收起，Esc 收起回到刻度。上一轮 / 下一轮（Ctrl Shift ↑/↓，use-shortcuts → studio 命令）和命令面板"对话大纲"也在这里处理。
import {
  useContext,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type FocusEvent,
  type KeyboardEvent,
  type RefObject,
} from "react";
import { createPortal } from "react-dom";
import type { TaskId } from "../../../../shared/ipc.ts";
import {
  outlineParts,
  sameUserMessages,
  USER_MESSAGE_NODES,
  userMessages,
  type UserMessage,
} from "../../../../shared/tsp/user-messages.ts";
import { useLocale, useT } from "../../i18n/use-t.ts";
import { onPaneMotionSettled, paneMotionHeld } from "../../ui/pane-motion.ts";
import { clearMessageFocus, onMessageFocusRequest, pendingMessageFocus } from "../conversation/focus-message.ts";
import { requestLeaveBottom } from "../conversation/scroll-bus.ts";
import { onStudioCommand } from "../palette/studio-command.ts";
import {
  conversationLineMarkMessageAt,
  conversationLineOutlineLayout,
  conversationLineOutlineRange,
  layoutConversationLine,
  RAIL_TICK_GAP,
  type ConversationLineMark,
} from "./conversation-line-groups.ts";
import { holdLanding, LANDING_MS } from "./landing.ts";
import {
  OutlineImagePreview,
  OutlineImageThumb,
  type OutlineImagePreviewState,
} from "./OutlineImages.tsx";
import { TspParkedCtx } from "./tsp-context.ts";
import { useSettings } from "../../store/settings-store.ts";
import { usePreCompactionNodesCached } from "./pre-compaction-store.ts";
import { revealHistoryEntry } from "./history-reveal.ts";
import { useTspDerived } from "./tsp-store.ts";

const NONE: readonly UserMessage[] = [];
const PREVIEW_CHARS = 80;
/** 跳过去后消息顶边离视口顶部的距离（--space-4）。 */
const LANDING_GAP = 16;
/** 指针离开对话线 / 大纲后多久收起大纲：从刻度移到大纲要跨过中间的空隙。 */
const OUTLINE_CLOSE_MS = 300;
/** 大纲贴主区面板上下边缘的最小留白；运行时读 --space-4，读不到时用这个兜底（与 CSS max-height 对齐）。 */
const OUTLINE_FALLBACK_EDGE = 16;

/** 鼠标 / 刻度落在某一块（短横线或圆角矩形）上时对应的消息下标：短横线是那一条，圆角矩形按纵向位置比例。 */
function markMessageIndexAt(mark: ConversationLineMark, clientY: number, element: HTMLElement): number {
  if (mark.kind === "tick") return mark.start;
  const rect = element.getBoundingClientRect();
  if (rect.height <= 0) return mark.start;
  return conversationLineMarkMessageAt(mark, (clientY - rect.top) / rect.height);
}

function preview(text: string): string {
  const line = text.replace(/\s+/g, " ").trim();
  return line.length <= PREVIEW_CHARS ? line : `${line.slice(0, PREVIEW_CHARS - 1)}…`;
}

function card(scroller: HTMLElement, id: string): HTMLElement | null {
  return scroller.querySelector<HTMLElement>(`[data-id="${CSS.escape(id)}"]`);
}

/** 落点提示：accent-soft 底 + 2px accent 环，从有到无淡掉。只动颜色，不属于位移，减少动效下也保留。再跳一次会重播。 */
function flashLanding(target: HTMLElement): void {
  const easing = getComputedStyle(document.documentElement).getPropertyValue("--ease-out").trim();
  // 只给起点帧：终点是元素自己原本的底色和阴影。
  target.animate([{ backgroundColor: "var(--accent-soft)", boxShadow: "0 0 0 2px var(--accent)" }], {
    duration: LANDING_MS,
    easing,
  });
}

/** 正在读的消息：顶边在视口上 1/3 以上的最后一条；都在下面时是第一条；滚到底就是最后一条。页面里找不到卡片的消息跳过。 */
function currentIndex(
  scroller: HTMLElement,
  messages: readonly UserMessage[],
  cardOf: (id: string) => HTMLElement | null,
): number {
  if (scroller.scrollTop + scroller.clientHeight >= scroller.scrollHeight - 2) return messages.length - 1;
  const box = scroller.getBoundingClientRect();
  const line = box.top + box.height / 3;
  let current = 0;
  let lo = 0;
  let hi = messages.length - 1;
  while (lo <= hi) {
    const mid = (lo + hi) >> 1;
    let probe = mid;
    let el = cardOf(messages[probe]!.id);
    while (el === null && probe > lo) {
      probe -= 1;
      el = cardOf(messages[probe]!.id);
    }
    if (el === null) lo = mid + 1;
    else if (el.getBoundingClientRect().top <= line) {
      current = probe;
      lo = mid + 1;
    } else hi = probe - 1;
  }
  return current;
}

/** 在一组按钮里按 ↑/↓ 移焦点（到头不动）。返回是否处理了。 */
function moveFocus(event: KeyboardEvent<HTMLElement>, container: HTMLElement | null): boolean {
  if (event.key !== "ArrowUp" && event.key !== "ArrowDown") return false;
  if (event.ctrlKey || event.altKey || event.metaKey || event.shiftKey || container === null) return false;
  event.preventDefault();
  const buttons = [...container.querySelectorAll<HTMLButtonElement>("button")];
  const at = buttons.findIndex((button) => button === document.activeElement);
  const next = buttons[Math.min(buttons.length - 1, Math.max(0, at + (event.key === "ArrowDown" ? 1 : -1)))];
  next?.focus();
  return true;
}

export function ConversationLine({ taskId, scroller }: { taskId: TaskId; scroller: RefObject<HTMLElement | null> }) {
  const t = useT();
  const locale = useLocale();
  // 对话线 / 大纲挂到主区面板上：高度覆盖整块主区（包括下方输入框），不受过程区滚动区高度限制。
  const [host, setHost] = useState<HTMLElement | null>(null);
  useLayoutEffect(() => {
    setHost(document.querySelector<HTMLElement>('[data-testid="main-panel"]'));
  }, []);
  const parked = useContext(TspParkedCtx);
  const tspMessages = useTspDerived(taskId, userMessages, sameUserMessages, USER_MESSAGE_NODES) ?? NONE;
  const showHistory = useSettings()?.showPreCompactionHistory ?? true;
  const historyNodes = usePreCompactionNodesCached(taskId);
  // 压缩前的用户消息排在 TSP 文档里的消息之前：刻度、上一轮 / 下一轮、大纲和「打开并定位」都覆盖全链路。
  // 同一段文字在 TSP 里已经画过（本次运行刚压缩过）时只留 TSP 那份，绝不画两遍。
  const messages = useMemo(() => {
    if (!showHistory || historyNodes.length === 0) return tspMessages;
    const live = new Set(tspMessages.map((message) => message.text.trim()));
    const history: UserMessage[] = [];
    for (const node of historyNodes) {
      if (node.kind !== "user") continue;
      const text = node.text.trim();
      if (text === "" || live.has(text)) continue;
      history.push({ id: `history:${node.entryId}`, text, at: node.timestamp });
    }
    return history.length === 0 ? tspMessages : [...history, ...tspMessages];
  }, [historyNodes, showHistory, tspMessages]);
  /** 对话线实际可见高度（portal 到主区面板后上下各留 --space-4）；按它决定是否进入缩并模式和层级。 */
  const [railHeight, setRailHeight] = useState(0);
  const layout = useMemo(() => layoutConversationLine(messages, railHeight), [messages, railHeight]);
  const dayFormat = useMemo(
    () => new Intl.DateTimeFormat(locale, { year: "numeric", month: "short", day: "numeric" }),
    [locale],
  );
  const monthFormat = useMemo(
    () => new Intl.DateTimeFormat(locale, { year: "numeric", month: "long" }),
    [locale],
  );
  const barLabel = (mark: (typeof layout.marks)[number]): string => {
    if (mark.at === null) return t("scroll.lineUndated", { n: mark.count });
    if (layout.level === "day") return t("scroll.lineDay", { date: dayFormat.format(mark.at), n: mark.count });
    if (layout.level === "week") {
      return t("scroll.lineWeek", {
        start: dayFormat.format(mark.at),
        end: dayFormat.format(mark.endAt ?? mark.at),
        n: mark.count,
      });
    }
    return t("scroll.lineMonth", { date: monthFormat.format(mark.at), n: mark.count });
  };
  const [current, setCurrent] = useState(0);
  const stopLanding = useRef<(() => void) | null>(null);
  /** 每次跳转递增：用于取消上一次等待懒挂载目标出现的 rAF 闪烁动画。 */
  const jumpToken = useRef(0);
  /** 刚跳到的那条和跳完的 scrollTop：滚动位置没变时它就是"正在读的"（短对话滚不到让它在顶上，按位置算会算成最后一条）。 */
  const pinned = useRef<{ index: number; scrollTop: number } | null>(null);
  /** 对话线上标着的那条（和 current 同值，给键盘的上一轮 / 下一轮当起点）。不在按键时按位置现算：吸底时下面的块刚换成实际高度、
   *  还没贴回底部的那一帧，按位置算出来是倒数第二条，标着最后一条却跳过了一条（2026-11-10，用户气泡变矮 20px 后 e2e 撞上）。 */
  const shown = useRef(0);
  const nav = useRef<HTMLElement>(null);
  const outline = useRef<HTMLDivElement>(null);
  const [hovered, setHovered] = useState(false);
  const [focused, setFocused] = useState(false);
  /** 正在悬停 / 聚焦的刻度 key；null 表示从命令面板"对话大纲"打开，显示全部消息。 */
  const [outlineKey, setOutlineKey] = useState<string | null>(null);
  /** 鼠标当前指向的那条消息下标（大纲高亮 + 面板跟随鼠标位置）。 */
  const [outlineHoverIndex, setOutlineHoverIndex] = useState<number | null>(null);
  /** 鼠标 / 键盘聚焦刻度的屏幕纵坐标（clientY）；null = 居中（命令面板打开）。 */
  const [outlineAnchorY, setOutlineAnchorY] = useState<number | null>(null);
  /** 打开后把焦点放进大纲的当前行（命令面板"对话大纲"）。 */
  const [focusRow, setFocusRow] = useState(false);
  /** Esc 收起之后：指针重新进来或焦点离开之前不再展开。 */
  const [dismissed, setDismissed] = useState(false);
  /** 大纲缩略图悬停时的图片预览（只在指针停在缩略图上时存在）。 */
  const [imagePreview, setImagePreview] = useState<OutlineImagePreviewState | null>(null);
  const closeTimer = useRef(0);
  const open = (hovered || focused) && !dismissed;

  // 消息列表换了（接上压缩前历史、多了一轮）：清掉上一次的定位，让高亮和吸底重新算。
  useEffect(() => {
    pinned.current = null;
    shown.current = 0;
  }, [messages]);

  const lineVisible = messages.length >= 2 && host !== null;
  useLayoutEffect(() => {
    const navEl = nav.current;
    if (!lineVisible || navEl === null) return;
    const sync = () => {
      const next = navEl.clientHeight;
      setRailHeight((previous) => (Math.abs(previous - next) > 0.5 ? next : previous));
    };
    sync();
    const observer = new ResizeObserver(sync);
    observer.observe(navEl);
    return () => observer.disconnect();
  }, [host, lineVisible]);

  useEffect(() => {
    const el = scroller.current;
    if (el === null || messages.length < 2) return;
    const cards = new Map<string, HTMLElement | null>();
    const cardOf = (id: string): HTMLElement | null => {
      let found = cards.get(id);
      if (found === undefined || found === null || !found.isConnected) {
        found = card(el, id);
        cards.set(id, found);
      }
      return found;
    };
    const compute = (): number => {
      const pin = pinned.current;
      if (pin !== null && pin.index < messages.length && Math.abs(el.scrollTop - pin.scrollTop) < 1) return pin.index;
      pinned.current = null;
      return currentIndex(el, messages, cardOf);
    };
    let frame = 0;
    const update = () => {
      frame = 0;
      shown.current = compute();
      setCurrent(shown.current);
    };
    const schedule = () => {
      if (paneMotionHeld()) {
        pending = true;
        return;
      }
      if (frame === 0) frame = requestAnimationFrame(update);
    };
    let pending = false;
    update();
    el.addEventListener("scroll", schedule, { passive: true });
    const observer = new ResizeObserver(schedule);
    observer.observe(el);
    const stopPaneSettled = onPaneMotionSettled(() => {
      if (!pending) return;
      pending = false;
      schedule();
    });
    return () => {
      stopPaneSettled();
      el.removeEventListener("scroll", schedule);
      observer.disconnect();
      cancelAnimationFrame(frame);
    };
  }, [scroller, messages]);

  useEffect(
    () => () => {
      jumpToken.current += 1;
      stopLanding.current?.();
      clearTimeout(closeTimer.current);
    },
    [],
  );

  useEffect(() => {
    if (!open) setImagePreview(null);
  }, [open]);

  useEffect(() => {
    setImagePreview(null);
  }, [outlineKey, outlineHoverIndex]);

  const jump = (index: number) => {
    setImagePreview(null);
    const el = scroller.current;
    const message = messages[index];
    if (el === null || message === undefined) return;
    // 历史消息可能是懒挂载的：先找真实卡片；没有时问注册表要所在分块的占位节点并强制挂载，
    // 先把分块滚进视口，等真实卡片挂出来后 place() 再把它对到视口顶部。
    let target = card(el, message.id);
    const reveal = target === null ? revealHistoryEntry(taskId, message.id) : null;
    const anchor = target ?? reveal?.element ?? null;
    if (anchor === null) return;
    reveal?.mount();
    const token = ++jumpToken.current;
    const place = () => {
      const live = card(el, message.id) ?? anchor;
      const delta = live.getBoundingClientRect().top - el.getBoundingClientRect().top - LANDING_GAP;
      if (Math.abs(delta) > 0.5) el.scrollTop += delta;
      pinned.current = { index, scrollTop: el.scrollTop };
    };
    stopLanding.current?.();
    requestLeaveBottom(taskId);
    place();
    shown.current = index;
    setCurrent(index);
    stopLanding.current = holdLanding(el, place);
    if (target !== null) {
      flashLanding(target);
      return;
    }
    let frames = 0;
    const flashWhenReady = () => {
      if (jumpToken.current !== token) return;
      const live = card(el, message.id);
      if (live !== null) {
        place();
        flashLanding(live);
        return;
      }
      if (++frames < 60) requestAnimationFrame(flashWhenReady);
    };
    requestAnimationFrame(flashWhenReady);
  };
  const jumpRef = useRef(jump);
  jumpRef.current = jump;

  // Chat Graph 的「打开并定位」：TSP 消息加载好后按原文找到那一轮，滚过去并闪一下。
  // 压缩点之前的消息不在 messages 里，去历史区的锚点里找；历史区是异步读出来的，找不到时短暂重试再放弃，
  // 否则刚打开面板就点定位会把请求清掉、之后历史到了也不跳（2026-12-11 审计 6.4）。
  useEffect(() => {
    let timer = 0;
    let tries = 0;
    const attempt = (): boolean => {
      if (messages.length === 0) return false;
      const needle = pendingMessageFocus(taskId);
      if (needle === null) return true;
      const index = messages.findIndex(
        (message) =>
          message.text.trim() === needle || message.text.trim().startsWith(needle) || message.text.includes(needle),
      );
      if (index >= 0) {
        clearMessageFocus(taskId);
        jumpRef.current(index);
        return true;
      }
      const el = scroller.current;
      const anchor =
        el === null
          ? null
          : ([...el.querySelectorAll<HTMLElement>('[data-role="studio.history.user"]')].find((node) => {
              const text = node.textContent?.trim() ?? "";
              return text === needle || text.startsWith(needle) || text.includes(needle);
            }) ?? null);
      if (el === null || anchor === null) return false;
      clearMessageFocus(taskId);
      const delta = anchor.getBoundingClientRect().top - el.getBoundingClientRect().top - LANDING_GAP;
      if (Math.abs(delta) > 0.5) el.scrollTop += delta;
      flashLanding(anchor);
      return true;
    };
    const retry = () => {
      if (attempt()) return;
      // TSP 列表还没到：等 messages 变化让 effect 重跑，别在冷启动时把请求倒计时耗掉。
      if (messages.length === 0) return;
      tries += 1;
      if (tries <= 8) timer = window.setTimeout(retry, 150);
      else clearMessageFocus(taskId);
    };
    const off = onMessageFocusRequest((id) => {
      if (id !== taskId) return;
      tries = 0;
      retry();
    });
    retry();
    return () => {
      off();
      clearTimeout(timer);
    };
  }, [messages, scroller, taskId]);

  // 上一轮 / 下一轮、命令面板"对话大纲"。设置页盖着（parked）时不翻页；大纲照开（命令面板先切回对话页）。
  useEffect(
    () =>
      onStudioCommand((command) => {
        if (messages.length < 2) return;
        if (command === "outline") {
          setOutlineKey(null);
          setOutlineHoverIndex(null);
          setOutlineAnchorY(null);
          setDismissed(false);
          setFocused(true);
          setFocusRow(true);
        } else if ((command === "prevTurn" || command === "nextTurn") && !parked) {
          const from = Math.min(shown.current, messages.length - 1);
          const to = Math.min(messages.length - 1, Math.max(0, from + (command === "nextTurn" ? 1 : -1)));
          if (to !== from) jumpRef.current(to);
        }
      }),
    [messages, parked],
  );

  const outlineMarkIndex =
    outlineKey === null ? -1 : layout.marks.findIndex((mark) => mark.key === outlineKey);
  const outlineRange =
    outlineMarkIndex < 0
      ? { start: 0, end: messages.length }
      : conversationLineOutlineRange(layout, outlineMarkIndex);
  const outlineRows = useMemo(() => {
    const rows: { message: UserMessage; index: number; parts: ReturnType<typeof outlineParts> }[] = [];
    for (let index = outlineRange.start; index < outlineRange.end; index += 1) {
      const message = messages[index];
      if (message !== undefined) {
        rows.push({ message, index, parts: outlineParts(message.text, message.images) });
      }
    }
    return rows;
  }, [messages, outlineRange.start, outlineRange.end]);
  /** 鼠标悬停的消息还在当前大纲范围内才用它高亮；否则退回正在读的那条（命令面板打开时）。 */
  const outlineHoverValid =
    outlineMarkIndex >= 0 &&
    outlineHoverIndex !== null &&
    outlineHoverIndex >= outlineRange.start &&
    outlineHoverIndex < outlineRange.end
      ? outlineHoverIndex
      : null;
  const outlineHighlight = outlineHoverValid ?? current;

  useLayoutEffect(() => {
    if (!open) return;
    const outlineEl = outline.current;
    if (outlineEl === null) return;
    const row = outlineEl.querySelector<HTMLElement>('[aria-current="location"]');
    if (focusRow) {
      row?.focus();
      setFocusRow(false);
    }
    if (host === null || row === null || outlineAnchorY === null) {
      // 命令面板打开（没有鼠标位置）：回到 CSS 默认竖直居中，并把当前行滚进大纲可见区。
      outlineEl.style.removeProperty("top");
      outlineEl.style.removeProperty("transform");
      outlineEl.style.removeProperty("max-height");
      row?.scrollIntoView({ block: "nearest" });
      return;
    }
    const hostRect = host.getBoundingClientRect();
    const computed = getComputedStyle(outlineEl);
    const borderTop = parseFloat(computed.borderTopWidth) || 0;
    const borderBottom = parseFloat(computed.borderBottomWidth) || 0;
    const paddingTop = parseFloat(computed.paddingTop) || 0;
    const paddingBottom = parseFloat(computed.paddingBottom) || 0;
    const edge =
      parseFloat(getComputedStyle(host).getPropertyValue("--space-4")) || OUTLINE_FALLBACK_EDGE;
    const layout = conversationLineOutlineLayout({
      hostHeight: hostRect.height,
      pointerRelativeY: outlineAnchorY - hostRect.top,
      edge,
      contentHeight: outlineEl.scrollHeight + borderTop + borderBottom,
      rowTop: row.offsetTop,
      rowHeight: row.offsetHeight,
      borderTop,
      borderBottom,
      paddingTop,
      paddingBottom,
    });
    // 面板以鼠标为中心，长列表时滚动大纲让高亮行在面板中间；只有贴边 / 内容两端才退回贴边展开。
    outlineEl.style.top = `${layout.top}px`;
    outlineEl.style.transform = "none";
    outlineEl.style.maxHeight = `${layout.maxHeight}px`;
    outlineEl.scrollTop = layout.scrollTop;
  }, [open, focusRow, outlineHighlight, outlineRows, outlineAnchorY, host, layout]);

  if (!lineVisible) return null;

  const hoverOn = () => {
    clearTimeout(closeTimer.current);
    setDismissed(false);
    setHovered(true);
  };
  const hoverOff = () => {
    clearTimeout(closeTimer.current);
    closeTimer.current = window.setTimeout(() => {
      setHovered(false);
      setOutlineKey(null);
      setOutlineHoverIndex(null);
      setOutlineAnchorY(null);
    }, OUTLINE_CLOSE_MS);
  };
  /** 鼠标指向刻度 / 圆角矩形时更新大纲范围、高亮消息和面板纵向锚点。 */
  const hoverMark = (
    mark: ConversationLineMark,
    event: { clientY: number; currentTarget: HTMLButtonElement },
  ) => {
    setOutlineKey(mark.key);
    setOutlineHoverIndex(markMessageIndexAt(mark, event.clientY, event.currentTarget));
    setOutlineAnchorY(event.clientY);
  };
  // 只认键盘带进来的焦点（:focus-visible）：鼠标点了行 / 刻度以后，指针离开照样收起。
  const focusIn = (event: FocusEvent) => {
    if (event.target instanceof Element && event.target.matches(":focus-visible")) setFocused(true);
  };
  const focusOut = (event: FocusEvent) => {
    const next = event.relatedTarget;
    if (next instanceof Node && (nav.current?.contains(next) || outline.current?.contains(next))) return;
    setFocused(false);
    setDismissed(false);
  };
  const closeToTick = (event: KeyboardEvent<HTMLElement>) => {
    if (!open || event.key !== "Escape" || event.ctrlKey || event.altKey || event.metaKey || event.shiftKey)
      return false;
    // 不让 Esc 再往下走（写给 omp = 中断、输入框的停止）。
    event.preventDefault();
    event.stopPropagation();
    clearTimeout(closeTimer.current);
    setDismissed(true);
    (
      nav.current?.querySelector<HTMLButtonElement>('[aria-current="location"]') ??
      nav.current?.querySelector<HTMLButtonElement>("button")
    )?.focus();
    return true;
  };

  return createPortal(
    <>
      {open && (
        <div
          ref={outline}
          className="tsp-outline ui-scroll-fade"
          role="group"
          aria-label={t("scroll.outline")}
          data-testid="conversation-outline"
          onPointerEnter={hoverOn}
          onPointerLeave={hoverOff}
          onFocus={focusIn}
          onBlur={focusOut}
          onKeyDown={(event) => {
            if (!closeToTick(event)) moveFocus(event, outline.current);
          }}
        >
          {outlineRows.map(({ message, index, parts }) => (
            <button
              key={message.id}
              type="button"
              className="tsp-outline-row"
              aria-current={index === outlineHighlight ? "location" : undefined}
              data-testid="conversation-outline-row"
              onClick={() => jump(index)}
            >
              <span className="tsp-outline-n">{index + 1}</span>
              <span className="tsp-outline-text">
                {parts.map((part, partIndex) =>
                  part.kind === "image" ? (
                    <OutlineImageThumb
                      key={`image-${partIndex}-${part.number}`}
                      taskId={taskId}
                      part={part}
                      onPreview={setImagePreview}
                    />
                  ) : (
                    <span key={`text-${partIndex}`} className="tsp-outline-caption">
                      {part.text}
                    </span>
                  ),
                )}
              </span>
            </button>
          ))}
        </div>
      )}
      {open && imagePreview !== null && (
        <OutlineImagePreview preview={imagePreview} outlineRef={outline} />
      )}
      <nav
        ref={nav}
        className="tsp-convline"
        data-level={layout.level}
        aria-label={t("scroll.line")}
        data-testid="conversation-line"
        onPointerEnter={hoverOn}
        onPointerLeave={hoverOff}
        onFocus={focusIn}
        onBlur={focusOut}
        onKeyDown={(event) => {
          if (!closeToTick(event)) moveFocus(event, nav.current);
        }}
      >
        <div
          className="tsp-convline-track"
          data-testid="conversation-line-track"
          style={{ gap: RAIL_TICK_GAP }}
        >
          {layout.marks.map((mark) => {
            const isBar = mark.kind === "bar";
            const label = isBar
              ? barLabel(mark)
              : t("scroll.lineItem", {
                  n: mark.start + 1,
                  text: preview(messages[mark.start]?.text ?? ""),
                });
            const inRange = current >= mark.start && current < mark.end;
            return (
              <button
                key={mark.key}
                type="button"
                className={isBar ? "tsp-convline-tick tsp-convline-block" : "tsp-convline-tick"}
                style={{ height: mark.height }}
                data-testid={isBar ? "conversation-line-group" : "conversation-line-tick"}
                aria-label={label}
                aria-current={inRange ? "location" : undefined}
                onPointerEnter={(event) => hoverMark(mark, event)}
                onPointerMove={(event) => hoverMark(mark, event)}
                onFocus={(event) => {
                  if (event.currentTarget.matches(":focus-visible")) {
                    const rect = event.currentTarget.getBoundingClientRect();
                    setOutlineKey(mark.key);
                    setOutlineHoverIndex(mark.start);
                    setOutlineAnchorY(rect.top + rect.height / 2);
                  }
                }}
                onClick={(event) => {
                  if (!isBar) {
                    jump(mark.start);
                    return;
                  }
                  // 点击圆角矩形的纵向位置对应组内第几条消息；键盘（detail 0）跳组内第一条。
                  const offset =
                    event.detail === 0
                      ? 0
                      : markMessageIndexAt(mark, event.clientY, event.currentTarget) - mark.start;
                  jump(mark.start + offset);
                }}
              />
            );
          })}
        </div>
      </nav>
    </>,
    host,
  );
}
