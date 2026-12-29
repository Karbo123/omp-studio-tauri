// 专用工具在子代理记录里的样子：Todo 用和 main session 同一套 .tsp-checklist 样式；Ask = 问题 + 全部选项。
// 数据全部来自工具自己的参数 / 结果（tool-view.ts 解析）。
import { useState } from "react";
import type { TFunction } from "../../../../shared/i18n/index.ts";
import type { TodoPhase } from "../../../../shared/omp-wire/rpc-wire.generated.ts";
import { useT } from "../../i18n/use-t.ts";
import { Check } from "../../icons.tsx";
import { TspIcon } from "../tsp/icons.tsx";
import type { ToolStep } from "./model.ts";
import { summarizePhase } from "./todo-model.ts";
import { askViews, type AskView } from "./tool-view.ts";

const RING_R = 5.5;
const RING_C = 2 * Math.PI * RING_R;

function PhaseMark({ done, total }: { done: number; total: number }) {
  if (total > 0 && done === total) {
    return (
      <span className="tsp-ck-phase-done" aria-hidden="true">
        <Check size={13} />
      </span>
    );
  }
  const fraction = total === 0 ? 0 : done / total;
  return (
    <svg className="tsp-ring" viewBox="0 0 16 16" width="14" height="14" aria-hidden="true">
      <circle className="tr" cx="8" cy="8" r={RING_R} />
      <circle className="fl" cx="8" cy="8" r={RING_R} strokeDasharray={`${RING_C * fraction} ${RING_C}`} />
    </svg>
  );
}

function ItemGlyph({ status }: { status: string }) {
  if (status === "completed") return <Check size={12} />;
  if (status === "abandoned") return <TspIcon name="minus" size={12} />;
  if (status === "blocked") return <TspIcon name="warn" size={12} />;
  if (status === "in_progress") return <i className="dot" />;
  return <i className="hollow" />;
}

function itemClass(status: string): string {
  switch (status) {
    case "completed":
      return "st-done";
    case "in_progress":
      return "st-active";
    case "abandoned":
      return "st-dropped";
    case "blocked":
      return "st-blocked";
    default:
      return "st-pending";
  }
}

function TodoPhaseRow({ phase }: { phase: TodoPhase }) {
  const t = useT();
  const progress = summarizePhase(phase);
  const finished = progress.total > 0 && progress.done === progress.total;
  const [flipped, setFlipped] = useState(false);
  const folded = flipped ? !finished : finished;
  const flip = () => setFlipped((value) => !value);
  return (
    <div className={`tsp-ck-phase${finished ? " done" : ""}${folded ? " folded" : ""}`}>
      {phase.name.trim() !== "" && (
        <div
          className="tsp-ck-ph"
          role="button"
          tabIndex={0}
          aria-expanded={!folded}
          onClick={flip}
          onKeyDown={(event) => {
            if (event.key !== "Enter" && event.key !== " ") return;
            event.preventDefault();
            flip();
          }}
        >
          <PhaseMark done={progress.done} total={progress.total} />
          <span className="t">{phase.name}</span>
          <span className="n">
            {progress.done}/{progress.total}
          </span>
        </div>
      )}
      {(!folded || phase.name.trim() === "") && (
        <div className="tsp-ck-items">
          {phase.tasks.map((task, taskIndex) => (
            <div
              key={`${task.content}:${taskIndex}`}
              className={`tsp-ck-item ${itemClass(task.status)}`}
              title={t(`tool.todo.${task.status}`)}
            >
              <span className="tsp-ck-g" aria-hidden="true">
                <ItemGlyph status={task.status} />
              </span>
              <span className="tsp-ck-t">{task.content}</span>
              {task.notes?.at(-1) !== undefined && <div className="tsp-ck-note">{task.notes.at(-1)}</div>}
            </div>
          ))}
        </div>
      )}
    </div>
  );
}

export function TodoView({ phases }: { phases: readonly TodoPhase[] }) {
  return (
    <div className="tsp-checklist full" data-testid="todo-list">
      {phases.map((phase, index) => (
        <TodoPhaseRow key={`${phase.name}:${index}`} phase={phase} />
      ))}
    </div>
  );
}

/** ask 头部的目标：单个问题就是问题本身，多个问题写个数。 */
export function askTarget(t: TFunction, views: readonly AskView[]): string | null {
  if (views.length === 0) return null;
  const first = views[0];
  return views.length === 1 && first ? first.question : t("tool.ask.count", { count: views.length });
}

export function AskAnswers({ step }: { step: ToolStep }) {
  const t = useT();
  const views = askViews(step.args, step.result);
  if (views.length === 0) return null;
  return (
    <div className="ask-list" data-testid="ask-answers">
      {views.map((view, index) => (
        <div key={`${view.question}:${index}`} className="ask-question">
          <p className="ask-text">{view.question}</p>
          {view.options.map((option) => {
            const chosen = view.selected.includes(option.label);
            return (
              <div
                key={option.label}
                className="ask-option"
                data-chosen={chosen || undefined}
                title={option.description ?? undefined}
              >
                <span className="ask-mark" aria-hidden="true">
                  {chosen ? <Check size={12} /> : null}
                </span>
                <span>{option.label}</span>
              </div>
            );
          })}
          {view.custom !== null && (
            <div className="ask-option" data-chosen>
              <span className="ask-mark" aria-hidden="true">
                <Check size={12} />
              </span>
              <span>{view.custom}</span>
            </div>
          )}
          {view.note !== null && (
            <p className="ask-note">
              {t("tool.ask.note")}: {view.note}
            </p>
          )}
        </div>
      ))}
    </div>
  );
}
