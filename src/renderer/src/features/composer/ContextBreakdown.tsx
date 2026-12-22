// 点上下文圆环弹出的构成（照 omp 的 /context）：头部已用 / 窗口 · 百分比，一条按类别分段的横条 + 每类的 token 和占窗口的比例。
// 任务里（TaskContextBreakdown）：打开时请 omp 现算（readTspContext：主进程点 omp 输入框上的上下文 meter、读它弹出的报告），
// 行和数字和 omp 的 /context 一致；算好之前显示这个任务上次读到的，从没读到过时头部用输入框上的用量，行的位置是一句说明。
// 构成下面是压缩一栏（ContextCompact：omp 的自动压缩触发点、摘要状态、立即压缩 / 交接）。
// 新任务草稿（DraftContextBreakdown）：还没有 omp 进程，已用 0，窗口取所选模型的，只有剩余空间和自动压缩预留
// （窗口 - omp 的压缩触发点，compaction.* 设置，读不到就不画这一段）。
import { useEffect, useRef, useState, type ReactNode } from "react";
import { compactionTrigger } from "../../../../shared/compaction-trigger.ts";
import type {
  ContextReport,
  ContextReportRow,
  ModelKey,
  ProjectId,
  TaskId,
  TaskState,
} from "../../../../shared/ipc.ts";
import { useT } from "../../i18n/use-t.ts";
import { reportErrorNow } from "../../ui/errors.ts";
import { beginTspDrive, endTspDrive, isTspDriving, type TspDrive } from "../tsp/tsp-store.ts";
import { ContextCompact } from "./ContextCompact.tsx";
import { useCompaction } from "./compaction-settings.ts";
import { draftContextRows } from "./context-rows.ts";
import { groupContextRows } from "./context-groups.ts";
import { formatCount, formatPercent } from "./usage-format.ts";

type ContextUsage = NonNullable<TaskState["contextUsage"]>;

/** omp 的类别 id（18.12 和 18.13 两套，加上剩余空间、预留）：有自己的名称和颜色；别的（omp 新加的类别）显示 omp 的英文名。 */
const KNOWN_PARTS = [
  "systemPrompt",
  "systemTools",
  "systemContext",
  "skills",
  "messages",
  "memoryFiles",
  "customAgents",
  "builtInTools",
  "customTools",
  "userMessages",
  "assistantMessages",
  "assistantThinking",
  "toolCalls",
  "toolOutput",
  "free",
  "buffer",
] as const;
type KnownPart = (typeof KNOWN_PARTS)[number];
const isKnownPart = (key: string): key is KnownPart => (KNOWN_PARTS as readonly string[]).includes(key);

/** 六类视图和明细共用的名称：已知类别走 i18n，omp 新加的类别原样显示。 */
export function contextPartLabel(t: ReturnType<typeof useT>, row: ContextReportRow): string {
  return isKnownPart(row.key) ? t(`composer.context.${row.key}`) : row.label;
}

interface BreakdownProps {
  used: number;
  window: number;
  percent: number;
  /** null：还没有行（omp 还在算、读不到），换成 note 这一句。 */
  rows: readonly ContextReportRow[] | null;
  note?: string;
  /** 构成下面的一栏（任务里是压缩）。 */
  footer?: ReactNode;
  /** 「查看内容」按钮：放在标题和横条左侧，由外层控制展开状态。 */
  detailsAction?: ReactNode;
}

function Breakdown({ used, window, percent, rows, note, footer, detailsAction }: BreakdownProps) {
  const t = useT();
  const share = (tokens: number) => (window > 0 ? (tokens / window) * 100 : 0);
  return (
    <div className="ctx" data-testid="context-breakdown">
      <div className="ctx-top">
        {detailsAction != null && <div className="ctx-top-action">{detailsAction}</div>}
        <div className="ctx-top-main">
          <div className="ctx-head">
            <strong>{t("composer.context.title")}</strong>
            <span className="ctx-num">
              {formatCount(used)} / {formatCount(window)} · {formatPercent(percent)}%
            </span>
          </div>
          {rows === null ? (
            <p className="ctx-note" data-testid="context-note">
              {note}
            </p>
          ) : (
            <div className="ctx-bar" aria-hidden="true">
              {rows.map((row) =>
                row.tokens > 0 ? (
                  <span
                    key={row.key}
                    className="ctx-seg"
                    data-part={row.key}
                    style={{ flexBasis: `${share(row.tokens)}%` }}
                  />
                ) : null,
              )}
            </div>
          )}
        </div>
      </div>
      {rows !== null && (
        <dl className="ctx-rows">
          {rows.map((row) => (
            <div key={row.key} className="ctx-row" data-testid="context-row" data-part={row.key}>
              <dt>
                <span className="ctx-swatch" data-part={row.key} aria-hidden="true" />
                {contextPartLabel(t, row)}
              </dt>
              <dd className="ctx-num">{formatCount(row.tokens)}</dd>
              <dd className="ctx-num ctx-share">{formatPercent(share(row.tokens))}%</dd>
            </div>
          ))}
        </dl>
      )}
      {footer}
    </div>
  );
}

/** 每个任务最近一次读到的报告：再打开构成时先显示它，omp 现算的到了再换。 */
const reports = new Map<TaskId, ContextReport>();
window.studio.onTaskRemoved((taskId) => reports.delete(taskId));

/** 任务的构成；挂载 = 构成打开：请 omp 现算一次（调用期间不画 omp 的 layer，报告不会闪出来）。 */
export function TaskContextBreakdown({
  taskId,
  context,
  task,
  detailsAction,
}: {
  taskId: TaskId;
  context: ContextUsage;
  /** 压缩一栏（ContextCompact）要读的任务状态。 */
  task: TaskState;
  detailsAction?: ReactNode;
}) {
  const t = useT();
  const [report, setReport] = useState(() => reports.get(taskId) ?? null);
  const [reading, setReading] = useState(true);
  const firstRead = useRef(true);
  const lastWindow = useRef(context.contextWindow);
  useEffect(() => {
    let alive = true;
    let retry: number | null = null;
    let refresh: number | null = null;
    const windowChanged = lastWindow.current !== context.contextWindow;
    lastWindow.current = context.contextWindow;
    const read = () => {
      retry = null;
      if (!alive) return;
      // 主进程正在驱动 omp（子代理面板的插话 / 结束 / 恢复 / 上一次上下文读取）：先显示上次的，等它空出来再读；
      // 阈值快速拖动时多次提交会互相接替，不能因为前一次还占着 drive 就把最后一次刷新丢掉。
      if (isTspDriving(taskId)) {
        setReading(false);
        retry = window.setTimeout(read, 200);
        return;
      }
      const drive: TspDrive = { kind: "context" };
      beginTspDrive(taskId, drive);
      window.studio
        .readTspContext(taskId)
        .then(
          (next) => {
            if (next === null || !alive) return;
            reports.set(taskId, next);
            setReport(next);
          },
          (error: unknown) => reportErrorNow(error),
        )
        .finally(async () => {
          await endTspDrive(taskId, drive);
          if (alive) setReading(false);
        });
    };
    if (firstRead.current) {
      firstRead.current = false;
      read();
    } else {
      // 覆盖层写完后 omp 的 settings-file-watcher 还要一轮轮询 + 防抖（最长约 700ms）才重读；等它读完再请 /context。
      // 模型上下文窗口变了（providers 设置保存后主进程已刷新任务目录）不需要等 omp 的监控，立即重读。
      refresh = window.setTimeout(read, windowChanged ? 0 : 900);
    }
    return () => {
      alive = false;
      if (retry !== null) window.clearTimeout(retry);
      if (refresh !== null) window.clearTimeout(refresh);
    };
    // 阈值覆盖变化后 omp 的自动压缩预留（buffer / free 行）会变，重读一次；窗口变了也重读（running omp 报告还是旧窗口）；
    // 换界面语言（t 变了）不重算。
  }, [taskId, task.autoCompactThreshold, context.contextWindow]);
  const footer = <ContextCompact task={task} />;
  if (report === null)
    return (
      <Breakdown
        used={context.tokens}
        window={context.contextWindow}
        percent={context.percent}
        rows={null}
        note={t(reading ? "composer.context.reading" : "composer.context.unavailable")}
        footer={footer}
        detailsAction={detailsAction}
      />
    );
  // 任务状态里的窗口来自最新模型目录（providers 改完立刻刷新）；omp 报告里的窗口可能是进程启动时的旧值。
  const total = context.contextWindow > 0 ? context.contextWindow : (report.window ?? 0);
  return (
    <Breakdown
      used={report.used}
      window={total}
      percent={total > 0 ? (report.used / total) * 100 : 0}
      rows={groupContextRows(report.rows)}
      footer={footer}
      detailsAction={detailsAction}
    />
  );
}

/** 新任务草稿的构成：已用 0，窗口取所选模型的。 */
export function DraftContextBreakdown({
  window,
  modelKey,
  projectId,
}: {
  window: number;
  modelKey: ModelKey | null;
  projectId: ProjectId | null;
}) {
  const settings = useCompaction(projectId);
  const trigger = settings !== null && modelKey !== null ? compactionTrigger(settings, modelKey, window).tokens : null;
  return (
    <Breakdown used={0} window={window} percent={0} rows={groupContextRows(draftContextRows(window, trigger), false)} />
  );
}
