// 折叠区域：展开时高度从 0 长到内容高、收起时缩回 0 再卸载（不是瞬间出现/消失）。
// 用 grid-template-rows 0fr <-> 1fr 的动画（motion.css 的 .reveal），不用量高度；
// 只在动画进行中裁剪溢出，平时不裁，里面的焦点环和弹层照常显示。
import { useState, type ReactNode } from "react";
import { prefersReducedMotion, usePresence } from "./presence.ts";

interface RevealProps {
  open: boolean;
  children: ReactNode;
  className?: string | undefined;
  /** 透传给外层，测试和 aria-controls 用。 */
  id?: string | undefined;
  testId?: string | undefined;
}

export function Reveal({ open, children, className, id, testId }: RevealProps) {
  const presence = usePresence(open);
  // 首次渲染就是展开的（启动时、切任务时）不放展开动画，只有用户展开才放。
  const [entering, setEntering] = useState(!open);
  if (!presence.mounted) {
    if (!entering) setEntering(true);
    return null;
  }
  // 减少动效时 --dur-base 是 0ms；Chromium 对 0ms 动画不发 animationend，phase 会一直留着，
  // data-transient-clip 的 overflow: hidden 会把待办浮层这类子元素裁成一条。直接不进入 phase。
  const phase = prefersReducedMotion() ? undefined : presence.closing ? "exit" : entering ? "enter" : undefined;
  return (
    <div
      id={id}
      data-testid={testId}
      className={className ? `reveal ${className}` : "reveal"}
      data-phase={phase}
      onAnimationEnd={(event) => {
        if (event.target !== event.currentTarget) return;
        if (presence.closing) presence.exitProps.onAnimationEnd(event);
        else setEntering(false);
      }}
    >
      {/* 动画期间的 overflow: hidden 只是为了让内容随高度收起，不是真正的可见边界：
      Popover.tsx 的 clipRect 跳过带 data-transient-clip 的祖先，否则在动画中打开浮层会把可用高度算成 0。 */}
      <div className="reveal-inner" data-transient-clip={phase === undefined ? undefined : ""}>
        {children}
      </div>
    </div>
  );
}
