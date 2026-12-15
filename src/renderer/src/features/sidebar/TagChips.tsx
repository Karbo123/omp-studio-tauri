// 标签的彩色标签片（Tab）：无 #；色相由标签内容 FNV-1a 哈希稳定得到（--tag-hue -> light-dark HSL）。
// 形状是左侧尖角 + 右侧圆角矩形的价格标签轮廓：五处转角统一 4px 圆角（内层同圆心 3px 圆角），斜边按法线内缩 1px，
// 描边四周等宽；行内标签自动换行，筛选条和编辑对话框复用同一套变色 / 形状。
import type { CSSProperties } from "react";
import type { TFunction } from "../../../../shared/i18n/index.ts";
import { normalizeTag, tagHue, tagKey } from "../../../../shared/ui/sidebar-model.ts";

/** 把标签色相写成 inline CSS 变量；颜色在 sidebar.css 里按主题（light-dark）从 --tag-hue 算出。 */
export function tagHueStyle(raw: string): CSSProperties {
  return { "--tag-hue": String(tagHue(raw)) } as CSSProperties;
}

/**
 * 标签片内容：外轮廓（.sb-tag-outline）+ 不透明表面底上的淡染填充（.sb-tag-fill）+ 标签文字；
 * 两层各自连续，内层是与外轮廓同圆心、半径小 1px 的形状，斜边也按法线内缩 1px，所以描边各处等宽。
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
