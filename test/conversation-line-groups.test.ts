import { describe, expect, it } from "vitest";
import {
  conversationLineDisplayHeight,
  conversationLineMarkMessageAt,
  conversationLineOutlineLayout,
  conversationLineOutlineRange,
  layoutConversationLine,
  RAIL_MIN_BAR_HEIGHT,
  RAIL_TICK_GAP,
  RAIL_TICK_LINE_HEIGHT,
} from "../src/renderer/src/features/tsp/conversation-line-groups.ts";
import { applyMessage, createDocument } from "../src/shared/tsp/document.ts";
import {
  parseUserTimeTitle,
  userMessages,
  type UserMessage,
} from "../src/shared/tsp/user-messages.ts";
import { loadTspFixture, tspDocMessages } from "./tsp-fixtures.ts";

const at = (year: number, month: number, day: number, hour = 12, minute = 0) =>
  new Date(year, month - 1, day, hour, minute, 0).getTime();

function message(id: string, time: number | null, text = id): UserMessage {
  return { id, text, at: time };
}

describe("parseUserTimeTitle", () => {
  it("parses omp.user.time local titles, including single-digit months/days", () => {
    expect(parseUserTimeTitle("2026/10/20 18:35:00")).toBe(at(2026, 10, 20, 18, 35));
    expect(parseUserTimeTitle("2026/11/9 15:21:03")).toBe(new Date(2026, 10, 9, 15, 21, 3).getTime());
    expect(parseUserTimeTitle("2026/1/2")).toBe(new Date(2026, 0, 2, 0, 0, 0).getTime());
  });

  it("parses locale-localized Chinese and AM/PM titles", () => {
    // 真实 omp 在 zh-CN Windows 上把 omp.user.time 的 title 写成带「上午 / 下午」的形式。
    expect(parseUserTimeTitle("2026/1/5 上午9:00:00")).toBe(new Date(2026, 0, 5, 9, 0, 0).getTime());
    expect(parseUserTimeTitle("2026/1/5 下午9:07:00")).toBe(new Date(2026, 0, 5, 21, 7, 0).getTime());
    expect(parseUserTimeTitle("2026/1/5 上午12:30:00")).toBe(new Date(2026, 0, 5, 0, 30, 0).getTime());
    expect(parseUserTimeTitle("2026/1/5 下午12:30:00")).toBe(new Date(2026, 0, 5, 12, 30, 0).getTime());
    expect(parseUserTimeTitle("2026/1/5 9:07:00 PM")).toBe(new Date(2026, 0, 5, 21, 7, 0).getTime());
    expect(parseUserTimeTitle("2026/1/5 下午1:00:00")).toBe(new Date(2026, 0, 5, 13, 0, 0).getTime());
    expect(parseUserTimeTitle("2026年1月5日 上午9:07:00")).toBe(new Date(2026, 0, 5, 9, 7, 0).getTime());
    expect(parseUserTimeTitle("2026/1/5 午後9:07:00")).toBe(new Date(2026, 0, 5, 21, 7, 0).getTime());
    expect(parseUserTimeTitle("1/5/2026, 9:07:00 AM")).toBe(new Date(2026, 0, 5, 9, 7, 0).getTime());
    expect(parseUserTimeTitle("1/5/2026, 9:07:00 PM")).toBe(new Date(2026, 0, 5, 21, 7, 0).getTime());
  });

  it("rejects impossible dates and time-only strings", () => {
    expect(parseUserTimeTitle("2026/2/30 10:00:00")).toBeNull();
    expect(parseUserTimeTitle("2026/13/1 10:00:00")).toBeNull();
    expect(parseUserTimeTitle("2026/12/1 24:00:00")).toBeNull();
    expect(parseUserTimeTitle("2026/1/5 上午13:00:00")).toBeNull();
    expect(parseUserTimeTitle("18:35")).toBeNull();
  });
});

describe("userMessages timestamps", () => {
  it("reads the full datetime from the omp.user.time title in a real fixture", () => {
    const doc = createDocument();
    for (const { message: frame } of tspDocMessages(loadTspFixture("task"))) {
      applyMessage(doc, frame);
    }
    const messages = userMessages(doc);
    expect(messages.length).toBeGreaterThan(0);
    expect(messages[0]!.at).toBe(new Date(2026, 9, 20, 18, 35, 0).getTime());
  });
});

function occupiedHeight(layout: ReturnType<typeof layoutConversationLine>): number {
  let total = 0;
  for (const mark of layout.marks) total += mark.height;
  if (layout.marks.length > 1) total += (layout.marks.length - 1) * RAIL_TICK_GAP;
  return total;
}

describe("layoutConversationLine", () => {
  it("uses a centered 75% display height and keeps all ticks when they fit", () => {
    expect(conversationLineDisplayHeight(800)).toBe(600);
    const messages = Array.from({ length: 50 }, (_, index) => message(`m${index}`, at(2026, 12, 1 + index)));
    const layout = layoutConversationLine(messages, 800);
    expect(layout.displayHeight).toBe(600);
    expect(layout.level).toBe("none");
    expect(layout.marks).toHaveLength(50);
    expect(layout.marks.every((mark) => mark.kind === "tick" && mark.height === RAIL_TICK_LINE_HEIGHT)).toBe(true);
    expect(occupiedHeight(layout)).toBe(590);
    // 没有圆角矩形时整条 timeline 连续，悬停任意短横线都显示全部消息。
    expect(conversationLineOutlineRange(layout, 17)).toEqual({ start: 0, end: 50 });
  });

  it("compresses the oldest days first and keeps recent turns as ticks", () => {
    const messages: UserMessage[] = [];
    for (let day = 1; day <= 6; day += 1) {
      for (let turn = 0; turn < 10; turn += 1) {
        messages.push(message(`m${day}-${turn}`, at(2026, 12, day, 8 + turn)));
      }
    }
    const layout = layoutConversationLine(messages, 800); // displayHeight 600，60 条全短横线需要 610
    expect(layout.level).toBe("day");
    const bars = layout.marks.filter((mark) => mark.kind === "bar");
    const ticks = layout.marks.filter((mark) => mark.kind === "tick");
    // 最旧 2 天（各 10 条）压成圆角矩形，各分到 55px；其余 40 条保留短横线；所有间距统一 10px，总高正好 600。
    expect(bars).toHaveLength(2);
    expect(ticks).toHaveLength(40);
    expect(layout.marks).toHaveLength(42);
    expect(bars.every((bar) => bar.count === 10 && Math.abs(bar.height - 55) < 0.01)).toBe(true);
    expect(bars[0]!.start).toBe(0);
    expect(bars[1]!.end).toBe(20);
    expect(ticks[0]!.start).toBe(20);
    expect(occupiedHeight(layout)).toBeCloseTo(600, 4);
    expect(conversationLineOutlineRange(layout, 0)).toEqual({ start: 0, end: 10 });
    expect(conversationLineOutlineRange(layout, 2)).toEqual({ start: 20, end: 60 });
  });

  it("skips single-message days and escalates to Monday-based weeks", () => {
    // 2026-01-05 是周一，连续 60 天：8 个完整周 + 最后 4 天。
    const messages = Array.from({ length: 60 }, (_, index) => message(`m${index}`, at(2026, 1, 5 + index)));
    const layout = layoutConversationLine(messages, 800);
    expect(layout.level).toBe("week");
    expect(layout.marks[0]).toMatchObject({ kind: "bar", count: 7, start: 0, end: 7 });
    expect(layout.marks[1]).toMatchObject({ kind: "bar", count: 7, start: 7, end: 14 });
    expect(layout.marks[2]).toMatchObject({ kind: "tick", start: 14 });
    expect(layout.marks).toHaveLength(48);
    expect(layout.marks.at(-1)!.end).toBe(60);
    expect(occupiedHeight(layout)).toBeCloseTo(600, 4);
  });

  it("escalates to local months when days and weeks have no mergeable pairs", () => {
    const messages: UserMessage[] = [];
    for (let month = 1; month <= 12; month += 1) {
      messages.push(message(`m${month}-a`, at(2026, month, 1)));
      messages.push(message(`m${month}-b`, at(2026, month, 20)));
    }
    const layout = layoutConversationLine(messages, 320); // displayHeight 240，24 条全短横线需要 278
    expect(layout.level).toBe("month");
    expect(layout.marks.slice(0, 10).every((mark) => mark.kind === "bar" && mark.count === 2)).toBe(true);
    expect(layout.marks.slice(10).every((mark) => mark.kind === "tick")).toBe(true);
    expect(layout.marks[0]!.height).toBeCloseTo(10.2, 4);
    expect(layout.marks).toHaveLength(14);
    expect(occupiedHeight(layout)).toBeCloseTo(240, 4);
  });

  it("distributes remaining height proportionally to bar message counts and keeps the newest ticks", () => {
    const messages: UserMessage[] = [];
    const counts = [80, 120, 90];
    counts.forEach((count, day) => {
      for (let index = 0; index < count; index += 1) {
        messages.push(message(`d${day}-${index}`, at(2026, 12, 1 + day, 8, index % 60)));
      }
    });
    const layout = layoutConversationLine(messages, 800);
    expect(layout.level).toBe("day");
    const bars = layout.marks.filter((mark) => mark.kind === "bar");
    const ticks = layout.marks.filter((mark) => mark.kind === "tick");
    expect(bars.map((bar) => [bar.start, bar.end, bar.count])).toEqual([
      [0, 80, 80],
      [80, 200, 120],
      [200, 247, 47],
    ]);
    expect(ticks).toHaveLength(43);
    expect(layout.marks.at(-1)).toMatchObject({ kind: "tick", start: 289, end: 290 });
    // 圆角矩形的剩余高度按组内消息数线性分配：height / count 对所有圆角矩形相同。
    const factor = bars[0]!.height / bars[0]!.count;
    for (const bar of bars) expect(bar.height / bar.count).toBeCloseTo(factor, 6);
    expect(occupiedHeight(layout)).toBeCloseTo(600, 4);
    expect(conversationLineOutlineRange(layout, 1)).toEqual({ start: 80, end: 200 });
  });

  it("keeps a sparse middle day and the newest messages as ticks, scoping hovered tick runs", () => {
    const messages: UserMessage[] = [];
    const counts = [100, 10, 100];
    counts.forEach((count, day) => {
      for (let index = 0; index < count; index += 1) {
        messages.push(message(`d${day}-${index}`, at(2026, 12, 1 + day, 8, index % 60)));
      }
    });
    const layout = layoutConversationLine(messages, 800);
    expect(layout.level).toBe("day");
    expect(layout.marks[0]).toMatchObject({ kind: "bar", start: 0, end: 100 });
    expect(layout.marks[1]).toMatchObject({ kind: "tick", start: 100, end: 101 });
    const lastBar = layout.marks.find((mark) => mark.kind === "bar" && mark.start === 110);
    expect(lastBar).toMatchObject({ kind: "bar", start: 110, end: 173, count: 63 });
    expect(lastBar!.height).toBeGreaterThanOrEqual(RAIL_MIN_BAR_HEIGHT - 0.01);
    expect(layout.marks.at(-1)).toMatchObject({ kind: "tick", start: 209, end: 210 });
    expect(layout.marks.filter((mark) => mark.kind === "tick")).toHaveLength(47);
    expect(conversationLineOutlineRange(layout, 0)).toEqual({ start: 0, end: 100 });
    expect(conversationLineOutlineRange(layout, 3)).toEqual({ start: 100, end: 110 });
    expect(conversationLineOutlineRange(layout, layout.marks.length - 1)).toEqual({
      start: 173,
      end: 210,
    });
    expect(occupiedHeight(layout)).toBeCloseTo(600, 4);
  });

  it("keeps the whole newest day as ticks instead of collapsing recent days into bars", () => {
    // 复刻真实大历史会话（165 条用户消息）在 650px 轨道下的分布：最后一天 12/30 的 23 条全部保留为短横线，
    // 旧布局会把 12/29、12/30 压成圆角矩形，当前消息也落在白色块里。
    const days: [number, number][] = [
      [18, 3],
      [19, 28],
      [20, 59],
      [21, 8],
      [23, 8],
      [24, 3],
      [25, 2],
      [28, 3],
      [29, 28],
      [30, 23],
    ];
    const messages: UserMessage[] = [];
    for (const [day, count] of days) {
      for (let index = 0; index < count; index += 1) {
        messages.push(message(`d${day}-${index}`, at(2026, 12, day, 9, index)));
      }
    }
    const latestDayStart = messages.length - days.at(-1)![1];
    const layout = layoutConversationLine(messages, 650); // displayHeight 487.5
    expect(layout.level).toBe("week");
    const bars = layout.marks.filter((mark) => mark.kind === "bar");
    expect(bars).toHaveLength(3);
    // 所有圆角矩形都在最新一天之前结束，12/30 的 23 条消息全是短横线。
    expect(bars.every((bar) => bar.end <= latestDayStart)).toBe(true);
    expect(layout.marks.at(-1)).toMatchObject({ kind: "tick", start: 164, end: 165 });
    expect(layout.marks.slice(-23).every((mark) => mark.kind === "tick")).toBe(true);
    expect(bars.every((bar) => bar.height >= RAIL_MIN_BAR_HEIGHT - 0.01)).toBe(true);
    expect(occupiedHeight(layout)).toBeCloseTo(487.5, 4);
  });

  it("falls back to all ticks when no group layout is legal", () => {
    const messages = Array.from({ length: 12 }, (_, index) => message(`m${index}`, null));
    const layout = layoutConversationLine(messages, 160); // displayHeight 120 < 134（全短横线所需高度）
    expect(layout.level).toBe("none");
    expect(layout.marks).toHaveLength(12);
    expect(layout.marks.every((mark) => mark.kind === "tick")).toBe(true);
    expect(conversationLineOutlineRange(layout, 5)).toEqual({ start: 0, end: 12 });
  });

  it("never emits a bar shorter than 5x the visible tick line or overflows the display range", () => {
    const messages: UserMessage[] = [];
    for (let day = 1; day <= 40; day += 1) {
      for (let turn = 0; turn < 3; turn += 1) {
        messages.push(message(`m-${day}-${turn}`, at(2026, 10, day, 9 + turn)));
      }
    }
    for (const railHeight of [400, 500, 600, 700, 800, 900, 1000]) {
      const layout = layoutConversationLine(messages, railHeight);
      const bars = layout.marks.filter((mark) => mark.kind === "bar");
      expect(bars.every((bar) => bar.height >= RAIL_MIN_BAR_HEIGHT - 0.01)).toBe(true);
      expect(occupiedHeight(layout)).toBeLessThanOrEqual(layout.displayHeight + 0.01);
      if (bars.length > 0) expect(occupiedHeight(layout)).toBeCloseTo(layout.displayHeight, 3);
      let cursor = 0;
      for (const mark of layout.marks) {
        expect(mark.start).toBe(cursor);
        expect(mark.end).toBeGreaterThan(mark.start);
        cursor = mark.end;
      }
      expect(cursor).toBe(messages.length);
    }
  });

  it("maps pointer position to the hovered message inside ticks and rounded blocks", () => {
    const tick = {
      key: "t",
      kind: "tick" as const,
      start: 7,
      end: 8,
      count: 1,
      at: null,
      endAt: null,
      height: RAIL_TICK_LINE_HEIGHT,
    };
    const bar = {
      key: "b",
      kind: "bar" as const,
      start: 10,
      end: 15,
      count: 5,
      at: null,
      endAt: null,
      height: 50,
    };
    expect(conversationLineMarkMessageAt(tick, 0.5)).toBe(7);
    expect(conversationLineMarkMessageAt(bar, 0)).toBe(10);
    expect(conversationLineMarkMessageAt(bar, 0.39)).toBe(11);
    expect(conversationLineMarkMessageAt(bar, 0.99)).toBe(14);
    expect(conversationLineMarkMessageAt(bar, 2)).toBe(14);
    expect(conversationLineMarkMessageAt(bar, Number.NaN)).toBe(10);
  });

  it("places short outlines near the pointer and clamps them inside the host panel", () => {
    const base = {
      hostHeight: 800,
      edge: 16,
      contentHeight: 300,
      rowTop: 100,
      rowHeight: 28,
      borderTop: 1,
      borderBottom: 1,
      paddingTop: 4,
      paddingBottom: 4,
    };
    // 行中心在大纲内 115px；鼠标相对主机 y=400 → top=285，行中心正好对齐鼠标。
    expect(conversationLineOutlineLayout({ ...base, pointerRelativeY: 400 })).toEqual({
      top: 285,
      maxHeight: 768,
      scrollTop: 0,
    });
    // 鼠标靠上：夹在上边距 16。
    expect(conversationLineOutlineLayout({ ...base, pointerRelativeY: 60 }).top).toBe(16);
    // 鼠标靠下：面板底边停在 host 下边距上方（800-16-300=484）。
    expect(conversationLineOutlineLayout({ ...base, pointerRelativeY: 700 }).top).toBe(484);
  });

  it("expands long outlines toward the side with content while keeping the row at the pointer", () => {
    const base = {
      hostHeight: 800,
      edge: 16,
      contentHeight: 1130,
      rowHeight: 28,
      borderTop: 1,
      borderBottom: 1,
      paddingTop: 4,
      paddingBottom: 4,
    };
    // 内容第一行、指针 y=219：内容顶对齐，面板从高亮行位置 200 向下展开到 784（高 584）。
    expect(conversationLineOutlineLayout({ ...base, pointerRelativeY: 219, rowTop: 4 })).toEqual({
      top: 200,
      maxHeight: 584,
      scrollTop: 0,
    });
    // 指针靠上但高亮行在中间：不缩小成对称短面板；面板上沿贴 host 上边距、内部滚动把高亮行对到指针，
    // 下方一直保留到 691（高 675，能看到二十多行），而不是只显示鼠标上方那几行。
    const upperMid = conversationLineOutlineLayout({ ...base, pointerRelativeY: 140, rowTop: 564 });
    expect(upperMid).toEqual({ top: 16, maxHeight: 675, scrollTop: 455 });
    expect(1 + 564 + 14 - upperMid.scrollTop + upperMid.top).toBe(140);
    expect(upperMid.top + upperMid.maxHeight).toBe(691);
    // 指针居中、上下都滚得动：面板占满可用高度，高亮行仍精确贴住指针。
    const mid = conversationLineOutlineLayout({ ...base, pointerRelativeY: 467, rowTop: 564 });
    expect(mid).toEqual({ top: 16, maxHeight: 768, scrollTop: 128 });
    expect(1 + 564 + 14 - mid.scrollTop + mid.top).toBe(467);
    // 内容最后一行、指针 687：面板底边停在高亮行 + 尾部（706），向上展开到上边距（高 690）。
    const bottomRowTop = 4 + 39 * 28;
    const bottom = conversationLineOutlineLayout({
      ...base,
      pointerRelativeY: 687,
      rowTop: bottomRowTop,
    });
    expect(bottom).toEqual({ top: 16, maxHeight: 690, scrollTop: 440 });
    expect(1 + bottomRowTop + 14 - bottom.scrollTop + bottom.top).toBe(687);
    // 第二行、指针 y=219：面板仍向下展开成 612 高的长列表（不缩成 3 行）；上一行可见、高亮行贴住指针。
    const secondRowTop = 4 + 28;
    const second = conversationLineOutlineLayout({ ...base, pointerRelativeY: 219, rowTop: secondRowTop });
    expect(second).toEqual({ top: 172, maxHeight: 612, scrollTop: 0 });
    expect(1 + secondRowTop + 14 - second.scrollTop + second.top).toBe(219);
    expect(second.top + second.maxHeight).toBe(784);
    expect(1 + 4 + 14 - second.scrollTop + second.top).toBe(191); // 第一行在上方仍可见
    // 指针靠上（y=140）悬停第二行：面板 top=93 向下展开到 784（高 691，约 24 行），第一行仍在面板内。
    const topSecond = conversationLineOutlineLayout({ ...base, pointerRelativeY: 140, rowTop: secondRowTop });
    expect(topSecond).toEqual({ top: 93, maxHeight: 691, scrollTop: 0 });
    expect(1 + secondRowTop + 14 - topSecond.scrollTop + topSecond.top).toBe(140);
    expect(1 + 4 + 14 - topSecond.scrollTop + topSecond.top).toBe(112);
    expect(topSecond.maxHeight).toBeGreaterThanOrEqual(3 * 28);
    // 倒数第二行、指针 687：面板底边 734，最后一行（中心 715）仍留在面板内，向上展开 718 高。
    const penultimateRowTop = 4 + 38 * 28;
    const penultimate = conversationLineOutlineLayout({
      ...base,
      pointerRelativeY: 687,
      rowTop: penultimateRowTop,
    });
    expect(penultimate).toEqual({ top: 16, maxHeight: 718, scrollTop: 412 });
    expect(1 + penultimateRowTop + 14 - penultimate.scrollTop + penultimate.top).toBe(687);
    expect(penultimate.top + penultimate.maxHeight).toBe(734);
    const lastRowCenter = 1 + bottomRowTop + 14 - penultimate.scrollTop + penultimate.top;
    expect(lastRowCenter).toBe(715);
    expect(lastRowCenter).toBeLessThan(penultimate.top + penultimate.maxHeight);
  });

  it("recomputes immediately as new messages arrive", () => {
    const messages: UserMessage[] = [];
    for (let index = 0; index < 51; index += 1) {
      messages.push(message(`m${index}`, at(2026, 12, 27, 9, index)));
    }
    const before = layoutConversationLine(messages, 800);
    expect(before.level).toBe("day");
    expect(before.marks).toHaveLength(50);
    expect(before.marks[0]).toMatchObject({ kind: "bar", start: 0, end: 2, count: 2 });
    expect(before.marks.at(-1)).toMatchObject({ kind: "tick", start: 50, end: 51 });
    expect(before.marks[0]!.height).toBeCloseTo(12, 4);

    const next = [...messages, message("new-day", at(2026, 12, 28, 9))];
    const after = layoutConversationLine(next, 800);
    expect(after.level).toBe("day");
    expect(after.marks).toHaveLength(50);
    expect(after.marks[0]).toMatchObject({ kind: "bar", start: 0, end: 3, count: 3 });
    expect(after.marks.at(-1)).toMatchObject({ kind: "tick", start: 51, end: 52 });
    expect(after.marks[0]!.height).toBeCloseTo(12, 4);
    expect(occupiedHeight(after)).toBeCloseTo(600, 4);
  });
});
