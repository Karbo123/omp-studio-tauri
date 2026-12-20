// Phase overview for runs without a declared logic graph. Only declared phases
// are connected, and the cards inside them represent runtime agent sessions.
import { Handle, MarkerType, Position, type Edge, type Node, type NodeProps, type Rect } from "@xyflow/react";
import { useEffect, useMemo, useState } from "react";
import type { WorkflowAgentStatus, WorkflowAgentView, WorkflowRunView } from "../../../../shared/workflows.ts";
import { formatCount } from "../composer/usage-format.ts";
import {
  chooseWorkflowGraphDirection,
  type WorkflowGraphDirection,
  type WorkflowGraphViewportSize,
} from "../../../../shared/workflow-graph-layout.ts";
import { WorkflowGraphViewport } from "./WorkflowGraphViewport.tsx";
import { agentDotStatus, workflowThinkingKey, type WorkflowDotStatus } from "./workflows-model.ts";
import { useT } from "../../i18n/use-t.ts";

const AGENT_W = 166;
const AGENT_H = 48;
const PAD_X = 10;
const PHASE_W = AGENT_W + 2 * PAD_X;
const PAD_TOP = 27;
const PAD_BOTTOM = 9;
const GAP = 8;
const PHASE_GAP = 36;
const EMPTY_PHASE_H = 46;
const EDGE_STROKE = "var(--text-3)";

type PhaseData = {
  title: string;
  meta: string;
  active: boolean;
};

type AgentData = {
  agentId: number;
  label: string;
  status: WorkflowAgentStatus;
  dot: WorkflowDotStatus;
  model: string | null;
  thinkingLevel: string | null;
  tokens: number | null;
  selected: boolean;
};

type PhaseNode = Node<PhaseData, "phase">;
type AgentNode = Node<AgentData, "agent">;
type FlowNode = PhaseNode | AgentNode;

function Anchors() {
  const style = { width: 4, height: 4, opacity: 0, border: 0, background: "transparent" } as const;
  return (
    <>
      <Handle id="l" type="target" position={Position.Left} style={style} />
      <Handle id="r" type="source" position={Position.Right} style={style} />
      <Handle id="t" type="target" position={Position.Top} style={style} />
      <Handle id="b" type="source" position={Position.Bottom} style={style} />
    </>
  );
}

function PhaseBox({ data }: NodeProps<PhaseNode>) {
  return (
    <div className="workflows-flow-phase" data-active={data.active ? "true" : undefined}>
      <Anchors />
      <div className="workflows-flow-phase-head">
        <span className="workflows-flow-title" title={data.title}>
          {data.title}
        </span>
        <span className="workflows-flow-meta">{data.meta}</span>
      </div>
    </div>
  );
}

function AgentBox({ data }: NodeProps<AgentNode>) {
  const t = useT();
  const thinkingKey = workflowThinkingKey(data.thinkingLevel);
  const thinkingText =
    data.thinkingLevel === null
      ? null
      : thinkingKey !== null
        ? t(thinkingKey)
        : data.thinkingLevel;
  const modelText =
    data.model === null
      ? thinkingText
      : thinkingText === null
        ? data.model
        : `${data.model} · ${thinkingText}`;
  const modelTitle =
    data.model !== null && thinkingText !== null
      ? `${data.model} · ${t("model.thinking")}: ${thinkingText}`
      : (data.model ?? thinkingText);
  return (
    <div
      className="workflows-flow-agent"
      data-status={data.status}
      data-selected={data.selected ? "true" : undefined}
      data-testid="workflows-graph-agent"
      data-agent-id={data.agentId}
      title={`#${data.agentId} ${data.label}`}
    >
      <span className="agents-dot" data-status={data.dot} aria-hidden="true" />
      <span className="workflows-flow-agent-label">
        #{data.agentId} {data.label}
      </span>
      {modelText !== null && (
        <span className="workflows-flow-agent-model" title={modelTitle ?? undefined}>
          {modelText}
        </span>
      )}
      <span className="workflows-flow-agent-tokens">{data.tokens === null ? "" : formatCount(data.tokens)}</span>
    </div>
  );
}

const nodeTypes = { phase: PhaseBox, agent: AgentBox };

function buildGraph(
  run: WorkflowRunView,
  noPhase: string,
  selectedAgent: number | null,
  vertical: boolean,
): { nodes: FlowNode[]; edges: Edge[]; bounds: Rect } {
  const phases = new Map<string | null, WorkflowAgentView[]>(run.phases.map((phase) => [phase, []]));
  const declaredCount = phases.size;
  for (const agent of run.agents) {
    const bucket = phases.get(agent.phase);
    if (bucket) bucket.push(agent);
    else phases.set(agent.phase, [agent]);
  }

  const nodes: FlowNode[] = [];
  const edges: Edge[] = [];
  let main = 0;
  let maxHeight = 0;
  let index = 0;

  for (const [phase, agents] of phases) {
    const phaseId = `phase:${index}`;
    const height =
      agents.length === 0 ? EMPTY_PHASE_H : PAD_TOP + agents.length * AGENT_H + GAP * (agents.length - 1) + PAD_BOTTOM;
    const done = agents.filter((agent) => agent.status === "done").length;

    nodes.push({
      id: phaseId,
      type: "phase",
      position: vertical ? { x: 0, y: main } : { x: main, y: 0 },
      width: PHASE_W,
      height,
      draggable: false,
      selectable: false,
      focusable: false,
      data: {
        title: phase ?? noPhase,
        meta: agents.length === 0 ? "" : `${done}/${agents.length}`,
        active: phase !== null && phase === run.phase,
      },
    });

    if (index > 0 && index < declaredCount) {
      edges.push({
        id: `phase-edge:${index}`,
        source: `phase:${index - 1}`,
        target: phaseId,
        sourceHandle: vertical ? "b" : "r",
        targetHandle: vertical ? "t" : "l",
        type: "smoothstep",
        selectable: false,
        focusable: false,
        style: { stroke: EDGE_STROKE, strokeWidth: 1.5 },
        markerEnd: { type: MarkerType.ArrowClosed, color: EDGE_STROKE, width: 13, height: 13 },
      });
    }

    agents.forEach((agent, row) => {
      nodes.push({
        id: `agent:${agent.id}`,
        type: "agent",
        parentId: phaseId,
        extent: "parent",
        position: { x: PAD_X, y: PAD_TOP + row * (AGENT_H + GAP) },
        width: AGENT_W,
        height: AGENT_H,
        draggable: false,
        ariaLabel: agent.label,
        data: {
          agentId: agent.id,
          label: agent.label,
          status: agent.status,
          dot: agentDotStatus(agent.status),
          model: agent.model,
          thinkingLevel: agent.thinkingLevel ?? null,
          tokens: agent.tokens,
          selected: agent.id === selectedAgent,
        },
      });
    });

    index += 1;
    maxHeight = Math.max(maxHeight, height);
    main += (vertical ? height : PHASE_W) + PHASE_GAP;
  }

  const span = Math.max(0, main - PHASE_GAP);
  const bounds = { x: 0, y: 0, width: vertical ? PHASE_W : span, height: vertical ? span : maxHeight };
  return { nodes, edges, bounds };
}

export function WorkflowGraph({
  run,
  noPhase,
  emptyLabel,
  directionOverride,
  onAutoDirection,
  selectedAgent,
  onSelectAgent,
}: {
  run: WorkflowRunView;
  noPhase: string;
  emptyLabel: string;
  directionOverride: WorkflowGraphDirection | null;
  onAutoDirection(direction: WorkflowGraphDirection): void;
  selectedAgent: number | null;
  onSelectAgent(agentId: number): void;
}) {
  const [viewport, setViewport] = useState<WorkflowGraphViewportSize | null>(null);
  const verticalGraph = useMemo(
    () => buildGraph(run, noPhase, selectedAgent, true),
    [run, noPhase, selectedAgent],
  );
  const horizontalGraph = useMemo(
    () => buildGraph(run, noPhase, selectedAgent, false),
    [run, noPhase, selectedAgent],
  );
  const autoDirection = useMemo(
    () =>
      chooseWorkflowGraphDirection(
        { vertical: verticalGraph.bounds, horizontal: horizontalGraph.bounds },
        viewport,
      ),
    [horizontalGraph.bounds, verticalGraph.bounds, viewport],
  );
  useEffect(() => {
    onAutoDirection(autoDirection);
  }, [autoDirection, onAutoDirection]);
  const direction = directionOverride ?? autoDirection;
  const { nodes, edges, bounds } = direction === "vertical" ? verticalGraph : horizontalGraph;

  if (nodes.length === 0) {
    return (
      <div className="workflows-graph workflows-graph-empty" data-testid="workflows-graph">
        <p className="agents-muted">{emptyLabel}</p>
      </div>
    );
  }

  return (
    <WorkflowGraphViewport
      bounds={bounds}
      direction={direction}
      onViewportSize={setViewport}
      nodes={nodes}
      edges={edges}
      nodeTypes={nodeTypes}
      onNodeClick={(_event, node) => {
        if (node.type === "agent") onSelectAgent(node.data.agentId);
      }}
    />
  );
}
