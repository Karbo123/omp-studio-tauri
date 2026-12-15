// 长内容的左侧折叠轨：思考链 / 工具卡片展开很长时，用户滚到中段也能直接点左边细线收起整块，不用滚回顶部找箭头。
// 默认仍然展开；只有可折叠且展开的内容才渲染。细线沿用 Studio 过程区的 1px --border 引导线，悬停 / 键盘聚焦时加粗提亮；
// 连续工具组的组员共用 group，鼠标移到任意一段组引导线上时整条竖线的所有分段一起加粗。
import type { MouseEvent, PointerEvent } from "react";

function setRunGroupHover(button: HTMLElement, group: string, hovered: boolean): void {
  const scope = button.closest(".tsp-surface") ?? document;
  for (const rail of scope.querySelectorAll<HTMLElement>(".tsp-fold-rail.tsp-run-rail")) {
    if (rail.dataset.runGroup !== group) continue;
    if (hovered) rail.dataset.hover = "";
    else delete rail.dataset.hover;
  }
}

export function FoldRail({
  label,
  onCollapse,
  className,
  group,
}: {
  label: string;
  onCollapse(): void;
  className?: string;
  /** 连续工具组共用的 id（只有 tsp-run-rail 传）：悬停任意一段时整条组引导线一起变粗。 */
  group?: string;
}) {
  const onClick = (event: MouseEvent<HTMLButtonElement>) => {
    event.stopPropagation();
    onCollapse();
  };
  const onPointerEnter = (event: PointerEvent<HTMLButtonElement>) => {
    if (group !== undefined) setRunGroupHover(event.currentTarget, group, true);
  };
  const onPointerLeave = (event: PointerEvent<HTMLButtonElement>) => {
    if (group === undefined) return;
    const related = event.relatedTarget;
    if (
      related instanceof Element &&
      related.closest(".tsp-fold-rail.tsp-run-rail")?.getAttribute("data-run-group") === group
    ) {
      return;
    }
    setRunGroupHover(event.currentTarget, group, false);
  };
  const clearHover = (event: PointerEvent<HTMLButtonElement>) => {
    if (group !== undefined) setRunGroupHover(event.currentTarget, group, false);
  };
  return (
    <button
      type="button"
      className={className === undefined ? "tsp-fold-rail" : `tsp-fold-rail ${className}`}
      data-run-group={group}
      aria-label={label}
      title={label}
      onClick={onClick}
      onPointerEnter={onPointerEnter}
      onPointerLeave={onPointerLeave}
      onPointerCancel={clearHover}
    >
      <span className="tsp-fold-rail-line" aria-hidden="true" />
    </button>
  );
}
