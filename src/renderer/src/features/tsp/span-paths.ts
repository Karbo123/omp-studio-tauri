// TSP 的 spans 有时会把一条完整路径拆成相邻的几段（最典型：omp 的 omp.tool.file 文件胶囊把目录放在
// `dim` 片段里、文件名放在带 file:// href 的 `strong` 片段里）。逐段做路径识别只会把目录当文件夹链接；
// 这里先把相邻片段拼回整条路径，让调用方按完整路径解析和链接。
import type { TspSpan, TspText } from "../../../../shared/tsp/tsp.generated.ts";
import { findPathCandidates } from "../../../../shared/path-links.ts";
import { cleanGlyphs, spanTokens } from "./span-tokens.ts";

/** 最多把几段拼在一起（目录 + 文件名 + 行号后缀足够，避免扫太长）。 */
const MAX_RUN = 6;

export interface SpanPathRun {
  /** 起始片段下标（含）。 */
  start: number;
  /** 结束片段下标（含）。 */
  end: number;
  /** 拼起来的完整路径文字（已去掉图标码位）。 */
  text: string;
}

/** 整段文字就是一个路径候选（允许尾部带 `:12-20` 选择器）时返回原文，否则 null。 */
export function wholeSpanPathText(value: string): string | null {
  if (value === "" || /\s/.test(value)) return null;
  if (!/[\\/]/.test(value) && !/^~/.test(value) && !/^[A-Za-z]:/.test(value)) return null;
  const candidate = findPathCandidates(value).find(
    (item) => item.start === 0 && item.end + (item.selector?.length ?? 0) === value.length,
  );
  return candidate === undefined ? null : value;
}

interface Part {
  text: string;
  mergeable: boolean;
}

function partOf(span: TspSpan | string): Part {
  if (typeof span === "string") {
    const text = cleanGlyphs(span);
    return { text, mergeable: text !== "" && !/\s/.test(text) };
  }
  const tokens = spanTokens(span.s);
  if (tokens.includes("hide") || tokens.includes("key")) return { text: "", mergeable: false };
  // 只有 omp 给文件路径的 file:// href 可以参与合并；http(s) 等别的链接保持原样。
  if (span.href !== undefined && !/^file:\/\//i.test(span.href)) return { text: "", mergeable: false };
  const text = cleanGlyphs(span.t);
  return { text, mergeable: text !== "" && !/\s/.test(text) };
}

/**
 * 找出相邻片段拼成完整路径的区段，键是区段起始下标。
 * 从前往后贪心取最长能拼成路径的区段（例如 `dir/` + `file.ts` + `:1-20`）。
 */
export function planSpanPathRuns(text: TspText | undefined): Map<number, SpanPathRun> {
  const runs = new Map<number, SpanPathRun>();
  if (text === undefined || typeof text === "string") return runs;
  const parts = text.map(partOf);
  let index = 0;
  while (index < parts.length) {
    let found: SpanPathRun | null = null;
    if (parts[index]?.mergeable === true) {
      let combined = "";
      for (let end = index; end < parts.length && end - index + 1 <= MAX_RUN; end += 1) {
        const part = parts[end];
        if (part?.mergeable !== true) break;
        combined += part.text;
        if (end > index && wholeSpanPathText(combined) !== null) {
          found = { start: index, end, text: combined };
        }
      }
    }
    if (found !== null) {
      runs.set(index, found);
      index = found.end + 1;
    } else {
      index += 1;
    }
  }
  return runs;
}
