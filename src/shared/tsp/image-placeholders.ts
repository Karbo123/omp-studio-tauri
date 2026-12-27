// omp 19.6 把带图片的用户消息写进会话文件时，正文里是 `<IMG id="1" size="WxH" path="绝对路径"/>`（不是 Markdown 图片）。
// 这里负责识别这种标签、在 Markdown 渲染前换成图片芯片，以及把 file:/// 或本地路径规范成可读路径。
// 只看普通正文：围栏代码块和行内代码里的字面标签原样保留。
import { isRecord } from "../type-guards.ts";

export interface ImagePlaceholder {
  /** 会话文件里的完整标签，找不到图时按原文回退。 */
  readonly raw: string;
  /** omp 的编号（1 起）。 */
  readonly id: number;
  readonly width: number | null;
  readonly height: number | null;
  readonly path: string;
}

const ATTR = /\b(id|size|path)\s*=\s*(?:"([^"]*)"|'([^']*)')/gi;
const FENCE_OPEN = /^ {0,3}(`{3,}|~{3,})/;
const FENCE_CLOSE = /^ {0,3}(`{3,}|~{3,})[ \t]*$/;

function decodeAttribute(value: string): string {
  return value
    .replace(/&quot;/gi, '"')
    .replace(/&#39;|&apos;/gi, "'")
    .replace(/&lt;/gi, "<")
    .replace(/&gt;/gi, ">")
    .replace(/&amp;/gi, "&");
}

/** 解析一个 `<IMG ...>` 标签；不是 omp 图片标签（缺 id / path、id 非数字）返回 null。 */
export function parseImagePlaceholder(raw: string): ImagePlaceholder | null {
  const body = /^<img\b([^<>]*)\/?>$/i.exec(raw.trim());
  if (!body) return null;
  let id: number | null = null;
  let width: number | null = null;
  let height: number | null = null;
  let path = "";
  const attrs = body[1] ?? "";
  for (const match of attrs.matchAll(ATTR)) {
    const name = (match[1] ?? "").toLowerCase();
    const value = decodeAttribute(match[2] ?? match[3] ?? "");
    if (name === "id") {
      if (!/^\d+$/.test(value.trim())) return null;
      id = Number(value.trim());
      if (!Number.isFinite(id) || id <= 0) return null;
    } else if (name === "size") {
      const size = /^(\d+)\s*[x×]\s*(\d+)$/i.exec(value.trim());
      if (size) {
        width = Number(size[1]);
        height = Number(size[2]);
      }
    } else if (name === "path") {
      path = value.trim();
    }
  }
  if (id === null || path === "") return null;
  return { raw, id, width, height, path };
}

/** 扫描一行普通文本（不进入行内代码），命中图片标签时调用 replace。 */
function replaceInLine(line: string, replace: (placeholder: ImagePlaceholder) => string): string {
  let out = "";
  let at = 0;
  while (at < line.length) {
    if (line[at] === "`") {
      let run = 1;
      while (line[at + run] === "`") run += 1;
      const marker = "`".repeat(run);
      let search = at + run;
      let close = -1;
      while ((search = line.indexOf(marker, search)) !== -1) {
        // 恰好 run 个反引号才是闭合；更长的一串是另一段代码。
        if (line[search - 1] !== "`" && line[search + run] !== "`") {
          close = search;
          break;
        }
        search += 1;
      }
      if (close !== -1) {
        out += line.slice(at, close + run);
        at = close + run;
        continue;
      }
    }
    if (
      line[at] === "<" &&
      line.slice(at, at + 4).toLowerCase() === "<img" &&
      (line[at + 4] === undefined || /[\s/>]/.test(line[at + 4] ?? ""))
    ) {
      const close = line.indexOf(">", at + 4);
      if (close !== -1) {
        const raw = line.slice(at, close + 1);
        const placeholder = parseImagePlaceholder(raw);
        if (placeholder) {
          out += replace(placeholder);
          at = close + 1;
          continue;
        }
      }
    }
    out += line[at];
    at += 1;
  }
  return out;
}

/** 把普通 Markdown 正文里的 omp 图片标签替换成 replace 的结果；代码块和行内代码原样保留。 */
export function replaceImagePlaceholders(text: string, replace: (placeholder: ImagePlaceholder, index: number) => string): string {
  if (!/<img/i.test(text)) return text;
  let out = "";
  let index = 0;
  let fence: { char: string; length: number } | null = null;
  let start = 0;
  while (start <= text.length) {
    const end = text.indexOf("\n", start);
    const hasNewline = end !== -1;
    const line = text.slice(start, hasNewline ? end : text.length);
    const next = hasNewline ? end + 1 : text.length + 1;
    if (fence !== null) {
      out += line;
      const close = FENCE_CLOSE.exec(line);
      if (close && close[1]![0] === fence.char && close[1]!.length >= fence.length) fence = null;
    } else {
      const open = FENCE_OPEN.exec(line);
      if (open) {
        const marker = open[1]!;
        fence = { char: marker[0]!, length: marker.length };
        out += line;
      } else {
        out += replaceInLine(line, (placeholder) => replace(placeholder, index++));
      }
    }
    if (hasNewline) out += "\n";
    if (!hasNewline) break;
    start = next;
  }
  return out;
}

/** 列出普通正文里的 omp 图片标签（跳过代码）。 */
export function listImagePlaceholders(text: string): ImagePlaceholder[] {
  const found: ImagePlaceholder[] = [];
  replaceImagePlaceholders(text, (placeholder, _index) => {
    found.push(placeholder);
    return placeholder.raw;
  });
  return found;
}

/** 普通正文按 omp 图片标签切段（跳过代码），供不走 Markdown 的界面（如排队消息）画图片芯片。 */
export type ImageTextPart = string | ImagePlaceholder;

export function splitImagePlaceholders(text: string): ImageTextPart[] {
  if (!/<img/i.test(text)) return [text];
  const images: ImagePlaceholder[] = [];
  // NUL 不会出现在用户正文里，作为占位标记把 replace 回调的结果再切开。
  const marked = replaceImagePlaceholders(text, (placeholder, index) => {
    images.push(placeholder);
    return `\u0000${index}\u0000`;
  });
  if (images.length === 0) return [text];
  const parts: ImageTextPart[] = [];
  const pattern = /\u0000(\d+)\u0000/g;
  let last = 0;
  for (const match of marked.matchAll(pattern)) {
    const at = match.index ?? 0;
    if (at > last) parts.push(marked.slice(last, at));
    parts.push(images[Number(match[1])] ?? match[0]);
    last = at + match[0].length;
  }
  if (last < marked.length) parts.push(marked.slice(last));
  return parts;
}

/** 本地绝对路径（盘符或 POSIX 根）；UNC / 协议 URL / 相对路径为 false。 */
export function isAbsoluteLocalPath(path: string): boolean {
  return /^[a-zA-Z]:[\\/]/.test(path) || (path.startsWith("/") && !path.startsWith("//"));
}

/**
 * 把引用里的 href 规范成本地路径：支持 `file:///C:/x.png`、`C:\x.png` 和相对路径；
 * http(s)、local:// 和网络共享路径返回 null（不走本地图片读取）。
 */
export function imagePathFromHref(href: string): string | null {
  let value = href.trim();
  if (value === "") return null;
  if (/^file:/i.test(value)) {
    value = value.replace(/^file:\/\//i, "");
    if (/^\/[a-zA-Z]:[\\/]/.test(value)) value = value.slice(1);
    try {
      value = decodeURIComponent(value);
    } catch {
      // 不是合法 %XX 编码：按原文。
    }
    if (value === "" || value.startsWith("//") || value.startsWith("\\\\")) return null;
    return value;
  }
  // 其它协议（http、local、studio-preview…）不是本地文件；盘符 `C:` 不算协议。
  if (/^[a-zA-Z][a-zA-Z0-9+.-]*:/.test(value) && !/^[a-zA-Z]:[\\/]/.test(value)) return null;
  if (value.startsWith("//") || value.startsWith("\\\\")) return null;
  return value;
}

/** TSP md.marks 里带本地 href 的 `#N` 图片引用（omp 19.6）：图片路径、编号和悬停卡片里的像素尺寸。 */
export interface TspImageMark {
  readonly number: number;
  readonly href: string;
  readonly path: string;
  readonly width: number | null;
  readonly height: number | null;
}

/** 解析一条 md.marks 里的图片引用；不是本地图片引用返回 null。 */
export function parseTspImageMark(raw: unknown): TspImageMark | null {
  if (!isRecord(raw) || typeof raw.t !== "string" || typeof raw.href !== "string") return null;
  const path = imagePathFromHref(raw.href);
  if (path === null) return null;
  const number = /#(\d+)/.exec(raw.t)?.[1];
  if (number === undefined) return null;
  let width: number | null = null;
  let height: number | null = null;
  const hover = isRecord(raw.hovercard) ? raw.hovercard : null;
  const p = hover !== null && isRecord(hover.p) ? hover.p : null;
  const spans = p !== null && Array.isArray(p.spans) ? p.spans : [];
  for (const span of spans) {
    if (!isRecord(span) || typeof span.t !== "string") continue;
    const match = /^(\d+)\s*[×x]\s*(\d+)/.exec(span.t.trim());
    if (match) {
      width = Number(match[1]);
      height = Number(match[2]);
      break;
    }
  }
  return { number: Number(number), href: raw.href, path, width, height };
}
