// 对话区的 main：omp 发来的子节点，加上 omp 终端里有、TSP 文档里留不住的状态行（切模型的 "Session-only model: …" 等）：
// 文档里记下来的（shared/tsp/status-notes.ts），停在它出现时前面的那个节点后面。那个节点没了（压缩、/tree、恢复会话
// 这类整段重建对话，omp 删掉旧节点重画）就不再画：终端里重建也会清掉状态行（omp 18.12.5 实录 session-tree-compacted.jsonl）。
// 状态行最多露两行：MCP 工具多时启动的 `xdev: xd://: mounted …` 会列出全部工具名，占满一屏（2026-11-06 仓库所有者），
// 多出的收进和工具输出一样的"N more lines"。
// 连续的工具调用合成一组（设置 groupToolCalls，默认开；shared/tsp/tool-runs.ts、ToolRun.tsx）：组的第一张卡前插组头，
// 收起时组员不画（组头和卡片都是 main 下的兄弟：不另包一层 DOM，卡片不换父元素、不重挂载）；挂在组员后面的状态行照常画。
// inline 对话区把连着的块分段（shared/tsp/flow-chunks.ts），每段一个 `.tsp-chunk`，离屏的段整段不排版、不绘制；用户消息不进段。
import { memo, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from "react";
import type { TaskId } from "../../../../shared/ipc.ts";
import type { TspDocument } from "../../../../shared/tsp/document.ts";
import type { NodeDeps } from "../../../../shared/tsp/node-watch.ts";
import { focusedAgentName } from "../../../../shared/tsp/agent-hub.ts";
import type { StatusNote } from "../../../../shared/tsp/status-notes.ts";
import { chunkFlow, type FlowItem } from "../../../../shared/tsp/flow-chunks.ts";
import {
  sameToolRunsBySurface,
  TOOL_RUN_NODES,
  toolRunsBySurface,
  type ToolRun,
} from "../../../../shared/tsp/tool-runs.ts";
import { Button } from "../../ui/controls.tsx";
import { useSettings } from "../../store/settings-store.ts";
import { Clamp } from "./Clamp.tsx";
import type { TspContext } from "./node-props.ts";
import { cleanGlyphs } from "./span-tokens.ts";
import { ToolRunHead, useToolRunStates } from "./ToolRun.tsx";
import { ToolRunChildContext, type ToolRunChildInfo } from "./tool-run-context.ts";
import { TspNode } from "./TspChildren.tsx";
import { peekTspDocument, peekTspNode, useTspDerived, useTspNode, useTspStatusNotes } from "./tsp-store.ts";
import { useReducedMotion } from "./use-clock.ts";
import { unfoldElement } from "./use-unfold.ts";
import { buildCallModelLookup, type CallModelNode } from "./call-model.ts";
import { CallModelLookupProvider, liveCallModel } from "./CallModelMeta.tsx";
import { useSessionExtras } from "./session-extras-store.ts";
import { useTaskValue } from "../../store/index.ts";

const STATUS_NOTE_LINES = 2;
const NO_RUNS: readonly ToolRun[] = [];
const CALL_MODEL_NODES: NodeDeps = {
  kinds: ["tool"],
  roles: ["omp.assistant", "omp.assistant.rewound"],
};
const FOCUS_NODES: NodeDeps = {
  roles: ["omp.composer.focus", "omp.composer.agent", "omp.composer.exit"],
};
const sameString = (a: string, b: string): boolean => a === b;
const sameBoolean = (a: boolean, b: boolean): boolean => a === b;

/** 调用归属只取决于 main 里的助手列（id / at）和工具卡（id / key）；别的节点变化不重建查找表。 */
function callModelStamp(doc: TspDocument): string {
  const out: string[] = [];
  for (const surface of doc.surfaces.values()) {
    if (!doc.live.has(surface.id)) continue;
    const main = surface.nodes.get("main");
    if (main === undefined) continue;
    for (const id of main.c) {
      const node = surface.nodes.get(id);
      if (node === undefined) continue;
      const role = typeof node.p.role === "string" ? node.p.role : "";
      if (node.k === "tool") {
        out.push(`t:${surface.id}:${node.id}:${typeof node.p.key === "string" ? node.p.key : ""}`);
      } else if (role === "omp.assistant" || role === "omp.assistant.rewound") {
        out.push(`a:${surface.id}:${node.id}:${typeof node.p.at === "number" ? node.p.at : ""}`);
      }
    }
  }
  return out.join("|");
}

function docHasFocus(doc: TspDocument): boolean {
  return focusedAgentName(doc) !== null;
}
/** 一段最多几个块：段在视口附近时整段排版，太大则流式时每帧的排版变多，太小则离屏的对象又多起来。 */
const CHUNK_SIZE = 20;
/** Alt+Up / queue.edit 取回排队消息时 omp 的内部状态行；Studio 自己把消息放进输入框或队列操作时不需要它占一行。 */
const INTERNAL_QUEUE_RESTORE_NOTE = "Restored last queued message to editor";

// omp 19.2 起回溯的状态行带一个按钮（Undo，toast 的 `action` / `label`）：点了发 `{ev:"action", sf, id:<toast 节点>, act}`，
// 按钮随即收起（规范：点了 toast 就撤下）；omp 删掉 toast 节点时 status-notes 也去掉它。
function StatusLine({ note, ctx }: { note: StatusNote; ctx: TspContext }) {
  // 记点过的是哪一条：omp 原地换了这一行（新的 StatusNote 对象）时按钮按新的来。
  const [clicked, setClicked] = useState<StatusNote | null>(null);
  const action = clicked === note ? undefined : note.action;
  return (
    <div className="tsp-status-note" data-testid="tsp-status-note" data-action={action ? "" : undefined}>
      <Clamp lines={STATUS_NOTE_LINES}>{cleanGlyphs(note.text)}</Clamp>
      {action && (
        <Button
          size="sm"
          variant="quiet"
          testId="tsp-status-note-action"
          onClick={() => {
            setClicked(note);
            ctx.send({ ev: "action", sf: ctx.sf, id: note.id, act: action.act });
          }}
        >
          {action.label}
        </Button>
      )}
    </div>
  );
}

// memo：外层（SurfaceBody）每次重渲染都新建 header / tail 等元素，这里的 props（任务、surface、memo 过的 ctx）不变就不重建整条对话。
export const MainFlow = memo(function MainFlow({
  taskId,
  sf,
  ctx,
  chunked,
}: {
  taskId: TaskId;
  sf: string;
  ctx: TspContext;
  chunked: boolean;
}) {
  const main = useTspNode(taskId, sf, "main");
  const notes = useTspStatusNotes(taskId, sf);
  const grouping = useSettings()?.groupToolCalls ?? true;
  const bySurface = useTspDerived(taskId, toolRunsBySurface, sameToolRunsBySurface, TOOL_RUN_NODES);
  const runs = grouping ? (bySurface?.get(sf) ?? NO_RUNS) : NO_RUNS;
  const states = useToolRunStates(taskId, sf, runs);
  const reducedMotion = useReducedMotion();
  const starts = useRef<ReadonlySet<string>>(new Set());
  // 每次助手调用（工具卡 / 思考行 / 回答）的模型胶囊：会话文件里的调用按 at / p.key 对到节点；
  // 运行中的最后一条助手列在落盘前用任务当前模型兜底；聚焦子代理时不能用父任务的模型兜底。
  const callStamp = useTspDerived(taskId, callModelStamp, sameString, CALL_MODEL_NODES) ?? "";
  const focused = useTspDerived(taskId, docHasFocus, sameBoolean, FOCUS_NODES) ?? false;
  const calls = useSessionExtras(taskId, (extras) => extras.calls);
  const storedModelNames = useSessionExtras(taskId, (extras) => extras.modelNames);
  const taskModel = useTaskValue(taskId, (task) => task?.model ?? null);
  // 模型目录加载后 TaskState.model 带可读名；会话附加内容里的 modelNames 还没补齐时先拿它顶上当前模型，
  // 避免历史回复在目录刚加载完的这几十毫秒里只显示裸 modelId。
  const modelNames = useMemo(() => {
    if (taskModel === null || taskModel.name === "") return storedModelNames;
    const full = `${taskModel.key.provider}/${taskModel.key.modelId}`;
    if (storedModelNames[full] === taskModel.name && storedModelNames[taskModel.key.modelId] === taskModel.name) {
      return storedModelNames;
    }
    return {
      ...storedModelNames,
      [full]: taskModel.name,
      [taskModel.key.modelId]: taskModel.name,
    };
  }, [storedModelNames, taskModel]);
  const taskThinking = useTaskValue(taskId, (task) => task?.thinkingLevel ?? null);
  const taskBusy = useTaskValue(
    taskId,
    (task) => task?.status === "running" || task?.status === "needs_you",
  );
  const live = useMemo(
    () =>
      liveCallModel(
        taskModel === null
          ? null
          : { provider: taskModel.key.provider, modelId: taskModel.key.modelId, name: taskModel.name },
        taskThinking,
      ),
    [taskModel, taskThinking],
  );
  const callLookup = useMemo(() => {
    const surface = peekTspDocument(taskId)?.surfaces.get(sf);
    const mainNode = surface?.nodes.get("main");
    const nodes: CallModelNode[] = [];
    for (const id of mainNode?.c ?? []) {
      const node = surface?.nodes.get(id);
      if (node === undefined) continue;
      const role = typeof node.p.role === "string" ? node.p.role : "";
      if (role === "omp.assistant" || role === "omp.assistant.rewound") {
        nodes.push({
          kind: "assistant",
          id,
          at: typeof node.p.at === "number" ? node.p.at : null,
        });
      } else if (node.k === "tool") {
        nodes.push({
          kind: "tool",
          id,
          key: typeof node.p.key === "string" ? node.p.key : null,
        });
      } else {
        nodes.push({ kind: "other", id, role });
      }
    }
    return buildCallModelLookup({
      nodes,
      calls,
      modelNames,
      live,
      allowLiveFallback: !focused && taskBusy,
    });
  }, [taskId, sf, callStamp, calls, modelNames, live, focused, taskBusy]);
  const openByHead = new Map<string, boolean>();
  for (const run of runs) {
    const headId = run.members[0];
    if (headId !== undefined) openByHead.set(headId, states.get(headId)?.open ?? false);
  }
  const previousOpen = useRef<ReadonlyMap<string, boolean>>(new Map());
  useLayoutEffect(() => {
    const previous = previousOpen.current;
    previousOpen.current = openByHead;
    if (reducedMotion) return;
    for (const run of runs) {
      const headId = run.members[0];
      if (headId === undefined || openByHead.get(headId) !== true || previous.get(headId) !== false) continue;
      const scope: ParentNode =
        document.querySelector<HTMLElement>(`.tsp-surface[data-sf="${CSS.escape(sf)}"]`) ?? document;
      for (const memberId of run.members) {
        const element = scope.querySelector<HTMLElement>(`[data-id="${CSS.escape(memberId)}"]`);
        if (element !== null) unfoldElement(element);
      }
    }
  }, [runs, states, openByHead, sf, reducedMotion]);
  if (main === null) return null;

  // 锚点节点没了的状态行不画：下面只按 main.c 里的 id 取。
  const atStart: StatusNote[] = [];
  const after = new Map<string, StatusNote[]>();
  for (const note of notes) {
    if (note.text.trim() === INTERNAL_QUEUE_RESTORE_NOTE) continue;
    if (note.anchor === null) atStart.push(note);
    else after.set(note.anchor, [...(after.get(note.anchor) ?? []), note]);
  }

  // 收起的组：组员不画（组员后面挂着的状态行照常画）。组员在 main.c 里连着；文档比推导新时（同一批里刚删了组员）照常画。
  const folded = new Set<string>();
  const heads = new Map<string, { run: ToolRun; open: boolean; toggle(): void }>();
  for (const run of runs) {
    const state = states.get(run.members[0]!);
    if (state === undefined) continue;
    heads.set(run.members[0]!, { run, ...state });
    if (!state.open) for (const id of run.members) folded.add(id);
  }

  // 展开着的组员套一层 Provider（不增加 DOM，卡片仍是 .tsp-column 的直接子节点）：工具卡据此缩进并画出父级引导线。
  const runChildren = new Map<string, ToolRunChildInfo>();
  for (const run of runs) {
    const state = states.get(run.members[0]!);
    if (state === undefined || !state.open) continue;
    const last = run.members.length - 1;
    const group = run.members[0] ?? "";
    run.members.forEach((id, index) => {
      runChildren.set(id, { first: index === 0, last: index === last, group, collapse: state.toggle });
    });
  }
  const out: ReactNode[] = atStart.map((note, i) => <StatusLine key={`s-start-${i}`} note={note} ctx={ctx} />);
  const items: FlowItem[] = atStart.map((_, i) => ({ key: `s-start-${i}`, standalone: false }));
  for (const id of main.c) {
    const head = heads.get(id);
    if (head !== undefined) {
      out.push(<ToolRunHead key={`run-${id}`} run={head.run} open={head.open} onToggle={head.toggle} />);
      items.push({ key: `run-${id}`, standalone: false });
    }
    const child = runChildren.get(id);
    if (child !== undefined) {
      out.push(
        <ToolRunChildContext.Provider key={id} value={child}>
          <TspNode id={id} ctx={ctx} />
        </ToolRunChildContext.Provider>,
      );
      items.push({ key: id, standalone: peekTspNode(taskId, sf, id)?.p.role === "omp.user" });
    } else if (!folded.has(id)) {
      out.push(<TspNode key={id} id={id} ctx={ctx} />);
      items.push({ key: id, standalone: peekTspNode(taskId, sf, id)?.p.role === "omp.user" });
    }
    (after.get(id) ?? []).forEach((note, i) => {
      out.push(<StatusLine key={`s-${id}-${i}`} note={note} ctx={ctx} />);
      items.push({ key: `s-${id}-${i}`, standalone: false });
    });
  }
  if (!chunked) return <CallModelLookupProvider value={callLookup}>{out}</CallModelLookupProvider>;
  const flow = chunkFlow(items, starts.current, CHUNK_SIZE);
  starts.current = flow.starts;
  return (
    <CallModelLookupProvider value={callLookup}>
      {flow.segments.map((segment) =>
        segment.kind === "item" ? (
          out[segment.index]
        ) : (
          <div key={`chunk-${segment.key}`} className="tsp-chunk" data-anchor-group="">
            {out.slice(segment.from, segment.to)}
          </div>
        ),
      )}
    </CallModelLookupProvider>
  );
});
