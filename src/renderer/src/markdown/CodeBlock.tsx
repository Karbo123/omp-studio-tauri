// 代码块（spec 4.10）：头部语言名 + 复制；围栏闭合后才高亮（只改颜色）；全文显示（omp 的 md 节点不限行数）。
// ```svg 和 ```mermaid 围栏闭合后画成图，头部多一个切回源码的按钮。
// 任务对话区里（CodeQuoteCtx，spec 4.11）复制后面还有"引用到输入框"：围栏闭合后才出现；
// html / svg / mermaid / markdown 再多一个"在侧栏预览"（CodePreviewCtx，code-preview.ts）。
import { memo, useCallback, useEffect, useMemo, useRef, useState, type CSSProperties, type ReactNode } from "react";
import type { TaskId } from "../../../shared/ipc.ts";
import { findPathCandidates, parsePathSelector } from "../../../shared/path-links.ts";
import { useT } from "../i18n/use-t.ts";
import { Code, PanelRight, Quote } from "../icons.tsx";
import { CopyGlyph, useCopy } from "../ui/CopyGlyph.tsx";
import { previewKind, usePreviewCode } from "./code-preview.ts";
import { useQuoteCode } from "./code-quote.ts";
import { onThemeChange } from "../ui/theme-change.ts";
import { useHighlighted } from "./highlight.ts";
import { resolveLanguage } from "./highlight-languages.ts";
import { tokenProps } from "./highlight-tokens.ts";
import { useMermaid } from "./mermaid.ts";
import { PathText } from "./PathText.tsx";
import { figurePalette, prepareMermaidSvg, prepareSvg, svgDataUrl } from "./svg-figure.ts";

function lineClass(line: string, isDiff: boolean): string {
  if (!isDiff) return "md-line";
  if (line.startsWith("+") && !line.startsWith("+++")) return "md-line md-diff-add";
  if (line.startsWith("-") && !line.startsWith("---")) return "md-line md-diff-del";
  return "md-line";
}

interface CodeBlockProps {
  code: string;
  lang: string;
  closed: boolean;
  /**
   * 图（svg / mermaid）显示图还是源码由外面定（侧栏预览页的 `渲染 / 源码`），头部不再有自己的 <> 按钮；
   * 缺省时由头部的 <> 切换。
   */
  view?: "figure" | "source" | undefined;
  /** 对话所属任务：给出时，代码块里的真实路径也能点击。 */
  taskId?: TaskId | undefined;
  /** 预览页从路径链接带过来的行号 / 范围；滚动并高亮这些行。 */
  focusLine?: number | undefined;
  focusEndLine?: number | undefined;
  focusColumn?: number | undefined;
  /** 文件预览里显示行号栏；对话里的代码块保持原样（false / 缺省）。 */
  showLineNumbers?: boolean | undefined;
  /** 同一链接再次点击时递增，强制重新滚动到 focusLine（哪怕行号没变）。 */
  focusSeq?: number | undefined;
}

export const CodeBlock = memo(function CodeBlock({
  code,
  lang,
  closed,
  view,
  taskId,
  focusLine,
  focusEndLine,
  focusColumn,
  showLineNumbers = false,
  focusSeq,
}: CodeBlockProps) {
  const t = useT();
  const { copied, copy } = useCopy();
  const quote = useQuoteCode();
  const preview = usePreviewCode();
  const previewAs = preview !== null && closed ? previewKind(lang) : null;
  // ```svg 围栏闭合后画成图（svg-figure.ts）；```mermaid 先在 worker 里画成 SVG（mermaid.ts），画好之前照常显示源码。
  // 头部的 <> 切回源码，画不出来时也退回源码。
  const kind = closed ? lang.toLowerCase() : "";
  const figure = kind === "svg" || kind === "mermaid";
  const mermaid = useMermaid(kind === "mermaid" ? code : null);
  const [showSource, setShowSource] = useState(false);
  const [imageFailed, setImageFailed] = useState(false);
  const failed = imageFailed || (mermaid !== null && "error" in mermaid);
  const mermaidSvg = mermaid !== null && "svg" in mermaid ? mermaid.svg : null;
  const prepare = useCallback(
    (style: CSSStyleDeclaration) =>
      mermaidSvg === null
        ? prepareSvg(code, figurePalette(style))
        : prepareMermaidSvg(mermaidSvg, { bg: token(style, "--bg-tool"), fg: token(style, "--text") }),
    [code, mermaidSvg],
  );
  const ready = figure && !failed && (kind === "svg" || mermaidSvg !== null);
  const drawing = ready && (view === undefined ? !showSource : view === "figure");
  const tokens = useHighlighted(code, closed && !drawing ? lang : null);
  const lines = useMemo(() => code.split("\n"), [code]);
  // 代码块里路径和行号常分两行（`workflow.ts` 换行 `:1-120`）：把下一行的纯行号后缀挂到上一行末尾的路径上。
  const lineSelectors = useMemo(() => {
    const selectors: (string | undefined)[] = [];
    if (taskId === undefined || drawing) return selectors;
    for (let index = 0; index < lines.length - 1; index += 1) {
      const line = lines[index] ?? "";
      const next = (lines[index + 1] ?? "").trim();
      if (!/^[:#]/.test(next)) continue;
      const parsed = parsePathSelector(next);
      if (parsed === null) continue;
      const candidates = findPathCandidates(line);
      const last = candidates.at(-1);
      if (last === undefined || last.selector !== undefined) continue;
      if (line.slice(last.end).trim() !== "") continue;
      selectors[index] = next;
    }
    return selectors;
  }, [drawing, lines, taskId]);
  const isDiff = resolveLanguage(lang) === "diff";
  const focusFrom = focusLine ?? 0;
  const focusTo = Math.max(focusFrom, focusEndLine ?? focusFrom);
  const focusRef = useRef<HTMLSpanElement | null>(null);

  useEffect(() => {
    if (focusFrom <= 0 || drawing) return;
    focusRef.current?.scrollIntoView({ block: focusTo - focusFrom <= 15 ? "center" : "start" });
  }, [focusFrom, focusTo, focusSeq, code, drawing]);

  const lineContent = (line: string, index: number, extraSelector?: string): ReactNode => {
    if (taskId === undefined || drawing) {
      return tokens?.[index]
        ? tokens[index].map((token, i) => (
            <span key={i} {...tokenProps(token)}>
              {token.text}
            </span>
          ))
        : line;
    }
    const candidates = findPathCandidates(line);
    if (candidates.length === 0) {
      return tokens?.[index]
        ? tokens[index].map((token, i) => (
            <span key={i} {...tokenProps(token)}>
              {token.text}
            </span>
          ))
        : line;
    }
    const parts: ReactNode[] = [];
    let cursor = 0;
    for (const [at, candidate] of candidates.entries()) {
      if (candidate.start > cursor) parts.push(line.slice(cursor, candidate.start));
      const suffix =
        candidate.selector !== undefined && line.startsWith(candidate.selector, candidate.end)
          ? candidate.selector
          : "";
      parts.push(
        <PathText
          key={`${index}:${at}`}
          text={line.slice(candidate.start, candidate.end)}
          taskId={taskId}
          selector={candidate.selector ?? (at === candidates.length - 1 ? extraSelector : undefined)}
          code
        />,
      );
      cursor = candidate.end + suffix.length;
    }
    if (cursor < line.length) parts.push(line.slice(cursor));
    return parts;
  };

  return (
    <div className="md-codeblock" data-anchor data-testid="codeblock" data-figure={drawing || undefined}>
      <div className="md-codehead">
        <span className="md-codelang">{lang === "" ? "text" : lang}</span>
        <span className="md-codeactions">
          {ready && view === undefined && (
            <button
              type="button"
              className="md-codebtn"
              aria-pressed={showSource}
              aria-label={t("code.source")}
              title={t("code.source")}
              data-testid="codeblock-source"
              onClick={() => setShowSource((value) => !value)}
            >
              <Code size={14} />
            </button>
          )}
          <button
            type="button"
            className="md-codebtn"
            onClick={() => copy(code)}
            aria-label={t("code.copy")}
            title={t("code.copy")}
          >
            <CopyGlyph copied={copied} size={14} />
          </button>
          {quote !== null && closed && (
            <button
              type="button"
              className="md-codebtn"
              onClick={() => quote(code, lang)}
              aria-label={t("code.quote")}
              title={t("code.quote")}
              data-testid="codeblock-quote"
            >
              <Quote size={14} />
            </button>
          )}
          {preview !== null && previewAs !== null && (
            <button
              type="button"
              className="md-codebtn"
              onClick={() => preview(code, previewAs)}
              aria-label={t("code.preview")}
              title={t("code.preview")}
              data-testid="codeblock-preview"
            >
              <PanelRight size={14} />
            </button>
          )}
        </span>
      </div>
      {drawing ? (
        <>
          <FigureImage prepare={prepare} alt={t("code.figure")} onFail={() => setImageFailed(true)} />
          {/* 回答"复制纯文本"时取这份源码（markdown.css 的 data-copying） */}
          <pre className="md-figure-source">{code}</pre>
        </>
      ) : (
        <>
          {failed && <p className="md-figure-note">{t("code.figureFailed")}</p>}
          <pre
            className="md-codebody"
            data-line-numbers={showLineNumbers || undefined}
            style={
              showLineNumbers
                ? ({ "--line-gutter-w": `calc(${String(lines.length).length}ch + 16px)` } as CSSProperties)
                : undefined
            }
          >
            <code>
              {lines.map((line, index) => {
                const focused = focusFrom > 0 && index + 1 >= focusFrom && index + 1 <= focusTo;
                return (
                  <span
                    key={index}
                    ref={index + 1 === focusFrom ? focusRef : undefined}
                    className={showLineNumbers ? `${lineClass(line, isDiff)} md-line-row` : lineClass(line, isDiff)}
                    data-line={index + 1}
                    data-focus={focused || undefined}
                    data-column={focused ? focusColumn : undefined}
                  >
                    {showLineNumbers ? (
                      <>
                        <span className="md-line-num" aria-hidden="true">
                          {index + 1}
                        </span>
                        <span className="md-line-code">{lineContent(line, index, lineSelectors[index])}</span>
                      </>
                    ) : (
                      <>
                        {lineContent(line, index, lineSelectors[index])}
                        {"\n"}
                      </>
                    )}
                  </span>
                );
              })}
            </code>
          </pre>
        </>
      )}
    </div>
  );
});

function token(style: CSSStyleDeclaration, name: string): string {
  return style.getPropertyValue(name).trim();
}

/** 图本身：<img> 显示（不执行脚本、不加载外部资源）；切换主题时按新颜色重画。 */
function FigureImage({
  prepare,
  alt,
  onFail,
}: {
  prepare: (style: CSSStyleDeclaration) => string;
  alt: string;
  onFail: () => void;
}) {
  const [theme, setTheme] = useState(0);
  useEffect(() => onThemeChange(() => setTheme((value) => value + 1)), []);
  // eslint-disable-next-line react-hooks/exhaustive-deps
  const src = useMemo(() => svgDataUrl(prepare(getComputedStyle(document.documentElement))), [prepare, theme]);
  return (
    <div className="md-figure">
      <img src={src} alt={alt} data-testid="codeblock-figure" onError={onFail} />
    </div>
  );
}
