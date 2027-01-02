// 模型 + 思考强度的胶囊（spec 4.14）：左边是模型名（点开模型选择对话框 ModelPicker；Alt M / 命令面板也能打开），右边是
// 档位刻度（点它或 Alt T 轮换思考强度）。刻度的格数是这个模型的档位数，亮几格是第几档，颜色和运行中的动效按档位
// 加强（composer.css 的 .chip-effort[data-level]）；快速模式在模型名后面加一个闪电。
// 思考强度是乐观更新：点下去（或 Alt T）立刻显示新值，omp 的往返（任务里要等会话空闲）在后台完成；
// 失败时退回原值并报错。
import { reportError } from "../../ui/errors.ts";
import { useEffect, useRef, useState, type CSSProperties, type MouseEvent } from "react";
import type { MessageKey } from "../../../../shared/i18n/index.ts";
import type { TaskThinkingLevel } from "../../../../shared/ipc.ts";
import { useT } from "../../i18n/use-t.ts";
import { isLetterKey, withShortcut } from "../../app/platform-keys.ts";
import { Bolt } from "../../icons.tsx";
import { ModelBrandLogo } from "../settings/ModelBrandLogo.tsx";
import { onStudioCommand } from "../palette/index.ts";
import { ModelPicker, type ModelPickerProps } from "./ModelPicker.tsx";
import type { ModelPickerRequest } from "./slash-args.ts";
import { nextThinkingLevel, thinkingLabel } from "./thinking-levels.ts";
import { speedBadges } from "./speed-limit-format.ts";

/** 写入成功后，新值迟迟没回到 props（omp 改成了别的值、或者事件丢了）时，多久后放弃乐观值；长流式输出时事件可能很密。 */
const optimisticTimeoutMs = 4000;

/** 模型胶囊的数据和动作：任务里是 setTask*，草稿（还没有任务）里改的是即将建的这个任务的选择（draft-model-choice.ts）。 */
export interface ModelChipProps extends Omit<ModelPickerProps, "onClose"> {
  /** 没有具体模型时显示什么（缺省"未连接模型"）。 */
  emptyLabel?: string;
  /** 在用的 omp 备用模型（TaskState.fallbackModel）：模型名后面挂一个警告色的"备用"徽标。 */
  fallbackModel?: string | null;
  /** 运行中改了模型 / 思考强度但尚未按“立即应用”：只在悬停标题提示，行内不再加字徽标抢占横向位置。 */
  pending?: boolean | undefined;
  /**
   * 是否接管 Alt M / Alt T 和命令面板的 model / thinking 命令（缺省接管）。输入框那个胶囊管；
   * 面板里的第二个胶囊（旁路提问）关掉，快捷键只归输入框那个。
   */
  shortcuts?: boolean;
}

export function ModelChip(task: ModelChipProps) {
  const t = useT();
  const report = (error: unknown) => reportError(t, error);
  const { emptyLabel, fallbackModel = null, pending = false, shortcuts = true, ...pickerProps } = task;
  const [open, setOpen] = useState(false);
  // `/model sonnet`、`/model @task` 带来的搜索词和范围；点胶囊打开时没有。
  const [request, setRequest] = useState<ModelPickerRequest | null>(null);
  const [pendingLevel, setPendingLevel] = useState<TaskThinkingLevel | null>(null);
  const inflight = useRef(0);
  const giveUp = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const thinkingLevel = pendingLevel ?? task.thinkingLevel;
  // 调用方已按模型和 omp 的实际能力算好（thinkingLevelOptions）；picker、芯片、Alt T 共用这一份。
  const levels = task.thinkingLevels;
  const supportsThinking = task.model?.reasoning === true && levels.length > 0;
  // 还没拿到具体档位（例如运行中刚选了目标模型、暂存目标 level=null）时按该模型第一档显示（通常是 Auto）：
  // 思考档位按钮和文案始终在，不会因为暂存模型而消失或把右侧按钮挤走。
  const displayLevel: TaskThinkingLevel | null = thinkingLevel ?? (supportsThinking ? (levels[0] ?? null) : null);
  const levelText =
    displayLevel && thinkingLabel[displayLevel] ? t(thinkingLabel[displayLevel] as MessageKey) : null;
  // 刻度只数 effort（不算"关"和"自动"）：关、自动 = 全灭，最高档 = 全亮。
  const efforts: readonly TaskThinkingLevel[] = levels.filter((level) => level !== "off" && level !== "auto");
  const lit = displayLevel === null ? 0 : efforts.indexOf(displayLevel) + 1;
  const name = task.model?.name ?? emptyLabel ?? t("composer.noModel");
  const badges = task.speed ? speedBadges(task.speed.fast, task.speed.slow) : [];
  const pendingTip = pending ? t("composer.modelPendingTip") : null;

  // 真实值追上乐观值，或者没有在途的写入时外面改了值：以真实值为准。
  useEffect(() => {
    if (pendingLevel !== null && (task.thinkingLevel === pendingLevel || inflight.current === 0)) setPendingLevel(null);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [task.thinkingLevel]);
  useEffect(() => () => clearTimeout(giveUp.current), []);

  const setThinking = (level: TaskThinkingLevel): Promise<void> => {
    setPendingLevel(level);
    inflight.current += 1;
    clearTimeout(giveUp.current);
    return task.setThinking(level).then(
      () => {
        inflight.current -= 1;
        if (inflight.current === 0) giveUp.current = setTimeout(() => setPendingLevel(null), optimisticTimeoutMs);
      },
      (error: unknown) => {
        inflight.current -= 1;
        if (inflight.current === 0) setPendingLevel(null);
        throw error;
      },
    );
  };

  function cycleThinking(): void {
    if (!supportsThinking) return;
    const next = nextThinkingLevel(levels, displayLevel);
    if (next) setThinking(next).catch(report);
  }

  // 命令面板 / Alt M / Alt T。
  useEffect(() => {
    if (!shortcuts) return;
    return onStudioCommand((command, arg) => {
      if (command === "model") {
        setRequest(arg ?? null);
        setOpen(true);
      }
      if (command === "thinking") cycleThinking();
    });
  });
  useEffect(() => {
    if (!shortcuts) return;
    const onKey = (event: globalThis.KeyboardEvent) => {
      if (!event.altKey || event.ctrlKey || event.metaKey) return;
      if (isLetterKey(event, "m")) {
        event.preventDefault();
        setOpen((value) => !value);
      }
      if (isLetterKey(event, "t")) {
        event.preventDefault();
        cycleThinking();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  });

  const showEffort = supportsThinking && efforts.length > 0 && levelText !== null;
  const effortText = t("composer.effort", { level: levelText ?? "", n: lit, total: efforts.length });
  const fastText = badges.includes("fast") ? t("composer.badge.fast") : null;
  const chipTitle = [name, fastText, pendingTip]
    .filter((part): part is string => part !== null)
    .join(" · ");
  // 快速模式的闪电：有刻度时做成刻度左上角的角标（填在矮竖条上方的空角里），没有刻度时跟在模型名后面。
  const fastBolt = fastText !== null && (
    <span className="chip-fast" data-testid="speed-badge-fast">
      <Bolt />
    </span>
  );
  // 两颗按钮按下时不抢焦点：鼠标点开对话框，关掉后焦点回到原来的输入框，胶囊上不留焦点框。键盘 Tab 过来的照常有焦点框。
  const keepFocus = (event: MouseEvent) => event.preventDefault();
  return (
    <>
      <div className="chip-model" data-testid="model-chip-group">
        <button
          type="button"
          className={showEffort ? "ui-chip chip-name has-effort" : "ui-chip chip-name"}
          data-testid="model-chip"
          data-pending={pending || undefined}
          aria-haspopup="dialog"
          aria-expanded={open}
          aria-label={t("composer.modelChip")}
          title={chipTitle}
          onMouseDown={keepFocus}
          onClick={() => setOpen(true)}
        >
          {task.model !== null && (
            <ModelBrandLogo
              className="chip-brand"
              testId="model-brand-logo"
              providerId={task.model.key.provider}
              modelId={task.model.key.modelId}
              name={name}
            />
          )}
          <span className="chip-text">{name}</span>
          {!showEffort && fastBolt}
          {badges.includes("slow") && (
            <span className="chip-badge" data-testid="speed-badge-slow">
              {t("composer.badge.slow")}
            </span>
          )}
          {fallbackModel !== null && (
            <span
              className="chip-badge"
              data-tone="warning"
              data-testid="model-fallback-badge"
              title={t("composer.badge.fallbackTip", { model: fallbackModel })}
            >
              {t("composer.badge.fallback")}
            </span>
          )}
        </button>
        {showEffort && (
          <button
            type="button"
            className="ui-chip chip-effort"
            data-testid="chip-thinking"
            data-level={displayLevel ?? undefined}
            data-running={task.running || undefined}
            aria-label={fastText === null ? effortText : `${effortText} · ${fastText}`}
            title={withShortcut(fastText === null ? effortText : `${effortText} · ${fastText}`, "Alt T")}
            onMouseDown={keepFocus}
            onClick={cycleThinking}
          >
            <span className="chip-effort-icon" data-testid="chip-thinking-icon">
              {fastBolt}
              <EffortBars total={efforts.length} lit={lit} />
            </span>
            <span className="chip-effort-label" data-testid="chip-thinking-label">
              {levelText}
            </span>
          </button>
        )}
      </div>
      <ModelPicker
        {...pickerProps}
        open={open}
        request={request}
        thinkingLevel={displayLevel}
        setThinking={setThinking}
        onClose={() => {
          setOpen(false);
          setRequest(null);
        }}
      />
    </>
  );
}

/** 档位刻度：每档一根 2px 宽的竖条、间隔 2px，从低到高 4 → 12px（取整，落在整像素上不发虚）；前 `lit` 根亮着。
 *  `--i` 给逐根点亮和波动错开用，`--t`（0-1）给 xhigh / max 的渐变取色。
 *  竖条是 HTML 元素不是 SVG <rect>：运行中的波动是 opacity 动画，HTML 元素的交给合成器，SVG 内部元素的每帧都要主线程重算样式。 */
function EffortBars({ total, lit }: { total: number; lit: number }) {
  return (
    <span className="effort-bars" aria-hidden="true">
      {Array.from({ length: total }, (_, i) => {
        const height = total === 1 ? 12 : Math.round(4 + (8 * i) / (total - 1));
        const style = { "--i": i, "--t": total === 1 ? 1 : i / (total - 1), height } as CSSProperties;
        return <span key={i} className="effort-bar" data-lit={i < lit || undefined} style={style} />;
      })}
    </span>
  );
}
