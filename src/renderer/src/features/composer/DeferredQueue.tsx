// 等待工作流结束的待发送消息队列：和 omp 排队区同一套 Studio 卡片样式（序号 #N、模型/思考胶囊、单行正文、立即/编辑/移除）。
// 主进程在工作流和前面的工作都结束后自动按顺序发送；这里只负责展示与操作（重排、编辑、移除、立即发送）。
import { useEffect, useRef, useState, type PointerEvent as ReactPointerEvent, type ReactNode } from "react";
import type { DeferredPromptView, TaskId } from "../../../../shared/ipc.ts";
import { ArrowUp, ChevronDown, Close, Pencil } from "../../icons.tsx";
import { useT } from "../../i18n/use-t.ts";
import { Button as UiButton, IconButton } from "../../ui/controls.tsx";
import { reportError } from "../../ui/errors.ts";
import { appendToDraft } from "./draft-store.ts";
import { thinkingLabel } from "./thinking-levels.ts";

/** 和 omp 排队区一致：默认最多铺三行，更多条目收进“还有 N 条待发送”。 */
const COLLAPSED_ROWS = 3;

type DropEdge = "before" | "after";

function DeferredText({ text }: { text: string }) {
  const t = useT();
  const parts: ReactNode[] = [];
  const pattern = /\[Image #(\d+)(?:,[^\]]*)?\]/g;
  let cursor = 0;
  let match: RegExpExecArray | null;
  let index = 0;
  while ((match = pattern.exec(text)) !== null) {
    if (match.index > cursor) parts.push(text.slice(cursor, match.index));
    const n = Number(match[1]);
    parts.push(
      <span
        key={`image-${index}`}
        className="deferred-image-ref"
        title={t("composer.attachment.image", { n })}
      >
        #{n}
      </span>,
    );
    cursor = match.index + match[0].length;
    index += 1;
  }
  if (cursor < text.length) parts.push(text.slice(cursor));
  return <div className="deferred-queue-text" title={text}>{parts}</div>;
}

function dropTarget(
  rows: readonly { id: string; top: number; height: number }[],
  pointerY: number,
): { id: string; edge: DropEdge } | null {
  for (const row of rows) {
    if (pointerY < row.top + row.height / 2) return { id: row.id, edge: "before" };
  }
  const last = rows.at(-1);
  return last === undefined ? null : { id: last.id, edge: "after" };
}

export function DeferredQueue({
  taskId,
  prompts,
}: {
  taskId: TaskId;
  prompts: readonly DeferredPromptView[];
}) {
  const t = useT();
  const [expanded, setExpanded] = useState(false);
  const [busy, setBusy] = useState(false);
  const [pendingOrder, setPendingOrder] = useState<string[] | null>(null);
  const [drag, setDrag] = useState<{ id: string; startY: number; y: number } | null>(null);
  const [drop, setDrop] = useState<{ id: string; edge: DropEdge } | null>(null);
  const rowRefs = useRef(new Map<string, HTMLDivElement>());
  const pointerRef = useRef<{
    id: string;
    pointerId: number;
    startY: number;
    dragging: boolean;
  } | null>(null);
  const dropRef = useRef<{ id: string; edge: DropEdge } | null>(null);

  const signature = prompts.map((prompt) => prompt.id).join("\n");
  useEffect(() => {
    if (pendingOrder === null) return;
    if (signature === pendingOrder.join("\n")) {
      setPendingOrder(null);
      return;
    }
    const timer = window.setTimeout(() => setPendingOrder(null), 3000);
    return () => window.clearTimeout(timer);
  }, [signature, pendingOrder]);

  const display = (() => {
    if (pendingOrder === null) return prompts;
    const byId = new Map(prompts.map((prompt) => [prompt.id, prompt]));
    const ordered = pendingOrder
      .map((id) => byId.get(id))
      .filter((prompt): prompt is DeferredPromptView => prompt !== undefined);
    for (const prompt of prompts) {
      if (!pendingOrder.includes(prompt.id)) ordered.push(prompt);
    }
    return ordered;
  })();
  const visible = expanded ? display : display.slice(0, COLLAPSED_ROWS);
  const reorderable = display.length > 1 && !busy;

  const run = (work: () => Promise<unknown>) => {
    if (busy) return;
    setBusy(true);
    void work()
      .catch((error: unknown) => reportError(t, error))
      .finally(() => setBusy(false));
  };

  const resetDrag = () => {
    pointerRef.current = null;
    dropRef.current = null;
    setDrag(null);
    setDrop(null);
  };

  const onPointerDown = (id: string, event: ReactPointerEvent<HTMLDivElement>) => {
    if (!reorderable || event.button !== 0 || !event.isPrimary) return;
    if (pointerRef.current !== null) return;
    if ((event.target as Element | null)?.closest("button, a, input, textarea, select, [role='button']")) return;
    try {
      event.currentTarget.setPointerCapture(event.pointerId);
    } catch {
      // 有的环境不支持 capture；窗口内仍能收到 pointermove / pointerup
    }
    pointerRef.current = { id, pointerId: event.pointerId, startY: event.clientY, dragging: false };
  };

  const onPointerMove = (id: string, event: ReactPointerEvent<HTMLDivElement>) => {
    const pointer = pointerRef.current;
    if (pointer === null || pointer.pointerId !== event.pointerId || pointer.id !== id) return;
    if (!pointer.dragging) {
      if (Math.abs(event.clientY - pointer.startY) < 5) return;
    }
    pointer.dragging = true;
    event.preventDefault();
    const rows = visible.flatMap((prompt) => {
      const element = rowRefs.current.get(prompt.id);
      if (element === undefined) return [];
      const rect = element.getBoundingClientRect();
      return [{ id: prompt.id, top: rect.top, height: rect.height }];
    });
    setDrag({ id, startY: pointer.startY, y: event.clientY });
    const target = dropTarget(rows, event.clientY);
    const nextDrop = target?.id === id ? null : target;
    dropRef.current = nextDrop;
    setDrop(nextDrop);
  };

  const onPointerUp = (id: string, event: ReactPointerEvent<HTMLDivElement>) => {
    const pointer = pointerRef.current;
    if (pointer === null || pointer.pointerId !== event.pointerId || pointer.id !== id) return;
    pointerRef.current = null;
    try {
      if (event.currentTarget.hasPointerCapture?.(event.pointerId)) {
        event.currentTarget.releasePointerCapture(event.pointerId);
      }
    } catch {
      // 指针已经没了
    }
    if (!pointer.dragging) {
      setDrag(null);
      dropRef.current = null;
      setDrop(null);
      return;
    }
    event.preventDefault();
    const target = dropRef.current;
    dropRef.current = null;
    setDrag(null);
    setDrop(null);
    if (target === null || target.id === id) return;
    const current = display.map((prompt) => prompt.id);
    const rest = current.filter((candidate) => candidate !== id);
    const targetIndex = rest.indexOf(target.id);
    if (targetIndex < 0) return;
    rest.splice(target.edge === "after" ? targetIndex + 1 : targetIndex, 0, id);
    if (rest.every((candidate, index) => candidate === current[index])) return;
    setPendingOrder(rest);
    run(async () => {
      try {
        await window.studio.reorderDeferredPrompts(taskId, rest);
      } catch (error) {
        setPendingOrder(null);
        throw error;
      }
    });
  };

  const cancelDrag = () => {
    if (pointerRef.current !== null) resetDrag();
  };

  if (prompts.length === 0) return null;

  return (
    <div
      className="tsp-col tsp-queue deferred-queue"
      data-testid="deferred-queue"
      data-reordering={drag !== null || undefined}
      data-busy={busy || undefined}
    >
      {visible.map((prompt, index) => {
        const dragging = drag?.id === prompt.id;
        const transform = dragging
          ? `translate3d(0, ${(drag?.y ?? 0) - (drag?.startY ?? 0)}px, 0)`
          : undefined;
        const model = prompt.model ?? null;
        const levelKey = prompt.thinkingLevel === null ? undefined : thinkingLabel[prompt.thinkingLevel];
        const levelText =
          prompt.thinkingLevel === null
            ? null
            : levelKey !== undefined
              ? t(levelKey)
              : prompt.thinkingLevel;
        const targetTitle = [
          model === null ? null : `${model.name} · ${model.provider}/${model.modelId}`,
          levelText === null ? null : `${t("model.thinking")}: ${levelText}`,
        ]
          .filter((part): part is string => part !== null)
          .join("\n");
        return (
          <div
            key={prompt.id}
            ref={(element) => {
              if (element === null) rowRefs.current.delete(prompt.id);
              else rowRefs.current.set(prompt.id, element);
            }}
            className="tsp-row tsp-queue-item"
            data-id={prompt.id}
            data-testid="deferred-queue-item"
            data-reorderable={reorderable || undefined}
            data-dragging={dragging || undefined}
            data-drop={drop?.id === prompt.id ? drop.edge : undefined}
            draggable={false}
            style={
              transform === undefined
                ? undefined
                : { transform, transition: drop !== null ? "transform 140ms var(--ease-out)" : "transform 30ms linear" }
            }
            onPointerDown={(event) => onPointerDown(prompt.id, event)}
            onPointerMove={(event) => onPointerMove(prompt.id, event)}
            onPointerUp={(event) => onPointerUp(prompt.id, event)}
            onPointerCancel={cancelDrag}
            onLostPointerCapture={cancelDrag}
          >
            <span
              className="tsp-queue-index"
              data-testid="deferred-queue-index"
              title={reorderable ? `${t("tsp.queueIndexTitle", { index: index + 1 })} · ${t("tsp.queueReorderHint")}` : t("tsp.queueIndexTitle", { index: index + 1 })}
            >
              #{index + 1}
            </span>
            {targetTitle !== "" && (
              <span className="tsp-queue-lead">
                <span
                  className="deferred-target"
                  data-testid="deferred-queue-target"
                  title={targetTitle}
                >
                  {model !== null && (
                    <span className="deferred-target-model">{model.name || `${model.provider}/${model.modelId}`}</span>
                  )}
                  {levelText !== null && <span className="deferred-target-thinking">{levelText}</span>}
                </span>
              </span>
            )}
            <div className="tsp-queue-body">
              <DeferredText text={prompt.text} />
            </div>
            <span className="tsp-queue-actions">
              <UiButton
                size="sm"
                variant="quiet"
                icon={<ArrowUp size={14} />}
                testId="deferred-queue-send-now"
                title={t("tsp.queueSendNowTitle")}
                aria-label={t("tsp.queueSendNowTitle")}
                disabled={busy}
                onClick={() => run(() => window.studio.sendDeferredPromptNow(taskId, prompt.id))}
              >
                {t("tsp.queueSendNow")}
              </UiButton>
              <UiButton
                size="sm"
                variant="quiet"
                icon={<Pencil size={14} />}
                testId="deferred-queue-edit"
                title={t("tsp.queueEditTitle")}
                aria-label={t("tsp.queueEditTitle")}
                disabled={busy}
                onClick={() =>
                  run(async () => {
                    const draft = await window.studio.editDeferredPrompt(taskId, prompt.id);
                    appendToDraft(taskId, [draft]);
                    if (draft.model !== undefined) {
                      await window.studio.setTaskModel(taskId, {
                        provider: draft.model.provider,
                        modelId: draft.model.modelId,
                      });
                    }
                    if (draft.thinkingLevel !== undefined && draft.thinkingLevel !== null) {
                      await window.studio.setTaskThinkingLevel(taskId, draft.thinkingLevel);
                    }
                  })
                }
              >
                {t("tsp.queueEdit")}
              </UiButton>
              <IconButton
                size="sm"
                label={t("tsp.queueRemoveTitle")}
                testId="deferred-queue-remove"
                disabled={busy}
                onClick={() => run(() => window.studio.removeDeferredPrompt(taskId, prompt.id))}
              >
                <Close size={14} />
              </IconButton>
            </span>
          </div>
        );
      })}
      {display.length > COLLAPSED_ROWS && (
        <button
          type="button"
          className="tsp-queue-toggle"
          data-testid="deferred-queue-toggle"
          aria-expanded={expanded}
          disabled={busy}
          onClick={() => setExpanded((value) => !value)}
        >
          <span>
            {expanded
              ? t("tsp.queueCollapse")
              : t("tsp.queueMore", { count: display.length - COLLAPSED_ROWS })}
          </span>
          <ChevronDown size={12} aria-hidden="true" />
        </button>
      )}
    </div>
  );
}
