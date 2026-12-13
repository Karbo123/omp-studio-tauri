// /context 浮层左侧的详情：按类型（六类）和按顺序（omp 报告里的真实顺序）两个页签。
// 列表在第一次打开详情时现读（readTspContextDetail）；free / buffer 和 omp 的工具分项不列。
// 分类页签是手风琴（同一时刻只展开一类）；顺序页签按原始类别分段。每条内容只占一行：
// 换行显示成 ↵，超出省略；复制用单独的按钮，不再把整行做成点击目标。
import { useState } from "react";
import type { ContextDetail, ContextDetailEntry, ContextReportRow } from "../../../../shared/ipc.ts";
import { useT } from "../../i18n/use-t.ts";
import { ChevronDown, ChevronRight, Close } from "../../icons.tsx";
import { CopyGlyph, useCopy } from "../../ui/CopyGlyph.tsx";
import { IconButton, Tabs, tabPanelProps } from "../../ui/controls.tsx";
import { pushToast } from "../dialogs/toast-store.ts";
import { contextPartLabel } from "./ContextBreakdown.tsx";
import { compactContextLabel, contextPreview } from "./context-entries.ts";
import {
  contextGroupOf,
  groupContextDetail,
  groupContextRows,
  isContextBreakdownKey,
} from "./context-groups.ts";
import { formatCount } from "./usage-format.ts";

type Tab = "groups" | "order";

/** 子类在比例条 / 图例里的深浅：同一类色，越靠后越浅，5 项也还看得清。 */
function subtypeOpacity(index: number): number {
  return Math.max(0.4, 1 - index * 0.12);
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

/** 两个页签共用的单行条目：标签 + 一行正文 + 复制按钮。 */
function EntryRow({
  entry,
  copiedKey,
  rowKey,
  onCopy,
}: {
  entry: ContextDetailEntry;
  copiedKey: string | null;
  rowKey: string;
  onCopy(key: string, entry: ContextDetailEntry): void;
}) {
  const t = useT();
  const copied = copiedKey === rowKey;
  const compact = compactContextLabel(entry.label);
  const flat = contextPreview(entry.text, entry.label);
  return (
    <div className="ctx-entry-row" data-testid="context-detail-entry" data-copied={copied || undefined}>
      <span className="ctx-entry-label" title={entry.label}>
        {compact}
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
  // 手风琴：同一时刻最多一个分类展开。
  const [expanded, setExpanded] = useState<string | null>(null);
  // 复制反馈跟着具体条目走：同一时刻只有一个条目显示对勾。
  const [copiedKey, setCopiedKey] = useState<string | null>(null);
  const { copy } = useCopy();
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
  // 六类分组会合并 omp 的原始类别；把原始行按组留下来，展开时在组头下显示完整类型。
  const rawByGroup = new Map<string, ContextReportRow[]>();
  for (const row of detail?.report.rows ?? []) {
    if (row.key === "free" || row.key === "buffer" || isContextBreakdownKey(row.key)) continue;
    const key = contextGroupOf(row.key) ?? row.key;
    const list = rawByGroup.get(key);
    if (list === undefined) rawByGroup.set(key, [row]);
    else list.push(row);
  }
  // 顺序页签用 Rust 返回的原始分类顺序（system prompt → 工具 → 消息 → 工具结果……），
  // 每个原始类别一段；不经过六类合并，所有有内容的类别都会出现。
  const sections = (detail?.categories ?? []).flatMap((category) => {
    if (isContextBreakdownKey(category.key) || category.entries.length === 0) return [];
    const group = contextGroupOf(category.key);
    return [
      {
        key: category.key,
        group,
        label: contextPartLabel(t, {
          key: category.key,
          label: category.label,
          tokens: category.tokens,
        }),
        tokens: category.tokens,
        entries: category.entries.map((entry, index) => ({
          key: `${category.key}-${index}`,
          entry,
        })),
      },
    ];
  });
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
            const open = expanded === row.key;
            const entries = entriesByKey.get(row.key) ?? [];
            const raws = rawByGroup.get(row.key) ?? [];
            const showSubtypes = raws.length > 1 || (raws.length === 1 && raws[0]?.key !== row.key);
            // 0 token 的子类只是噪音（例如没启用的自定义工具），不占位置。
            const subtypes = raws.filter((raw) => raw.tokens > 0);
            return (
              <div key={row.key} className="ctx-detail-cat" data-group={row.key}>
                <button
                  type="button"
                  className="ctx-detail-toggle"
                  aria-expanded={open}
                  data-testid="context-detail-category"
                  onClick={() =>
                    setExpanded((current) => (current === row.key ? null : row.key))
                  }
                >
                  <span className="ctx-swatch" data-part={row.key} aria-hidden="true" />
                  <span className="ctx-detail-name">{contextPartLabel(t, row)}</span>
                  <span className="ctx-detail-tokens">{formatCount(row.tokens)}</span>
                  {open ? <ChevronDown size={12} /> : <ChevronRight size={12} />}
                </button>
                {showSubtypes && subtypes.length > 0 && (
                  <div className="ctx-detail-sub" data-testid="context-detail-subtypes">
                    {subtypes.length > 1 && (
                      <div className="ctx-sub-bar" aria-hidden="true">
                        {subtypes.map((raw, index) => (
                          <span
                            key={raw.key}
                            className="ctx-sub-seg"
                            style={{ flexGrow: raw.tokens, opacity: subtypeOpacity(index) }}
                          />
                        ))}
                      </div>
                    )}
                    <div className="ctx-sub-legend">
                      {subtypes.map((raw, index) => (
                        <span
                          key={raw.key}
                          className="ctx-sub-item"
                          title={`${contextPartLabel(t, raw)} ${formatCount(raw.tokens)}`}
                        >
                          <span
                            className="ctx-sub-dot"
                            style={{ opacity: subtypeOpacity(index) }}
                            aria-hidden="true"
                          />
                          <span className="ctx-sub-name">{contextPartLabel(t, raw)}</span>
                          <span className="ctx-sub-tokens">{formatCount(raw.tokens)}</span>
                        </span>
                      ))}
                    </div>
                  </div>
                )}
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
          {sections.length === 0 ? (
            <p className="ctx-note">{t("composer.context.noContent")}</p>
          ) : (
            sections.map((section) => (
              <section key={section.key} className="ctx-order-section" data-testid="context-order-section">
                <div className="ctx-order-head">
                  <span className="ctx-order-dot" data-part={section.group ?? undefined} aria-hidden="true" />
                  <span className="ctx-order-title">{section.label}</span>
                  <span className="ctx-order-tokens">{formatCount(section.tokens)}</span>
                </div>
                {section.entries.map(({ key, entry }) => (
                  <EntryRow
                    key={key}
                    rowKey={key}
                    entry={entry}
                    copiedKey={copiedKey}
                    onCopy={copyEntry}
                  />
                ))}
              </section>
            ))
          )}
        </div>
      )}
    </aside>
  );
}
