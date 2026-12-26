// omp 的 `:::name Title` … `:::` rich blocks（omp system prompt 的结构块）：
// 解析器只把 directive 源码变成嵌套 token（body 仍交给 markdown-it 正常解析），Render 在 render.ts；
// 语法和 omp 的 pi-tui markdown/directives.ts 一致：别名、最多 3 空格缩进、冒号数量嵌套（外多内少）、
// 围栏代码里的 `:::` 不算、未闭合一直延伸到容器结尾。
import type { MarkdownIt, StateBlock, StateCore, Token } from "markdown-it";

export type DirectiveName =
  | "note"
  | "tip"
  | "important"
  | "warning"
  | "caution"
  | "insight"
  | "details"
  | "tabs"
  | "tab"
  | "columns"
  | "column"
  | "steps"
  | "stats"
  | "tree"
  | "cards"
  | "card";

export type DirectiveKind = "callout" | "fold" | "tabs" | "tab" | "columns" | "column" | "steps" | "stats" | "tree" | "cards" | "card";
export type DirectiveTone = "accent" | "success" | "warning" | "error" | "neutral";

export interface DirectiveSpec {
  readonly kind: DirectiveKind;
  readonly label: string;
  readonly tone: DirectiveTone;
}

export const DIRECTIVE_SPECS: Readonly<Record<DirectiveName, DirectiveSpec>> = {
  note: { kind: "callout", label: "Note", tone: "accent" },
  tip: { kind: "callout", label: "Tip", tone: "success" },
  important: { kind: "callout", label: "Important", tone: "accent" },
  warning: { kind: "callout", label: "Warning", tone: "warning" },
  caution: { kind: "callout", label: "Caution", tone: "error" },
  insight: { kind: "callout", label: "Insight", tone: "accent" },
  details: { kind: "fold", label: "Details", tone: "neutral" },
  tabs: { kind: "tabs", label: "", tone: "neutral" },
  tab: { kind: "tab", label: "", tone: "neutral" },
  columns: { kind: "columns", label: "", tone: "neutral" },
  column: { kind: "column", label: "", tone: "neutral" },
  steps: { kind: "steps", label: "", tone: "neutral" },
  stats: { kind: "stats", label: "", tone: "neutral" },
  tree: { kind: "tree", label: "", tone: "neutral" },
  cards: { kind: "cards", label: "", tone: "neutral" },
  card: { kind: "card", label: "", tone: "neutral" },
};

const NAMES = new Map<string, DirectiveName>([
  ...(Object.keys(DIRECTIVE_SPECS) as DirectiveName[]).map((name) => [name, name] as const),
  ["info", "note"],
  ["hint", "tip"],
  ["warn", "warning"],
  ["danger", "caution"],
  ["error", "caution"],
  ["fold", "details"],
  ["timeline", "steps"],
  ["metrics", "stats"],
  ["grid", "cards"],
]);

/** 规范名（大小写不敏感）；不认识的为 undefined。 */
export function directiveName(word: string): DirectiveName | undefined {
  return NAMES.get(word.toLowerCase());
}

export interface DirectiveMeta {
  readonly name: DirectiveName;
  readonly kind: DirectiveKind;
  readonly title: string;
  readonly closed: boolean;
}

export function directiveMeta(token: Token): DirectiveMeta | null {
  const meta = token.meta;
  if (!meta || typeof meta["name"] !== "string" || typeof meta["kind"] !== "string") return null;
  return {
    name: meta["name"] as DirectiveName,
    kind: meta["kind"] as DirectiveKind,
    title: typeof meta["title"] === "string" ? meta["title"] : "",
    closed: meta["closed"] === true,
  };
}

const OPENER = /^ {0,3}(:{3,})[ \t]*([A-Za-z][A-Za-z0-9-]*)(?![A-Za-z0-9-])(?=[ \t[]|$)(.*)$/;
const ANY_OPENER = /^ {0,3}:{3,}[ \t]*[A-Za-z][A-Za-z0-9-]*/;
const CLOSER = /^ {0,3}(:{3,})[ \t]*$/;
const FENCE_OPENER = /^ {0,3}(`{3,}|~{3,})/;
const FENCE_CLOSER = /^ {0,3}(`{3,}|~{3,})[ \t]*$/;
const LEAD = /^ {0,3}(\S)/;

interface Fence {
  readonly char: string;
  readonly length: number;
}

function fenceOpener(line: string): Fence | undefined {
  const match = FENCE_OPENER.exec(line);
  const marker = match?.[1];
  return marker ? { char: marker[0]!, length: marker.length } : undefined;
}

function closesFence(line: string, fence: Fence): boolean {
  const match = FENCE_CLOSER.exec(line);
  return !!match && match[1]![0] === fence.char && match[1]!.length >= fence.length;
}

function closedIndex(open: readonly number[], colons: number): number {
  for (let index = open.length - 1; index >= 0; index -= 1) if (open[index] === colons) return index;
  for (let index = open.length - 1; index >= 0; index -= 1) if (open[index]! < colons) return index;
  return -1;
}

function lineAt(state: StateBlock, line: number): string {
  return state.src.slice(state.bMarks[line], state.eMarks[line]);
}

interface Extent {
  readonly bodyEnd: number;
  readonly end: number;
  readonly closed: boolean;
}

/** 找开头的 directive 在哪里结束（含嵌套和代码围栏）。 */
function directiveExtent(state: StateBlock, startLine: number, endLine: number, colons: number): Extent {
  const open = [colons];
  let fence: Fence | undefined;
  for (let line = startLine + 1; line < endLine; line += 1) {
    const text = lineAt(state, line);
    if (fence) {
      if (closesFence(text, fence)) fence = undefined;
      continue;
    }
    const lead = LEAD.exec(text)?.[1];
    if (lead === ":") {
      const opener = OPENER.exec(text);
      if (opener) {
        open.push(opener[1]!.length);
        continue;
      }
      if (ANY_OPENER.test(text)) {
        const marker = /^ {0,3}(:{3,})/.exec(text);
        if (marker) open.push(marker[1]!.length);
        continue;
      }
      const closer = CLOSER.exec(text);
      if (closer) {
        const at = closedIndex(open, closer[1]!.length);
        if (at === 0) return { bodyEnd: line, end: line + 1, closed: true };
        if (at > 0) open.length = at;
      }
      continue;
    }
    if (lead === "`" || lead === "~") {
      const opened = fenceOpener(text);
      if (opened) fence = opened;
    }
  }
  return { bodyEnd: endLine, end: endLine, closed: false };
}

function directiveRule(state: StateBlock, startLine: number, endLine: number, silent: boolean): boolean {
  if (state.sCount[startLine]! - state.blkIndent >= 4) return false;
  const text = lineAt(state, startLine);
  const match = OPENER.exec(text);
  if (!match) return false;
  const name = directiveName(match[2]!);
  if (!name) return false;
  const spec = DIRECTIVE_SPECS[name];
  const colons = match[1]!.length;
  if (silent) return true;

  let title = match[3]!.trim();
  if (title.startsWith("[") && title.endsWith("]")) title = title.slice(1, -1).trim();
  const extent = directiveExtent(state, startLine, endLine, colons);

  const open = state.push("directive_open", "div", 1);
  open.block = true;
  open.map = [startLine, extent.end];
  open.markup = ":".repeat(colons);
  open.meta = { name, kind: spec.kind, title, closed: extent.closed } satisfies DirectiveMeta;
  if (title !== "") {
    const titleTokens: Token[] = [];
    state.md.inline.parse(title, state.md, state.env, titleTokens);
    open.children = titleTokens;
  }

  const oldParentType = state.parentType;
  const oldLineMax = state.lineMax;
  state.parentType = "directive";
  state.lineMax = extent.bodyEnd;
  state.md.block.tokenize(state, startLine + 1, extent.bodyEnd);
  state.parentType = oldParentType;
  state.lineMax = oldLineMax;
  const close = state.push("directive_close", "div", -1);
  close.block = true;
  close.map = [extent.bodyEnd, extent.end];
  state.line = extent.end;
  return true;
}

/** 第 line 行去掉容器缩进后的文字（`<details>` 用）；缩进代码或比容器还浅时给 null。 */
function containerLine(state: StateBlock, line: number): string | null {
  const text = state.src.slice(state.bMarks[line]! + state.tShift[line]!, state.eMarks[line]!);
  if (text.trim() === "") return "";
  const indent = state.sCount[line]! - state.blkIndent;
  return indent < 0 || indent >= 4 ? null : text;
}

const DETAILS_OPEN = /^<details(?:\s[^>]*)?>/i;
const SUMMARY = /^[ \t]*<summary(?:\s[^>]*)?>(.*?)<\/summary>/i;
const DETAILS_TAG = /<(\/?)details(?:\s[^>]*)?>/gi;
const DETAILS_FENCE = /^(`{3,}|~{3,})/;

/** 同一行里的配对 `</details>`（嵌套的 `<details>` 计数）；给 `<details><summary>…</summary>正文</details>` 用。 */
function inlineCloseTag(text: string): { index: number; length: number } | null {
  let depth = 1;
  for (const tag of text.matchAll(DETAILS_TAG)) {
    depth += tag[1] ? -1 : 1;
    if (depth === 0) return { index: tag.index ?? 0, length: tag[0].length };
  }
  return null;
}

/** 一段同一行里的文字当成一个段落（`<details>` 开头行、结尾行上和标签挤在一起的正文）。 */
function pushParagraph(state: StateBlock, text: string, line: number): void {
  if (text.trim() === "") return;
  state.push("paragraph_open", "p", 1).map = [line, line + 1];
  const inline = state.push("inline", "", 0);
  inline.content = text.trim();
  inline.map = [line, line + 1];
  inline.children = [];
  state.push("paragraph_close", "p", -1);
}

/** HTML 的 `<details>`（`<summary>` 在同一行或下一行）：和 `:::details Summary` 一样是折叠块。原始 HTML 本身不进 DOM。 */
function detailsRule(state: StateBlock, startLine: number, endLine: number, silent: boolean): boolean {
  const first = containerLine(state, startLine);
  const open = first ? DETAILS_OPEN.exec(first) : null;
  if (!first || !open) return false;
  if (silent) return true;
  let rest = first.slice(open[0].length);
  let bodyStart = startLine + 1;
  let summary = SUMMARY.exec(rest);
  if (!summary && rest.trim() === "" && startLine + 1 < endLine) {
    summary = SUMMARY.exec(containerLine(state, startLine + 1) ?? "");
    if (summary) {
      rest = (containerLine(state, startLine + 1) ?? "").slice(summary[0].length);
      bodyStart = startLine + 2;
    }
  } else if (summary) {
    rest = rest.slice(summary[0].length);
  }
  const title = summary?.[1]?.trim() ?? "";
  const titleLine = bodyStart === startLine + 2 ? startLine + 1 : startLine;
  const inlineClose = inlineCloseTag(rest);
  // 找配对的 `</details>`：嵌套的 `<details>` 计数，围栏里的不算。
  let depth = 1;
  let fence: string | null = null;
  let closeLine = -1;
  let before = "";
  let after = "";
  if (inlineClose !== null) {
    before = rest.slice(0, inlineClose.index);
    after = rest.slice(inlineClose.index + inlineClose.length);
    closeLine = titleLine;
  } else {
    for (let line = bodyStart; line < endLine && closeLine < 0; line += 1) {
      const text = containerLine(state, line);
      if (text === null) {
        if (state.sCount[line]! < state.blkIndent) {
          endLine = line;
          break;
        }
        continue;
      }
      if (fence !== null) {
        const close = DETAILS_FENCE.exec(text);
        if (close && close[1]![0] === fence[0] && close[1]!.length >= fence.length && text.trim() === close[1])
          fence = null;
        continue;
      }
      const opened = DETAILS_FENCE.exec(text);
      if (opened) {
        fence = opened[1]!;
        continue;
      }
      for (const tag of text.matchAll(DETAILS_TAG)) {
        depth += tag[1] ? -1 : 1;
        if (depth === 0) {
          closeLine = line;
          before = text.slice(0, tag.index);
          after = text.slice(tag.index + tag[0].length);
          break;
        }
      }
    }
  }
  const bodyEnd = closeLine < 0 ? endLine : closeLine;
  const next = closeLine < 0 ? endLine : closeLine + 1;
  const token = state.push("directive_open", "div", 1);
  token.block = true;
  token.map = [startLine, next];
  token.info = "details";
  token.meta = { name: "details", kind: "fold", title, closed: closeLine >= 0 } satisfies DirectiveMeta;
  if (title !== "") {
    const titleTokens: Token[] = [];
    state.md.inline.parse(title, state.md, state.env, titleTokens);
    token.children = titleTokens;
  }
  if (inlineClose !== null) {
    pushParagraph(state, before, titleLine);
  } else {
    pushParagraph(state, rest, titleLine);
    const oldParentType = state.parentType;
    const oldLineMax = state.lineMax;
    state.parentType = "directive";
    state.lineMax = bodyEnd;
    state.md.block.tokenize(state, bodyStart, bodyEnd);
    state.parentType = oldParentType;
    state.lineMax = oldLineMax;
    pushParagraph(state, before, bodyEnd);
  }
  const close = state.push("directive_close", "div", -1);
  close.block = true;
  close.map = [bodyEnd, closeLine < 0 ? bodyEnd : closeLine + 1];
  pushParagraph(state, after, bodyEnd);
  state.line = next;
  return true;
}

const ALERT = /^\[!([A-Za-z][A-Za-z0-9-]*)\]([^\n]*)(?:\n|$)/;

/** `> [!NOTE] 标题`：引用的第一行是提示框名字时，整个引用换成提示框（GitHub / Obsidian 写法，omp 也认）。 */
function alerts(state: StateCore): void {
  const tokens = state.tokens;
  for (let i = 0; i < tokens.length; i += 1) {
    const quote = tokens[i]!;
    const inline = tokens[i + 2];
    if (quote.type !== "blockquote_open" || tokens[i + 1]?.type !== "paragraph_open" || inline?.type !== "inline")
      continue;
    const match = ALERT.exec(inline.content);
    const name = match ? directiveName(match[1]!) : undefined;
    if (!match || name === undefined || DIRECTIVE_SPECS[name].kind !== "callout") continue;
    let close = i + 1;
    while (
      close < tokens.length &&
      !(tokens[close]!.type === "blockquote_close" && tokens[close]!.level === quote.level)
    )
      close += 1;
    const title = match[2]!.trim();
    quote.type = "directive_open";
    quote.tag = "div";
    quote.info = name;
    quote.meta = { name, kind: "callout", title, closed: true } satisfies DirectiveMeta;
    if (title !== "") {
      const titleTokens: Token[] = [];
      state.md.inline.parse(title, state.md, state.env, titleTokens);
      quote.children = titleTokens;
    }
    if (close < tokens.length) {
      tokens[close]!.type = "directive_close";
      tokens[close]!.tag = "div";
    }
    const body = inline.content.slice(match[0].length);
    if (body.trim() === "") {
      tokens.splice(i + 1, 3);
    } else {
      inline.content = body;
    }
  }
}

/** markdown-it 插件：把 `:::name Title` … `:::`、`> [!KIND]`、`<details>` 解析成 directive_open / body / directive_close token。 */
export function directivesPlugin(md: MarkdownIt): void {
  md.block.ruler.before("fence", "directive", directiveRule, {
    alt: ["paragraph", "reference", "blockquote", "list"],
  });
  md.block.ruler.before("fence", "directive_details", detailsRule, {
    alt: ["paragraph", "reference", "blockquote", "list"],
  });
  // 在行内解析之前改：提示框的标题和去掉 `[!NOTE]` 后的正文都还要过行内规则。
  md.core.ruler.after("block", "directive_alert", alerts);
}
