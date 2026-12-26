// 过程区右侧的对话线（spec §4.15"对话线"）：会话里每条用户消息一个刻度，从上到下按发送顺序；点刻度把那条消息滚到视口顶部。
// 视口里正在读的那一轮（最后一条顶边在视口上 1/3 以上的消息）的刻度加深、加长。少于 2 条消息不画。
// 消息来自 TSP 文档（omp.user 卡片，shared/tsp/user-messages.ts），页面里按 `[data-id]` 找到卡片：每次消息列表变化后各找一次，
// 元素换掉（重挂载）了再找；滚动时按顶边二分（卡片在页面里按发送顺序排，顶边递增），每帧只读 O(log n) 个矩形。
// 消息过密时按时间缩并（owner request，2026-12-26）：none → 按天 → 按周 → 按月，见 conversation-line-groups.ts；
// 合并后的圆角矩形按消息数占高度，太扁时退化成原来的短横线；悬停大纲仍逐条列出全部消息，点圆角矩形按纵向位置跳到组内对应消息。
// 大纲（2026-11-09）：悬停或键盘聚焦对话线时，刻度左边展开一张大纲，每条消息一行（序号 + 第一行文字），点行同点刻度；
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
  outlineLabel,
  sameUserMessages,
  USER_MESSAGE_NODES,
  userMessages,
  type UserMessage,
} from "../../../../shared/tsp/user-messages.ts";
import { useLocale, useT } from "../../i18n/use-t.ts";
import { clearMessageFocus, onMessageFocusRequest, pendingMessageFocus } from "../conversation/focus-message.ts";
import { requestLeaveBottom } from "../conversation/scroll-bus.ts";
import { onStudioCommand } from "../palette/studio-command.ts";
import { layoutConversationLine } from "./conversation-line-groups.ts";
import { holdLanding, LANDING_MS } from "./landing.ts";
import { TspParkedCtx } from "./tsp-context.ts";
import { useSettings } from "../../store/settings-store.ts";
import { usePreCompactionNodesCached } from "./pre-compaction-store.ts";
import { useTspDerived } from "./tsp-store.ts";

const NONE: readonly UserMessage[] = [];
const PREVIEW_CHARS = 80;
/** 跳过去后消息顶边离视口顶部的距离（--space-4）。 */
const LANDING_GAP = 16;
/** 指针离开对话线 / 大纲后多久收起大纲：从刻度移到大纲要跨过中间的空隙。 */
const OUTLINE_CLOSE_MS = 300;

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
  const groupLabels = useMemo(() => {
    if (layout.level === "none") return null;
    return layout.marks.map((mark) => {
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
    });
  }, [dayFormat, layout, monthFormat, t]);
  const [current, setCurrent] = useState(0);
  const stopLanding = useRef<(() => void) | null>(null);
  /** 刚跳到的那条和跳完的 scrollTop：滚动位置没变时它就是"正在读的"（短对话滚不到让它在顶上，按位置算会算成最后一条）。 */
  const pinned = useRef<{ index: number; scrollTop: number } | null>(null);
  /** 对话线上标着的那条（和 current 同值，给键盘的上一轮 / 下一轮当起点）。不在按键时按位置现算：吸底时下面的块刚换成实际高度、
   *  还没贴回底部的那一帧，按位置算出来是倒数第二条，标着最后一条却跳过了一条（2026-11-10，用户气泡变矮 20px 后 e2e 撞上）。 */
  const shown = useRef(0);
  const nav = useRef<HTMLElement>(null);
  const outline = useRef<HTMLDivElement>(null);
  const [hovered, setHovered] = useState(false);
  const [focused, setFocused] = useState(false);
  /** 打开后把焦点放进大纲的当前行（命令面板"对话大纲"）。 */
  const [focusRow, setFocusRow] = useState(false);
  /** Esc 收起之后：指针重新进来或焦点离开之前不再展开。 */
  const [dismissed, setDismissed] = useState(false);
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
      if (frame === 0) frame = requestAnimationFrame(update);
    };
    update();
    el.addEventListener("scroll", schedule, { passive: true });
    const observer = new ResizeObserver(schedule);
    observer.observe(el);
    return () => {
      el.removeEventListener("scroll", schedule);
      observer.disconnect();
      cancelAnimationFrame(frame);
    };
  }, [scroller, messages]);

  useEffect(
    () => () => {
      stopLanding.current?.();
      clearTimeout(closeTimer.current);
    },
    [],
  );

  const jump = (index: number) => {
    const el = scroller.current;
    const message = messages[index];
    const target = el === null || message === undefined ? null : card(el, message.id);
    if (el === null || target === null) return;
    const place = () => {
      const delta = target.getBoundingClientRect().top - el.getBoundingClientRect().top - LANDING_GAP;
      if (Math.abs(delta) > 0.5) el.scrollTop += delta;
      pinned.current = { index, scrollTop: el.scrollTop };
    };
    stopLanding.current?.();
    requestLeaveBottom(taskId);
    place();
    shown.current = index;
    setCurrent(index);
    stopLanding.current = holdLanding(el, place);
    flashLanding(target);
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

  useEffect(() => {
    if (!open) return;
    const row = outline.current?.querySelector<HTMLElement>('[aria-current="location"]');
    row?.scrollIntoView({ block: "nearest" });
    if (focusRow) {
      row?.focus();
      setFocusRow(false);
    }
  }, [open, focusRow, current]);

  if (!lineVisible) return null;

  const hoverOn = () => {
    clearTimeout(closeTimer.current);
    setDismissed(false);
    setHovered(true);
  };
  const hoverOff = () => {
    clearTimeout(closeTimer.current);
    closeTimer.current = window.setTimeout(() => setHovered(false), OUTLINE_CLOSE_MS);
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
          {messages.map((message, index) => (
            <button
              key={message.id}
              type="button"
              className="tsp-outline-row"
              aria-current={index === current ? "location" : undefined}
              data-testid="conversation-outline-row"
              onClick={() => jump(index)}
            >
              <span className="tsp-outline-n">{index + 1}</span>
              <span className="tsp-outline-text">{outlineLabel(message.text)}</span>
            </button>
          ))}
        </div>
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
        {layout.level === "none"
          ? messages.map((message, index) => {
              const label = t("scroll.lineItem", { n: index + 1, text: preview(message.text) });
              return (
                <button
                  key={message.id}
                  type="button"
                  className="tsp-convline-tick"
                  aria-label={label}
                  aria-current={index === current ? "location" : undefined}
                  data-testid="conversation-line-tick"
                  onClick={() => jump(index)}
                />
              );
            })
          : layout.marks.map((mark, markIndex) => {
              const label = groupLabels?.[markIndex] ?? "";
              const inGroup = current >= mark.start && current < mark.end;
              return (
                <button
                  key={mark.key}
                  type="button"
                  className="tsp-convline-tick tsp-convline-block"
                  style={{ flexGrow: mark.count }}
                  data-shape={mark.shape}
                  data-testid="conversation-line-group"
                  aria-label={label}
                  aria-current={inGroup ? "location" : undefined}
                  onClick={(event) => {
                    // 点击圆角矩形的纵向位置对应组内第几条消息；键盘（detail 0）跳组内第一条。
                    let offset = 0;
                    const rect = event.currentTarget.getBoundingClientRect();
                    if (event.detail !== 0 && rect.height > 0) {
                      const ratio = Math.min(1, Math.max(0, (event.clientY - rect.top) / rect.height));
                      offset = Math.min(mark.count - 1, Math.floor(ratio * mark.count));
                    }
                    jump(mark.start + offset);
                  }}
                />
              );
            })}
      </nav>
    </>,
    host,
  );
}
