// 行数夹紧（card / tool 的 collapsed + preview，ansi / code 的 preview）：内容超过 N 行时只露出头（lines）或尾（tail），
// 渐隐收口，下面（lines）或上面（tail）一个"N more lines"按钮（文字是 omp 原样的英文，见 labels.ts）。行高取自 --tsp-lh；超出不到一行的零头不算。
// 知道逻辑行数的内容（ansi / code）传 lineCount、children 写成函数：夹紧时只画露出的那几行，被跳过的行直接按行数计入"N more"。
import { useContext, useLayoutEffect, useRef, useState, type CSSProperties, type ReactNode } from "react";
import { flushSync } from "react-dom";
import { ChevronDown } from "../../icons.tsx";
import { Button } from "../../ui/controls.tsx";
import { OverlayChromeContext } from "./interactive/overlay-chrome.ts";
import { labels } from "./labels.ts";
import { onPaneMotionSettled, paneMotionHeld } from "../../ui/pane-motion.ts";

interface ClampProps {
  /** 夹紧到几行；null = 不夹。 */
  lines: number | null;
  /** 露出末尾几行（bash 输出）而不是开头。 */
  tail?: boolean;
  /** 点按钮：有就调它（展开祖先），没有就本地展开/收起。 */
  onExpand?: (() => void) | undefined;
  className?: string | undefined;
  /** 内容的逻辑行数（配合函数 children）：超过 lines 时 children 拿到要画的行数（头或尾 n 行；null = 全画），
   *  "N more" = 没画的行数 + 画出的那几行折行后超出的行数。 */
  lineCount?: number | undefined;
  children: ReactNode | ((shown: number | null) => ReactNode);
}

/** 用户气泡超过这么多行就折叠：主聊天和面板里的 Transcript 共用同一个数。 */
export const USER_BUBBLE_LINES = 12;

function lineHeight(el: HTMLElement): number {
  const value = Number.parseFloat(getComputedStyle(el).getPropertyValue("--tsp-lh"));
  return Number.isFinite(value) && value > 0 ? value : 20;
}

export function Clamp({ lines, tail = false, onExpand, className, lineCount, children }: ClampProps) {
  const inner = useRef<HTMLDivElement>(null);
  const [measured, setMeasured] = useState(0);
  const [expanded, setExpanded] = useState(false);
  const chrome = useContext(OverlayChromeContext);
  const jobs = chrome?.role === "jobs";
  const active = lines !== null && lines > 0 && !(expanded && onExpand === undefined);

  useLayoutEffect(() => {
    const el = inner.current;
    if (!el || lines === null) {
      setMeasured(0);
      return;
    }
    // 挂载 / 从隐藏的视图切回来时不同步量（content-visibility:auto 跳过的块会被强制排版）：ResizeObserver 第一次回调
    // 在浏览器自己排版之后、绘制之前，用它给的高度；flushSync 让夹紧在同一帧画出来，不闪一帧没夹的。
    const apply = (height: number, sync: boolean) => {
      const lh = lineHeight(el);
      // 零头不到四分之一行的不算被藏起来的行。
      const extra = (height - lines * lh) / lh;
      const next = extra > 0.25 ? Math.ceil(extra - 0.25) : 0;
      if (sync) flushSync(() => setMeasured(next));
      else setMeasured(next);
    };
    let pending = false;
    const observer = new ResizeObserver(([entry]) => {
      // 主区逐帧变宽时不要每个代码块 / 卡片每帧都 flushSync 重渲染；动画结束量一次。
      if (paneMotionHeld()) {
        pending = true;
        return;
      }
      apply(entry!.contentRect.height, true);
    });
    observer.observe(el);
    const stopPaneSettled = onPaneMotionSettled(() => {
      if (!pending || !el.isConnected) return;
      pending = false;
      apply(el.getBoundingClientRect().height, false);
    });
    return () => {
      observer.disconnect();
      stopPaneSettled();
    };
  }, [lines, expanded]);

  const skipped = active && lines !== null && lineCount !== undefined ? Math.max(0, lineCount - lines) : 0;
  const hidden = skipped + measured;
  const clamped = active && hidden > 0;
  const style: CSSProperties | undefined = clamped ? { maxHeight: `calc(${lines} * var(--tsp-lh))` } : undefined;
  const label = (
    <Button
      variant="quiet"
      size="sm"
      className="tsp-more"
      data-tail={tail || undefined}
      onClick={(event) => {
        event.stopPropagation();
        if (onExpand) onExpand();
        else setExpanded(true);
      }}
    >
      {jobs && chrome !== null
        ? chrome.t(tail ? "tspi.jobsEarlierLines" : "tspi.jobsMoreLines", { count: hidden })
        : tail
          ? labels.earlierLines(hidden)
          : labels.moreLines(hidden)}
      <ChevronDown size={12} />
    </Button>
  );
  return (
    <div className={className} data-clamped={clamped || undefined}>
      {clamped && tail && label}
      <div
        className="tsp-clamp"
        data-tail={tail || undefined}
        data-on={clamped || undefined}
        data-clip={clamped ? "collapsed" : undefined}
        style={style}
      >
        <div ref={inner}>{typeof children === "function" ? children(skipped > 0 ? lines : null) : children}</div>
      </div>
      {clamped && !tail && label}
      {!active && expanded && onExpand === undefined && lines !== null && hidden > 0 && (
        <Button variant="quiet" size="sm" className="tsp-more" onClick={() => setExpanded(false)}>
          {jobs && chrome !== null ? chrome.t("tspi.jobsShowLess") : labels.showLess}
        </Button>
      )}
    </div>
  );
}
