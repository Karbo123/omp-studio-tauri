// omp 的后台任务 / 子代理完成收据（`omp.fleet.receipt`）。
// omp 发来的原始节点只有英文状态（finished / failed）和 Show / Re-run；Studio 按自己的安静状态条画，
// 说清这是后台命令还是子代理、哪个任务、用途 / 结果、用时和动作。Studio 不声明 omp 的 tray 特性，
// 所以收据动作改走 Studio 自己能完成的路径：后台命令直接定位原工具卡输出并展开，子代理打开右栏面板，
// 失败的后台命令由主会话重新发起；每个按钮点击都有明确反馈（toast），不再发出去无声无息。
import { useState } from "react";
import type { TFunction } from "../../../../shared/i18n/index.ts";
import { plainText, type DocNode } from "../../../../shared/tsp/document.ts";
import { isRecord } from "../../../../shared/type-guards.ts";
import { useT } from "../../i18n/use-t.ts";
import { reportError } from "../../ui/errors.ts";
import { Button } from "../../ui/controls.tsx";
import { openAgentsPanel } from "../agents/agents-store.ts";
import { pushToast } from "../dialogs/toast-store.ts";
import { runAction, showFleetJobOutput } from "./actions.ts";
import {
  jobCommandFromCard,
  jobToolCardId,
  receiptActionCopy,
  receiptActionRef,
  receiptActionRole,
  receiptKindFromActionClicks,
  receiptKindLabelKey,
  receiptKindTitleKey,
  receiptLineLabelKey,
  receiptMetaText,
  type ReceiptKind,
} from "./fleet-receipt-model.ts";
import { TspIcon } from "./icons.tsx";
import { nodeDomProps } from "./node-dom.ts";
import type { NodeProps } from "./node-props.ts";
import { peekTspDocument, peekTspNode, useTspNode } from "./tsp-store.ts";

type ReceiptStatus = "done" | "failed" | "stopped" | "other";

function childWithRole(node: DocNode, ctx: NodeProps["ctx"], role: string): DocNode | null {
  for (const id of node.c) {
    const child = peekTspNode(ctx.taskId, ctx.sf, id);
    if (child !== null && child.p.role === role) return child;
  }
  return null;
}

function nodeClick(node: DocNode | null): string | null {
  if (node === null) return null;
  const actions = isRecord(node.p.actions) ? node.p.actions : null;
  if (typeof actions?.click === "string") return actions.click;
  return typeof node.p.click === "string" ? node.p.click : null;
}

function classifyStatus(raw: string): ReceiptStatus {
  const value = raw.trim().toLowerCase();
  if (value === "done" || value === "finished" || value === "completed" || value === "success") return "done";
  if (value === "failed" || value === "error") return "failed";
  if (value === "stopped" || value === "aborted" || value === "cancelled" || value === "canceled") return "stopped";
  return "other";
}

function statusIcon(status: ReceiptStatus): string {
  switch (status) {
    case "done":
      return "check";
    case "failed":
      return "warn";
    case "stopped":
      return "stop";
    default:
      return "info";
  }
}

function statusLabel(status: ReceiptStatus, fallback: string, t: TFunction): string {
  switch (status) {
    case "done":
      return t("tsp.receiptDone");
    case "failed":
      return t("tsp.receiptFailed");
    case "stopped":
      return t("tsp.receiptStopped");
    default:
      return fallback;
  }
}

/** 后台命令失败后的「重新运行命令」：照 omp tray 的重试语义，让主会话在后台重新发起同一条命令。 */
async function retryBackgroundJob(
  taskId: NodeProps["ctx"]["taskId"],
  sf: string,
  ref: string,
  t: TFunction,
  lookup: { summary: string; nodeId: string },
): Promise<void> {
  const surface = peekTspDocument(taskId)?.surfaces.get(sf) ?? null;
  const cardId = surface === null ? null : jobToolCardId(surface, ref, lookup);
  const command = surface === null || cardId === null ? null : jobCommandFromCard(surface, cardId);
  if (command === null) {
    pushToast({ level: "warning", message: t("tsp.receiptRetryNoCommand"), durationMs: 4000 });
    return;
  }
  const text = [
    `Re-run background job ${ref} in the background, unchanged (it failed):`,
    "```sh",
    command,
    "```",
  ].join("\n");
  try {
    await window.studio.sendPrompt(taskId, { text, whenBusy: "followUp" });
    pushToast({ level: "info", message: t("tsp.receiptRetryJobRequested"), durationMs: 2200 });
  } catch (error) {
    reportError(t, error);
  }
}

function ReceiptAction({
  id,
  ctx,
  kind,
  receiptId,
  summaryLine,
}: {
  id: string;
  ctx: NodeProps["ctx"];
  kind: ReceiptKind;
  receiptId: string;
  summaryLine: string;
}) {
  const node = useTspNode(ctx.taskId, ctx.sf, id);
  const t = useT();
  const [pending, setPending] = useState(false);
  if (node === null) return null;
  const click = nodeClick(node);
  const text = typeof node.p.text === "string" ? node.p.text : "";
  const role = click === null ? "other" : receiptActionRole(click, kind);
  // 失败子代理的 tray.retry 需要 omp 自己的 tray 会话，Studio 目前没有可用入口：不画成按了没反应的死按钮。
  if (role === "retry-agent") return null;
  const copy = receiptActionCopy(role);
  const label = copy !== null ? t(copy.labelKey) : text;
  if (label === "") return null;
  const reason = typeof node.p.disabled === "string" ? node.p.disabled : null;
  const inert = click === null || node.p.disabled === true || reason !== null || node.p.busy === true || pending;
  const rawVariant = typeof node.p.variant === "string" ? node.p.variant : "";
  const variant = rawVariant === "danger" ? "danger" : rawVariant === "quiet" ? "quiet" : "secondary";
  const title =
    reason ?? (copy !== null ? t(copy.titleKey) : typeof node.p.title === "string" ? node.p.title : undefined);
  const onClick = () => {
    if (inert || click === null) return;
    const ref = receiptActionRef(click);
    if (role === "show-agent") {
      if (ref === null) return;
      openAgentsPanel(ctx.taskId, ref);
      pushToast({ level: "info", message: t("tsp.receiptAgentOpened"), durationMs: 1800 });
      return;
    }
    if (role === "show-job") {
      if (ref === null) return;
      setPending(true);
      void showFleetJobOutput(ctx.taskId, ctx.sf, ref, { summary: summaryLine, nodeId: receiptId }).then((found) => {
        setPending(false);
        if (found) {
          pushToast({ level: "info", message: t("tsp.receiptOutputLocated"), durationMs: 1800 });
        } else {
          pushToast({ level: "warning", message: t("tsp.receiptOutputMissing"), durationMs: 4000 });
        }
      });
      return;
    }
    if (role === "retry-job") {
      if (ref === null) return;
      setPending(true);
      void retryBackgroundJob(ctx.taskId, ctx.sf, ref, t, { summary: summaryLine, nodeId: receiptId }).finally(() =>
        setPending(false),
      );
      return;
    }
    runAction(click, node, ctx);
  };
  return (
    <Button
      className="tsp-btn"
      size="sm"
      variant={variant}
      data-id={node.id}
      data-role={typeof node.p.role === "string" ? node.p.role : undefined}
      title={title}
      disabled={node.p.disabled === true || reason !== null}
      loading={node.p.busy === true || pending}
      onMouseDown={(event) => event.preventDefault()}
      onClick={inert ? undefined : onClick}
    >
      {label}
    </Button>
  );
}

export function FleetReceipt(props: NodeProps) {
  const { node, ctx } = props;
  const t = useT();
  const head = childWithRole(node, ctx, "omp.fleet.receipt.head");
  const headChild = (role: string) => (head === null ? null : childWithRole(head, ctx, role));
  const partText = (part: DocNode | null): string => (part === null ? "" : plainText(part).trim());
  const verb = partText(headChild("omp.fleet.receipt.verb"));
  const rawStatus = typeof node.p.status === "string" ? node.p.status : verb;
  const status = classifyStatus(rawStatus);
  const name = partText(headChild("omp.fleet.receipt.name")) || (typeof node.p.ref === "string" ? node.p.ref : "");
  const meta = partText(headChild("omp.fleet.receipt.meta"));
  const lineNode = childWithRole(node, ctx, "omp.fleet.receipt.line");
  const line = lineNode === null ? "" : plainText(lineNode).trim();
  const acts = childWithRole(node, ctx, "omp.fleet.receipt.acts");
  const actionIds = acts?.c ?? [];
  const actionClicks = actionIds
    .map((id) => nodeClick(peekTspNode(ctx.taskId, ctx.sf, id)))
    .filter((click): click is string => click !== null);
  const kind = receiptKindFromActionClicks(actionClicks);
  const kindLabel = t(receiptKindLabelKey(kind));
  const state = statusLabel(status, verb, t);
  const metaText = meta === "" ? "" : receiptMetaText(meta, t);
  const lineLabelKey = receiptLineLabelKey(kind);
  const lineLabel = lineLabelKey === null ? "" : t(lineLabelKey);
  const jobId = kind === "job" && name !== "" ? `${t("tsp.receiptJobIdLabel")} ${name}` : "";
  const dom = nodeDomProps(props, "tsp-fleet-receipt");
  const aria = [
    kindLabel,
    kind !== "job" ? name : "",
    state,
    metaText === "" ? "" : `· ${metaText}`,
    jobId === "" ? "" : `· ${jobId}`,
    line === "" ? "" : `${lineLabel}${line}`,
  ]
    .filter((part) => part !== "")
    .join(" ");
  return (
    <div {...dom} data-status={status} data-receipt-kind={kind} aria-label={aria}>
      <span className="tsp-fleet-receipt-icon" aria-hidden="true">
        <TspIcon name={statusIcon(status)} size={14} />
      </span>
      <div className="tsp-fleet-receipt-body">
        <div className="tsp-fleet-receipt-head">
          <span className="tsp-fleet-receipt-kind" title={t(receiptKindTitleKey(kind))}>
            {kindLabel}
          </span>
          {kind !== "job" && name !== "" && <span className="tsp-fleet-receipt-name">{name}</span>}
          {state !== "" && <span className="tsp-fleet-receipt-state">{state}</span>}
          {metaText !== "" && <span className="tsp-fleet-receipt-meta">· {metaText}</span>}
          {kind === "job" && name !== "" && (
            <span className="tsp-fleet-receipt-jobid" title={t("tsp.receiptJobIdTitle")}>
              · {t("tsp.receiptJobIdLabel")}{" "}
              <span className="tsp-fleet-receipt-jobid-value">{name}</span>
            </span>
          )}
        </div>
        {line !== "" && (
          <div className="tsp-fleet-receipt-line">
            {lineLabel !== "" && <span className="tsp-fleet-receipt-line-label">{lineLabel}</span>}
            {line}
          </div>
        )}
        {actionIds.length > 0 && (
          <div className="tsp-fleet-receipt-acts">
            {actionIds.map((id) => (
              <ReceiptAction key={id} id={id} ctx={ctx} kind={kind} receiptId={node.id} summaryLine={line} />
            ))}
          </div>
        )}
      </div>
    </div>
  );
}
