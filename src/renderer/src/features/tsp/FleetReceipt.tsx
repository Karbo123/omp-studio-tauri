// omp 的后台任务 / 子代理完成收据（`omp.fleet.receipt`）。
// omp 发来的原始节点只有英文状态（finished / failed）和 Show / Re-run；Studio 按自己的安静状态条画：
// 说清这是后台任务、哪个任务、结果和用时，动作名用 Studio 文案，按钮沿用标准 ui Button。
// 点击「查看输出」仍发回 omp 的 tray.thread 动作，由 actions.ts 在 omp 展开对应输出后滚动过去。
import type { TFunction } from "../../../../shared/i18n/index.ts";
import { plainText, type DocNode } from "../../../../shared/tsp/document.ts";
import { isRecord } from "../../../../shared/type-guards.ts";
import { useT } from "../../i18n/use-t.ts";
import { Button } from "../../ui/controls.tsx";
import { runAction } from "./actions.ts";
import { TspIcon } from "./icons.tsx";
import { nodeDomProps } from "./node-dom.ts";
import type { NodeProps } from "./node-props.ts";
import { peekTspNode, useTspNode } from "./tsp-store.ts";

type ReceiptStatus = "done" | "failed" | "stopped" | "other";

function childWithRole(node: DocNode, ctx: NodeProps["ctx"], role: string): DocNode | null {
  for (const id of node.c) {
    const child = peekTspNode(ctx.taskId, ctx.sf, id);
    if (child !== null && child.p.role === role) return child;
  }
  return null;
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

function actionLabel(click: string, fallback: string, t: TFunction): string {
  if (click.startsWith("tray.thread=") || click.startsWith("fleet.thread=")) return t("tsp.receiptShow");
  if (click.startsWith("tray.retry=") || click.startsWith("fleet.retry=")) return t("tsp.receiptRetry");
  return fallback;
}

function ReceiptAction({ id, ctx }: { id: string; ctx: NodeProps["ctx"] }) {
  const node = useTspNode(ctx.taskId, ctx.sf, id);
  const t = useT();
  if (node === null) return null;
  const actions = isRecord(node.p.actions) ? node.p.actions : null;
  const click =
    typeof actions?.click === "string" ? actions.click : typeof node.p.click === "string" ? node.p.click : null;
  const text = typeof node.p.text === "string" ? node.p.text : "";
  const label = click === null ? text : actionLabel(click, text, t);
  if (label === "") return null;
  const reason = typeof node.p.disabled === "string" ? node.p.disabled : null;
  const inert = click === null || node.p.disabled === true || reason !== null || node.p.busy === true;
  const rawVariant = typeof node.p.variant === "string" ? node.p.variant : "";
  const variant = rawVariant === "danger" ? "danger" : rawVariant === "quiet" ? "quiet" : "secondary";
  return (
    <Button
      className="tsp-btn"
      size="sm"
      variant={variant}
      data-id={node.id}
      data-role={typeof node.p.role === "string" ? node.p.role : undefined}
      title={reason ?? (typeof node.p.title === "string" ? node.p.title : undefined)}
      disabled={node.p.disabled === true || reason !== null}
      loading={node.p.busy === true}
      onMouseDown={(event) => event.preventDefault()}
      onClick={inert || click === null ? undefined : () => runAction(click, node, ctx)}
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
  const state = statusLabel(status, verb, t);
  const kind = t("tsp.receiptKind");
  const dom = nodeDomProps(props, "tsp-fleet-receipt");
  const aria = [kind, name, state].filter((part) => part !== "").join(" ");
  return (
    <div
      {...dom}
      data-status={status}
      aria-label={[aria, meta === "" ? "" : `· ${meta}`, line === "" ? "" : `— ${line}`].filter(Boolean).join(" ")}
    >
      <span className="tsp-fleet-receipt-icon" aria-hidden="true">
        <TspIcon name={statusIcon(status)} size={14} />
      </span>
      <div className="tsp-fleet-receipt-body">
        <div className="tsp-fleet-receipt-head">
          <span className="tsp-fleet-receipt-kind" title={t("tsp.receiptKindTitle")}>
            {kind}
          </span>
          {name !== "" && <span className="tsp-fleet-receipt-name">{name}</span>}
          {state !== "" && <span className="tsp-fleet-receipt-state">{state}</span>}
          {meta !== "" && <span className="tsp-fleet-receipt-meta">· {meta}</span>}
        </div>
        {line !== "" && <div className="tsp-fleet-receipt-line">{line}</div>}
        {actionIds.length > 0 && (
          <div className="tsp-fleet-receipt-acts">
            {actionIds.map((id) => (
              <ReceiptAction key={id} id={id} ctx={ctx} />
            ))}
          </div>
        )}
      </div>
    </div>
  );
}
