// 标签的彩色胶囊：标签按规范化名字稳定映射到 --chart-1...--chart-6，列表行和标签筛选条共用同一套配色。
// 行内胶囊按可用宽度自动换行（双行 / 多行），单条太长的标签在胶囊里省略。
import type { TFunction } from "../../../../shared/i18n/index.ts";
import { normalizeTag, tagKey } from "../../../../shared/ui/sidebar-model.ts";

/** 标签颜色序号（1...6）：只由标签身份决定，同一标签在任何视图颜色一致。 */
export function tagColorIndex(raw: string): number {
  let hash = 0;
  for (const char of tagKey(raw)) {
    hash = (Math.imul(hash, 31) + (char.codePointAt(0) ?? 0)) >>> 0;
  }
  return (hash % 6) + 1;
}

export function TagChip({
  tag,
  testId,
  title,
}: {
  tag: string;
  testId?: string;
  title?: string;
}) {
  const label = `#${normalizeTag(tag)}`;
  return (
    <span
      className="sb-tag-chip"
      data-color={tagColorIndex(tag)}
      data-testid={testId}
      title={title ?? label}
    >
      <span className="sb-tag-chip-text">{label}</span>
    </span>
  );
}

/** 任务 / 会话行下面的标签胶囊区：tags 为空时不占位；多标签自动换行。 */
export function TagChips({
  tags,
  t,
}: {
  tags: readonly string[];
  t: TFunction;
}) {
  if (tags.length === 0) return null;
  const text = t("sidebar.tagsTooltip", { tags: tags.join(", ") });
  return (
    <span
      className="sb-row-tags"
      data-testid="sidebar-row-tags"
      role="img"
      title={text}
      aria-label={text}
    >
      {tags.map((tag) => (
        <TagChip key={tagKey(tag)} tag={tag} testId="sidebar-tag-chip" />
      ))}
    </span>
  );
}
