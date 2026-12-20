// Agent-centric logic graph for a workflow that declares meta.graph. Nodes are
// agents (workers or decision agents); edges are control flow, including
// labelled true/false branches and dashed loop back-edges.
import {
  BaseEdge,
  EdgeLabelRenderer,
  Handle,
  MarkerType,
  Position,
  useStore,
  type Edge,
  type EdgeProps,
  type Node,
  type NodeProps,
} from "@xyflow/react";
import { createContext, useContext, useEffect, useId, useMemo, useState } from "react";
import type {
  WorkflowAgentStatus,
  WorkflowAgentView,
  WorkflowGraphNodeView,
  WorkflowRunView,
} from "../../../../shared/workflows.ts";
import { useT } from "../../i18n/use-t.ts";
import { Badge } from "../../ui/controls.tsx";
import { formatCount } from "../composer/usage-format.ts";
import {
  chooseWorkflowGraphDirection,
  layoutWorkflowGraph,
  WORKFLOW_EDGE_LABEL_MIN_ZOOM,
  type WorkflowGraphDirection,
  type WorkflowGraphViewportSize,
} from "../../../../shared/workflow-graph-layout.ts";
import { WorkflowGraphViewport } from "./WorkflowGraphViewport.tsx";
import { agentDotStatus, agentStatusKey, workflowThinkingKey, type WorkflowDotStatus } from "./workflows-model.ts";

const EDGE_STROKE = "var(--text-3)";
const LOOP_STROKE = "var(--st-waiting-text)";

type LogicStatus = WorkflowAgentStatus | "idle";

type LogicData = {
  graphId: string;
  label: string;
  kind: WorkflowGraphNodeView["kind"];
  phase: string | null;
  status: LogicStatus;
  dot: WorkflowDotStatus | "idle";
  count: number;
  agentId: number | null;
  model: string | null;
  thinkingLevel: string | null;
  tokens: number | null;
  selected: boolean;
};

type LogicNode = Node<LogicData, "logic">;

function Anchors() {
  const style = { width: 0, height: 0, minWidth: 0, minHeight: 0, opacity: 0, border: 0 } as const;
  return (
    <>
      <Handle id="l" type="target" position={Position.Left} style={style} />
      <Handle id="r" type="source" position={Position.Right} style={style} />
      <Handle id="t" type="target" position={Position.Top} style={style} />
      <Handle id="b" type="source" position={Position.Bottom} style={style} />
    </>
  );
}

function LogicBox({ data }: NodeProps<LogicNode>) {
  const t = useT();
  const status = data.status === "idle" ? t("workflows.graphNotRun") : t(agentStatusKey(data.status));
  const thinkingKey = workflowThinkingKey(data.thinkingLevel);
  const thinkingText =
    data.thinkingLevel === null
      ? null
      : thinkingKey !== null
        ? t(thinkingKey)
        : data.thinkingLevel;
  const thinkingTitle = thinkingText === null ? null : `${t("model.thinking")}: ${thinkingText}`;
  const title = [
    data.agentId === null ? `${data.label} · ${status}` : `#${data.agentId} ${data.label} · ${status}`,
    data.model,
    thinkingTitle,
  ]
    .filter((part): part is string => part !== null)
    .join(" · ");
  const hasMeta =
    data.phase !== null ||
    data.count > 1 ||
    data.model !== null ||
    thinkingText !== null ||
    data.tokens !== null;
  return (
    <div
      className="workflows-logic-node"
      data-kind={data.kind}
      data-status={data.status}
      data-selected={data.selected ? "true" : undefined}
      data-testid="workflows-graph-node"
      data-graph-id={data.graphId}
      title={title}
    >
      <Anchors />
      <span className="agents-dot" data-status={data.dot} aria-hidden="true" />
      <div className="workflows-logic-main">
        <div className="workflows-logic-head">
          <span className="workflows-logic-label">{data.label}</span>
          {data.kind === "decision" && <Badge tone="warning">{t("workflows.graphDecision")}</Badge>}
        </div>
        {hasMeta && (
          <div className="workflows-logic-meta">
            {data.phase !== null && <span className="workflows-logic-phase">{data.phase}</span>}
            {data.count > 1 && <span>×{data.count}</span>}
            {data.model !== null && (
              <span className="workflows-logic-model" title={data.model}>
                {data.model}
              </span>
            )}
            {thinkingText !== null && (
              <span
                className="workflows-logic-thinking"
                data-level={data.thinkingLevel ?? undefined}
                title={thinkingTitle ?? thinkingText}
              >
                {thinkingText}
              </span>
            )}
            {data.tokens !== null && <span>{formatCount(data.tokens)}</span>}
          </div>
        )}
      </div>
    </div>
  );
}

const nodeTypes = { logic: LogicBox };

type Layout = ReturnType<typeof layoutWorkflowGraph>;
type LogicEdge = Edge<NonNullable<ReturnType<Layout["edges"]["get"]>>, "logic">;
type EdgeFocus = { pinnedEdge: string | null; togglePinnedEdge: (id: string) => void };
const EdgeFocusContext = createContext<EdgeFocus | null>(null);

function RoutedEdge({ id, data, style, markerEnd }: EdgeProps<LogicEdge>) {
  const maskId = useId();
  const zoom = useStore((state) => state.transform[2]);
  const focus = useContext(EdgeFocusContext);
  const [hovered, setHovered] = useState(false);
  if (data === undefined) return null;
  const { path, loop, label, gaps, junctions } = data;
  const stroke = loop ? LOOP_STROKE : EDGE_STROKE;
  const collapsed = zoom < WORKFLOW_EDGE_LABEL_MIN_ZOOM;
  const pinned = focus?.pinnedEdge === id;
  const inlineVisible = label !== null && !collapsed;
  const tooltipVisible = collapsed && label !== null && (hovered || pinned);
  return (
    <>
      {gaps && (
        <defs>
          <mask id={maskId} maskUnits="userSpaceOnUse" {...gaps.bounds}>
            <rect {...gaps.bounds} fill="white" />
            {gaps.points.map(({ x, y }) => (
              <circle key={`${x},${y}`} cx={x} cy={y} r={3.5} fill="black" />
            ))}
          </mask>
        </defs>
      )}
      <BaseEdge
        path={path}
        interactionWidth={0}
        {...(style && { style })}
        {...(markerEnd && { markerEnd })}
        {...(gaps && { mask: `url(#${maskId})` })}
      />
      {junctions?.map(({ x, y }) => (
        <circle
          key={`junction:${x},${y}`}
          cx={x}
          cy={y}
          r={3}
          fill={stroke}
          pointerEvents="none"
        />
      ))}
      {label !== null && (
        <>
          <path
            d={path}
            fill="none"
            stroke="transparent"
            strokeWidth={14}
            vectorEffect="non-scaling-stroke"
            className="workflows-edge-hit"
            style={{ pointerEvents: "stroke" }}
            onPointerEnter={() => setHovered(true)}
            onPointerLeave={() => setHovered(false)}
            onClick={(event) => {
              event.stopPropagation();
              if (collapsed) focus?.togglePinnedEdge(id);
            }}
          />
          {label.leader !== null && (
            <line
              className="workflows-edge-leader"
              data-visible={inlineVisible ? "true" : "false"}
              x1={label.leader.x1}
              y1={label.leader.y1}
              x2={label.leader.x2}
              y2={label.leader.y2}
              stroke={stroke}
              strokeWidth={1}
              strokeLinecap="round"
              pointerEvents="none"
            />
          )}
          <foreignObject
            x={label.x}
            y={label.y}
            width={label.width}
            height={label.height}
            className="workflows-edge-label-fo"
            style={{ pointerEvents: "none" }}
          >
            <div
              className="workflows-edge-label"
              data-visible={inlineVisible ? "true" : "false"}
              data-testid="workflows-edge-label"
              title={label.text}
            >
              <span>{label.text}</span>
            </div>
          </foreignObject>
          {tooltipVisible && (
            <EdgeLabelRenderer>
              <div
                className="workflows-edge-tooltip"
                data-testid="workflows-edge-tooltip"
                style={{
                  position: "absolute",
                  transform: `translate(${label.x + label.width / 2}px, ${label.y + label.height / 2}px) scale(${1 / zoom}) translate(-50%, -50%)`,
                  transformOrigin: "0 0",
                  pointerEvents: "none",
                  zIndex: 1001,
                }}
              >
                <span>{label.text}</span>
              </div>
            </EdgeLabelRenderer>
          )}
        </>
      )}
    </>
  );
}

const edgeTypes = { logic: RoutedEdge };

function aggregateStatus(agents: readonly WorkflowAgentView[]): {
  status: LogicStatus;
  dot: WorkflowDotStatus | "idle";
} {
  if (agents.length === 0) return { status: "idle", dot: "idle" };
  if (agents.some((agent) => agent.status === "running")) return { status: "running", dot: agentDotStatus("running") };
  if (agents.some((agent) => agent.status === "queued")) return { status: "queued", dot: agentDotStatus("queued") };
  if (agents.some((agent) => agent.status === "error")) return { status: "error", dot: agentDotStatus("error") };
  if (agents.every((agent) => agent.status === "done")) return { status: "done", dot: agentDotStatus("done") };
  return { status: "skipped", dot: agentDotStatus("skipped") };
}

function representative(agents: readonly WorkflowAgentView[]): WorkflowAgentView | null {
  return (
    agents.find((agent) => agent.status === "running") ??
    agents.find((agent) => agent.status === "error") ??
    agents.find((agent) => agent.status === "queued") ??
    agents[agents.length - 1] ??
    null
  );
}

/** Match runtime agents to declared nodes: explicit graphId first, then an unambiguous label fallback. */
function matchAgents(
  graph: readonly WorkflowGraphNodeView[],
  agents: readonly WorkflowAgentView[],
): { runs: Map<string, WorkflowAgentView[]>; matched: Set<number> } {
  const runs = new Map<string, WorkflowAgentView[]>();
  const matched = new Set<number>();
  const labelOwners = new Map<string, number>();
  for (const node of graph) {
    for (const key of new Set([node.id, node.label])) {
      labelOwners.set(key, (labelOwners.get(key) ?? 0) + 1);
    }
  }
  for (const node of graph) {
    let nodeRuns = agents.filter((agent) => agent.graphId === node.id);
    if (nodeRuns.length === 0) {
      nodeRuns = agents.filter(
        (agent) =>
          agent.graphId === null &&
          !matched.has(agent.id) &&
          (agent.label === node.label || agent.label === node.id) &&
          labelOwners.get(agent.label) === 1,
      );
    }
    runs.set(node.id, nodeRuns);
    for (const agent of nodeRuns) matched.add(agent.id);
  }
  return { runs, matched };
}

function graphNodes(
  graph: NonNullable<WorkflowRunView["graph"]>,
  positions: Layout["positions"],
  agents: readonly WorkflowAgentView[],
  selectedAgent: number | null,
): { nodes: LogicNode[]; unmapped: number } {
  const { runs, matched } = matchAgents(graph.nodes, agents);
  const nodes: LogicNode[] = graph.nodes.map((node) => {
    const nodeRuns = runs.get(node.id) ?? [];
    const status = aggregateStatus(nodeRuns);
    const agent = representative(nodeRuns);
    const position = positions.get(node.id)!;
    return {
      id: node.id,
      type: "logic",
      position: { x: position.x, y: position.y },
      width: position.width,
      height: position.height,
      draggable: false,
      ariaLabel: node.label,
      data: {
        graphId: node.id,
        label: node.label,
        kind: node.kind,
        phase: node.phase ?? agent?.phase ?? null,
        status: status.status,
        dot: status.dot,
        count: nodeRuns.length,
        agentId: agent?.id ?? null,
        model: nodeRuns.find((item) => item.model !== null)?.model ?? node.model ?? null,
        thinkingLevel:
          nodeRuns.find((item) => item.thinkingLevel !== undefined && item.thinkingLevel !== null)?.thinkingLevel ??
          node.thinkingLevel ??
          null,
        tokens: nodeRuns.length === 0 ? null : nodeRuns.reduce((sum, item) => sum + (item.tokens ?? 0), 0),
        selected: nodeRuns.some((item) => item.id === selectedAgent),
      },
    };
  });
  return { nodes, unmapped: agents.length - matched.size };
}

function graphEdges(graph: NonNullable<WorkflowRunView["graph"]>, layout: Layout, vertical: boolean): LogicEdge[] {
  return graph.edges.map((edge) => {
    const route = layout.edges.get(edge.id)!;
    const stroke = route.loop ? LOOP_STROKE : EDGE_STROKE;
    return {
      id: edge.id,
      source: edge.from,
      target: edge.to,
      sourceHandle: vertical ? "b" : "r",
      targetHandle: vertical ? "t" : "l",
      type: "logic",
      focusable: false,
      selectable: false,
      data: route,
      style: { stroke, strokeWidth: 1.5, strokeDasharray: route.loop ? "5 4" : undefined },
      markerEnd: { type: MarkerType.ArrowClosed, color: stroke, width: 13, height: 13 },
    };
  });
}

export function WorkflowLogicGraph({
  run,
  graph,
  directionOverride,
  onAutoDirection,
  selectedAgent,
  onSelectAgent,
}: {
  run: WorkflowRunView;
  graph: NonNullable<WorkflowRunView["graph"]>;
  directionOverride: WorkflowGraphDirection | null;
  onAutoDirection(direction: WorkflowGraphDirection): void;
  selectedAgent: number | null;
  onSelectAgent(agentId: number): void;
}) {
  const t = useT();
  const loopLabel = t("workflows.graphLoop");
  const [viewport, setViewport] = useState<WorkflowGraphViewportSize | null>(null);
  const [pinnedEdge, setPinnedEdge] = useState<string | null>(null);
  const edgeFocus = useMemo(
    () => ({
      pinnedEdge,
      togglePinnedEdge: (edgeId: string) => {
        setPinnedEdge((current) => (current === edgeId ? null : edgeId));
      },
    }),
    [pinnedEdge],
  );
  const verticalLayout = useMemo(() => layoutWorkflowGraph(graph, "vertical", loopLabel), [graph, loopLabel]);
  const horizontalLayout = useMemo(() => layoutWorkflowGraph(graph, "horizontal", loopLabel), [graph, loopLabel]);
  const autoDirection = useMemo(
    () =>
      chooseWorkflowGraphDirection(
        { vertical: verticalLayout.bounds, horizontal: horizontalLayout.bounds },
        viewport,
      ),
    [horizontalLayout.bounds, verticalLayout.bounds, viewport],
  );
  useEffect(() => {
    onAutoDirection(autoDirection);
  }, [autoDirection, onAutoDirection]);
  const direction = directionOverride ?? autoDirection;
  const layout = direction === "vertical" ? verticalLayout : horizontalLayout;
  const { nodes, unmapped } = useMemo(
    () => graphNodes(graph, layout.positions, run.agents, selectedAgent),
    [graph, layout.positions, run.agents, selectedAgent],
  );
  const edges = useMemo(() => graphEdges(graph, layout, direction === "vertical"), [graph, layout, direction]);
  return (
    <EdgeFocusContext.Provider value={edgeFocus}>
      <WorkflowGraphViewport
        bounds={layout.bounds}
        direction={direction}
        onViewportSize={setViewport}
        nodes={nodes}
        edges={edges}
        nodeTypes={nodeTypes}
        edgeTypes={edgeTypes}
        onNodeClick={(_event, node) => {
          if (node.data.agentId !== null) onSelectAgent(node.data.agentId);
        }}
        onPaneClick={() => setPinnedEdge(null)}
        legend={
          <div className="workflows-logic-legend">
            <span>
              <i className="workflows-logic-swatch" data-kind="work" aria-hidden="true" />
              {t("workflows.graphLegendAgent")}
            </span>
            <span>
              <i className="workflows-logic-swatch" data-kind="decision" aria-hidden="true" />
              {t("workflows.graphDecision")}
            </span>
            <span>
              <i className="workflows-logic-swatch" data-kind="loop" aria-hidden="true" />
              {loopLabel}
            </span>
          </div>
        }
        note={
          unmapped > 0 && (
            <div className="workflows-logic-note" data-testid="workflows-graph-unmapped">
              {t("workflows.graphUnmapped", { count: unmapped })}
            </div>
          )
        }
      />
    </EdgeFocusContext.Provider>
  );
}
