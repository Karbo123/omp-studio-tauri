// 会话里发过的用户消息：从 TSP 文档里按顺序取（输入框 ↑↓ 翻历史要原文，过程区右侧的对话线要节点 id）。纯函数。
//
// 依据 omp 18.12.5 的实测录制（fixtures/tsp/task.jsonl）：每条用户消息是 main 里的 `card role=omp.user`，
// 子节点是工具行（`row role=omp.user.tools`：复制、回退、时间）和正文 `md`（`p.text` 是发出去的原文）。
// 恢复的会话、草稿页发出的第一句、别处（终端版）发的消息都在里面；omp 只画压缩点之后的消息，更早的翻不到。
// role 是 omp 自己的命名，不在 TSP 规范里：omp 改名后这里取不到（只剩 studio 内存里记的），所以判断集中在这里。
import type { DocSurface, TspDocument } from "./document.ts";
import type { NodeDeps } from "./node-watch.ts";

const USER_ROLE = "omp.user";
const USER_TIME_ROLE = "omp.user.time";
/** omp 的 omp.user.time title：日期 + 可选的本地时间（24h、中文上下午/午前午后或 AM/PM）。
 *  常见形态：`2026/10/20 18:35:00`、`2026/1/5 上午9:00:00`、`2026年1月5日 上午9:00:00`、`1/5/2026, 9:00:00 AM`。 */
const LOCAL_DATE = /^\s*(\d{4})\s*(?:[/\-.]|年)\s*(\d{1,2})\s*(?:[/\-.]|月)\s*(\d{1,2})\s*日?(?:[T,\s]+(.+?))?\s*$/;
const MONTH_FIRST_DATE = /^\s*(\d{1,2})\/(\d{1,2})\/(\d{4})(?:[,\s]+(.+?))?\s*$/;
const LOCAL_TIME = /^(?:(上午|下午|凌晨|早上|中午|晚上|夜里|午夜|午前|午後)\s*)?(\d{1,2})[:：](\d{2})(?:[:：](\d{2}))?(?:\s*(AM|PM|am|pm))?$/;
const ISO_TIME = /^\d{4}-\d{2}-\d{2}T/;
const PM_MARKERS = new Set(["下午", "中午", "晚上", "夜里", "午後"]);
const AM_MARKERS = new Set(["上午", "凌晨", "早上", "午夜", "午前"]);

interface LocalClock {
  hour: number;
  minute: number;
  second: number;
}

function parseLocalClock(part: string): LocalClock | null {
  const match = LOCAL_TIME.exec(part.trim());
  if (match === null) return null;
  let hour = Number(match[2]);
  const minute = Number(match[3]);
  const second = match[4] === undefined ? 0 : Number(match[4]);
  const chinese = match[1];
  const latin = match[5]?.toUpperCase();
  if (chinese !== undefined || latin !== undefined) {
    if (hour > 12) return null;
    if (chinese !== undefined && !AM_MARKERS.has(chinese) && !PM_MARKERS.has(chinese)) return null;
    const pm = chinese !== undefined ? PM_MARKERS.has(chinese) : latin === "PM";
    if (hour === 12) hour = 0;
    if (pm) hour += 12;
  }
  if (hour > 23 || minute > 59 || second > 59) return null;
  return { hour, minute, second };
}

function buildLocalTimestamp(year: number, month: number, day: number, timePart: string | undefined): number | null {
  const clock = timePart === undefined ? { hour: 0, minute: 0, second: 0 } : parseLocalClock(timePart);
  if (clock === null) return null;
  const date = new Date(year, month - 1, day, clock.hour, clock.minute, clock.second);
  if (date.getFullYear() !== year || date.getMonth() !== month - 1 || date.getDate() !== day) return null;
  return date.getTime();
}

/** 解析用户消息时间行的完整 title（本地时间，毫秒）；认不出或日期不存在时返回 null。 */
export function parseUserTimeTitle(title: string): number | null {
  const yearFirst = LOCAL_DATE.exec(title);
  if (yearFirst !== null) {
    const parsed = buildLocalTimestamp(
      Number(yearFirst[1]),
      Number(yearFirst[2]),
      Number(yearFirst[3]),
      yearFirst[4],
    );
    if (parsed !== null) return parsed;
  }
  const monthFirst = MONTH_FIRST_DATE.exec(title);
  if (monthFirst !== null) {
    const parsed = buildLocalTimestamp(
      Number(monthFirst[3]),
      Number(monthFirst[1]),
      Number(monthFirst[2]),
      monthFirst[4],
    );
    if (parsed !== null) return parsed;
  }
  // ISO 带时区（Z / +08:00）的 title 不走本地时间解析，交给 Date.parse。
  if (ISO_TIME.test(title)) {
    const parsed = Date.parse(title);
    return Number.isFinite(parsed) ? parsed : null;
  }
  return null;
}

/** userMessages 读的节点（NodeWatch）：用户消息卡片、正文和卡片里的时间行。 */
export const USER_MESSAGE_NODES: NodeDeps = { roles: [USER_ROLE, USER_TIME_ROLE], children: true };

export interface UserMessage {
  /** omp.user 卡片的节点 id（页面里是 `[data-id]`）。 */
  id: string;
  text: string;
  /** 发送时间（毫秒，本地时区）：取卡片里 omp.user.time 的完整 title；没有时为 null。 */
  at: number | null;
}

function userText(surface: DocSurface, cardId: string): string {
  const parts: string[] = [];
  for (const id of surface.nodes.get(cardId)?.c ?? []) {
    const node = surface.nodes.get(id);
    if (node?.k !== "md") continue;
    const text = node.p["text"];
    if (typeof text === "string" && text.trim() !== "") parts.push(text.trim());
  }
  return parts.join("\n\n");
}

/** 卡片里的完整时间（omp.user.time 的 title）；没有或认不出时为 null。 */
function userTime(surface: DocSurface, cardId: string): number | null {
  const card = surface.nodes.get(cardId);
  if (card === undefined) return null;
  const direct = card.p["timestamp"] ?? card.p["at"];
  if (typeof direct === "number" && Number.isFinite(direct)) return direct;
  const stack = [...card.c];
  while (stack.length > 0) {
    const id = stack.pop()!;
    const node = surface.nodes.get(id);
    if (node === undefined) continue;
    if (node.p["role"] === USER_TIME_ROLE) {
      const title = node.p["title"];
      if (typeof title === "string") {
        const parsed = parseUserTimeTitle(title);
        if (parsed !== null) return parsed;
      }
    }
    stack.push(...node.c);
  }
  return null;
}

/** 最后一个 inline surface（会话本体）里的用户消息，文档顺序；没有文档或没有消息时为空数组。 */
export function userMessages(doc: TspDocument | null): UserMessage[] {
  if (doc === null) return [];
  let session: DocSurface | null = null;
  for (const surface of doc.surfaces.values()) if (surface.mode === "inline") session = surface;
  if (session === null) return [];
  const messages: UserMessage[] = [];
  const walk = (id: string): void => {
    const node = session.nodes.get(id);
    if (node === undefined) return;
    if (node.p["role"] === USER_ROLE) {
      const text = userText(session, id);
      if (text !== "") messages.push({ id, text, at: userTime(session, id) });
      return;
    }
    for (const child of node.c) walk(child);
  };
  walk("main");
  return messages;
}

/** 用户消息的原文（输入框翻历史）。 */
export function userMessageTexts(doc: TspDocument | null): string[] {
  return userMessages(doc).map((message) => message.text);
}

/** 用户消息卡片（或卡片里的节点，比如悬停按钮行）的原文；不在用户消息卡片里或没有正文时为 null。 */
export function userCardText(doc: TspDocument | null, sf: string, nodeId: string): string | null {
  const surface = doc?.surfaces.get(sf);
  if (surface === undefined) return null;
  for (let id: string | null = nodeId; id !== null;) {
    const node = surface.nodes.get(id);
    if (node === undefined) return null;
    if (node.p["role"] === USER_ROLE) return userText(surface, id) || null;
    id = node.parent;
  }
  return null;
}

export function sameUserMessages(a: readonly UserMessage[], b: readonly UserMessage[]): boolean {
  return (
    a.length === b.length &&
    a.every((message, i) => message.id === b[i]!.id && message.text === b[i]!.text && message.at === b[i]!.at)
  );
}

/**
 * 对话大纲里一条消息的标题：第一行非空文字（跳过代码围栏行），去掉 Markdown 标记（标题 #、引用 >、列表符号、
 * 强调 * _ ~、行内代码 `、链接和图片只留文字），空白折成一个空格。没有文字时为空串。
 */
export function outlineLabel(text: string): string {
  for (const raw of text.split(/\r?\n/)) {
    const line = raw.trim();
    if (line === "" || /^(`{3,}|~{3,})/.test(line)) continue;
    const plain = line
      .replace(/^(>\s*)+/, "")
      .replace(/^#{1,6}\s+/, "")
      .replace(/^([-*+]|\d+[.)])\s+(\[[ xX]\]\s+)?/, "")
      .replace(/!?\[([^\]]*)\]\([^)]*\)/g, "$1")
      .replace(/(\*\*|__|~~)(.+?)\1/g, "$2")
      .replace(/(^|[^\w*])[*_](\S(?:.*?\S)?)[*_](?=[^\w*]|$)/g, "$1$2")
      .replace(/`+([^`]*)`+/g, "$1")
      .replace(/\s+/g, " ")
      .trim();
    if (plain !== "") return plain;
  }
  return "";
}
