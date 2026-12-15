// `:::` rich block 里需要交互的几个容器：details 折叠、tabs 页签、columns 并排、cards 网格。
// 外观复用 Studio 的 Disclosure / Reveal / Tabs（ui/controls.tsx）和 markdown.css 的 .md-directive 样式。
import { useId, useState, type ReactNode } from "react";
import { Badge, Disclosure, Tabs, tabPanelProps } from "../ui/controls.tsx";
import { Reveal } from "../ui/Reveal.tsx";
import type { DirectiveTone } from "./directives.ts";

export interface DirectivePanel {
  key: string;
  /** 页签用的纯文字标题（Tabs 组件的 label 是 string）。 */
  label: string;
  /** 富文本标题（columns / cards / 单面板用）；没有标题为 null。 */
  title: ReactNode | null;
  body: ReactNode;
}

/**
 * `:::` 提示块：照 Studio 的设置 / 计划卡片做——`--bg-tool` 圆角底、不描边，28px 图标块复用 `.ui-list-icon` 的度量，
 * 右边是 Badge 种类标签 + 标题，下面是正文。语义色只落在图标和 Badge 上（warning / error 沿用 Studio 的柔和状态底），不画左边竖条。
 */
export function DirectiveCallout({
  name,
  tone,
  icon,
  label,
  title,
  children,
}: {
  name: string;
  tone: DirectiveTone;
  icon: ReactNode;
  label: string;
  title: ReactNode | null;
  children: ReactNode | null;
}) {
  return (
    <aside className="md-callout" data-name={name} data-tone={tone}>
      <span className="md-callout-icon" aria-hidden="true">
        {icon}
      </span>
      <div className="md-callout-main">
        <div className="md-callout-head">
          <span className="md-callout-kind">
            <Badge tone={tone}>{label}</Badge>
          </span>
          {title !== null && <span className="md-callout-title">{title}</span>}
        </div>
        {children !== null && <div className="md-callout-body">{children}</div>}
      </div>
    </aside>
  );
}

export function DirectiveFold({ summary, children }: { summary: ReactNode; children: ReactNode }) {
  const [open, setOpen] = useState(false);
  const id = `md-fold-${useId().replace(/:/g, "")}`;
  return (
    <div className="md-directive md-directive-fold">
      <Disclosure expanded={open} onToggle={() => setOpen((value) => !value)} controls={id}>
        {summary}
      </Disclosure>
      <Reveal open={open} id={id}>
        <div className="md-directive-body md-directive-fold-body">{children}</div>
      </Reveal>
    </div>
  );
}

export function DirectiveTabs({ panels, label }: { panels: readonly DirectivePanel[]; label: string }) {
  const [selected, setSelected] = useState(0);
  const idBase = `md-tabs-${useId().replace(/:/g, "")}`;
  if (panels.length === 0) return null;
  if (panels.length === 1) {
    const panel = panels[0]!;
    return (
      <div className="md-directive md-directive-tabs" data-panel-count="1">
        {panel.title !== null && <div className="md-directive-panel-title">{panel.title}</div>}
        <div className="md-directive-body">{panel.body}</div>
      </div>
    );
  }
  const current = Math.min(selected, panels.length - 1);
  const panel = panels[current]!;
  return (
    <div className="md-directive md-directive-tabs">
      <Tabs
        tabs={panels.map((item, index) => ({ id: String(index), label: item.label || `Tab ${index + 1}` }))}
        value={String(current)}
        onChange={(next) => setSelected(Number(next))}
        label={label || "Tabs"}
        idBase={idBase}
      />
      <div key={current} className="md-directive-body" {...tabPanelProps(idBase, String(current))}>
        {panel.body}
      </div>
    </div>
  );
}

export function DirectiveColumns({ panels }: { panels: readonly DirectivePanel[] }) {
  if (panels.length === 0) return null;
  return (
    <div className="md-directive md-directive-columns" data-count={panels.length}>
      {panels.map((panel) => (
        <div className="md-directive-column" key={panel.key}>
          {panel.title !== null && <div className="md-directive-column-title">{panel.title}</div>}
          <div className="md-directive-body">{panel.body}</div>
        </div>
      ))}
    </div>
  );
}

export function DirectiveCards({ panels }: { panels: readonly DirectivePanel[] }) {
  if (panels.length === 0) return null;
  return (
    <div className="md-directive md-directive-cards" data-count={panels.length}>
      {panels.map((panel) => (
        <div className="md-directive-card" key={panel.key}>
          {panel.title !== null && <div className="md-directive-card-title">{panel.title}</div>}
          <div className="md-directive-body">{panel.body}</div>
        </div>
      ))}
    </div>
  );
}
