// 输入框下方状态行右端的上下文条（ComposerStatus.tsx）：细横条 + 百分比，点开弹出上下文构成；
// 任务里有回复后，构成左边一直带着按模型的本会话用量（ModelBreakdown）。
import { useEffect, useState, type ReactNode } from "react";
import type { ContextDetail, ModelOption, ProjectId, TaskState } from "../../../../shared/ipc.ts";
import { useT } from "../../i18n/use-t.ts";
import { ChevronLeft, ChevronRight } from "../../icons.tsx";
import { IconButton } from "../../ui/controls.tsx";
import { DraftContextBreakdown, TaskContextBreakdown } from "./ContextBreakdown.tsx";
import { prefetchCompaction } from "./compaction-settings.ts";
import { useInheritedAutoCompact } from "./inherited-compaction.ts";
import { ContextDetails } from "./ContextDetails.tsx";
import { hasModelUsage, ModelBreakdown, useModelUsage } from "./ModelBreakdown.tsx";
import { Popover } from "../../ui/Popover.tsx";
import { FlipText } from "../../ui/FlipText.tsx";
import { reportErrorNow } from "../../ui/errors.ts";
import { onStudioCommand } from "../palette/studio-command.ts";
import { beginTspDrive, endTspDrive, type TspDrive } from "../tsp/tsp-store.ts";
import { formatCount, formatPercent } from "./usage-format.ts";

/** 横条：底 + 已用；`autoAt`（0–100）是自动压缩触发点，从它到末尾画一段斜条纹（预留），已用压在它上面。 */
function Bar({ percent, autoAt = null }: { percent: number; autoAt?: number | null }) {
  const clamp = (value: number) => Math.min(100, Math.max(0, value));
  return (
    <span className="usage-bar" aria-hidden="true">
      {autoAt !== null && (
        <span
          className="usage-bar-reserve"
          data-testid="context-reserve"
          data-at={autoAt}
          style={{ width: `${100 - clamp(autoAt)}%` }}
        />
      )}
      <span className="usage-bar-fill" style={{ width: `${clamp(percent)}%` }} />
    </span>
  );
}

const contextWidth = 360;
const detailWidth = 380;

/**
 * 上下文占用：横条 + 百分比（已用/总量在悬停提示和构成里），点开是上下文构成（children，浮层开着时才挂载）。
 * 给了 task（任务里）时，构成上方是模型用量；点「查看内容」浮层向左展开详情（分类 + 条目，默认收起）。
 */
function ContextButton({
  context,
  task,
  inheritedAutoAt,
  children,
}: {
  context: NonNullable<TaskState["contextUsage"]>;
  task?: TaskState;
  inheritedAutoAt?: number | null;
  children: (detailsAction: ReactNode) => ReactNode;
}) {
  const t = useT();
  const [open, setOpen] = useState(false);
  const [detailsOpen, setDetailsOpen] = useState(false);
  const [detail, setDetail] = useState<ContextDetail | null>(null);
  const [detailLoading, setDetailLoading] = useState(false);
  const [detailError, setDetailError] = useState<string | null>(null);
  const taskId = task?.id;
  const usage = useModelUsage(task, open);
  // 斜杠命令 /context：打开上下文构成。
  useEffect(() => onStudioCommand((command) => command === "context" && setOpen(true)), []);
  useEffect(() => {
    setDetail(null);
    setDetailError(null);
    setDetailsOpen(false);
  }, [taskId]);
  useEffect(() => {
    if (!detailsOpen || taskId === undefined || detail !== null || detailError !== null) return undefined;
    let alive = true;
    const drive: TspDrive = { kind: "context" };
    beginTspDrive(taskId, drive);
    setDetailLoading(true);
    window.studio
      .readTspContextDetail(taskId)
      .then(
        (next) => {
          if (!alive) return;
          if (next === null) setDetailError(t("composer.context.unavailable"));
          else setDetail(next);
          setDetailLoading(false);
        },
        (error: unknown) => {
          if (!alive) return;
          setDetailError(t("composer.context.unavailable"));
          setDetailLoading(false);
          reportErrorNow(error);
        },
      )
      .finally(async () => {
        await endTspDrive(taskId, drive);
      });
    return () => {
      alive = false;
    };
  }, [detail, detailError, detailsOpen, t, taskId]);
  const close = () => {
    setOpen(false);
    setDetailsOpen(false);
  };
  const label = t("composer.context", { p: formatPercent(context.percent) });
  const expanded = task !== undefined && hasModelUsage(usage);
  // 本会话阈值覆盖优先（主进程写 overlay 后 omp 才重读，避免切换瞬间刻度闪回旧值）；跟随全局时用全局设置算出的生效值。
  const override = task?.autoCompactThreshold ?? null;
  const autoAt =
    override === 0 ? null : override !== null ? override : task === undefined ? null : (inheritedAutoAt ?? null);
  const toggleDetails = () =>
    setDetailsOpen((current) => {
      if (!current) setDetailError(null);
      return !current;
    });
  const detailsAction =
    taskId === undefined ? null : (
      <IconButton
        size="sm"
        className="ctx-detail-trigger"
        label={detailsOpen ? t("composer.context.detailsClose") : t("composer.context.detailsOpen")}
        tip={detailsOpen ? t("composer.context.detailsClose") : t("composer.context.detailsOpen")}
        expanded={detailsOpen}
        testId="context-details-toggle"
        onClick={toggleDetails}
      >
        {detailsOpen ? <ChevronRight size={14} /> : <ChevronLeft size={14} />}
      </IconButton>
    );
  return (
    <div className="ui-popover-anchor usage-context-anchor">
      <button
        type="button"
        className="usage-context"
        data-high={context.percent >= 90 || undefined}
        data-testid="context-meter"
        aria-label={label}
        title={`${label} · ${t("composer.usage.context", {
          used: formatCount(context.tokens),
          total: formatCount(context.contextWindow),
        })}${autoAt === null ? "" : `\n${t("board.ctxAutoAt", { p: Math.round(autoAt) })}`}`}
        aria-haspopup="dialog"
        aria-expanded={open}
        onClick={() => (open ? close() : setOpen(true))}
      >
        <Bar percent={context.percent} autoAt={autoAt} />
        <FlipText className="usage-context-pct" value={`${formatPercent(context.percent)}%`} />
      </button>
      <Popover
        open={open}
        onClose={close}
        width={contextWidth + (detailsOpen && taskId !== undefined ? detailWidth : 0)}
        align="end"
        label={label}
        className="ctx-popover"
      >
        <div className="ctx-pop" data-detail={detailsOpen || undefined}>
          {detailsOpen && taskId !== undefined && (
            <ContextDetails
              detail={detail}
              loading={detailLoading}
              error={detailError}
              onClose={() => setDetailsOpen(false)}
            />
          )}
          <div className="ctx-pop-main">
            {expanded && task !== undefined && (
              <div className="ctx-pop-usage" data-testid="session-usage">
                <ModelBreakdown task={task} load={usage} />
              </div>
            )}
            {children(detailsAction)}
          </div>
        </div>
      </Popover>
    </div>
  );
}

/** 还没有上下文数据时的占位：同一位置、同样大小的空条，不能点；数据到了换成可点的。 */
function ContextPlaceholder() {
  return (
    <span className="usage-context-anchor" aria-hidden="true">
      <span className="usage-context" data-pending data-testid="context-meter-pending">
        <Bar percent={0} />
        <span className="usage-context-pct">0%</span>
      </span>
    </span>
  );
}

/** 任务的上下文条；omp 还没给出上下文占用时是占位。 */
export function ContextMeter({ task }: { task: TaskState }) {
  const context = task.contextUsage;
  const inheritedAutoAt = useInheritedAutoCompact(task);
  if (context === null) return <ContextPlaceholder />;
  return (
    <ContextButton context={context} task={task} inheritedAutoAt={inheritedAutoAt}>
      {(detailsAction) => (
        <TaskContextBreakdown
          key={task.id}
          taskId={task.id}
          context={context}
          task={task}
          detailsAction={detailsAction}
        />
      )}
    </ContextButton>
  );
}

/** 新任务草稿的上下文条：还没有会话，占用是 0，窗口取所选模型的；模型还没读到或没报窗口时是占位。 */
export function DraftContextMeter({ model, projectId }: { model: ModelOption | null; projectId: ProjectId | null }) {
  const window = model?.contextWindow ?? null;
  useEffect(() => prefetchCompaction(projectId), [projectId]);
  if (window === null || window <= 0) return <ContextPlaceholder />;
  return (
    <ContextButton context={{ tokens: 0, contextWindow: window, percent: 0 }}>
      {() => <DraftContextBreakdown window={window} modelKey={model?.key ?? null} projectId={projectId} />}
    </ContextButton>
  );
}
