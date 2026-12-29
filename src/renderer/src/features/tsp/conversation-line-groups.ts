// 对话线（ConversationLine）的用户消息刻度布局：纯函数，不依赖 React / DOM，可直接单测。
//
// 规则（owner request，2026-12-27，2026-12-28 统一间距）：
// - 合法显示高度 H' = 轨道高度 H 的 75%，上下各留 12.5% H 的空白并居中。
// - 所有相邻刻度之间的间距必须完全一致：短横线本体高 2px，任意两块之间固定留 10px 间距（短横线槽位等效 12px）。
//   先按全部短横线预估：n * 2 + (n - 1) * 10 <= H' 就直接全部画短横线（不分任何组）。
// - 溢出后把最旧的历史按本地日历（天 → 周 → 月）压成圆角矩形，最近的消息尽量保留为短横线：
//     * 从 H' 里扣掉所有短横线本体高度和所有相邻块之间的统一间距（无论是短横线还是圆角矩形），
//       剩下的高度按组内消息数线性分给圆角矩形；
//     * 圆角矩形高度不足短横线粗细（2px）的 5 倍（10px）就是非法布局，必须继续压缩或换更粗的时间单位；
//     * 允许把最后一个可合并周期切成“更旧的一段圆角矩形 + 末尾一段短横线”，
//       最近的消息（包括当前所在日 / 周）不会被整段吞进圆角矩形；
//     * 只要存在让最新消息保持为短横线的合法布局，就不选把最新消息压进圆角矩形的布局。
// - 在满足上一条的合法布局里优先显示数量最多（短横线 + 圆角矩形块数最多），其次保留更多独立短横线、
//   更多尾部短横线，再次优先压缩更旧的历史；同分时天优先于周、周优先于月。
// - 短横线/圆角矩形在时间顺序上排布；悬停某块只看它自己的消息，悬停短横线只看它所在的连续短横线区间
//   （没有任何圆角矩形时整个 timeline 都是连续的，所以显示全部消息）。
import type { UserMessage } from "../../../../shared/tsp/user-messages.ts";

export type ConversationLineLevel = "none" | "day" | "week" | "month";
type Period = "day" | "week" | "month";
type PeriodLevel = Exclude<ConversationLineLevel, "none">;

export interface ConversationLineMark {
  key: string;
  kind: "tick" | "bar";
  /** 第一条消息在 messages 里的下标（含）。 */
  start: number;
  /** 最后一条消息下标 + 1（不含）。 */
  end: number;
  count: number;
  /** 组内第一条消息的时间（没有时间为 null）。 */
  at: number | null;
  /** 组内最后一条消息的时间。 */
  endAt: number | null;
  /** 这块在轨道里占的高度（px）：短横线是 12px 槽位，圆角矩形是分到的矩形高度。 */
  height: number;
}

export interface ConversationLineLayout {
  level: ConversationLineLevel;
  marks: readonly ConversationLineMark[];
  /** 合法显示高度 H'（轨道高度的 75%）；轨道上下各留 12.5%。 */
  displayHeight: number;
}

/** 短横线本体的可见高度（2px）；圆角矩形和短横线共用一个统一间距。 */
export const RAIL_TICK_LINE_HEIGHT = 2;
/** 任意两块（短横线 / 圆角矩形）之间的统一间距（px）；轨道用 flex gap 严格按这个值渲染。 */
export const RAIL_TICK_GAP = 10;
/** 一条短横线加一个统一间距的等效槽位（12px；用于全短横线时的总量预估）。 */
export const RAIL_TICK_HEIGHT = RAIL_TICK_LINE_HEIGHT + RAIL_TICK_GAP;
/** 合法显示区域占轨道高度的比例（上下各留 12.5%）。 */
export const RAIL_DISPLAY_RATIO = 0.75;
/** 圆角矩形本体高度至少是短横线粗细的 5 倍。 */
export const RAIL_MIN_BAR_HEIGHT = RAIL_TICK_LINE_HEIGHT * 5;
const EPS = 0.01;

interface PeriodGroup {
  key: string;
  start: number;
  end: number;
  count: number;
  at: number | null;
  endAt: number | null;
  bucket: string | null;
}

interface LayoutStats {
  ticks: number;
  compressed: number;
  remaining: number;
  /** 每压缩进一个圆角矩形的消息分到的高度（px）。 */
  factor: number;
}

function validTime(at: number | null | undefined): at is number {
  return typeof at === "number" && Number.isFinite(at);
}

export function conversationLineDisplayHeight(railHeight: number): number {
  return Number.isFinite(railHeight) && railHeight > 0 ? railHeight * RAIL_DISPLAY_RATIO : 0;
}

/** 本地日历的周期 key。周从周一开始，跨年按本地日期算。 */
function periodKey(at: number, period: Period): string {
  const date = new Date(at);
  const year = date.getFullYear();
  const month = date.getMonth();
  const day = date.getDate();
  if (period === "month") return `${year}-${month}`;
  if (period === "day") return `${year}-${month}-${day}`;
  const mondayOffset = (date.getDay() + 6) % 7;
  const monday = new Date(year, month, day - mondayOffset);
  return `${monday.getFullYear()}-${monday.getMonth()}-${monday.getDate()}`;
}

function groupPeriods(messages: readonly UserMessage[], period: Period): PeriodGroup[] {
  const groups: PeriodGroup[] = [];
  for (let index = 0; index < messages.length; index += 1) {
    const at = messages[index]!.at;
    const hasTime = validTime(at);
    const bucket = hasTime ? periodKey(at, period) : null;
    const last = groups.at(-1);
    // 只有相邻且有同一本地日历周期的消息才合并；时间缺失（或乱序）的消息各自成组。
    if (last !== undefined && bucket !== null && last.bucket === bucket) {
      last.end = index + 1;
      last.count += 1;
      last.endAt = at;
      continue;
    }
    groups.push({
      key: bucket === null ? `single:${index}` : `${period}:${bucket}:${index}`,
      start: index,
      end: index + 1,
      count: 1,
      at: hasTime ? at : null,
      endAt: hasTime ? at : null,
      bucket,
    });
  }
  return groups;
}

function tickMark(message: UserMessage, index: number): ConversationLineMark {
  const at = validTime(message.at) ? message.at : null;
  return {
    key: message.id,
    kind: "tick",
    start: index,
    end: index + 1,
    count: 1,
    at,
    endAt: at,
    height: RAIL_TICK_LINE_HEIGHT,
  };
}

function ungrouped(messages: readonly UserMessage[], displayHeight: number): ConversationLineLayout {
  return {
    level: "none",
    marks: messages.map(tickMark),
    displayHeight,
  };
}

/**
 * 选中的圆角矩形能分到的高度：所有块（含短横线）之间都留 RAIL_TICK_GAP，
 * 扣掉短横线本体和所有统一间距后，余下的按组内消息数分配。
 * `remaining <= 0` 时返回 null（短横线和间距已经超过合法高度）。
 */
function statsFor(
  bars: readonly PeriodGroup[],
  messageCount: number,
  displayHeight: number,
): LayoutStats | null {
  if (bars.length === 0) return null;
  let compressed = 0;
  for (const bar of bars) compressed += bar.count;
  const ticks = messageCount - compressed;
  const markCount = ticks + bars.length;
  const gaps = Math.max(0, markCount - 1) * RAIL_TICK_GAP;
  const remaining = displayHeight - ticks * RAIL_TICK_LINE_HEIGHT - gaps;
  if (remaining <= EPS) return null;
  return { ticks, compressed, remaining, factor: remaining / compressed };
}

function isLegal(bars: readonly PeriodGroup[], stats: LayoutStats | null): stats is LayoutStats {
  if (stats === null || bars.length === 0) return false;
  for (const bar of bars) {
    if (bar.count * stats.factor < RAIL_MIN_BAR_HEIGHT - EPS) return false;
  }
  return true;
}

/**
 * 把高度不够 10px 的圆角矩形退回成短横线再重新分配；退回会让剩余高度更少，所以可能连锁退化。
 * 返回空数组表示这个前缀没有任何合法的圆角矩形组合。
 */
function settleSelection(
  candidates: readonly PeriodGroup[],
  messageCount: number,
  displayHeight: number,
): PeriodGroup[] {
  let bars = [...candidates];
  while (bars.length > 0) {
    const stats = statsFor(bars, messageCount, displayHeight);
    if (stats === null) return [];
    const legal = bars.filter((bar) => bar.count * stats.factor >= RAIL_MIN_BAR_HEIGHT - EPS);
    if (legal.length === bars.length) return bars;
    if (legal.length === 0) return [];
    bars = legal;
  }
  return [];
}

/**
 * 局部去掉一块圆角矩形（把它的消息退回成短横线）会让可见块数变多；从最新往最旧尝试，
 * 只要剩下的组合仍全部合法就去掉，既保留尽量多独立短横线，也优先压最旧历史。
 */
function improveSelection(
  bars: readonly PeriodGroup[],
  messageCount: number,
  displayHeight: number,
): PeriodGroup[] {
  let selected = [...bars];
  for (let index = selected.length - 1; index >= 0; index -= 1) {
    const candidate = selected.filter((_, at) => at !== index);
    if (isLegal(candidate, statsFor(candidate, messageCount, displayHeight))) {
      selected = candidate;
    }
  }
  return selected;
}

function compareSelected(
  a: readonly PeriodGroup[],
  b: readonly PeriodGroup[],
): number {
  const length = Math.min(a.length, b.length);
  for (let index = 0; index < length; index += 1) {
    const diff = a[index]!.start - b[index]!.start;
    if (diff !== 0) return diff;
  }
  return a.length - b.length;
}

function buildLayout(
  level: PeriodLevel,
  messages: readonly UserMessage[],
  periods: readonly PeriodGroup[],
  bars: readonly PeriodGroup[],
  displayHeight: number,
): ConversationLineLayout | null {
  const stats = statsFor(bars, messages.length, displayHeight);
  if (!isLegal(bars, stats)) return null;
  const barByStart = new Map(bars.map((bar) => [bar.start, bar]));
  const marks: ConversationLineMark[] = [];
  for (const period of periods) {
    const bar = barByStart.get(period.start);
    if (bar !== undefined) {
      marks.push({
        key: bar.key,
        kind: "bar",
        start: bar.start,
        end: bar.end,
        count: bar.count,
        at: bar.at,
        endAt: bar.endAt,
        height: bar.count * stats.factor,
      });
      continue;
    }
    for (let index = period.start; index < period.end; index += 1) {
      marks.push(tickMark(messages[index]!, index));
    }
  }
  // 切分最后一个周期时，periods 只覆盖到切割点，之后的保留消息全部按短横线排。
  const covered = periods.at(-1)?.end ?? 0;
  for (let index = covered; index < messages.length; index += 1) {
    marks.push(tickMark(messages[index]!, index));
  }
  return { level, marks, displayHeight };
 }
 
 interface Candidate {
   level: PeriodLevel;
   periods: PeriodGroup[];
   bars: PeriodGroup[];
   ticks: number;
   marks: number;
   /** 最后一块圆角矩形之后留下的短横线条数；> 0 表示最新消息没有被压进圆角矩形。 */
   trailing: number;
 }
 
 function better(a: Candidate, b: Candidate | null): boolean {
   if (b === null) return true;
   // 最新消息尽量留在短横线里：只要有一种合法布局不吞掉最新消息，就不选吞掉最新消息的布局。
   const aKeepsLatest = a.trailing > 0;
   const bKeepsLatest = b.trailing > 0;
   if (aKeepsLatest !== bKeepsLatest) return aKeepsLatest;
   if (a.marks !== b.marks) return a.marks > b.marks;
   if (a.ticks !== b.ticks) return a.ticks > b.ticks;
   if (a.trailing !== b.trailing) return a.trailing > b.trailing;
   const order = compareSelected(a.bars, b.bars);
   if (order !== 0) return order < 0;
   return false;
 }
 
 function collectPeriods(
  level: PeriodLevel,
  periods: readonly PeriodGroup[],
  messages: readonly UserMessage[],
  displayHeight: number,
  out: Candidate[],
): void {
  const count = messages.length;
  // 单条消息的周期压成圆角矩形没有意义（永远保留成短横线）。
  const eligible = periods.filter((period) => period.count >= 2);
  for (let take = 1; take <= eligible.length; take += 1) {
    let bars = settleSelection(eligible.slice(0, take), count, displayHeight);
    if (bars.length === 0) continue;
    bars = improveSelection(bars, count, displayHeight);
    const stats = statsFor(bars, count, displayHeight);
    if (!isLegal(bars, stats)) continue;
    out.push({
      level,
      periods: [...periods],
      bars,
      ticks: stats.ticks,
      marks: stats.ticks + bars.length,
      trailing: count - bars.at(-1)!.end,
    });
  }
}

/** 某一时间层级下的所有合法布局（完整周期 + 把最后一个可压缩周期切开保留尾部短横线）。 */
function levelCandidates(
  level: PeriodLevel,
  messages: readonly UserMessage[],
  displayHeight: number,
): Candidate[] {
  const out: Candidate[] = [];
  const periods = groupPeriods(messages, level);
  collectPeriods(level, periods, messages, displayHeight, out);
  // 把最后一个可压缩周期切成“较旧的一段圆角矩形 + 末尾短横线”：count >= 3 才切，
  // 切出来的较旧段至少 2 条才值得压成圆角矩形，末尾至少留 1 条短横线。
  let lastSplittable = -1;
  for (let index = periods.length - 1; index >= 0; index -= 1) {
    if (periods[index]!.count >= 3) {
      lastSplittable = index;
      break;
    }
  }
  if (lastSplittable >= 0) {
    const period = periods[lastSplittable]!;
    for (let cut = period.start + 2; cut < period.end; cut += 1) {
      const tail = messages[cut - 1]?.at;
      const partial: PeriodGroup = {
        ...period,
        key: `${period.key}:cut:${cut}`,
        end: cut,
        count: cut - period.start,
        endAt: validTime(tail) ? tail : period.at,
      };
      const splitPeriods = [...periods.slice(0, lastSplittable), partial];
      collectPeriods(level, splitPeriods, messages, displayHeight, out);
    }
  }
  return out;
}

function bestMatching(
  candidates: readonly (readonly Candidate[])[],
  accept: (candidate: Candidate) => boolean,
): Candidate | null {
  // 天 → 周 → 月：保留同等条件时优先使用更细的本地日历分组，避免为了多留几条短横线
  // 把整段旧历史合并成一个巨大的月块。
  for (const level of candidates) {
    let best: Candidate | null = null;
    for (const candidate of level) {
      if (!accept(candidate)) continue;
      if (better(candidate, best)) best = candidate;
    }
    if (best !== null) return best;
  }
  return null;
}
 
/** 当前轨道高度下应该画哪些刻度 / 圆角矩形；`railHeight` 是完整轨道高度 H。 */
export function layoutConversationLine(
  messages: readonly UserMessage[],
  railHeight: number,
): ConversationLineLayout {
  const displayHeight = conversationLineDisplayHeight(railHeight);
  const count = messages.length;
  if (count < 2 || displayHeight <= 0) return ungrouped(messages, displayHeight);
  // 第一步：全部短横线的预估高度（2px 本体 + 统一 10px 间距）；不溢出就全部用短横线。
  if (count * RAIL_TICK_LINE_HEIGHT + (count - 1) * RAIL_TICK_GAP <= displayHeight + EPS) {
    return ungrouped(messages, displayHeight);
  }
 
  const byLevel = (["day", "week", "month"] as const).map((level) =>
    levelCandidates(level, messages, displayHeight),
  );
  const days = groupPeriods(messages, "day");
  const latestDayStart = days.at(-1)?.start ?? count - 1;
  const latestDayCount = count - latestDayStart;
  // 1) 尽量让最新一天完整保留为短横线（最后一个圆角矩形在最晚一天之前结束）；
  // 2) 做不到时至少保证当前最新消息是短横线；
  // 3) 都做不到才退回旧的“块数优先”布局。
  let best =
    bestMatching(byLevel, (candidate) => candidate.trailing >= latestDayCount) ??
    bestMatching(byLevel, (candidate) => candidate.trailing > 0);
  if (best === null) {
    for (const level of byLevel) {
      for (const candidate of level) {
        if (better(candidate, best)) best = candidate;
      }
    }
  }
 
  if (best === null) return ungrouped(messages, displayHeight);
  return (
    buildLayout(best.level, messages, best.periods, best.bars, displayHeight) ??
    ungrouped(messages, displayHeight)
  );
}

/** 鼠标落在某一块上的纵向比例（0..1）对应的消息下标；短横线永远是它自己，圆角矩形按比例分。 */
export function conversationLineMarkMessageAt(mark: ConversationLineMark, ratio: number): number {
  if (mark.kind === "tick") return mark.start;
  const clamped = Math.min(1, Math.max(0, Number.isFinite(ratio) ? ratio : 0));
  return mark.start + Math.min(mark.count - 1, Math.floor(clamped * mark.count));
}

export interface ConversationLineOutlineLayout {
  /** 大纲顶边相对主区面板的 top（px）。 */
  top: number;
  /** 大纲 border-box 的最大高度（px），已夹在面板上下留白内。 */
  maxHeight: number;
  /** 内部滚动位置，让高亮消息行贴近鼠标。 */
  scrollTop: number;
}

/**
 * 悬停 / 聚焦刻度时大纲的位置（owner request，2026-12-28）：
 * - 内容能完整放进面板（短列表）：面板整体高度不变，上下移动到高亮行对齐鼠标，靠边时夹在 [edge, hostHeight - edge]；
 * - 内容比面板高（长列表）：面板尽量占满可用高度、把高亮行对齐鼠标（不偏离指针），但优先向「还有内容」的一侧展开：
 *   · 指针在中间且上下都滚得动：面板占满 [edge, hostHeight - edge]，内部滚动让高亮行落在鼠标处；
 *   · 高亮行靠近内容开头（再往上滚不动）/ 指针靠上：内容顶部对齐，面板上边移到高亮行贴住鼠标的位置，并把面板
 *     一直向下延伸到 host 下边距，鼠标下面能看到尽可能多的消息；上方不够时只夹回 edge（高亮行最多偏一两行）；
 *   · 高亮行靠近内容结尾（再往下滚不动）/ 指针靠下：对称地，内容底部对齐，面板从 host 上边距一直向上占到
 *     高亮行贴住鼠标的位置，鼠标上面能看到尽可能多的消息。
 * 这样靠上时不会因为「上下对称」把下方面板压成只有两三个行；高亮行也始终尽量贴住鼠标。
 */
export function conversationLineOutlineLayout(input: {
 hostHeight: number;
 /** 鼠标 / 聚焦刻度相对主区面板顶边的纵坐标。 */
 pointerRelativeY: number;
 edge: number;
 /** 大纲完整内容高度（scrollHeight + 上下边框）。 */
 contentHeight: number;
 rowTop: number;
 rowHeight: number;
 borderTop: number;
 borderBottom: number;
 paddingTop: number;
 paddingBottom: number;
}): ConversationLineOutlineLayout {
 const { hostHeight, pointerRelativeY, edge, contentHeight, rowTop, rowHeight } = input;
 const { borderTop, borderBottom, paddingTop, paddingBottom } = input;
 const maxAvailable = Math.max(rowHeight, hostHeight - 2 * edge);
 const pointer = Math.max(edge, Math.min(hostHeight - edge, pointerRelativeY));
 const rowCenter = borderTop + rowTop + rowHeight / 2;
 if (contentHeight <= maxAvailable + 0.5) {
 const desiredTop = pointer - rowCenter;
 const maxTop = hostHeight - edge - contentHeight;
 const top = maxTop < edge ? edge : Math.max(edge, Math.min(desiredTop, maxTop));
 return { top, maxHeight: maxAvailable, scrollTop: 0 };
 }
 const boxChrome = borderTop + borderBottom + paddingTop + paddingBottom;
 const minHeight = Math.min(contentHeight, rowHeight + boxChrome);
 // 先按「占满可用高度」尝试滚动内容，把高亮行对到鼠标。
 const fullMaxScroll = Math.max(0, contentHeight - maxAvailable);
 const desiredScroll = edge + rowCenter - pointer;
 if (desiredScroll >= 0 && desiredScroll <= fullMaxScroll + 0.5) {
 return {
 top: edge,
 maxHeight: maxAvailable,
 scrollTop: Math.min(fullMaxScroll, Math.max(0, desiredScroll)),
 };
 }
 if (desiredScroll < 0) {
 // 内容开头（或指针靠上）：scrollTop 已经被夹在 0，再把面板上边移到高亮行贴住鼠标的位置，
 // 面板向下一直延伸到 host 下边距；只有 pointer - rowCenter < edge 时才夹在 edge（高亮行贴面板上沿）。
 const top = Math.max(edge, Math.min(pointer - rowCenter, hostHeight - edge - minHeight));
 const height = Math.max(minHeight, Math.min(contentHeight, hostHeight - edge - top));
 return { top, maxHeight: height, scrollTop: 0 };
 }
 // 内容结尾（或指针靠下）：内容底对齐（滚动到底），把面板下边移到高亮行贴住鼠标的位置，
 // 面板从 host 上边距向下延伸到该下边（内容多长就向上显示多少行）；贴到 host 下边距时夹回。
 const tail = contentHeight - rowCenter;
 const bottom = Math.min(hostHeight - edge, Math.max(edge + minHeight, pointer + tail));
 const height = Math.max(minHeight, Math.min(contentHeight, bottom - edge));
 const top = Math.max(edge, bottom - height);
 return { top, maxHeight: height, scrollTop: Math.max(0, contentHeight - height) };
}

/**
 * 悬停 / 聚焦某一块时大纲显示哪些消息：
 * - 圆角矩形：只显示它自己包含的消息；
 * - 短横线：显示它所在的连续短横线区间；如果完全没有圆角矩形，整个 timeline 连续，显示全部消息。
 */
export function conversationLineOutlineRange(
  layout: ConversationLineLayout,
  markIndex: number,
): { start: number; end: number } {
  const mark = layout.marks[markIndex];
  const total = layout.marks.at(-1)?.end ?? 0;
  if (mark === undefined) return { start: 0, end: total };
  if (mark.kind === "bar") return { start: mark.start, end: mark.end };
  if (!layout.marks.some((candidate) => candidate.kind === "bar")) {
    return { start: 0, end: total };
  }
  let first = markIndex;
  while (first > 0 && layout.marks[first - 1]!.kind === "tick") first -= 1;
  let last = markIndex;
  while (last + 1 < layout.marks.length && layout.marks[last + 1]!.kind === "tick") last += 1;
  return { start: layout.marks[first]!.start, end: layout.marks[last]!.end };
}
