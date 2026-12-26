// 样式片段的 token 解析（纯函数，不依赖 React / window）：`s` 里的语义 token 和 omp 主题 token → 语义 token / tsp-t-* 类。
// omp 的主题 token 按规范 Text 那张映射表落到最近的语义 token；调色板（t 消息）不参与着色，原因见 tsp.css 顶部注释。

import type { FleetMark, ImageMark, TextMark } from "../../markdown/marks.ts";
import { imagePathFromHref } from "../../../../shared/tsp/image-placeholders.ts";
import { isRecord } from "../../../../shared/type-guards.ts";

const SEMANTIC = new Set([
  "muted",
  "dim",
  "strong",
  "em",
  "accent",
  "success",
  "warning",
  "error",
  "info",
  "code",
  "mono",
  "path",
  "key",
  "link",
  "num",
  "ins",
  "del",
  "mark",
  "typo",
  "icon",
  "hide",
]);

/** omp 主题 token → 语义 token（规范 Text 的映射表）；空串 = 不着色。 */
const OMP_TOKENS: Record<string, string> = {};
const OMP_TABLE: ReadonlyArray<readonly [string, readonly string[]]> = [
  ["", ["text", "customMessageText", "syntaxVariable", "toolOutput", "userMessageText"]],
  [
    "accent",
    ["borderAccent", "customMessageLabel", "mdListBullet", "statusLineModel", "syntaxFunction", "thinkingMedium"],
  ],
  ["dim", ["borderMuted", "statusLineSep", "thinkingOff"]],
  [
    "muted",
    [
      "border",
      "mdCodeBlockBorder",
      "mdHr",
      "mdLinkUrl",
      "mdQuote",
      "mdQuoteBorder",
      "statusLineOutput",
      "statusLineSpend",
      "statusLineUntracked",
      "syntaxComment",
      "syntaxOperator",
      "syntaxPunctuation",
      "thinkingText",
      "thinkingMinimal",
      "toolDiffContext",
    ],
  ],
  ["error", ["thinkingXhigh", "thinkingMax", "toolDiffRemoved"]],
  ["success", ["statusLineCost", "statusLineGitClean", "statusLineStaged", "syntaxString"]],
  ["warning", ["bashMode", "statusLineDirty", "statusLineGitDirty", "thinkingHigh"]],
  ["info", ["pythonMode", "statusLineContext", "statusLineSubagents", "syntaxKeyword", "syntaxType", "thinkingLow"]],
  ["code", ["mdCode"]],
  ["mono", ["mdCodeBlock"]],
  ["strong", ["mdHeading", "toolTitle"]],
  ["link", ["mdLink"]],
  ["path", ["statusLinePath"]],
  ["num", ["syntaxNumber"]],
  ["ins", ["toolDiffAdded"]],
];
for (const [semantic, names] of OMP_TABLE) for (const name of names) OMP_TOKENS[name] = semantic;

/** omp 主题 token 或语义 token → 语义 token；不认识或不着色返回 null。 */
export function semanticOf(token: string): string | null {
  if (SEMANTIC.has(token)) return token;
  const mapped = OMP_TOKENS[token];
  return mapped ? mapped : null;
}

/** `s` 的 token 列表 → 语义 token 去重后的数组。未知 token 丢弃。 */
export function spanTokens(s: string | undefined): string[] {
  if (!s) return [];
  const out = new Set<string>();
  for (const token of s.split(/\s+/)) {
    if (token === "") continue;
    if (SEMANTIC.has(token)) out.add(token);
    else {
      const mapped = OMP_TOKENS[token];
      if (mapped) out.add(mapped);
    }
  }
  return [...out];
}

/** `s` → className（tsp-t-*）；没有可画的 token 返回 undefined。 */
export function spanClass(s: string | undefined): string | undefined {
  const tokens = spanTokens(s);
  return tokens.length === 0 ? undefined : tokens.map((token) => `tsp-t-${token}`).join(" ");
}

// Nerd Font 图标码位（私有区 U+E000–U+F8FF 和 15/16 平面）：我们没有那套字体，画出来是方框。
// 键盘键帽那几个（Material Design Icons 的 apple-keyboard-* / keyboard-*）换成对应的符号，其余的不画。
const ICON_GLYPHS = /[\uE000-\uF8FF\u{F0000}-\u{10FFFF}]/gu;
const KEYBOARD_GLYPHS: Readonly<Record<number, string>> = {
  0xf0632: "⇪",
  0xf0633: "⌘",
  0xf0634: "⌃",
  0xf0635: "⌥",
  0xf0636: "⇧",
  0xf0311: "⏎",
  0xf0312: "⇥",
  0xf12b7: "Esc",
};

export function cleanGlyphs(text: string): string {
  return text.replace(ICON_GLYPHS, (glyph) => KEYBOARD_GLYPHS[glyph.codePointAt(0) ?? 0] ?? "");
}

/**
 * md.marks（`{t, s}`）→ 带类名的字面标记；没有可着色样式的标记丢掉。undefined = 没有标记。
 * 标记文字和正文一样去掉图标码位，再去首尾空白：omp 的图片引用标记是"图标 + 空格 + #N"，图标去掉后剩 " #N"，
 * 而消息开头那处空格被 Markdown 段落吃掉，带空格的标记就对不上开头的引用（#1 不着色、#2 着色）。
 */
function markSize(mark: Record<string, unknown>): { width: number | null; height: number | null } {
  const hover = isRecord(mark.hovercard) ? mark.hovercard : null;
  const p = hover !== null && isRecord(hover.p) ? hover.p : null;
  const spans = p !== null && Array.isArray(p.spans) ? p.spans : [];
  for (const span of spans) {
    if (!isRecord(span) || typeof span.t !== "string") continue;
    const match = /^(\d+)\s*[×x]\s*(\d+)/.exec(span.t.trim());
    if (match) return { width: Number(match[1]), height: Number(match[2]) };
  }
  return { width: null, height: null };
}

/** 带本地 href 的 `#N` 标记（omp 19.6 的图片引用）转成图片芯片；其它 href（文件提及等）仍按普通 span 画。 */
function markImage(mark: Record<string, unknown>, text: string): ImageMark | undefined {
  if (typeof mark.href !== "string" || imagePathFromHref(mark.href) === null) return undefined;
  const number = /#(\d+)/.exec(text)?.[1];
  if (number === undefined) return undefined;
  const { width, height } = markSize(mark);
  return { href: mark.href, number: Number(number), width, height };
}

export function mdMarks(value: unknown): TextMark[] | undefined {
  const marks = (Array.isArray(value) ? value : []).filter(isRecord).flatMap((mark): TextMark[] => {
    if (typeof mark.t !== "string") return [];
    const text = cleanGlyphs(mark.t).trim();
    if (text === "") return [];
    const fleet = fleetOf(mark.href, mark.status);
    if (fleet !== null) {
      const tone = FLEET_STATUS[fleet.status ?? ""]?.[1] ?? "accent";
      return [{ t: text, className: `tsp-fleet tsp-t-${tone}`, fleet }];
    }
    const className = spanClass(typeof mark.s === "string" ? mark.s : undefined);
    const image = markImage(mark, text);
    if (className === undefined && image === undefined) return [];
    return [{ t: text, ...(className !== undefined ? { className } : {}), ...(image !== undefined ? { image } : {}) }];
  });
  return marks.length === 0 ? undefined : marks;
}

const FLEET_HREF = /^(agent|job):\/\/(.+)$/;

/** 舰队标记（omp 的 `agent://<id>` / `job://<id>` 提及）：记下种类、id、href 和状态。 */
function fleetOf(href: unknown, status: unknown): FleetMark | null {
  if (typeof href !== "string") return null;
  const match = FLEET_HREF.exec(href);
  if (!match) return null;
  const kind = match[1] as FleetMark["kind"];
  const id = match[2]!;
  if (id === "") return null;
  return typeof status === "string" ? { kind, id, href, status } : { kind, id, href };
}

/** TspTrayStatus → 图标名（icon-names.ts 的规范别名）和词色（tsp-t-*）。 */
const FLEET_STATUS: Readonly<Record<string, readonly [icon: string, tone: string]>> = {
  running: ["running", "info"],
  queued: ["pending", "muted"],
  done: ["done", "success"],
  failed: ["failed", "error"],
  stopped: ["aborted", "muted"],
};

export function fleetStatusIcon(status: string | undefined): string {
  return FLEET_STATUS[status ?? ""]?.[0] ?? "activity";
}
