// 展开动画：从折叠切换到展开时，让内容从上往下展开（高度 0 → 实际高度，同时淡入），
// 折叠收起仍然是立即卸掉；减少动效时 --dur-base 为 0，直接跳过。用 Web Animations API 直接动画现有内容元素，
// 不给节点套额外 wrapper，避免打断 tsp.css 里大量依赖父子关系的布局选择器。
import { useLayoutEffect, useRef, type RefObject } from "react";
import { useReducedMotion } from "./use-clock.ts";

const UNFOLD_EASE = "cubic-bezier(0.22, 1, 0.36, 1)";
const DEFAULT_UNFOLD_MS = 200;

/** CSS 时间值（`.2s` / `200ms`）换算成 Web Animations 需要的毫秒。 */
function cssTimeToMs(raw: string): number {
  const text = raw.trim();
  if (text === "") return DEFAULT_UNFOLD_MS;
  const value = Number.parseFloat(text);
  if (!Number.isFinite(value)) return 0;
  return text.endsWith("ms") ? value : text.endsWith("s") ? value * 1000 : value;
}

/** 给刚展开的元素放一次从上往下的展开动画；元素本身在动画结束后回到正常高度 auto。 */
export function unfoldElement(element: HTMLElement, fromHeight = 0): void {
  if (typeof element.animate !== "function") return;
  const height = element.getBoundingClientRect().height;
  if (height <= 0) return;
  const start = Math.max(0, Math.min(fromHeight, height));
  if (height - start < 1) return;
  const duration = cssTimeToMs(getComputedStyle(element).getPropertyValue("--dur-base"));
  if (duration <= 0) return;
  element.animate(
    [
      { height: `${start}px`, opacity: start === 0 ? 0 : 1, overflow: "hidden" },
      { height: `${height}px`, opacity: 1, overflow: "hidden" },
    ],
    { duration, easing: UNFOLD_EASE },
  );
}

/** 监听 open 从 false → true（首次挂载不算），用 ref 绑到展开的内容容器上。
 *  折叠时如果原本就露着预览（Clamp），从预览的可见高度接着展开，不从 0 再弹一次。 */
export function useUnfold<T extends HTMLElement>(open: boolean): RefObject<T | null> {
  const ref = useRef<T | null>(null);
  const previous = useRef(open);
  const lastHeight = useRef(0);
  const reduced = useReducedMotion();
  useLayoutEffect(() => {
    const element = ref.current;
    const wasOpen = previous.current;
    previous.current = open;
    // 已经展开着的普通重画不动 DOM；只在 open 变化（或折叠态下内容变了）时重新量可见高度。
    if (wasOpen && open) return;
    const clip = element?.closest<HTMLElement>(".tsp-clamp") ?? null;
    const visibleHeight = element === null ? 0 : (clip ?? element).getBoundingClientRect().height;
    const startHeight = lastHeight.current;
    lastHeight.current = visibleHeight;
    if (!open || wasOpen || reduced || element === null) return;
    unfoldElement(element, startHeight);
  });
  return ref;
}
