// 标签视图的筛选标签片：按 organize.tags 顺序显示（无 #），点击切换；选中多个取交集。
// 色相由标签内容哈希稳定得到；形状 / 配色与行内标签一致（左侧尖角 + 右侧圆角主体 + 小圆点）。
// 有选中时最前显示「清除筛选」。没有任何标签时 bar 不占位（由调用方隐藏）。
import type { CSSProperties } from "react";
import type { TFunction } from "../../../../shared/i18n/index.ts";
import { tagHue, tagKey } from "../../../../shared/ui/sidebar-model.ts";
import { Close } from "../../icons.tsx";
import { TagShape } from "./TagChips.tsx";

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
          data-hue={tagHue(tag)}
          style={{ "--tag-hue": String(tagHue(tag)) } as CSSProperties}
          data-testid={`sidebar-tag-${tagKey(tag)}`}
          aria-pressed={selectedKeys.has(tagKey(tag))}
          onClick={() => onToggle(tag)}
        >
          <TagShape tag={tag} />
        </button>
      ))}
    </div>
  );
}
