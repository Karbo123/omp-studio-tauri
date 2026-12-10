// /context 浮层左侧的详情：六类上下文各自一行，默认全部收起；点一类展开 omp 给该类内容的预览。
// 数据在第一次展开详情时现读（readTspContextDetail），六类之外的 free / buffer 不列。
// 每条内容点一下就整段复制（正在划词时不抢），复制成功弹"已复制"toast。
import { useState } from "react";
import type { ContextDetail, ContextDetailEntry } from "../../../../shared/ipc.ts";
import { useT } from "../../i18n/use-t.ts";
import { ChevronDown, ChevronRight, Close } from "../../icons.tsx";
import { CopyGlyph, useCopy } from "../../ui/CopyGlyph.tsx";
import { IconButton } from "../../ui/controls.tsx";
import { pushToast } from "../dialogs/toast-store.ts";
import { contextPartLabel } from "./ContextBreakdown.tsx";
import { groupContextDetail, groupContextRows } from "./context-groups.ts";
import { formatCount } from "./usage-format.ts";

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
  const [expanded, setExpanded] = useState<ReadonlySet<string>>(() => new Set());
  // 复制反馈跟着具体条目走：同一时刻只有一个条目显示对勾。
  const [copiedKey, setCopiedKey] = useState<string | null>(null);
  const { copied, copy } = useCopy();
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
  const entriesByKey = new Map(
    groupContextDetail(detail?.categories ?? []).map((category) => [category.key, category.entries] as const),
  );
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
      {detail === null && loading && <p className="ctx-note">{t("composer.context.detailReading")}</p>}
      {error !== null && (
        <p className="ctx-note" data-testid="context-details-error">
          {error}
        </p>
      )}
      {detail === null && !loading && error === null && (
        <p className="ctx-note">{t("composer.context.detailReading")}</p>
      )}
      {detail !== null && (
        <div className="ctx-detail-list">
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
                        const entryCopied = copied && copiedKey === key;
                        return (
                          <div
                            className="ctx-detail-entry"
                            key={key}
                            data-testid="context-detail-entry"
                            data-copied={entryCopied ? "true" : undefined}
                            role="button"
                            tabIndex={0}
                            title={t("composer.context.clickToCopy")}
                            onClick={() => copyEntry(key, entry)}
                            onKeyDown={(event) => {
                              if (event.key !== "Enter" && event.key !== " ") return;
                              event.preventDefault();
                              copyEntry(key, entry);
                            }}
                          >
                            <div className="ctx-detail-entry-head">
                              <span className="ctx-detail-entry-label">{entry.label}</span>
                              <span className="ctx-detail-entry-copy" aria-hidden="true">
                                <CopyGlyph copied={entryCopied} size={12} />
                              </span>
                            </div>
                            <pre>
                              {entry.text}
                              {entry.truncated ? "\n…" : ""}
                            </pre>
                          </div>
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
    </aside>
  );
}
