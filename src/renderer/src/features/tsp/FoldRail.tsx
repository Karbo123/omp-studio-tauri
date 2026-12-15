// 长内容的左侧折叠轨：思考链 / 工具卡片展开很长时，用户滚到中段也能直接点左边细线收起整块，不用滚回顶部找箭头。
// 默认仍然展开；只有可折叠且展开的内容才渲染。细线沿用 Studio 过程区的 1px --border 引导线，悬停 / 键盘聚焦时提亮。
import type { MouseEvent } from "react";

export function FoldRail({ label, onCollapse }: { label: string; onCollapse(): void }) {
  const onClick = (event: MouseEvent<HTMLButtonElement>) => {
    event.stopPropagation();
    onCollapse();
  };
  return (
    <button type="button" className="tsp-fold-rail" aria-label={label} title={label} onClick={onClick}>
      <span className="tsp-fold-rail-line" aria-hidden="true" />
    </button>
  );
}
