// 上下文构成浮层里"压缩"一栏（任务里才有）：上面是本会话自动压缩阈值（滑杆 5%–100%，每档 5%，可切换不压缩、恢复跟随全局），
// 下面是"立即压缩"（/compact）、"交接"（/handoff）和压缩摘要状态。本会话阈值存 TaskState.autoCompactThreshold（tasks.json，
// 主进程写成该任务的 --config 覆盖层，运行中的 omp 设置监视器会自动重读）；跟随全局时显示用全局/项目 compaction 设置算出的
// 阈值（omp 输入框卡片的 mark 在运行中改阈值后要等下一次会话事件才重算），读不到设置时退回 TaskState.contextCompaction。
// 两个按钮走 runTaskCommand（主进程拼 `/compact` / `/handoff`，等 omp 写出压缩分隔或错误行）；任务不空闲时（omp 在跑一轮、
// 等你确认）omp 会拒绝，按钮置灰。
import { useEffect, useRef, useState, type CSSProperties } from "react";
import type { TaskState } from "../../../../shared/ipc.ts";
import { useT } from "../../i18n/use-t.ts";
import { Reset } from "../../icons.tsx";
import { Button, Switch } from "../../ui/controls.tsx";
import { reportOmpError } from "../../ui/errors.ts";
import { pushToast } from "../dialogs/toast-store.ts";
import { useInheritedAutoCompact } from "./inherited-compaction.ts";

type Kind = "compact" | "handoff";
const MIN_PERCENT = 5;
const MAX_PERCENT = 100;
const STEP_PERCENT = 5;

function stepPercent(value: number): number {
  return Math.min(MAX_PERCENT, Math.max(MIN_PERCENT, Math.round(value / STEP_PERCENT) * STEP_PERCENT));
}

export function ContextCompact({ task }: { task: TaskState }) {
  const t = useT();
  const [busy, setBusy] = useState<Kind | null>(null);
  // 请求发出后先按目标值显示，等 taskState 事件带来主进程确认的值再清掉；失败回退。
  const [optimistic, setOptimistic] = useState<{ value: number | null } | null>(null);
  // 拖动 / 键盘改滑块时的临时百分比，flush 时一次提交。
  const [preview, setPreview] = useState<number | null>(null);
  const timer = useRef<number | null>(null);
  const pending = useRef<number | null>(null);
  const lastCustom = useRef<number | null>(null);
  const requestSeq = useRef(0);
  const info = task.contextCompaction;
  const inheritedPercent = useInheritedAutoCompact(task);
  const idle = task.status === "idle";

  useEffect(() => {
    if (optimistic !== null && task.autoCompactThreshold === optimistic.value) setOptimistic(null);
  }, [task.autoCompactThreshold, optimistic]);

  useEffect(() => {
    if (typeof task.autoCompactThreshold === "number" && task.autoCompactThreshold > 0) {
      lastCustom.current = task.autoCompactThreshold;
    }
  }, [task.autoCompactThreshold]);

  useEffect(
    () => () => {
      if (timer.current !== null) window.clearTimeout(timer.current);
    },
    [],
  );

  const commitThreshold = (next: number | null) => {
    const seq = ++requestSeq.current;
    if (next !== null && next > 0) lastCustom.current = next;
    setOptimistic({ value: next });
    window.studio.setTaskAutoCompactThreshold(task.id, next).catch((error: unknown) => {
      if (seq !== requestSeq.current) return;
      setOptimistic(null);
      reportOmpError(t, error);
    });
  };

  const cancelPending = () => {
    if (timer.current !== null) {
      window.clearTimeout(timer.current);
      timer.current = null;
    }
    pending.current = null;
  };

  const flush = () => {
    const next = pending.current;
    if (timer.current !== null) {
      window.clearTimeout(timer.current);
      timer.current = null;
    }
    pending.current = null;
    if (next === null) return;
    setPreview(null);
    commitThreshold(next);
  };

  const onSliderChange = (raw: number) => {
    const next = stepPercent(raw);
    setPreview(next);
    pending.current = next;
    if (timer.current !== null) window.clearTimeout(timer.current);
    timer.current = window.setTimeout(flush, 160);
  };

  const onOffChange = (next: boolean) => {
    const current = preview ?? optimistic?.value ?? task.autoCompactThreshold;
    cancelPending();
    setPreview(null);
    if (next) {
      lastCustom.current = current !== null && current > 0 ? current : null;
      commitThreshold(0);
    } else {
      commitThreshold(lastCustom.current ?? null);
    }
  };

  const onReset = () => {
    cancelPending();
    setPreview(null);
    commitThreshold(null);
  };

  const run = (kind: Kind) => {
    setBusy(kind);
    window.studio
      .runTaskCommand(task.id, { kind })
      .then(
        () => pushToast({ message: t(kind === "compact" ? "board.compactDone" : "board.handoffDone") }),
        (error: unknown) => reportOmpError(t, error),
      )
      .finally(() => setBusy(null));
  };

  const override = preview !== null ? preview : (optimistic?.value ?? task.autoCompactThreshold);
  const off = override === 0;
  const custom = override !== null;
  const sliderValue = off
    ? 50
    : override !== null && override > 0
      ? override
      : inheritedPercent === null
        ? 50
        : stepPercent(inheritedPercent);
  const fill = ((sliderValue - MIN_PERCENT) / (MAX_PERCENT - MIN_PERCENT)) * 100;
  const mode = off ? "off" : custom ? "custom" : "inherit";
  const stateText = custom
    ? `${t("board.ctxAutoSession")} · ${off ? t("board.ctxAutoOff") : `${override}%`}`
    : `${t("board.ctxAutoGlobal")} · ${inheritedPercent === null ? t("board.ctxAutoOff") : `${inheritedPercent}%`}`;

  return (
    <div className="ctx-compact" data-testid="context-compaction">
      <div className="ctx-auto">
        <div className="ctx-auto-head">
          <span className="ctx-auto-title">{t("board.ctxAutoTitle")}</span>
          <span
            className="ctx-auto-state"
            data-custom={custom || undefined}
            data-off={off || undefined}
            data-testid="context-auto-state"
          >
            {stateText}
          </span>
          {override !== null && (
            <Button
              className="ctx-auto-reset"
              size="sm"
              variant="quiet"
              icon={<Reset size={12} />}
              title={t("board.ctxAutoResetTip")}
              testId="context-auto-reset"
              onClick={onReset}
            >
              {t("board.ctxAutoFollowGlobal")}
            </Button>
          )}
        </div>
        <div className="ctx-auto-controls">
          <div className="ctx-auto-slider-wrap" data-mode={mode}>
            <input
              type="range"
              className="ctx-auto-slider"
              min={MIN_PERCENT}
              max={MAX_PERCENT}
              step={STEP_PERCENT}
              value={sliderValue}
              disabled={off}
              aria-label={t("board.ctxAutoSlider")}
              data-testid="context-auto-slider"
              style={{ "--fill": `${fill}%` } as CSSProperties}
              onChange={(event) => onSliderChange(Number(event.currentTarget.value))}
              onPointerUp={() => flush()}
              onKeyUp={() => flush()}
              onBlur={() => flush()}
            />
            <div className="ctx-auto-ticks" aria-hidden="true">
              <span>{MIN_PERCENT}%</span>
              <span>{MAX_PERCENT}%</span>
            </div>
          </div>
          <div className="ctx-auto-off">
            <span>{t("board.ctxAutoOff")}</span>
            <Switch
              checked={off}
              label={t("board.ctxAutoOffSwitch")}
              testId="context-auto-off"
              onChange={onOffChange}
            />
          </div>
        </div>
      </div>
      <div className="ctx-compact-row">
        {!off && info?.summary != null && (
          <p className="ctx-compact-line" data-testid="context-summary" data-state={info.summary}>
            {t("board.ctxSummary", {
              state: t(info.summary === "running" ? "board.ctxSummaryRunning" : "board.ctxSummaryReady"),
            })}
          </p>
        )}
        <div className="ctx-compact-actions">
          <Button
            size="sm"
            testId="context-compact"
            title={idle ? undefined : t("board.compactNeedIdle")}
            loading={busy === "compact"}
            disabled={!idle || busy !== null}
            onClick={() => run("compact")}
          >
            {t("board.compactNow")}
          </Button>
          <Button
            size="sm"
            testId="context-handoff"
            title={idle ? t("board.handoffTip") : t("board.compactNeedIdle")}
            loading={busy === "handoff"}
            disabled={!idle || busy !== null}
            onClick={() => run("handoff")}
          >
            {t("board.handoff")}
          </Button>
        </div>
      </div>
    </div>
  );
}
