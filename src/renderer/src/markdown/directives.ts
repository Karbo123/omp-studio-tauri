// omp 的 `:::name Title` … `:::` rich blocks（omp system prompt 的结构块）：
// 解析器只把 directive 源码变成嵌套 token（body 仍交给 markdown-it 正常解析），Render 在 render.ts；
// 语法和 omp 的 pi-tui markdown/directives.ts 一致：别名、最多 3 空格缩进、冒号数量嵌套（外多内少）、
// 围栏代码里的 `:::` 不算、未闭合一直延伸到容器结尾。
import type { MarkdownIt, StateBlock, Token } from "markdown-it";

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
export type DirectiveTone = "accent" | "success" | "violet" | "warning" | "error" | "teal" | "neutral";

export interface DirectiveSpec {
  readonly kind: DirectiveKind;
  readonly label: string;
  readonly tone: DirectiveTone;
}

export const DIRECTIVE_SPECS: Readonly<Record<DirectiveName, DirectiveSpec>> = {
  note: { kind: "callout", label: "Note", tone: "accent" },
  tip: { kind: "callout", label: "Tip", tone: "success" },
  important: { kind: "callout", label: "Important", tone: "violet" },
  warning: { kind: "callout", label: "Warning", tone: "warning" },
  caution: { kind: "callout", label: "Caution", tone: "error" },
  insight: { kind: "callout", label: "Insight", tone: "teal" },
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

/** markdown-it 插件：把 `:::name Title` … `:::` 解析成 directive_open / body / directive_close token。 */
export function directivesPlugin(md: MarkdownIt): void {
  md.block.ruler.before("fence", "directive", directiveRule, {
    alt: ["paragraph", "reference", "blockquote", "list"],
  });
}
