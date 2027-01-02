// 布局类节点：col、row、card、section、rule、spacer（规范 Layout）。
import {
  createContext,
  Fragment,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
  type CSSProperties,
  type KeyboardEvent,
  type PointerEvent,
  type ReactNode,
} from "react";
import { ASK_BUTTON_ROLE, isAskGateRole } from "../../../../../shared/tsp/ask-gate.ts";
import type { TspSpace, TspText } from "../../../../../shared/tsp/tsp.generated.ts";
import { ArrowUp, ChevronDown, Close, Pencil } from "../../../icons.tsx";
import { AskGateCol } from "../interactive/AskGate.tsx";
import { AskGateRoleContext } from "../interactive/List.tsx";
import { Button } from "../interactive/Button.tsx";
import { Badge, Button as UiButton, IconButton } from "../../../ui/controls.tsx";
import { ERROR_CARD_ROLE } from "../../../../../shared/tsp/error-turn.ts";
import { RetryButton } from "../../session-info/RetryButton.tsx";
import { Clamp, USER_BUBBLE_LINES } from "../Clamp.tsx";
import { FoldCtx, NO_FOLD, OPEN_FOLD, useFoldState } from "../fold-context.ts";
import { useToolRunChild } from "../tool-run-context.ts";
import { FoldRail } from "../FoldRail.tsx";
import { FleetReceipt } from "../FleetReceipt.tsx";
import { resolveIconName, toolIconName } from "../icon-names.ts";
import { useEntrance } from "../entrance.ts";
import { TspIcon } from "../icons.tsx";
import { labels } from "../labels.ts";
import { nodeDomProps } from "../node-dom.ts";
import type { NodeProps, TspContext } from "../node-props.ts";
import { cleanGlyphs, plainText, TspSpans } from "../spans.tsx";
import type { DocNode } from "../../../../../shared/tsp/document.ts";
import { isRecord } from "../../../../../shared/type-guards.ts";
import { previewToLines, sectionHeadChildId } from "../props-util.ts";
import { TspChildren, TspNode } from "../TspChildren.tsx";
import { useFold } from "../use-fold.ts";
import { useUnfold } from "../use-unfold.ts";
import {
  peekTspDocument,
  peekTspNode,
  useBareTurnIndex,
  useIsLatestRecap,
  useTspNoVisibleChild,
  useTspNode,
  useTspTurnCount,
  useUsageTurnIndex,
} from "../tsp-store.ts";
import { runOutputSpan } from "../../../../../shared/tsp/run-output.ts";
import { answerText } from "../../../../../shared/tsp/last-answer.ts";
import { useSessionExtras } from "../session-extras-store.ts";
import { useTaskValue } from "../../../store/index.ts";
import { QueueTarget } from "../../composer/QueueTarget.tsx";
import {
  AssistantCallModelProvider,
  AssistantUsageFooterProvider,
  CallModelMeta,
  useAssistantCallModel,
  useCallModelLookup,
} from "../CallModelMeta.tsx";
import { formatTurnFooter, matchesTurnTitle, withTurnDetails } from "../turn-footer.ts";
import { copyAnswerPlainText, runAction, showAnswerCopyMenu, TURN_COPY_ROLE } from "../actions.ts";
import { imagePathFromHref, splitImagePlaceholders } from "../../../../../shared/tsp/image-placeholders.ts";
import { UserImageChip } from "../../../markdown/UserImageChip.tsx";
import { canReorderQueueKind } from "../queue-drag-model.ts";
import {
  editQueuedMessage,
  removeQueuedMessage,
  reorderQueuedMessages,
  submitQueuedMessageNow,
} from "../queue-actions.ts";
import { editUserCard, forkAfterAnswer, forkFromUserCard } from "../../conversation/fork-actions.ts";
import { reportErrorNow } from "../../../ui/errors.ts";
import { useT } from "../../../i18n/use-t.ts";
import { CopyGlyph, useCopy } from "../../../ui/CopyGlyph.tsx";
import { TSP_COPY_GLYPH } from "../../../ui/morph-glyphs.ts";

const GAPS: ReadonlySet<TspSpace> = new Set(["none", "xs", "sm", "md", "lg"]);

function stackClasses(p: Readonly<Record<string, unknown>>): string {
  const classes: string[] = [];
  if (typeof p.gap === "string" && GAPS.has(p.gap as TspSpace)) classes.push(`tsp-gap-${p.gap}`);
  if (typeof p.align === "string") classes.push(`tsp-al-${p.align}`);
  if (p.justify === "between" || p.justify === "end") classes.push(`tsp-js-${p.justify}`);
  if (p.wrap === true) classes.push("tsp-wrap");
  return classes.join(" ");
}

/** col / row 没有可显示的子节点（不占位也不产生间距，data-blank）；有 `grow` 的撑开空间，不收起；`extra` = 还有 children 之外的元素。 */
function useBlank({ node, ctx }: NodeProps, extra = false): boolean {
  const grows = typeof node.p.grow === "number" && node.p.grow > 0;
  return useTspNoVisibleChild(ctx.taskId, ctx.sf, node.c, grows || extra ? "off" : "container");
}

/** 搜索来源（omp.tool.files / omp.tool.sources 里是 omp.tool.source 行）：整列排成卡片网格，见 tsp.css。 */
function hasSourceRows({ node, ctx }: NodeProps): boolean {
  if (node.p.role !== "omp.tool.files" && node.p.role !== "omp.tool.sources") return false;
  return node.c.some((id) => {
    const child = peekTspNode(ctx.taskId, ctx.sf, id);
    return child?.k === "row" && child.p.role === "omp.tool.source";
  });
}

/** wait / Task 卡里的作业磁贴（shared/tsp/jobs.ts 的 omp.job.tile）：同一批出现的错开入场。 */
function TileCol(props: NodeProps) {
  const entrance = useEntrance(props.ctx.taskId, props.ctx.sf, props.node.id);
  const blank = useBlank(props);
  return (
    <div
      {...nodeDomProps(props, "tsp-col", {
        className: [stackClasses(props.node.p), entrance?.className].filter(Boolean).join(" "),
        style: entrance?.style,
        blank,
      })}
      data-enter={entrance?.["data-enter"]}
    >
      <TspChildren {...props} />
    </div>
  );
}

export function Col(props: NodeProps) {
  if (props.node.p.role === "omp.job.tile") return <TileCol {...props} />;
  if (props.node.p.role === "omp.fleet.receipt") return <FleetReceipt {...props} />;
  if (props.node.p.role === "omp.assistant") return <AssistantCol {...props} />;
  if (isAskGateRole(props.node.p.role)) return <GateCol {...props} />;
  if (props.node.p.role === "omp.run") return <RunCol {...props} />;
  if (props.node.p.role === "omp.queue") return <QueueCol {...props} />;
  return <PlainCol {...props} />;
}

/**
 * eval 的一个 cell：输出被 JSON 视图切成几段时（shared/tsp/run-output.ts），折叠中把这几段合成一段，
 * 一起只露末尾几行（和单段输出一样），里面各段不再各自夹紧。展开、只有一段时照常。
 */
function RunCol(props: NodeProps) {
  const { node, ctx } = props;
  const fold = useFoldState();
  const blank = useBlank(props);
  const span = fold.collapsed === true ? runOutputSpan(node.c.map((id) => peekTspNode(ctx.taskId, ctx.sf, id))) : null;
  if (span === null) return <PlainCol {...props} />;
  const child = (id: string) => <TspNode key={id} id={id} ctx={ctx} />;
  return (
    <div {...nodeDomProps(props, "tsp-col", { className: stackClasses(node.p), blank })}>
      {node.c.slice(0, span.start).map(child)}
      <Clamp lines={span.lines} tail onExpand={fold.expand} className="tsp-run-outputs">
        <FoldCtx.Provider value={OPEN_FOLD}>{node.c.slice(span.start, span.end).map(child)}</FoldCtx.Provider>
      </Clamp>
      {node.c.slice(span.end).map(child)}
    </div>
  );
}

/** 提问对话框（18 的 `omp.editor.ask`、19 的 `omp.ask.card`）：根节点接键盘（AskGate.tsx），里面的选项按门的形状画选中（List.tsx）。 */
function GateCol(props: NodeProps) {
  const blank = useBlank(props);
  const role = typeof props.node.p.role === "string" ? props.node.p.role : null;
  return (
    <AskGateRoleContext.Provider value={role}>
      <AskGateCol {...props} dom={nodeDomProps(props, "tsp-col", { className: stackClasses(props.node.p), blank })} />
    </AskGateRoleContext.Provider>
  );
}

function PlainCol(props: NodeProps) {
  const blank = useBlank(props);
  const classes = stackClasses(props.node.p);
  return (
    <div
      {...nodeDomProps(props, "tsp-col", { className: classes, blank })}
      data-cards={hasSourceRows(props) ? "" : undefined}
    >
      <TspChildren {...props} />
    </div>
  );
}

/** 补的用量行开头的复制回答：复制这条回答的 markdown 后图标形变成对勾（CopyGlyph，几何同 omp 画的 TSP 复制图标）。 */
function RestoredTurnCopy(props: NodeProps) {
  const { taskId, sf } = props.ctx;
  const { copied, copy } = useCopy();
  const copyMarkdown = () => {
    const surface = peekTspDocument(taskId)?.surfaces.get(sf);
    const answer = surface === undefined ? "" : answerText(surface, props.node.id);
    if (answer !== "") copy(answer);
  };
  return (
    <span
      className="tsp-icon tsp-act"
      data-role={TURN_COPY_ROLE}
      role="button"
      tabIndex={0}
      title={labels.copyAnswer}
      aria-label={labels.copyAnswer}
      onClick={copyMarkdown}
      onContextMenu={(event) => showAnswerCopyMenu(event, props.ctx, copyMarkdown)}
      onKeyDown={(event) => {
        if (event.key !== "Enter" && event.key !== " ") return;
        event.preventDefault();
        copyMarkdown();
      }}
    >
      <CopyGlyph copied={copied} size={14} idle={TSP_COPY_GLYPH} />
    </span>
  );
}

/**
 * omp 的助手消息容器。恢复会话时 omp 不重发每轮末尾的用量行（实测 18.12.4），这里在一轮的最后一个助手消息后面
 * 补一行（数据来自会话文件，见 main/tsp/session-extras.ts）；实时的轮 omp 自己带这一行，不补；还在跑的那一轮也不补（useBareTurnIndex）。
 * 补的行和 omp 画的一样以复制回答开头（点击复制这条回答的 markdown，右键可复制纯文本），后面跟着 studio 的 AnswerActions。
 */
function AssistantCol(props: NodeProps) {
  const { taskId, sf } = props.ctx;
  const callModel = useCallModelLookup().assistant.get(props.node.id) ?? null;
  // 只取轮数和自己那一轮的脚注：别的轮的用量刷新了不重画这一列。
  const turnCount = useSessionExtras(taskId, (extras) => extras.turns.length);
  const running = useTaskValue(taskId, (task) => task?.status === "running" || task?.status === "needs_you");
  const index = useBareTurnIndex(taskId, sf, props.node.id, turnCount, running);
  const footer = useSessionExtras(taskId, (extras) => (index >= 0 ? (extras.turns[index] ?? null) : null));
  const text = useMemo(() => (footer === null ? null : formatTurnFooter(footer)), [footer]);
  // 补的用量行是 children 之外的元素，有它就不算空。
  const blank = useBlank(props, text !== null);
  // 回答的调用署名并入这条页脚（omp 实时发的是子节点，studio 补的是 text 行），没有页脚时才由 md 自己画安静落款。
  const hasUsageFooter =
    text !== null ||
    props.node.c.some((id) => peekTspNode(taskId, sf, id)?.p.role === "omp.turn.usage");
  // 夹在连续工具组里的安静助手列（只有思考块）：也挂到组头的引导线上，避免工具之间的竖线断开。
  const runChild = useToolRunChild();
  const classes = [stackClasses(props.node.p), runChild !== null && "tsp-run-child tsp-run-col"]
    .filter(Boolean)
    .join(" ");
  return (
    <div
      {...nodeDomProps(props, "tsp-col", { className: classes, blank })}
      data-run-first={runChild?.first ? "" : undefined}
      data-run-last={runChild?.last ? "" : undefined}
    >
      {runChild !== null && (
        <FoldRail
          className="tsp-run-rail"
          label={labels.collapse}
          onCollapse={runChild.collapse}
          group={runChild.group}
        />
      )}
      <AssistantCallModelProvider value={callModel}>
        <AssistantUsageFooterProvider value={hasUsageFooter}>
          <TspChildren {...props} />
        </AssistantUsageFooterProvider>
      </AssistantCallModelProvider>
      {text !== null && (
        <div className="tsp-row" data-role="omp.turn.usage" data-restored="" title={text.title}>
          <RestoredTurnCopy {...props} />
          <AnswerActions ctx={props.ctx} anchorId={props.node.id} />
          <div className="tsp-text">{text.text}</div>
          <CallModelMeta model={callModel} testId="tsp-assistant-model" />
        </div>
      )}
    </div>
  );
}

/**
 * 空闲回顾（omp.recap）：omp 终端里是 "※ recap: …"，节点里的图标 `history` 只是 TSP 的占位，tsp.css 里隐藏它、改画 ※。
 * 对话里只显示最新的一条：之后又来了新的回顾，这一条就收起（omp 每条都留着）。和 omp 一样只画 omp 发来的：恢复会话时 omp 不重放回顾，
 * studio 也不补；压缩、恢复这类整段重建对话时 omp 删掉它，这里跟着消失。
 */
function RecapRow(props: NodeProps) {
  const { taskId, sf } = props.ctx;
  const latest = useIsLatestRecap(taskId, sf, props.node.id);
  const blank = useBlank(props);
  if (!latest) return null;
  const dom = nodeDomProps(props, "tsp-row", { className: stackClasses(props.node.p), blank });
  return (
    <div {...dom} title={labels.recapTitle}>
      <TspChildren {...props} />
    </div>
  );
}

export function Row(props: NodeProps) {
  if (props.node.p.role === "omp.recap") return <RecapRow {...props} />;
  if (props.node.p.role === ASK_BUTTON_ROLE) return <Button {...props} />;
  if (props.node.p.role === "omp.turn.usage") return <UsageRow {...props} />;
  if (props.node.p.role === "omp.user.tools") return <UserToolsRow {...props} />;
  if (props.node.p.role === "omp.queue.item") return <QueueItemRow {...props} />;
  return <PlainRow {...props} />;
}

type QueueDropEdge = "before" | "after";

interface QueueContextValue {
  busy: boolean;
  dragId: string | null;
  drop: { id: string; edge: QueueDropEdge } | null;
  indexOf(id: string): number;
  transformOf(id: string): CSSProperties | undefined;
  /** 同类型（插话 / 稍后）至少两条才允许拖拽重排；只有一条时整行不可拖。 */
  canReorder(followUp: boolean): boolean;
  sendNow(id: string): void;
  edit(id: string): void;
  remove(id: string): void;
  pointerDown(id: string, followUp: boolean, event: PointerEvent<HTMLDivElement>): void;
  pointerMove(id: string, followUp: boolean, event: PointerEvent<HTMLDivElement>): void;
  pointerUp(id: string, followUp: boolean, event: PointerEvent<HTMLDivElement>): void;
  cancelDrag(): void;
  consumeClickSuppression(): boolean;
}

const QueueContext = createContext<QueueContextValue | null>(null);

function queueItemFollowUp(taskId: NodeProps["ctx"]["taskId"], sf: string, node: NonNullable<NodeProps["node"]>): boolean {
  const children = node.c.map((id) => peekTspNode(taskId, sf, id));
  const icon = children.find(
    (child) =>
      child?.k === "icon" &&
      (child.p.role === "omp.queue.icon.follow-up" || child.p.role === "omp.queue.icon.steering"),
  );
  return (
    icon?.p.role === "omp.queue.icon.follow-up" ||
    (icon?.p.role !== "omp.queue.icon.steering" && node.p.title === "After yield")
  );
}

/** 排队条目的一份快照：拖拽松手后用它维持目标顺序，直到 omp 中途的取出 / 重新入队结束。 */
interface QueueEntrySnapshot {
  id: string;
  followUp: boolean;
  node: DocNode;
  icon: DocNode | null;
  iconName: string | undefined;
  body: DocNode[];
  text: string;
}

interface QueuePendingItem extends QueueEntrySnapshot {
  /** 目标顺序下 omp 预期使用的条目 id（按 kind + 组内序号重建），用于稳定 React key / data-id。 */
  targetId: string;
}

interface QueuePendingReorder {
  items: QueuePendingItem[];
  expected: string;
}

interface QueueDragRow {
  top: number;
  height: number;
  followUp: boolean;
}

interface QueueDragLayout {
  rows: Map<string, QueueDragRow>;
  baseTop: number;
  gap: number;
}

function queueBodyText(node: DocNode | null | undefined): string {
  if (node === null || node === undefined) return "";
  const p = node.p;
  const content: TspText = Array.isArray(p.spans) ? (p.spans as TspText) : typeof p.text === "string" ? p.text : "";
  return plainText(content);
}

function queueEntrySnapshot(
  taskId: NodeProps["ctx"]["taskId"],
  sf: string,
  node: DocNode,
): QueueEntrySnapshot {
  const children = node.c.map((id) => ({ id, node: peekTspNode(taskId, sf, id) }));
  const iconEntry = children.find(
    (child) =>
      child.node?.k === "icon" &&
      (child.node.p.role === "omp.queue.icon.follow-up" || child.node.p.role === "omp.queue.icon.steering"),
  );
  const icon = iconEntry?.node ?? null;
  const body: DocNode[] = [];
  for (const child of children) {
    if (child.node === null || child === iconEntry) continue;
    const role = child.node.p.role;
    if (role === "omp.queue.edit" || role === "omp.queue.count") continue;
    if (child.node.k === "icon") continue;
    body.push(child.node);
  }
  return {
    id: node.id,
    followUp: queueItemFollowUp(taskId, sf, node),
    node,
    icon,
    iconName: typeof icon?.p.name === "string" ? icon.p.name : undefined,
    body,
    text: body.map(queueBodyText).join(""),
  };
}

function queueSignature(rows: readonly { followUp: boolean; text: string }[]): string {
  return rows.map((row) => `${row.followUp ? "f" : "s"}\u0000${row.text}`).join("\u0001");
}

function previewQueueOrder(
  ids: readonly string[],
  sourceId: string,
  drop: { id: string; edge: QueueDropEdge } | null,
): string[] {
  if (drop === null || drop.id === sourceId) return [...ids];
  const next = ids.filter((id) => id !== sourceId);
  const at = next.indexOf(drop.id);
  if (at < 0) return [...ids];
  next.splice(drop.edge === "before" ? at : at + 1, 0, sourceId);
  return next;
}

function captureQueueLayout(root: HTMLElement | null, entries: readonly QueueEntrySnapshot[]): QueueDragLayout | null {
  if (root === null) return null;
  const elements = [...root.querySelectorAll<HTMLElement>(".tsp-row.tsp-queue-item")];
  const byId = new Map(elements.map((element) => [element.getAttribute("data-id") ?? "", element]));
  const rows = new Map<string, QueueDragRow>();
  let baseTop: number | null = null;
  let gap = 2;
  let prevBottom: number | null = null;
  for (const entry of entries) {
    const element = byId.get(entry.id);
    if (element === undefined) continue;
    const box = element.getBoundingClientRect();
    rows.set(entry.id, { top: box.top, height: box.height, followUp: entry.followUp });
    if (baseTop === null) baseTop = box.top;
    if (prevBottom !== null) {
      const nextGap = box.top - prevBottom;
      if (nextGap >= 0 && nextGap <= 16) gap = nextGap;
    }
    prevBottom = box.bottom;
  }
  if (rows.size === 0) return null;
  return { rows, baseTop: baseTop ?? 0, gap };
}

/** 用拖拽开始时的基线布局算目标行：不读被 transform 移动后的矩形，避免来回抖动。 */
function queueDropTarget(
  layout: QueueDragLayout,
  pointerY: number,
  sourceId: string,
  followUp: boolean,
): { id: string; edge: QueueDropEdge } | null {
  let best: { id: string; top: number; height: number; dist: number } | null = null;
  const slack = layout.gap / 2 + 0.5;
  for (const [id, row] of layout.rows) {
    if (id === sourceId || row.followUp !== followUp) continue;
    const dist =
      pointerY < row.top
        ? row.top - pointerY
        : pointerY > row.top + row.height
          ? pointerY - (row.top + row.height)
          : 0;
    if (dist > slack) continue;
    if (best === null || dist < best.dist) best = { id, top: row.top, height: row.height, dist };
  }
  if (best === null) return null;
  return { id: best.id, edge: pointerY < best.top + best.height / 2 ? "before" : "after" };
}

interface QueueImagePart {
  kind: "image";
  href: string;
  number: number;
  width: number | null;
  height: number | null;
}
type QueueTextPart = { kind: "spans"; text: TspText } | QueueImagePart;

function queueImageFromSpan(span: Readonly<Record<string, unknown>>): QueueImagePart | null {
  if (typeof span.href !== "string" || imagePathFromHref(span.href) === null) return null;
  const text = cleanGlyphs(typeof span.t === "string" ? span.t : "").trim();
  const number = /#(\d+)/.exec(text)?.[1];
  if (number === undefined) return null;
  const hover = isRecord(span.hovercard) ? span.hovercard : null;
  const p = hover !== null && isRecord(hover.p) ? hover.p : null;
  const spans = p !== null && Array.isArray(p.spans) ? p.spans : [];
  let width: number | null = null;
  let height: number | null = null;
  for (const candidate of spans) {
    if (!isRecord(candidate) || typeof candidate.t !== "string") continue;
    const match = /^(\d+)\s*[×x]\s*(\d+)/.exec(candidate.t.trim());
    if (match) {
      width = Number(match[1]);
      height = Number(match[2]);
      break;
    }
  }
  return { kind: "image", href: span.href, number: Number(number), width, height };
}

/** 排队正文的片段：普通 spans 保留样式；`<IMG>` 占位和 omp 19.6 的 `#N` 图片标记都变成图片芯片。 */
function queueTextParts(content: TspText): QueueTextPart[] | null {
  const parts: QueueTextPart[] = [];
  let hasImage = false;
  const pushSpans = (spans: readonly unknown[]) => {
    // 纯文本片段用字符串；带样式的片段保留 TSP span，交给 TspSpans 画普通文字/链接/路径。
    const plain = spans.every(
      (span) => typeof span === "string" || (isRecord(span) && span.s === undefined && span.href === undefined),
    );
    if (plain) {
      const text = spans
        .map((span) =>
          cleanGlyphs(typeof span === "string" ? span : isRecord(span) && typeof span.t === "string" ? span.t : ""),
        )
        .join("");
      if (text !== "") parts.push({ kind: "spans", text });
      return;
    }
    const kept = spans.filter((span) => typeof span !== "string");
    if (kept.length > 0) parts.push({ kind: "spans", text: kept as unknown as TspText });
  };
  if (typeof content === "string") {
    const cleaned = cleanGlyphs(content);
    const split = splitImagePlaceholders(cleaned);
    if (split.every((part) => typeof part === "string")) return null;
    for (const part of split) {
      if (typeof part === "string") {
        if (part !== "") parts.push({ kind: "spans", text: part });
      } else {
        hasImage = true;
        parts.push({
          kind: "image",
          href: part.path,
          number: part.id,
          width: part.width,
          height: part.height,
        });
      }
    }
    return hasImage ? parts : null;
  }
  let chunk: unknown[] = [];
  const flush = () => {
    if (chunk.length > 0) pushSpans(chunk);
    chunk = [];
  };
  for (const span of content) {
    if (typeof span !== "string") {
      const image = queueImageFromSpan(span as unknown as Record<string, unknown>);
      if (image !== null) {
        flush();
        hasImage = true;
        parts.push(image);
        continue;
      }
    }
    const text = cleanGlyphs(typeof span === "string" ? span : span.t);
    const split = splitImagePlaceholders(text);
    if (split.some((part) => typeof part !== "string")) {
      for (const part of split) {
        if (typeof part === "string") {
          if (part !== "") chunk.push(typeof span === "string" ? part : { ...span, t: part });
        } else {
          flush();
          hasImage = true;
          parts.push({
            kind: "image",
            href: part.path,
            number: part.id,
            width: part.width,
            height: part.height,
          });
        }
      }
      continue;
    }
    if (typeof span === "string") {
      if (span !== "") chunk.push(span);
    } else if (span.t !== "") {
      chunk.push(span);
    }
  }
  flush();
  return hasImage ? parts : null;
}

function queueTextTitle(parts: readonly QueueTextPart[] | null, fallback: string): string {
  if (parts === null) return fallback;
  return parts
    .map((part) =>
      part.kind === "image" ? `#${part.number}` : typeof part.text === "string" ? part.text : plainText(part.text),
    )
    .join("");
}

function QueueTextContent({ content, taskId }: { content: TspText; taskId: TspContext["taskId"] }) {
  const t = useT();
  const parts = queueTextParts(content);
  if (parts === null) return <TspSpans text={content} />;
  return (
    <>
      {parts.map((part, index) =>
        part.kind === "spans" ? (
          <TspSpans key={index} text={part.text} />
        ) : (
          <UserImageChip
            key={index}
            href={part.href}
            number={part.number}
            width={part.width}
            height={part.height}
            label={t("composer.attachment.image", { n: part.number })}
            taskId={taskId}
          />
        ),
      )}
    </>
  );
}

/** 排队消息的文本正文：普通文本继续画 spans；`<IMG>` 占位或 `#N` 图片标记画图片芯片（悬停路径、点击预览/放大）。 */
function QueueTextView({ node, taskId }: { node: DocNode; taskId: TspContext["taskId"] }) {
  const p = node.p;
  const content: TspText = Array.isArray(p.spans) ? (p.spans as TspText) : typeof p.text === "string" ? p.text : "";
  const lines = typeof p.lines === "number" && p.lines > 0 ? Math.floor(p.lines) : null;
  const truncate =
    p.truncate === "start" || p.truncate === "middle" || p.truncate === "end" ? p.truncate : null;
  const oneLine = p.wrap === "none" || lines === 1 || (truncate !== null && lines === null && p.wrap === undefined);
  const classes = [
    "tsp-text",
    oneLine && "tsp-nowrap",
    oneLine && truncate !== null && `tsp-trunc-${truncate}`,
  ]
    .filter((name): name is string => typeof name === "string")
    .join(" ");
  const parts = queueTextParts(content);
  const title = queueTextTitle(parts, plainText(content));
  return (
    <div
      className={classes}
      data-id={node.id}
      title={title}
      style={typeof p.grow === "number" && p.grow > 0 ? { flexGrow: p.grow } : undefined}
    >
      {parts === null ? <TspSpans text={content} /> : <QueueTextContent content={content} taskId={taskId} />}
    </div>
  );
}

function QueueSnapshotBodyNode({ node, taskId }: { node: DocNode; taskId: TspContext["taskId"] }) {
  if (node.k !== "text") return null;
  return <QueueTextView node={node} taskId={taskId} />;
}

/** 实时排队区里的一条子节点：文本节点走 QueueTextView（图片占位/标记画芯片），其它节点仍按 TSP 注册表画。 */
function QueueBodyNode({ id, ctx }: { id: string; ctx: TspContext }) {
  const node = useTspNode(ctx.taskId, ctx.sf, id);
  if (node === null) return null;
  if (node.k === "text") return <QueueTextView node={node} taskId={ctx.taskId} />;
  return <TspNode id={id} ctx={ctx} />;
}

interface QueueRowPointerHandlers {
  onPointerDown(event: PointerEvent<HTMLDivElement>): void;
  onPointerMove(event: PointerEvent<HTMLDivElement>): void;
  onPointerUp(event: PointerEvent<HTMLDivElement>): void;
  onPointerCancel(): void;
  onLostPointerCapture(): void;
}

function QueueRowView({
  node,
  ctx,
  itemId,
  index,
  followUp,
  icon,
  body,
  handlers,
  style,
  dragging,
  drop,
  pending,
}: {
  node: DocNode;
  ctx: TspContext;
  itemId: string;
  index: number;
  followUp: boolean;
  icon: ReactNode;
  body: ReactNode;
  handlers?: QueueRowPointerHandlers | undefined;
  style?: CSSProperties | undefined;
  dragging?: boolean | undefined;
  drop?: QueueDropEdge | undefined;
  pending?: boolean | undefined;
}) {
  const t = useT();
  const queue = useContext(QueueContext);
  const busy = queue?.busy ?? false;
  const inert = busy || pending === true;
  const reorderable = handlers !== undefined;
  const taskModel = useTaskValue(ctx.taskId, (task) => task?.model ?? null);
  const taskThinking = useTaskValue(ctx.taskId, (task) => task?.thinkingLevel ?? null);
  const model =
    taskModel === null
      ? null
      : {
          provider: taskModel.key.provider,
          modelId: taskModel.key.modelId,
          name: taskModel.name,
        };
  const dom = nodeDomProps({ node, ctx }, "tsp-row", { className: "tsp-queue-item", noTitle: true });
  const sendNowLabel = t("tsp.queueSendNowTitle");
  const label = t("tsp.queueEditTitle");
  const removeLabel = t("tsp.queueRemoveTitle");
  return (
    <div
      {...dom}
      style={{ ...dom.style, ...style }}
      data-id={itemId}
      data-queue-kind={followUp ? "follow-up" : "steering"}
      data-reorderable={reorderable ? true : undefined}
      data-dragging={dragging ? true : undefined}
      data-drop={drop}
      data-pending={pending ? true : undefined}
      draggable={false}
      {...handlers}
      onClickCapture={
        handlers === undefined
          ? undefined
          : (event) => {
              if (queue?.consumeClickSuppression()) {
                event.preventDefault();
                event.stopPropagation();
              }
            }
      }
    >
      <span
        className="tsp-queue-index"
        data-testid="tsp-queue-index"
        title={
          reorderable
            ? `${t("tsp.queueIndexTitle", { index })} · ${t("tsp.queueReorderHint")}`
            : t("tsp.queueIndexTitle", { index })
        }
      >
        #{index}
      </span>
      <span className="tsp-queue-lead">
        {icon}
        <Badge testId="tsp-queue-kind">{t(followUp ? "tsp.queueFollowUp" : "tsp.queueSteering")}</Badge>
        <QueueTarget model={model} thinkingLevel={taskThinking} testId="tsp-queue-target" />
      </span>
      <div className="tsp-queue-body">{body}</div>
      {queue !== null && (
        <span className="tsp-queue-actions">
          <UiButton
            size="sm"
            variant="quiet"
            icon={<ArrowUp size={14} />}
            testId="tsp-queue-send-now"
            title={sendNowLabel}
            aria-label={sendNowLabel}
            disabled={inert}
            onClick={() => {
              if (!inert) queue.sendNow(itemId);
            }}
          >
            {t("tsp.queueSendNow")}
          </UiButton>
          <UiButton
            size="sm"
            variant="quiet"
            icon={<Pencil size={14} />}
            testId="tsp-queue-edit"
            title={label}
            aria-label={label}
            disabled={inert}
            onClick={() => {
              if (!inert) queue.edit(itemId);
            }}
          >
            {t("tsp.queueEdit")}
          </UiButton>
          <IconButton
            size="sm"
            label={removeLabel}
            testId="tsp-queue-remove"
            disabled={inert}
            onClick={() => {
              if (!inert) queue.remove(itemId);
            }}
          >
            <Close size={14} />
          </IconButton>
        </span>
      )}
    </div>
  );
}

function QueueSnapshotRow({
  item,
  index,
  ctx,
}: {
  item: QueuePendingItem;
  index: number;
  ctx: TspContext;
}) {
  const icon =
    item.icon !== null ? (
      <span className="tsp-icon" data-id={item.icon.id} aria-hidden="true">
        <TspIcon name={item.iconName} />
      </span>
    ) : null;
  const body = item.body.map((node) => (
    <QueueSnapshotBodyNode key={node.id} node={node} taskId={ctx.taskId} />
  ));
  return (
    <QueueRowView
      node={item.node}
      ctx={ctx}
      itemId={item.targetId}
      index={index}
      followUp={item.followUp}
      icon={icon}
      body={body}
      pending
    />
  );
}

/** 排队区默认最多铺三行，更多条目收进“还有 N 条待发送”，避免挤占对话和输入区。 */
const QUEUE_COLLAPSED_ROWS = 3;

/**
 * 排队区（omp.queue）：编号 `#N` 表示发送顺序；每条有编辑和移除按钮；同类型（插话 / 稍后）有至少两条时可以拖拽重排。
 * 移除 / 重排 / 编辑都走主进程按条目操作（omp 原生 `queue.edit` 永远只取回最后一条），这里只管交互状态。
 */
function QueueCol(props: NodeProps) {
  const t = useT();
  const { taskId, sf } = props.ctx;
  const blank = useBlank(props);
  const entries = props.node.c.flatMap((id) => {
    const child = peekTspNode(taskId, sf, id);
    if (child === null || child.p.role !== "omp.queue.item") return [];
    return [queueEntrySnapshot(taskId, sf, child)];
  });
  const ids = entries.map((entry) => entry.id);
  const [expanded, setExpanded] = useState(false);
  const visibleCount = expanded ? entries.length : Math.min(entries.length, QUEUE_COLLAPSED_ROWS);
  const visibleEntries = entries.slice(0, visibleCount);
  const visibleEntriesRef = useRef(visibleEntries);
  visibleEntriesRef.current = visibleEntries;
  const [drag, setDrag] = useState<{
    id: string;
    followUp: boolean;
    startY: number;
    pointerY: number;
  } | null>(null);
  const [drop, setDrop] = useState<{ id: string; edge: QueueDropEdge } | null>(null);
  const [pending, setPending] = useState<QueuePendingReorder | null>(null);
  const [busy, setBusy] = useState(false);
  const queueRef = useRef<HTMLDivElement | null>(null);
  const dragLayoutRef = useRef<QueueDragLayout | null>(null);
  const idsRef = useRef(ids);
  idsRef.current = ids;
  const entriesRef = useRef(entries);
  entriesRef.current = entries;
  const busyRef = useRef(busy);
  busyRef.current = busy;
  const dropRef = useRef<{ id: string; edge: QueueDropEdge } | null>(null);
  const pointerRef = useRef<{
    id: string;
    followUp: boolean;
    pointerId: number;
    startX: number;
    startY: number;
    dragging: boolean;
  } | null>(null);
  const suppressClickUntil = useRef(0);
  const liveSignature = queueSignature(entries);

  useEffect(() => {
    if (pending === null || busy) return;
    if (liveSignature === pending.expected) {
      setPending(null);
      return;
    }
    // 失败或 omp 迟迟没回最终队列时兜底，不能让界面一直停在冻结的目标顺序上。
    const timer = window.setTimeout(() => setPending(null), 3000);
    return () => window.clearTimeout(timer);
  }, [pending, busy, liveSignature]);

  const setDropState = (next: { id: string; edge: QueueDropEdge } | null) => {
    dropRef.current = next;
    setDrop(next);
  };
  const resetDrag = () => {
    pointerRef.current = null;
    dragLayoutRef.current = null;
    setDrag(null);
    setDropState(null);
  };
  const releaseCapture = (element: Element, pointerId: number) => {
    try {
      if ((element as HTMLElement).hasPointerCapture?.(pointerId))
        (element as HTMLElement).releasePointerCapture(pointerId);
    } catch {
      // 指针已经没了（pointercancel / 窗口失焦）
    }
  };
  const run = (work: () => Promise<unknown>) => {
    if (busyRef.current) return;
    setBusy(true);
    void work().finally(() => setBusy(false));
  };

  const previewOrder = previewQueueOrder(ids, drag?.id ?? "", drop);
  const pendingOrder = pending?.items.map((item) => item.targetId) ?? null;
  const displayOrder = pendingOrder ?? previewOrder;
  const transformById = new Map<string, CSSProperties>();
  if (drag !== null && pending === null && dragLayoutRef.current !== null) {
    const layout = dragLayoutRef.current;
    const targetTops = new Map<string, number>();
    let y = layout.baseTop;
    for (const candidate of previewOrder) {
      const row = layout.rows.get(candidate);
      if (row === undefined) continue;
      targetTops.set(candidate, y);
      y += row.height + layout.gap;
    }
    for (const [id, row] of layout.rows) {
      if (id === drag.id) {
        const dy =
          drop !== null && targetTops.has(id)
            ? (targetTops.get(id) as number) - row.top
            : drag.pointerY - drag.startY;
        transformById.set(id, {
          transform: `translate3d(0, ${dy}px, 0)`,
          transition: drop !== null ? "transform 140ms var(--ease-out)" : "transform 30ms linear",
        });
      } else {
        const top = targetTops.get(id);
        if (top === undefined) continue;
        transformById.set(id, {
          transform: `translate3d(0, ${top - row.top}px, 0)`,
          transition: "transform 150ms var(--ease-out)",
        });
      }
    }
  }

  const context: QueueContextValue = {
    busy,
    dragId: drag?.id ?? null,
    drop,
    indexOf: (id) => {
      const index = displayOrder.indexOf(id);
      return index < 0 ? 0 : index + 1;
    },
    transformOf: (id) => transformById.get(id),
    canReorder: (followUp) => canReorderQueueKind(visibleEntries, followUp),
    sendNow: (id) => run(() => submitQueuedMessageNow(taskId, id, t)),
    edit: (id) => run(() => editQueuedMessage(taskId, id, t)),
    remove: (id) => run(() => removeQueuedMessage(taskId, id, t)),
    // 原生 HTML5 拖放在 Windows WebView2 上会被 Tauri 的 drag-drop 处理器拦截（页面收不到 drag 事件），
    // 所以队列重排用 pointer 事件自己实现：按下行主体 -> 超过阈值进入拖拽 -> 松手提交新高顺序。
    // 拖拽期间只在原 DOM 行上写 transform（实时让位），松手后继续用快照行占住目标顺序直到 omp 重新入队完成。
    pointerDown: (id, followUp, event) => {
      if (busyRef.current || event.button !== 0 || !event.isPrimary) return;
      if (pointerRef.current !== null) return;
      if (!canReorderQueueKind(visibleEntriesRef.current, followUp)) return;
      const target = event.target as Element | null;
      if (target?.closest("button, a, input, textarea, select, [role='button']")) return;
      suppressClickUntil.current = 0;
      try {
        event.currentTarget.setPointerCapture(event.pointerId);
      } catch {
        // 有的环境不支持 capture；窗口内仍能收到 pointermove / pointerup
      }
      pointerRef.current = {
        id,
        followUp,
        pointerId: event.pointerId,
        startX: event.clientX,
        startY: event.clientY,
        dragging: false,
      };
    },
    pointerMove: (id, followUp, event) => {
      const pointer = pointerRef.current;
      if (pointer === null || pointer.pointerId !== event.pointerId || pointer.id !== id) return;
      if (!pointer.dragging) {
        if (Math.hypot(event.clientX - pointer.startX, event.clientY - pointer.startY) < 5) return;
        if (busyRef.current) {
          resetDrag();
          return;
        }
        const layout = captureQueueLayout(queueRef.current, entriesRef.current);
        if (layout === null) {
          resetDrag();
          return;
        }
        dragLayoutRef.current = layout;
        pointer.dragging = true;
        suppressClickUntil.current = performance.now() + 180;
        event.preventDefault();
        const target = queueDropTarget(layout, event.clientY, pointer.id, pointer.followUp);
        setDrag({
          id: pointer.id,
          followUp: pointer.followUp,
          startY: pointer.startY,
          pointerY: event.clientY,
        });
        setDropState(target);
        return;
      }
      const layout = dragLayoutRef.current;
      if (layout === null) return;
      event.preventDefault();
      const target = queueDropTarget(layout, event.clientY, pointer.id, pointer.followUp);
      setDrag({
        id: pointer.id,
        followUp: pointer.followUp,
        startY: pointer.startY,
        pointerY: event.clientY,
      });
      if (dropRef.current?.id !== target?.id || dropRef.current?.edge !== target?.edge) {
        setDropState(target);
      }
    },
    pointerUp: (id, followUp, event) => {
      const pointer = pointerRef.current;
      if (pointer === null || pointer.pointerId !== event.pointerId || pointer.id !== id) return;
      pointerRef.current = null;
      releaseCapture(event.currentTarget, event.pointerId);
      if (!pointer.dragging) return;
      event.preventDefault();
      suppressClickUntil.current = performance.now() + 180;
      const target = dropRef.current;
      const currentEntries = entriesRef.current;
      const currentIds = currentEntries.map((entry) => entry.id);
      dragLayoutRef.current = null;
      setDrag(null);
      setDropState(null);
      if (busyRef.current || target === null || target.id === pointer.id) return;
      const next = previewQueueOrder(currentIds, pointer.id, target);
      if (next.length !== currentIds.length || next.every((candidate, index) => candidate === currentIds[index])) {
        return;
      }
      const ordered = next
        .map((candidate) => currentEntries.find((entry) => entry.id === candidate))
        .filter((entry): entry is QueueEntrySnapshot => entry !== undefined);
      if (ordered.length !== next.length) return;
      let steeringCount = 0;
      let followUpCount = 0;
      const pendingItems: QueuePendingItem[] = ordered.map((entry) => {
        const slot = entry.followUp ? followUpCount++ : steeringCount++;
        return {
          ...entry,
          targetId: `${props.node.id}/${entry.followUp ? "After yield" : "Steering"}%2F${slot}`,
        };
      });
      setPending({ items: pendingItems, expected: queueSignature(pendingItems) });
      run(async () => {
        const ok = await reorderQueuedMessages(taskId, next, t);
        if (!ok) setPending(null);
      });
    },
    cancelDrag: () => {
      const pointer = pointerRef.current;
      if (pointer === null) return;
      resetDrag();
    },
    consumeClickSuppression: () => performance.now() < suppressClickUntil.current,
  };
  const dom = nodeDomProps(props, "tsp-col", {
    className: [stackClasses(props.node.p), "tsp-queue"].filter(Boolean).join(" "),
    blank,
  });
  return (
    <div
      {...dom}
      ref={queueRef}
      data-busy={busy || undefined}
      data-reordering={drag !== null || undefined}
      data-pending={pending !== null || undefined}
      data-expanded={expanded || undefined}
      data-testid="tsp-queue"
    >
      <QueueContext.Provider value={context}>
        {pending !== null ? (
          pending.items.slice(0, visibleCount).map((item, index) => (
            <QueueSnapshotRow key={item.targetId} item={item} index={index + 1} ctx={props.ctx} />
          ))
        ) : (
          visibleEntries.map((entry) => <TspNode key={entry.id} id={entry.id} ctx={props.ctx} />)
        )}
        {entries.length > QUEUE_COLLAPSED_ROWS && (
          <button
            type="button"
            className="tsp-queue-toggle"
            data-testid="tsp-queue-toggle"
            aria-expanded={expanded}
            disabled={busy || pending !== null}
            onClick={() => setExpanded((value) => !value)}
          >
            <span>
              {expanded
                ? t("tsp.queueCollapse")
                : t("tsp.queueMore", { count: entries.length - QUEUE_COLLAPSED_ROWS })}
            </span>
            <ChevronDown size={12} aria-hidden="true" />
          </button>
        )}
      </QueueContext.Provider>
    </div>
  );
}

/**
 * 排队区里的一条消息（omp.queue.item）。omp 把它画成普通行 + 原生键帽 `⌥ ↑ Edit`；
 * studio 统一成 Studio 风格的小卡片：序号 `#N` + 类型标签（插话 / 稍后）+ 截断的消息文字 + 编辑 / 移除按钮。
 * 同类型组有至少两条时整行可拖拽（按钮区域除外），只在同类型组内调整顺序；只有一条时不可拖（也不显示抓手）。
 */
function QueueItemRow(props: NodeProps) {
  const queue = useContext(QueueContext);
  const { node, ctx } = props;
  const children = node.c.map((id) => peekTspNode(ctx.taskId, ctx.sf, id));
  const iconIndex = children.findIndex(
    (child) =>
      child?.k === "icon" &&
      (child.p.role === "omp.queue.icon.follow-up" || child.p.role === "omp.queue.icon.steering"),
  );
  const icon = iconIndex >= 0 ? children[iconIndex] : undefined;
  const followUp = queueItemFollowUp(ctx.taskId, ctx.sf, node);
  const body = node.c.filter((_, index) => {
    if (index === iconIndex) return false;
    const role = children[index]?.p.role;
    return role !== "omp.queue.edit" && role !== "omp.queue.count";
  });
  const index = queue?.indexOf(node.id) ?? 0;
  const reorderable = queue?.canReorder(followUp) ?? false;
  const handlers: QueueRowPointerHandlers | undefined =
    queue === null || queue === undefined || !reorderable
      ? undefined
      : {
          onPointerDown: (event) => queue.pointerDown(node.id, followUp, event),
          onPointerMove: (event) => queue.pointerMove(node.id, followUp, event),
          onPointerUp: (event) => queue.pointerUp(node.id, followUp, event),
          onPointerCancel: () => queue.cancelDrag(),
          onLostPointerCapture: () => queue.cancelDrag(),
        };
  return (
    <QueueRowView
      node={node}
      ctx={ctx}
      itemId={node.id}
      index={index}
      followUp={followUp}
      icon={icon !== undefined && icon !== null ? <TspNode id={icon.id} ctx={ctx} /> : null}
      body={body.map((id) => (
        <QueueBodyNode key={id} id={id} ctx={ctx} />
      ))}
      handlers={handlers}
      style={queue?.transformOf(node.id)}
      dragging={queue?.dragId === node.id || undefined}
      drop={queue !== null && queue.drop?.id === node.id ? queue.drop.edge : undefined}
    />
  );
}

/**
 * omp 实时画的每轮用量行：悬停里补上缓存命中率和回答完成的时刻（会话文件里这一轮的数据，withTurnDetails）。按末尾对齐找到的那一轮
 * 还要和 omp 的用量文字对得上才补（压缩后文档只剩最后几轮；2026-11-10 之前要求轮数相等，压缩过的会话一条都不补）。
 * studio 的 AnswerActions 插在 omp 的复制图标后面（没有复制图标时放在行末）。
 */
function UsageRow(props: NodeProps) {
  const { taskId, sf } = props.ctx;
  const assistantModel = useAssistantCallModel();
  const turnCount = useSessionExtras(taskId, (extras) => extras.turns.length);
  const index = useUsageTurnIndex(taskId, sf, props.node.id, turnCount);
  // 内容没变的轮沿用旧对象（session-extras-store.ts 的 share），别的轮刷新不重画这一行。
  const candidate = useSessionExtras(taskId, (extras) => (index >= 0 ? (extras.turns[index] ?? null) : null));
  // 轮数相等时一一对应；文档少了前面几轮（压缩过）时按末尾对齐，token 数和 omp 的悬停对上才算这一轮。
  const aligned = useTspTurnCount(taskId, sf) === turnCount;
  const turn = candidate !== null && (aligned || matchesTurnTitle(candidate, props.node.p.title)) ? candidate : null;
  const blank = useBlank(props, true);
  const dom = nodeDomProps(props, "tsp-row", { className: stackClasses(props.node.p), blank });
  const children = props.node.c.map((id) => peekTspNode(taskId, sf, id));
  const copyAt = children.findIndex((child) => child?.p.role === TURN_COPY_ROLE);
  const studio = <AnswerActions ctx={props.ctx} anchorId={props.node.id} />;
  const cut = copyAt < 0 ? props.node.c.length : copyAt + 1;
  return (
    <div {...dom} title={dom.title === undefined ? undefined : withTurnDetails(dom.title, turn)}>
      {props.node.c.slice(0, cut).map((id) => (
        <TspNode key={id} id={id} ctx={props.ctx} />
      ))}
      {studio}
      {props.node.c.slice(cut).map((id) => (
        <TspNode key={id} id={id} ctx={props.ctx} />
      ))}
      <CallModelMeta model={assistantModel} testId="tsp-assistant-model" />
    </div>
  );
}

/**
 * 回答用量行里 studio 跟在复制图标后面的按钮，一直显示（issue #9，2026-11-09；之前纯文本只在复制图标的右键菜单里，用户发现不了）：
 * 复制纯文本（copyAnswerPlainText，同右键菜单那一项）、从这里分叉（forkAfterAnswer：新任务的对话到这条回答为止，输入框空着；
 * 和用户消息上的分叉一样只在任务空闲时能点）。`anchorId` 是助手容器里的节点（omp 的用量行，或补行时助手容器本身）。
 */
function AnswerActions({ ctx, anchorId }: { ctx: TspContext; anchorId: string }) {
  const t = useT();
  const idle = useTaskValue(ctx.taskId, (task) => task?.status === "idle");
  // 分叉进行中（建任务、等 omp 起来）源任务还是空闲：连点会建出两个分叉，点了以后到结束前不再收。
  const [forking, setForking] = useState(false);
  // Enter / 空格同点击（role="button" 的 span）。
  const activates = (event: KeyboardEvent): boolean => {
    if (event.key !== "Enter" && event.key !== " ") return false;
    event.preventDefault();
    return true;
  };
  const canFork = idle && !forking;
  const runFork = () => {
    if (!canFork) return;
    setForking(true);
    forkAfterAnswer(ctx.taskId, ctx.sf, anchorId)
      .catch((error: unknown) => reportErrorNow(error))
      .finally(() => setForking(false));
  };
  return (
    <>
      <span
        className="tsp-icon tsp-act"
        data-studio-answer="copy-plain"
        data-testid="tsp-answer-copy-plain"
        role="button"
        tabIndex={0}
        title={t("tsp.copyPlainText")}
        aria-label={t("tsp.copyPlainText")}
        onClick={(event) => copyAnswerPlainText(event.currentTarget, ctx)}
        onKeyDown={(event) => {
          if (activates(event)) copyAnswerPlainText(event.currentTarget, ctx);
        }}
      >
        <TspIcon name="doc" />
      </span>
      <span
        className="tsp-icon tsp-act"
        data-studio-answer="fork"
        data-testid="tsp-answer-fork"
        role="button"
        tabIndex={0}
        aria-disabled={canFork ? undefined : true}
        title={t("tsp.forkAfterAnswer")}
        aria-label={t("tsp.forkAfterAnswer")}
        onClick={runFork}
        onKeyDown={(event) => {
          if (activates(event)) runFork();
        }}
      >
        <TspIcon name="branch" />
      </span>
    </>
  );
}

/**
 * 用户消息下方的悬停按钮行：omp 的复制 / 回退 + Studio 的编辑 / 分叉。
 * 排列统一为「所有按钮 → · 时间」：时间不再夹在按钮中间；omp 19.6 新加的编辑图标（edit-turn）和 Studio 编辑重复，
 * 这里把它接管成 Studio 的编辑（editUserCard：只把文字放进输入框，不回溯、不删记录），不再出现两个铅笔按钮。
 * omp 给的工具按钮标题（Copy message / Rewind…）在 TSP 里是英文，这里换成当前语言的文案。
 */
function UserToolsRow(props: NodeProps) {
  const t = useT();
  const blank = useBlank(props, true);
  const { taskId, sf } = props.ctx;
  const idle = useTaskValue(taskId, (task) => task?.status === "idle");
  // Enter / 空格同点击（role="button" 的 span）。
  const onActivate = (run: () => void) => (event: KeyboardEvent) => {
    if (event.key !== "Enter" && event.key !== " ") return;
    event.preventDefault();
    run();
  };
  const edit = () => {
    try {
      editUserCard(taskId, sf, props.node.id);
    } catch (error) {
      reportErrorNow(error);
    }
  };
  const fork = () => {
    if (!idle) return;
    forkFromUserCard(taskId, sf, props.node.id).catch((error: unknown) => reportErrorNow(error));
  };
  const leading: ReactNode[] = [];
  const trailing: ReactNode[] = [];
  let hasOmpEdit = false;
  for (const id of props.node.c) {
    const child = peekTspNode(taskId, sf, id);
    if (child === null) {
      leading.push(<TspNode key={id} id={id} ctx={props.ctx} />);
      continue;
    }
    const role = child.p.role;
    if (role === "omp.user.time" || (child.k === "text" && child.p.text === "·")) {
      trailing.push(<TspNode key={id} id={id} ctx={props.ctx} />);
      continue;
    }
    const actions = isRecord(child.p.actions) ? child.p.actions : null;
    const action = actions !== null && typeof actions.click === "string" ? actions.click : null;
    if (action === "edit-turn") {
      hasOmpEdit = true;
      leading.push(
        <span
          key={id}
          className="tsp-icon tsp-act"
          data-id={id}
          data-role="omp.user.tool"
          data-testid="tsp-user-edit"
          role="button"
          tabIndex={0}
          title={t("tsp.editMessage")}
          aria-label={t("tsp.editMessage")}
          onClick={edit}
          onKeyDown={onActivate(edit)}
        >
          <TspIcon name={typeof child.p.name === "string" ? child.p.name : "pen"} />
        </span>,
      );
      continue;
    }
    if (action === "copy-message" || action === "rewind") {
      const label = action === "copy-message" ? t("tsp.copyMessage") : t("tsp.rewindMessage");
      const iconName =
        typeof child.p.name === "string" ? child.p.name : action === "copy-message" ? "copy" : "rewind";
      const run = () => runAction(action, child, props.ctx);
      leading.push(
        <span
          key={id}
          className="tsp-icon tsp-act"
          data-id={id}
          data-role="omp.user.tool"
          role="button"
          tabIndex={0}
          title={label}
          aria-label={label}
          onClick={(event) => {
            event.stopPropagation();
            run();
          }}
          onKeyDown={onActivate(run)}
        >
          <TspIcon name={iconName} />
        </span>,
      );
      continue;
    }
    leading.push(<TspNode key={id} id={id} ctx={props.ctx} />);
  }
  return (
    <div {...nodeDomProps(props, "tsp-row", { className: stackClasses(props.node.p), blank })}>
      {leading}
      {!hasOmpEdit && (
        <span
          className="tsp-icon tsp-act"
          data-role="omp.user.tool"
          data-testid="tsp-user-edit"
          role="button"
          tabIndex={0}
          title={t("tsp.editMessage")}
          aria-label={t("tsp.editMessage")}
          onClick={edit}
          onKeyDown={onActivate(edit)}
        >
          <TspIcon name="pen" />
        </span>
      )}
      <span
        className="tsp-icon tsp-act"
        data-role="omp.user.tool"
        data-testid="tsp-user-fork"
        role="button"
        tabIndex={0}
        aria-disabled={idle ? undefined : true}
        title={t("tsp.forkHere")}
        aria-label={t("tsp.forkHere")}
        onClick={fork}
        onKeyDown={onActivate(fork)}
      >
        <TspIcon name="branch" />
      </span>
      {trailing}
    </div>
  );
}

function PlainRow(props: NodeProps) {
  const blank = useBlank(props);
  return (
    <div {...nodeDomProps(props, "tsp-row", { className: stackClasses(props.node.p), blank })}>
      <TspChildren {...props} />
    </div>
  );
}

// ───────── card / section 共用：head 可以是文字，也可以是某个子节点的 id ─────────
/** head 是子节点 id 时返回这个 id（该子节点画在头里，不在 body 里）。 */
function headChildId(node: NodeProps["node"]): string | null {
  const { head } = node.p;
  return typeof head === "string" && node.c.includes(head) ? head : null;
}

function HeadContent({ props, headId }: { props: NodeProps; headId: string | null }) {
  const head = props.node.p.head as TspText | undefined;
  if (headId !== null) return <TspNode id={headId} ctx={props.ctx} />;
  return <TspSpans text={head} />;
}

function onHeadKey(toggle: () => void): (event: KeyboardEvent) => void {
  return (event) => {
    if (event.key === "Enter" || event.key === " ") {
      event.preventDefault();
      toggle();
    }
  };
}

/** role → 卡片头图标（规范 Layout/card "Role icon"）：omp.tool.<tool> 按工具，其它按 role 的第二段。 */
function roleIcon(role: unknown): string | null {
  if (typeof role !== "string") return null;
  const parts = role.split(".");
  if (parts[0] === "omp" && parts[1] === "tool" && parts[2]) return toolIconName(parts[2]);
  return parts[1] && resolveIconName(parts[1]) !== null ? parts[1] : null;
}

function StatusChip({ status }: { status: string }) {
  const label = labels.status(status);
  if (label === undefined) return null;
  return (
    <span className="tsp-chip" data-status={status}>
      {status === "running" ? <i className="tsp-chip-dot" /> : <TspIcon name={chipIcon(status)} size={12} />}
      {label}
    </span>
  );
}

function chipIcon(status: string): string {
  return status === "done" ? "check" : status === "error" ? "x" : status === "cancelled" ? "stop" : "clock";
}

export function Card(props: NodeProps) {
  const { node } = props;
  const p = node.p;
  const assistantModel = useAssistantCallModel();
  const collapsible = p.collapsible === true;
  const [collapsed, toggle] = useFold(props, collapsible && p.collapsed === true);
  const bodyRef = useUnfold<HTMLDivElement>(collapsible && !collapsed);
  const fold = useMemo(() => (collapsible ? { collapsed, expand: toggle } : NO_FOLD), [collapsible, collapsed, toggle]);
  const headId = headChildId(node);
  const hasHead =
    headId !== null || (p.head !== undefined && p.head !== "") || typeof p.status === "string" || collapsible;
  // 用户气泡超过 12 行时收起（studio 加的外观，2026-11-09，issue #9）：同工具输出的 Clamp，点"N more lines"本地展开。
  const lines = collapsed ? previewToLines(p.preview) : p.role === "omp.user" ? USER_BUBBLE_LINES : null;
  const classes = [
    collapsible && "collapsible",
    collapsed && "collapsed",
    collapsed && lines === null && "nopreview",
    p.selected === true && "selected",
    p.inset === true && "inset",
    p.variant === "bare" && "bare",
    !hasHead && "nohead",
  ].filter((c): c is string => typeof c === "string");
  const icon = roleIcon(p.role);
  // 用户气泡常显的按钮行（omp.user.tools）画在气泡下方（top: 100%）：放进 Clamp 会被它的 mask 裁掉，所以放在 Clamp 外面。
  const isUserTools = (id: string) =>
    p.role === "omp.user" && peekTspNode(props.ctx.taskId, props.ctx.sf, id)?.p.role === "omp.user.tools";
  const bodyIds = node.c.filter((id) => id !== headId);
  const body: ReactNode = (
    <div className="tsp-card-body" ref={bodyRef}>
      {bodyIds
        .filter((id) => !isUserTools(id))
        .map((id) => (
          <TspNode key={id} id={id} ctx={props.ctx} />
        ))}
      {p.role === ERROR_CARD_ROLE && <RetryButton taskId={props.ctx.taskId} sf={props.ctx.sf} id={node.id} />}
    </div>
  );
  const outside = bodyIds.filter(isUserTools).map((id) => <TspNode key={id} id={id} ctx={props.ctx} />);
  return (
    <>
    <div
      {...nodeDomProps(props, "tsp-card", {
        className: classes.join(" "),
        own: { toggle: collapsible ? toggle : undefined },
      })}
    >
      {hasHead && (
        <div
          className="tsp-card-head"
          role={collapsible ? "button" : undefined}
          tabIndex={collapsible ? 0 : undefined}
          aria-expanded={collapsible ? !collapsed : undefined}
          onClick={collapsible ? (event) => !event.metaKey && toggle() : undefined}
          onKeyDown={collapsible ? onHeadKey(toggle) : undefined}
        >
          {icon !== null && (
            <span className="tsp-card-ic">
              <TspIcon name={icon} />
            </span>
          )}
          <div className="tsp-head">
            <HeadContent props={props} headId={headId} />
          </div>
          {typeof p.status === "string" && <StatusChip status={p.status} />}
          {collapsible && (
            <span className="tsp-chev" data-collapsed={collapsed || undefined}>
              <ChevronDown size={12} />
            </span>
          )}
        </div>
      )}
      <FoldCtx.Provider value={fold}>
        {collapsed && lines === null && collapsible ? null : lines !== null ? (
          <Clamp
            lines={lines}
            onExpand={collapsed ? toggle : undefined}
            className={p.role === "omp.user" ? "tsp-user-clamp" : undefined}
          >
            {body}
          </Clamp>
        ) : (
          body
        )}
        {outside}
      </FoldCtx.Provider>
    </div>
    {/* 出错卡的署名放在卡片下方右对齐（和中间回答同一行样式）：卡片头有自己的 12px 内边距，
        放在头里会比过程区署名左缩 12px；放在外面才和工具 / 思考 / 用量页脚的右缘落在同一条竖线上。 */}
    {p.role === ERROR_CARD_ROLE && assistantModel !== null && (
      <div className="tsp-assistant-meta-row" data-testid="tsp-assistant-model-row">
        <CallModelMeta model={assistantModel} testId="tsp-assistant-model" />
      </div>
    )}
    </>
  );
}

export function Section(props: NodeProps) {
  const { node } = props;
  const p = node.p;
  const collapsible = p.collapsible === true;
  const [collapsed, toggle] = useFold(props, collapsible && p.collapsed === true);
  const thinking = typeof p.role === "string" && p.role.startsWith("omp.thinking");
  const thinkingModel = useAssistantCallModel();
  const bodyRef = useUnfold<HTMLDivElement>(collapsible && !collapsed);
  const headId =
    headChildId(node) ??
    sectionHeadChildId(node, (id) => peekTspNode(props.ctx.taskId, props.ctx.sf, id));
  const nodeBodyIds = node.c.filter((id) => id !== headId);
  const classes = [collapsible && "collapsible", collapsed && "collapsed"].filter(
    (c): c is string => typeof c === "string",
  );
  return (
    <div
      {...nodeDomProps(props, "tsp-section", {
        className: classes.join(" "),
        own: { toggle: collapsible ? toggle : undefined },
      })}
    >
      <div
        className="tsp-section-head"
        role={collapsible ? "button" : undefined}
        tabIndex={collapsible ? 0 : undefined}
        aria-expanded={collapsible ? !collapsed : undefined}
        onClick={collapsible ? (event) => !event.metaKey && toggle() : undefined}
        onKeyDown={collapsible ? onHeadKey(toggle) : undefined}
      >
        {thinking ? (
          <span className="tsp-section-ic" aria-hidden="true">
            <TspIcon name="thinking" />
          </span>
        ) : (
          collapsible && (
            <span className="tsp-chev" data-collapsed={collapsed || undefined}>
              <ChevronDown size={12} />
            </span>
          )
        )}
        <div className="tsp-head">
          <HeadContent props={props} headId={headId} />
        </div>
        {thinking && <CallModelMeta model={thinkingModel} testId="tsp-thinking-model" />}
      </div>
      {!collapsed && (
        <FoldCtx.Provider value={collapsible ? OPEN_FOLD : NO_FOLD}>
          <div className="tsp-section-body" ref={bodyRef}>
            {collapsible && nodeBodyIds.length > 0 && (
              <FoldRail label={labels.collapse} onCollapse={toggle} />
            )}
            {nodeBodyIds.map((id) => (
              <TspNode key={id} id={id} ctx={props.ctx} />
            ))}
          </div>
        </FoldCtx.Provider>
      )}
    </div>
  );
}

export function Rule(props: NodeProps) {
  const label = props.node.p.label as TspText | undefined;
  const bare = label === undefined || label === "";
  return (
    <div {...nodeDomProps(props, "tsp-rule", { className: bare ? "bare" : undefined })} role="separator">
      {!bare && (
        <span className="tsp-rule-label">
          <TspSpans text={label} />
        </span>
      )}
    </div>
  );
}

export function Spacer(props: NodeProps) {
  const size = typeof props.node.p.size === "string" ? props.node.p.size : "md";
  return <div {...nodeDomProps(props, "tsp-spacer", { className: `tsp-sz-${size}` })} aria-hidden="true" />;
}
