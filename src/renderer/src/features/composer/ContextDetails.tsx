// /context 浮层左侧的详情：按类型（六类）和按顺序（omp 报告里的真实顺序）两个页签。
// 列表在第一次打开详情时现读（readTspContextDetail）；free / buffer 和 omp 的工具分项不列。
// 每条内容只占一行：换行显示成 ↵，超出省略；复制用单独的按钮，不再把整行做成点击目标。
import { useState } from "react";
import type { ContextDetail, ContextDetailEntry } from "../../../../shared/ipc.ts";
import { useT } from "../../i18n/use-t.ts";
import { ChevronDown, ChevronRight, Close } from "../../icons.tsx";
import { CopyGlyph, useCopy } from "../../ui/CopyGlyph.tsx";
import { IconButton, Tabs, tabPanelProps } from "../../ui/controls.tsx";
import { pushToast } from "../dialogs/toast-store.ts";
import { contextPartLabel } from "./ContextBreakdown.tsx";
import {
  contextGroupOf,
  groupContextDetail,
  groupContextRows,
  isContextBreakdownKey,
} from "./context-groups.ts";
import { formatCount } from "./usage-format.ts";

type Tab = "groups" | "order";

/** 一条上下文内容压成一行：真实换行变成可见的 ↵，其余空白归一。 */
function oneLine(text: string): string {
  const flat = text
    .replace(/\r\n?/g, "\n")
    .replace(/\n/g, " ↵ ")
    .replace(/\t/g, " → ")
    .replace(/\s+/g, " ")
    .trim();
  return flat === "" ? "—" : flat;
}

function CopyEntryButton({
  copied,
  label,
  onClick,
}: {
  copied: boolean;
  label: string;
  onClick: () => void;
}) {
  return (
    <button
      type="button"
      className="ctx-entry-copy"
      aria-label={label}
      title={label}
      data-copied={copied ? "true" : undefined}
      onClick={onClick}
    >
      <CopyGlyph copied={copied} size={12} />
    </button>
  );
}

/** 分类页签里的一条 / 顺序页签里的一条；两者共用同一套单行排版，顺序页签多一个类别色点。 */
function EntryRow({
  entry,
  copiedKey,
  rowKey,
  group,
  groupLabel,
  onCopy,
}: {
  entry: ContextDetailEntry;
  copiedKey: string | null;
  rowKey: string;
  /** 顺序页签的类别色点；分类页签为 null（父级已经给了颜色）。 */
  group: string | null;
  /** 色点的悬停说明；分类页签不需要。 */
  groupLabel?: string;
  onCopy(key: string, entry: ContextDetailEntry): void;
}) {
  const t = useT();
  const copied = copiedKey === rowKey;
  const flat = oneLine(entry.text);
  return (
    <div className="ctx-entry-row" data-testid="context-detail-entry" data-copied={copied || undefined}>
      {group !== null && (
        <span
          className="ctx-order-dot"
          data-part={group}
          title={groupLabel}
          aria-hidden="true"
        />
      )}
      <span className="ctx-entry-label" title={entry.label}>
        {entry.label}
      </span>
      <span className="ctx-entry-text" title={flat.length > 400 ? `${flat.slice(0, 400)}…` : flat}>
        {flat}
      </span>
      <CopyEntryButton
        copied={copied}
        label={t("composer.context.clickToCopy")}
        onClick={() => onCopy(rowKey, entry)}
      />
    </div>
  );
}

export function ContextDetails({
  detail,
  loading,
  error,
  onClose,
}: {
  detail: ContextDetail | null;
  loading: boolean;
  error: string | null;
  onClose: () => void;
}) {
  const t = useT();
  const [tab, setTab] = useState<Tab>("groups");
  const [expanded, setExpanded] = useState<ReadonlySet<string>>(() => new Set());
  // 复制反馈跟着具体条目走：同一时刻只有一个条目显示对勾。
  const [copiedKey, setCopiedKey] = useState<string | null>(null);
  const { copy } = useCopy();
  const toggle = (key: string) =>
    setExpanded((current) => {
      const next = new Set(current);
      if (next.has(key)) next.delete(key);
      else next.add(key);
      return next;
    });
  const copyEntry = (key: string, entry: ContextDetailEntry) => {
    // 用户正在划词复制局部内容时不动剪贴板。
    if ((window.getSelection()?.toString() ?? "") !== "") return;
    copy(entry.text, () => {
      setCopiedKey(key);
      pushToast({ message: t("common.copied") });
    });
  };

  const rows =
    detail === null
      ? []
      : groupContextRows(detail.report.rows).filter((row) => row.key !== "free" && row.key !== "buffer");
  const grouped = detail === null ? [] : groupContextDetail(detail.categories);
  const entriesByKey = new Map(grouped.map((category) => [category.key, category.entries] as const));
  // 顺序页签用 Rust 返回的原始分类顺序（system prompt → 工具 → 消息 → 工具结果……），
  // 不经过六类合并，保留 omp 在 /context 里的真实排列。
  const ordered: { key: string; group: string | null; label: string; entry: ContextDetailEntry }[] = [];
  for (const category of detail?.categories ?? []) {
    if (isContextBreakdownKey(category.key)) continue;
    const group = contextGroupOf(category.key);
    for (const [index, entry] of category.entries.entries()) {
      ordered.push({
        key: `${category.key}-${index}`,
        group,
        label: contextPartLabel(t, {
          key: group ?? category.key,
          label: category.label,
          tokens: category.tokens,
        }),
        entry,
      });
    }
  }
  const tabs = [
    { id: "groups" as const, label: t("composer.context.tabGroups") },
    { id: "order" as const, label: t("composer.context.tabOrder") },
  ];

  return (
    <aside className="ctx-detail" data-testid="context-details" aria-label={t("composer.context.details")}>
      <div className="ctx-detail-head">
        <strong>{t("composer.context.details")}</strong>
        <IconButton
          size="sm"
          label={t("composer.context.detailsClose")}
          testId="context-details-close"
          onClick={onClose}
        >
          <Close size={14} />
        </IconButton>
      </div>
      <Tabs<Tab>
        label={t("composer.context.details")}
        idBase="context-detail"
        testId="context-detail-tabs"
        value={tab}
        tabs={tabs}
        onChange={setTab}
      />
      {detail === null && loading && <p className="ctx-note">{t("composer.context.detailReading")}</p>}
      {error !== null && (
        <p className="ctx-note" data-testid="context-details-error">
          {error}
        </p>
      )}
      {detail === null && !loading && error === null && (
        <p className="ctx-note">{t("composer.context.detailReading")}</p>
      )}
      {detail !== null && tab === "groups" && (
        <div className="ctx-detail-list" {...tabPanelProps("context-detail", "groups")}>
          {rows.map((row) => {
            const open = expanded.has(row.key);
            const entries = entriesByKey.get(row.key) ?? [];
            return (
              <div key={row.key} className="ctx-detail-cat" data-group={row.key}>
                <button
                  type="button"
                  className="ctx-detail-toggle"
                  aria-expanded={open}
                  data-testid="context-detail-category"
                  onClick={() => toggle(row.key)}
                >
                  <span className="ctx-swatch" data-part={row.key} aria-hidden="true" />
                  <span className="ctx-detail-name">{contextPartLabel(t, row)}</span>
                  <span className="ctx-detail-tokens">{formatCount(row.tokens)}</span>
                  {open ? <ChevronDown size={12} /> : <ChevronRight size={12} />}
                </button>
                {open && (
                  <div className="ctx-detail-body">
                    {entries.length === 0 ? (
                      <p className="ctx-note">{t("composer.context.noContent")}</p>
                    ) : (
                      entries.map((entry, index) => {
                        const key = `${row.key}-${index}`;
                        return (
                          <EntryRow
                            key={key}
                            rowKey={key}
                            entry={entry}
                            copiedKey={copiedKey}
                            group={null}
                            onCopy={copyEntry}
                          />
                        );
                      })
                    )}
                  </div>
                )}
              </div>
            );
          })}
        </div>
      )}
      {detail !== null && tab === "order" && (
        <div className="ctx-detail-list ctx-order-list" {...tabPanelProps("context-detail", "order")}>
          {ordered.length === 0 ? (
            <p className="ctx-note">{t("composer.context.noContent")}</p>
          ) : (
            ordered.map(({ key, group, label, entry }) => (
              <div key={key} className="ctx-order-group">
                <EntryRow
                  rowKey={key}
                  entry={entry}
                  copiedKey={copiedKey}
                  group={group}
                  groupLabel={label}
                  onCopy={copyEntry}
                />
              </div>
            ))
          )}
        </div>
      )}
    </aside>
  );
}
