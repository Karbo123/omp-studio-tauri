// 连续工具调用的组头（shared/tsp/tool-runs.ts 切组、算展开状态，MainFlow 在组的第一张卡前插它；docs/architecture/conversation.md
// 「连续工具调用合成一组」）。还在往里加卡时展开，跑完收成这一行；omp 的工具输出展开着（Ctrl+O，按 omp 报的状态行，
// DocSurface.toolsExpanded）时全部展开——跟着 omp 走，从终端面板、审批门的"详情"按的 Ctrl+O 也算，不会和卡片的展开状态错开。
// 用户点过组头以本地为准，直到默认值变了才作废。记录按组里每张卡的 omp 调用 id 存：待办卡会被 omp 删了再加到后面，组的第一张卡会变。
import { useEffect, type KeyboardEvent } from "react";
import type { TaskId } from "../../../../shared/ipc.ts";
import { LIVE_TOOL_STATUSES, runOpen, toolRuns, type RunFold, type ToolRun } from "../../../../shared/tsp/tool-runs.ts";
import { createStore, useStoreValue } from "../../store/create-store.ts";
import { useTaskValue } from "../../store/index.ts";
import { CHECK_GLYPH } from "../../ui/morph-glyphs.ts";
import { RunGlyph, useRanHere } from "../../ui/RunGlyph.tsx";
import { toolIconName } from "./icon-names.ts";
import { TspIcon } from "./icons.tsx";
import { labels } from "./labels.ts";
import { toolRunHead } from "./tool-run-head.ts";
import { useTspEnded } from "./tsp-context.ts";
import { onTspDocumentDropped, peekTspDocument, useTspToolsExpanded } from "./tsp-store.ts";
import { CallModelMeta, useCallModelLookup } from "./CallModelMeta.tsx";
import type { CallModelInfo } from "./call-model.ts";

const folds = createStore<Readonly<Record<string, RunFold>>>({});

const foldKey = (taskId: TaskId, sf: string, toolKey: string) => `${taskId}\u0000${sf}\u0000${toolKey}`;

onTspDocumentDropped((taskId) => {
  const prefix = `${taskId}\u0000`;
  const current = folds.get();
  const kept = Object.entries(current).filter(([key]) => !key.startsWith(prefix));
  if (kept.length !== Object.keys(current).length) folds.set(Object.fromEntries(kept));
});

/** 展开包含某张工具卡的连续工具组：后台任务收据点「查看输出」时，对应输出卡片可能在收起的分组里，先打开才能看到。 */
export function openToolRunContaining(taskId: TaskId, sf: string, memberId: string): void {
  const surface = peekTspDocument(taskId)?.surfaces.get(sf);
  if (surface === undefined) return;
  const run = toolRuns(surface).find((candidate) => candidate.members.includes(memberId));
  if (run === undefined) return;
  const current = folds.get();
  let next: Record<string, RunFold> | null = null;
  for (const tool of run.tools) {
    const key = foldKey(taskId, sf, tool.key);
    if (current[key]?.basis === false && current[key]?.open === true) continue;
    next ??= { ...current };
    next[key] = { basis: false, open: true };
  }
  if (next !== null) folds.set(next);
}

const BUSY_TASK: ReadonlySet<string> = new Set(["running", "needs_you"]);
/** 组头里超过这么多字的目标（命令说明这类）宽度不够时缩成省略号；短的（`4/4`、`README.md`）保持原宽，不被截成 `4/`。 */
const LONG_LABEL = 16;

export interface RunState {
  open: boolean;
  toggle(): void;
}

/** 这个 surface 的每一组展开着没有，和点组头的切换（按组的第一个成员 id）。 */
export function useToolRunStates(taskId: TaskId, sf: string, runs: readonly ToolRun[]): ReadonlyMap<string, RunState> {
  const ended = useTspEnded();
  const busy = useTaskValue(taskId, (task) => task !== null && BUSY_TASK.has(task.status));
  const expanded = useTspToolsExpanded(taskId, sf);
  const state = useStoreValue(folds, (value) => value);
  const states = new Map<string, RunState>();
  const stale: string[] = [];
  for (const run of runs) {
    const keys = run.tools.map((tool) => foldKey(taskId, sf, tool.key));
    const fold = keys.map((key) => state[key]).find((entry) => entry !== undefined);
    const { open, basis, stale: outdated } = runOpen(run, { ended, busy, expanded }, fold);
    if (outdated) stale.push(...keys);
    states.set(run.members[0]!, {
      open,
      toggle: () => {
        const next = { ...folds.get() };
        for (const key of keys) next[key] = { basis, open: !open };
        folds.set(next);
      },
    });
  }
  // 默认值变了（跑完了、Ctrl+O）：用户点的记录作废，删掉（留着的话默认值变回去时它又生效）。
  const staleKeys = stale.join("\u0001");
  useEffect(() => {
    if (staleKeys === "") return;
    const gone = new Set(staleKeys.split("\u0001"));
    folds.set(Object.fromEntries(Object.entries(folds.get()).filter(([key]) => !gone.has(key))));
  }, [staleKeys]);
  return states;
}

export function ToolRunHead({ run, open, onToggle }: { run: ToolRun; open: boolean; onToggle(): void }) {
  const lookup = useCallModelLookup();
  const failed = run.tools.filter((tool) => tool.status === "error").length;
  const running = run.tools.some((tool) => LIVE_TOOL_STATUSES.has(tool.status));
  // 一组里可能混着不同模型 / 思考档位（中途切模型、子代理）：按出现顺序去重，只写主模型 + 其余数目，悬停列出全部。
  const models: CallModelInfo[] = [];
  const seenModels = new Set<string>();
  for (const tool of run.tools) {
    const info = lookup.tools.get(tool.id);
    if (info === undefined) continue;
    const key = `${info.provider}/${info.modelId}#${info.thinkingLevel ?? ""}`;
    if (seenModels.has(key)) continue;
    seenModels.add(key);
    models.push(info);
  }
  const ran = useRanHere(running);
  const allDone = run.tools.every((tool) => tool.status === "done");
  const head = toolRunHead(run);
  const name = [labels.agentTools(run.tools.length), failed > 0 ? labels.toolsFailed(failed) : null]
    .filter((part) => part !== null)
    .join(", ");
  const onKeyDown = (event: KeyboardEvent): void => {
    if (event.key !== "Enter" && event.key !== " ") return;
    event.preventDefault();
    onToggle();
  };
  return (
    <div
      className="tsp-run-head"
      data-anchor=""
      data-testid="tsp-tool-run"
      data-count={run.tools.length}
      data-open={open || undefined}
      role="button"
      tabIndex={0}
      aria-expanded={open}
      aria-label={name}
      title={head.title}
      onClick={onToggle}
      onKeyDown={onKeyDown}
    >
      <span className="tsp-run-kinds" aria-hidden="true">
        {head.kinds.map((kind) => (
          <span
            key={kind.name}
            className="tsp-run-kind"
            data-tool={kind.name}
            data-long={kind.label.length > LONG_LABEL ? "" : undefined}
          >
            <span className="tsp-run-kind-ic" aria-hidden="true">
              <TspIcon name={toolIconName(kind.name)} />
            </span>
            {kind.label !== "" && <span className="tsp-run-label">{kind.label}</span>}
          </span>
        ))}
        {head.more > 0 && <span className="tsp-run-kind">+{head.more}</span>}
      </span>
      {head.took !== null && <span className="tsp-run-took">· {head.took}</span>}
      {failed > 0 && <span className="tsp-run-failed">{labels.toolsFailed(failed)}</span>}
      <span className="tsp-tool-sp" />
      <span className="tsp-tool-st">
        {ran && (running || allDone) ? (
          <RunGlyph running={running} result={CHECK_GLYPH} size={14} className={running ? undefined : "tsp-check"} />
        ) : allDone ? (
          <span className="tsp-check">
            <TspIcon name="check" />
          </span>
        ) : null}
      </span>
      {/* 状态图标在组头状态位（署名左边）；署名固定在最右，状态出现 / 消失不会让右缘跳动。 */}
      {models.length > 0 && (
        <CallModelMeta
          model={models[0]}
          extraModels={models.slice(1)}
          testId="tsp-tool-run-model"
        />
      )}
    </div>
  );
}
