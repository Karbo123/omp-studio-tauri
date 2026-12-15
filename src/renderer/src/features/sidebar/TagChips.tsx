// 标签的彩色标签片（Tab）：无 #；色相由标签内容 FNV-1a 哈希稳定得到（--tag-hue -> light-dark HSL）。
// 形状是左侧尖角的价格标签轮廓：固定的 SVG 尖角 + 右侧圆角矩形主体共用同一条描边和填充，避免重叠图形出现折角。
// 行内标签自动换行；标签筛选条和标签编辑对话框复用同一套变色 / 形状。
import type { CSSProperties } from "react";
import type { TFunction } from "../../../../shared/i18n/index.ts";
import { normalizeTag, tagHue, tagKey } from "../../../../shared/ui/sidebar-model.ts";

/** 把标签色相写成 inline CSS 变量；颜色在 sidebar.css 里按主题（light-dark）从 --tag-hue 算出。 */
export function tagHueStyle(raw: string): CSSProperties {
  return { "--tag-hue": String(tagHue(raw)) } as CSSProperties;
}

// 10×20 的左侧尖角轮廓：圆角尖头 + 圆角肩部，右边缘与主体无缝拼接。
const TAG_TIP_LINE =
  "M 10 0.5 H 7.8 C 7.2 0.5 6.8 0.8 6.2 1.5 L 1.3 7 C 0.75 7.8 0.5 8.8 0.5 10 C 0.5 11.2 0.75 12.2 1.3 13 L 6.2 18.5 C 6.8 19.2 7.2 19.5 7.8 19.5 H 10";
const TAG_TIP_FILL = `${TAG_TIP_LINE} Z`;

/** 标签片的尖角部分；填充和描边都用当前标签的 CSS 变量（light-dark 跟随主题）。 */
export function TagTip() {
  return (
    <svg className="sb-tag-tip" viewBox="0 0 10 20" aria-hidden="true" focusable="false">
      <path className="sb-tag-tip-fill" d={TAG_TIP_FILL} />
      <path className="sb-tag-tip-line" d={TAG_TIP_LINE} />
    </svg>
  );
}

/** 标签片内容：尖角 + 右侧圆角主体 + 标签文字；小圆点绝对定位压在尖角与主体交界处（不占主体布局）。 */
export function TagShape({ tag }: { tag: string }) {
  return (
    <>
      <TagTip />
      <span className="sb-tag-body">
        <span className="sb-tag-chip-text">{normalizeTag(tag)}</span>
      </span>
      <span className="sb-tag-dot" aria-hidden="true" />
    </>
  );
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
  const label = normalizeTag(tag);
  return (
    <span
      className="sb-tag-chip"
      data-hue={tagHue(tag)}
      style={tagHueStyle(tag)}
      data-testid={testId}
      title={title ?? label}
    >
      <TagShape tag={tag} />
    </span>
  );
}

/** 任务 / 会话行下面的标签区：tags 为空时不占位；多标签自动换行。 */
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
