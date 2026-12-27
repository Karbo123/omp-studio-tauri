// Find path-shaped tokens in prose before asking the main process whether they
// exist. Detection stays deliberately conservative: a token needs a separator,
// a drive/absolute/home prefix, or a file extension. `file://` and the session
// local mount `local://` are also accepted (the main process resolves them).
// Existence is checked by the main process, so a false positive merely stays plain text.
export interface PathSelector {
  /** The exact selector suffix, including the leading `:` or `#L`. */
  selector: string;
  line?: number;
  endLine?: number;
  column?: number;
}

export interface PathCandidate extends Partial<PathSelector> {
  text: string;
  /** UTF-16 offsets into the source text. */
  start: number;
  end: number;
}

const MAX_CANDIDATE = 2048;
/** Opening quote → matching closing quote. Curly quotes are common in Chinese prose. */
const QUOTE_PAIRS: Readonly<Record<string, string>> = { '"': '"', "'": "'", "`": "`", "“": "”", "‘": "’" };
const QUOTE_CHARS = "\"'`“”‘’";
const LEADING = "([{<“‘（【";
const TRAILING = ".,;:!?)]}。，；：！？）】”’";
const POSITIVE = String.raw`[1-9]\d*`;
const RANGE_SEPARATOR = String.raw`(?:[-~]|\.\.)`;
// Path candidates often come from tool arguments with a line/range selector.
// Keep one regex (and one parser below) so the renderer and the main process
// can never drift apart; `stripPathSelector` is exported for the main process.
const COLON_SELECTOR = String.raw`(?::raw)?:${POSITIVE}(?:(?:${RANGE_SEPARATOR}${POSITIVE}(?::${POSITIVE})?)|(?::${POSITIVE})(?:${RANGE_SEPARATOR}${POSITIVE}(?::${POSITIVE})?)?|\+${POSITIVE})?(?:[-~])?(?:,${POSITIVE}(?:${RANGE_SEPARATOR}${POSITIVE})?)*(?::raw)?`;
/** omp 的 read 工具允许只写 `:raw`（不带行号）表示读取原始内容；它和带行号的选择器一样不属于路径。 */
const RAW_SELECTOR = String.raw`:raw`;
const HASH_SELECTOR = String.raw`#L${POSITIVE}(?:C${POSITIVE})?(?:-(?:L?${POSITIVE})?(?:C${POSITIVE})?)?`;
const PAREN_SELECTOR = String.raw`\(${POSITIVE}(?:[,:-]${POSITIVE})*\)`;
/**
 * A line/range/column suffix at the end of a path string: `:12`, `:12-120`,
 * `:12~120`, `:12..120`, `:12-`, `:12:7`, `:12:7-120:15`, `:12+30`,
 * `:12-120:raw`, `:raw:12-120`, `:raw`, `:4-12,17-24`, `#L12`, `#L12-L120`,
 * `#L12-120`, `#L12C5`, `#L12C5-L120C10`, `#L12-C5`, `(12)`, `(12,5)`,
 * `(12,5-20,8)` and `(12-120)`.
 */
export const LINE_SUFFIX = new RegExp(`(?:${COLON_SELECTOR}|${RAW_SELECTOR}|${HASH_SELECTOR}|${PAREN_SELECTOR})$`, "i");
/** A selector at the start of a string (used for a selector on the next line). */
const SELECTOR_PREFIX = new RegExp(`^(?:${COLON_SELECTOR}|${RAW_SELECTOR}|${HASH_SELECTOR})`, "i");
const UNQUOTED = /[^\s"'`“”‘’，。；：！？、,;!?()[\]{}<>]+/g;

function positiveInteger(value: string | undefined): number | undefined {
  if (value === undefined) return undefined;
  const number = Number(value);
  return Number.isInteger(number) && number > 0 ? number : undefined;
}

function selectorResult(selector: string, line: number, endLine?: number, column?: number): PathSelector | null {
  const low = endLine !== undefined && endLine < line ? endLine : line;
  const high = endLine !== undefined && endLine < line ? line : endLine;
  return {
    selector,
    line: low,
    ...(high === undefined ? {} : { endLine: high }),
    ...(column === undefined ? {} : { column }),
  };
}

/**
 * Parse a `:12`, `:12-14`, `:12:7`, `:12:7-120:15`, `:12+30`,
 * `:4-12,17-24`, `#L10-L20`, `#L10C5` or `(10,5)` selector. Only a complete
 * suffix is accepted; `:12:30:45` is a timestamp, not a selector.
 */
export function parsePathSelector(suffix: string): PathSelector | null {
  const selector = suffix.trim();
  if (selector === "") return null;
  // `:raw` 可以单独跟在路径后面（`notes.md:raw`），没有行号。
  if (/^:raw$/i.test(selector)) return { selector };

  const paren = /^\(\s*(\d+)(?:\s*,\s*(\d+))?(?:\s*-\s*(\d+)(?:\s*,\s*(\d+))?)?\s*\)$/.exec(selector);
  if (paren !== null) {
    const line = positiveInteger(paren[1]);
    const column = positiveInteger(paren[2]);
    const endLine = positiveInteger(paren[3]);
    if (line === undefined) return null;
    if (paren[2] !== undefined && column === undefined) return null;
    if (paren[3] !== undefined && endLine === undefined) return null;
    if (paren[4] !== undefined && positiveInteger(paren[4]) === undefined) return null;
    return selectorResult(selector, line, endLine, column);
  }

  const hash = /^#L(\d+)(?:C(\d+))?(?:-(?:L?(\d+))?(?:C(\d+))?)?$/i.exec(selector);
  if (hash !== null) {
    const line = positiveInteger(hash[1]);
    const column = positiveInteger(hash[2]) ?? positiveInteger(hash[4]);
    const endLine = positiveInteger(hash[3]);
    if (line === undefined) return null;
    if (hash[2] !== undefined && positiveInteger(hash[2]) === undefined) return null;
    if (hash[3] !== undefined && endLine === undefined) return null;
    if (hash[4] !== undefined && positiveInteger(hash[4]) === undefined) return null;
    return selectorResult(selector, line, endLine, column);
  }

  let body = selector;
  if (/^:raw:/i.test(body)) body = body.slice(4);
  if (/:raw$/i.test(body)) body = body.slice(0, -4);
  if (!body.startsWith(":")) return null;
  let rest = body.slice(1);
  const lineMatch = /^(\d+)/.exec(rest);
  if (lineMatch === null) return null;
  const line = positiveInteger(lineMatch[1]);
  if (line === undefined) return null;
  rest = rest.slice(lineMatch[0].length);

  const plus = /^\+(\d+)$/.exec(rest);
  if (plus !== null) {
    const count = positiveInteger(plus[1]);
    return count === undefined ? null : selectorResult(selector, line, line + count - 1);
  }

  let column: number | undefined;
  if (rest.startsWith(":")) {
    const col = /^:(\d+)/.exec(rest);
    if (col === null) return null;
    column = positiveInteger(col[1]);
    if (column === undefined) return null;
    rest = rest.slice(col[0].length);
  }

  let endLine: number | undefined;
  const range = /^(?:[-~]|\.\.)(\d*)/.exec(rest);
  if (range !== null) {
    rest = rest.slice(range[0].length);
    if (range[1] !== "") {
      endLine = positiveInteger(range[1]);
      if (endLine === undefined) return null;
    }
    if (rest.startsWith(":")) {
      const endColumn = /^:(\d+)/.exec(rest);
      if (endColumn === null || positiveInteger(endColumn[1]) === undefined) return null;
      rest = rest.slice(endColumn[0].length);
    }
  }

  if (rest.startsWith(",")) {
    if (!/^(?:,\d+(?:(?:[-~]|\.\.)\d+)?)+$/.test(rest)) return null;
    rest = "";
  }
  if (rest === "-" || rest === "~") rest = "";
  if (rest !== "") return null;
  return selectorResult(selector, line, endLine, column);
}

/** Strip a trailing selector; the renderer and the main process share this. */
export function stripPathSelector(raw: string): string {
  const found = suffixMatch(raw);
  return found === null ? raw.trimEnd() : raw.slice(0, found.index).trimEnd();
}

/**
 * Split a trailing selector off a raw path or `file://` href. Windows file
 * names cannot contain `:`, so after the drive letter a colon is always a
 * selector; timestamps such as `:12:30:45` stay part of the path.
 */
export function splitPathSelector(raw: string): { path: string; selector: PathSelector | null } {
  const found = suffixMatch(raw);
  if (found === null) return { path: raw.trimEnd(), selector: null };
  return { path: raw.slice(0, found.index).trimEnd(), selector: parsePathSelector(found.selector) };
}

/** `~` alone is also a path: the user's home directory. */
function isPathLike(value: string, allowSpaces = false): boolean {
  if (value === "~") return true;
  if (value.length < 2 || value.length > MAX_CANDIDATE || value.includes("\0")) return false;
  if (!allowSpaces && /\s/.test(value)) return false;
  if (/^[a-z]:[\\/]/i.test(value)) return true;
  if (/^file:\/\//i.test(value)) return true;
  // omp 的会话内部挂载：`local://<文件>` 按当前会话的 local 目录解析；其它协议仍不算路径。
  if (/^local:\/\//i.test(value)) return true;
  if (/^[a-z][a-z0-9+.-]*:/i.test(value)) return false;
  if (/^~(?=$|[\\/])/.test(value)) return true;
  if (/^\.{1,2}[\\/]/.test(value)) return true;
  if (/^[\\/]/.test(value)) return true;
  if (/[\\/]/.test(value)) return true;
  // Bare filenames such as README.md / package.json. A numeric suffix (3.14,
  // v1.2) does not count as an extension.
  if (/^\.[A-Za-z][A-Za-z0-9._-]*$/.test(value)) return true;
  return /\.[A-Za-z][A-Za-z0-9]{0,15}$/.test(value);
}

/** 去掉把整段包住的 Markdown 粗体/斜体星号（`**路径**`、`*路径*`）；路径自身的 `*` 不配对时不动。 */
function stripEmphasis(value: string, start: number, end: number): { start: number; end: number } {
  let left = start;
  let right = end;
  for (;;) {
    const twoLeft = value.slice(left, left + 2);
    const twoRight = value.slice(right - 2, right);
    const oneLeft = value[left] ?? "";
    const oneRight = value[right - 1] ?? "";
    const pair = twoLeft === "**" && twoRight === "**" ? 2 : oneLeft === "*" && oneRight === "*" ? 1 : 0;
    if (pair === 0) break;
    left += pair;
    right -= pair;
    while (left < right && /\s/.test(value[left] ?? "")) left += 1;
    while (right > left && /\s/.test(value[right - 1] ?? "")) right -= 1;
  }
  return { start: left, end: right };
}

/** A numeric `(12)` / `(12,5)` / `(12,5-20,8)` / `(12-120)` suffix directly after a path. */
function parenSelectorAt(value: string, end: number): { selector: string; end: number } | null {
  if (value[end - 1] !== ")") return null;
  const open = value.lastIndexOf("(", end - 1);
  if (open <= 0) return null;
  if (!/^[1-9]\d*(?:[,:-][1-9]\d*)*$/.test(value.slice(open + 1, end - 1))) return null;
  if (/\s/.test(value[open - 1] ?? "")) return null;
  return { selector: value.slice(open, end), end: open };
}

/** The trailing selector and where it starts; `null` for timestamps such as `:12:30:45`. */
function suffixMatch(raw: string): { selector: string; index: number } | null {
  const match = LINE_SUFFIX.exec(raw);
  if (match === null) return null;
  // 时间戳保护只针对带行号的 `:12:30:45`；单独的 `:raw` 不受前一个字符是不是数字影响。
  if (
    match[0].startsWith(":") &&
    !/^:raw$/i.test(match[0]) &&
    /\d/.test(raw[match.index - 1] ?? "")
  ) {
    return null;
  }
  return { selector: match[0], index: match.index };
}

function trim(
  value: string,
  start: number,
  end: number,
  allowSpaces = false,
): (PathCandidate & { text: string }) | null {
  while (start < end && (LEADING.includes(value[start] ?? "") || value[start] === "@")) start += 1;
  // Keep a closing `)` that ends a numeric selector or closes something inside
  // the token; strip other punctuation.
  while (end > start) {
    const last = value[end - 1] ?? "";
    if (!TRAILING.includes(last)) break;
    if (last === ")" && value.lastIndexOf("(", end - 1) >= start) break;
    end -= 1;
  }
  const paren = parenSelectorAt(value, end);
  if (paren !== null) end = paren.end;
  ({ start, end } = stripEmphasis(value, start, end));
  const raw = value.slice(start, end);
  const found = suffixMatch(raw);
  const parsedFound = found === null ? null : parsePathSelector(found.selector);
  let text = parsedFound === null ? raw : raw.slice(0, found!.index);
  // A selector can sit on the next line (`workflow.ts\n:1-120`): drop the gap.
  text = text.replace(/\s+$/, "");
  end = start + text.length;
  while (end > start && TRAILING.includes(value[end - 1] ?? "")) end -= 1;
  text = value.slice(start, end);
  if (!isPathLike(text, allowSpaces)) return null;
  const parsed = paren === null ? parsedFound : parsePathSelector(paren.selector);
  return { text, start, end, ...(parsed === null ? {} : parsed) };
}

/** A strict line suffix after whitespace or one newline, e.g. `workflow.ts\n:1-120`. */
function selectorAfter(text: string, from: number): PathSelector | null {
  // 编译器 / 日志风格的行列号直接贴在路径后面：`src/a.ts(12,5)`。
  if (text[from] === "(") {
    const paren = /^\([1-9]\d*(?:[,:-][1-9]\d*)*\)/.exec(text.slice(from));
    if (paren === null) return null;
    if (/[A-Za-z0-9_/\\-]/.test(text[from + paren[0].length] ?? "")) return null;
    return parsePathSelector(paren[0]);
  }
  const gap = /^(?:[ \t]*\r?\n[ \t]*|[ \t]+)/.exec(text.slice(from));
  if (gap === null) return null;
  const at = from + gap[0].length;
  const match = SELECTOR_PREFIX.exec(text.slice(at));
  if (match === null) return null;
  // The suffix must not run into a longer token (`:12abc`, `:12/path`), nor be
  // the first two fields of a timestamp (`file.ts\n:12:30:45`).
  const after = at + match[0].length;
  if (/[A-Za-z0-9_./\\-]/.test(text[after] ?? "")) return null;
  if (text[after] === ":" && /\d/.test(text[after + 1] ?? "")) return null;
  return parsePathSelector(match[0]);
}

function overlaps(spans: readonly (readonly [number, number])[], start: number, end: number): boolean {
  return spans.some(([left, right]) => start < right && end > left);
}

/** One quoted path as a whole (spaces allowed); later quotes are separate spans, not one greedy span. */
function quotedCandidates(text: string): { found: PathCandidate[]; spans: [number, number][] } {
  const found: PathCandidate[] = [];
  const spans: [number, number][] = [];
  for (let index = 0; index < text.length; index += 1) {
    const opener = text[index] ?? "";
    if (opener === "'" && /\w/.test(text[index - 1] ?? "") && /\w/.test(text[index + 1] ?? "")) continue;
    const close = QUOTE_PAIRS[opener];
    if (close === undefined) continue;
    const start = index + 1;
    const limit = Math.min(text.length, start + MAX_CANDIDATE);
    const end = text.indexOf(close, start);
    if (end === -1 || end > limit) continue;
    const content = text.slice(start, end);
    if (content === "" || content.includes("\n") || QUOTE_CHARS.includes(content[0] ?? "")) continue;
    const candidate = trim(text, start, end, true);
    if (candidate === null) continue;
    found.push(candidate);
    spans.push([index, end + 1]);
    index = end;
  }
  return { found, spans };
}

/** True when `short` is a complete path-prefix of `long` (directory vs file inside it). */
function pathPrefixOf(short: string, long: string): boolean {
  const folder = short.replace(/\\/g, "/");
  const file = long.replace(/\\/g, "/");
  if (file.length <= folder.length || !file.startsWith(folder)) return false;
  if (folder.endsWith("/")) return true;
  return file[folder.length] === "/";
}

/**
 * Folder candidates that are prefixes of a longer candidate. Markdown emphasis
 * or TSP spans can put the full file and its folder in separate text nodes, so
 * each node's `findPathCandidates` cannot see the other; callers pass this set
 * down to suppress the shorter folder link.
 */
export function suppressedPathPrefixes(candidates: readonly PathCandidate[]): ReadonlySet<string> {
  const texts = candidates.map((candidate) => candidate.text);
  const suppressed = new Set<string>();
  for (const text of texts) {
    if (texts.some((other) => other !== text && pathPrefixOf(text, other))) suppressed.add(text);
  }
  return suppressed;
}

/**
 * Return path candidates in source order. Quoted spans may contain spaces;
 * unquoted paths cannot. Quotes/punctuation/line suffixes stay outside the
 * candidate so only the path itself becomes a link. When the text contains
 * both a folder and a file inside it, the shorter folder candidate is dropped
 * so the resolved link points at the file the user wrote.
 */
export function findPathCandidates(text: string): PathCandidate[] {
  const quoted = quotedCandidates(text);
  const found = [...quoted.found];
  for (const match of text.matchAll(UNQUOTED)) {
    const start = match.index;
    const end = start + match[0].length;
    if (overlaps(quoted.spans, start, end)) continue;
    const candidate = trim(text, start, end);
    if (candidate !== null) found.push(candidate);
  }
  // A quoted candidate and an unquoted match can overlap only if a quote was
  // part of the token; sort and drop any overlapping result.
  found.sort((a, b) => a.start - b.start);
  const out: PathCandidate[] = [];
  for (const candidate of found) {
    if (out.length > 0 && candidate.start < out[out.length - 1]!.end) continue;
    out.push(candidate);
  }
  const unique = out.filter(
    (candidate) => !out.some((other) => other !== candidate && pathPrefixOf(candidate.text, other.text)),
  );
  for (const candidate of unique) {
    if (candidate.line !== undefined) continue;
    const parsed = selectorAfter(text, candidate.end);
    if (parsed === null) continue;
    candidate.selector = parsed.selector;
    const { line, endLine, column } = parsed;
    if (line === undefined) continue;
    candidate.line = line;
    if (endLine !== undefined) candidate.endLine = endLine;
    if (column !== undefined) candidate.column = column;
  }
  return unique;
}

/**
 * A whole inline-code / path-only string, allowing spaces and stripping a
 * trailing line selector. Used for backticked paths such as
 * `` `calc space.py` `` and `` `src/a.ts:12-20` ``.
 */
export function findWholePathCandidate(value: string): PathCandidate | null {
  let start = 0;
  let end = value.length;
  while (start < end && /\s/.test(value[start] ?? "")) start += 1;
  while (end > start && /\s/.test(value[end - 1] ?? "")) end -= 1;
  let candidate = trim(value, start, end, true);
  if (candidate === null) return null;
  const close = QUOTE_PAIRS[value[start] ?? ""];
  if (close !== undefined && value[end - 1] === close) {
    candidate = trim(value, start + 1, end - 1, true) ?? candidate;
  }
  return candidate;
}
