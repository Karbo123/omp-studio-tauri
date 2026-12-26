// 对话线（ConversationLine）在消息过密时的按时间缩并：纯函数，不依赖 React / DOM，可直接单测。
//
// 四个层级（owner request，2026-12-26）：
//   none  → 每条用户消息一条短横线（原行为）
//   day   → 同一天的消息合并成一个圆角矩形
//   week  → 同一周（周一为一周开始）的消息合并成一个圆角矩形
//   month → 同一个月的消息合并成一个圆角矩形
// 触发：每条消息平均分到的高度（不变式：短横线自然高度 12px，可被压到更小）小于阈值 8px 时进入缩并模式。
// 层级选择：先试按天；把圆角矩形放进轨道（组数 <= floor(高度 / 8)）就停在这一级，否则依次尝试按周、按月；
// 月也放不下时仍用最粗的月级，由形状退化继续兜底。
// 高度与形状：每组按消息数占轨道高度（CSS flex-grow），组间留 2px；组高度不足 6px 时退化成原来的短横线。
// 时间按本地日历切分（和 omp 的 omp.user.time 标题一致）；没有时间的消息单独成组，不参与合并。
import type { UserMessage } from "../../../../shared/tsp/user-messages.ts";

export type ConversationLineLevel = "none" | "day" | "week" | "month";
export type ConversationLineShape = "tick" | "bar" | "line";
type Period = "day" | "week" | "month";

export interface ConversationLineMark {
  key: string;
  /** 第一条消息在 messages 里的下标（含）。 */
  start: number;
  /** 最后一条消息下标 + 1（不含）。 */
  end: number;
  count: number;
  /** 组内第一条消息的时间（没有时间为 null）。 */
  at: number | null;
  /** 组内最后一条消息的时间。 */
  endAt: number | null;
  shape: ConversationLineShape;
}

export interface ConversationLineLayout {
  level: ConversationLineLevel;
  marks: readonly ConversationLineMark[];
}

/** 与 tsp.css 的 `.tsp-convline-tick` / 缩并块间距 / 圆角矩形最小高度对齐。 */
export const RAIL_TICK_HEIGHT = 12;
export const RAIL_MERGE_THRESHOLD = 8;
export const RAIL_GROUP_GAP = 2;
export const RAIL_BAR_MIN_HEIGHT = 6;

function validTime(at: number | null | undefined): at is number {
  return typeof at === "number" && Number.isFinite(at);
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

function groupByPeriod(messages: readonly UserMessage[], period: Period): ConversationLineMark[] {
  const groups: (ConversationLineMark & { bucket: string | null })[] = [];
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
      shape: "line",
      bucket,
    });
  }
  return groups.map(({ bucket: _bucket, ...mark }) => mark);
}

function ungrouped(messages: readonly UserMessage[]): ConversationLineLayout {
  return {
    level: "none",
    marks: messages.map((message, index) => ({
      key: message.id,
      start: index,
      end: index + 1,
      count: 1,
      at: validTime(message.at) ? message.at : null,
      endAt: validTime(message.at) ? message.at : null,
      shape: "tick",
    })),
  };
}

/** 当前轨道高度下应该画哪一种刻度，以及每个合并块覆盖哪些消息、是什么形状。 */
export function layoutConversationLine(
  messages: readonly UserMessage[],
  railHeight: number,
): ConversationLineLayout {
  const count = messages.length;
  if (count < 2 || !Number.isFinite(railHeight) || railHeight <= 0) return ungrouped(messages);
  // 不缩并时每条消息分到的高度：自然 12px，消息多时 flex 压小。
  const pitch = Math.min(RAIL_TICK_HEIGHT, railHeight / count);
  if (pitch >= RAIL_MERGE_THRESHOLD) return ungrouped(messages);

  const maxGroups = Math.max(1, Math.floor(railHeight / RAIL_MERGE_THRESHOLD));
  const byDay = groupByPeriod(messages, "day");
  const byWeek = groupByPeriod(messages, "week");
  const byMonth = groupByPeriod(messages, "month");
  // 一组一天也算"合并"没有意义（组数和消息数一样），所以同时要求组数真的变少。
  let period: Period | null = null;
  if (byDay.length < count && byDay.length <= maxGroups) period = "day";
  else if (byWeek.length < count && byWeek.length <= maxGroups) period = "week";
  else if (byMonth.length < count && byMonth.length <= maxGroups) period = "month";
  else if (byMonth.length < count) period = "month";
  else if (byWeek.length < count) period = "week";
  else if (byDay.length < count) period = "day";
  if (period === null) return ungrouped(messages);

  const groups = period === "day" ? byDay : period === "week" ? byWeek : byMonth;
  const gap = groups.length > 1 ? RAIL_GROUP_GAP : 0;
  const usable = Math.max(0, railHeight - gap * (groups.length - 1));
  const unit = usable / count;
  const marks = groups.map((group) => ({
    ...group,
    shape: (group.count * unit >= RAIL_BAR_MIN_HEIGHT ? "bar" : "line") as ConversationLineShape,
  }));
  return { level: period, marks };
}
