// 标签视图的筛选胶囊：按 organize.tags 顺序显示 #tag，点击切换；选中多个取交集。
// 有选中时最前显示「清除筛选」。没有任何标签时 bar 不占位（由调用方隐藏）。
import type { TFunction } from "../../../../shared/i18n/index.ts";
import { tagKey } from "../../../../shared/ui/sidebar-model.ts";
import { Close } from "../../icons.tsx";
import { tagColorIndex } from "./TagChips.tsx";

export function TagBar({
  tags,
  selected,
  onToggle,
  onClear,
  t,
}: {
  tags: readonly string[];
  /** 当前选中的标签显示名（按点击顺序或字典顺序都行，比较按规范化 key）。 */
  selected: readonly string[];
  onToggle(tag: string): void;
  onClear(): void;
  t: TFunction;
}) {
  if (tags.length === 0 && selected.length === 0) return null;
  const selectedKeys = new Set(selected.map(tagKey));
  return (
    <div className="sb-tag-bar" role="group" aria-label={t("sidebar.tagsAll")} data-testid="sidebar-tag-bar">
      {selected.length > 0 && (
        <button
          type="button"
          className="sb-tag-clear"
          title={t("sidebar.tagsClear")}
          aria-label={t("sidebar.tagsClear")}
          data-testid="sidebar-tags-clear"
          onClick={onClear}
        >
          <Close size={12} />
          <span>{t("sidebar.tagsClear")}</span>
        </button>
      )}
      {tags.map((tag) => (
        <button
          key={tagKey(tag)}
          type="button"
          className="sb-tag-pill"
          data-color={tagColorIndex(tag)}
          data-testid={`sidebar-tag-${tagKey(tag)}`}
          aria-pressed={selectedKeys.has(tagKey(tag))}
          onClick={() => onToggle(tag)}
        >
          #{tag}
        </button>
      ))}
    </div>
  );
}
