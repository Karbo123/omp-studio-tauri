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

/**
 * 标签片内容：外轮廓（.sb-tag-outline）+ 内层填充（.sb-tag-fill）+ 标签文字；
 * 轮廓和填充各自都是完整的一层（左侧尖角 + 右侧圆角由同一个裁剪形状定义），不再拼接尖角和主体两段边框 / 填充。
 * 小圆点绝对定位压在尖角与主体交界处（不占主体布局）。
 */
export function TagShape({ tag }: { tag: string }) {
  return (
    <>
      <span className="sb-tag-outline" aria-hidden="true" />
      <span className="sb-tag-fill" aria-hidden="true" />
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
