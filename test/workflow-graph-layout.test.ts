import { describe, expect, it } from "vitest";
import {
  chooseWorkflowGraphDirection,
  layoutWorkflowGraph,
  type WorkflowGraphDirection,
  type WorkflowGraphRect,
} from "../src/shared/workflow-graph-layout.ts";
import type { WorkflowGraphNodeView, WorkflowGraphView } from "../src/shared/workflows.ts";

const WORKERS = ["dead-code", "bundle-size", "feature-wiring", "workflow-trigger", "logic-perf"];

function auditGraph(): WorkflowGraphView {
  const nodes: WorkflowGraphNodeView[] = [
    { id: "repo-map", label: "Repo surface map", kind: "work", phase: "Surface map" },
    ...WORKERS.map((id): WorkflowGraphNodeView => ({ id, label: id, kind: "work", phase: "Parallel audit" })),
    ...WORKERS.map(
      (id): WorkflowGraphNodeView => ({
        id: `verify-${id}`,
        label: `verify-${id}`,
        kind: "decision",
        phase: "Adversarial verification",
      }),
    ),
    { id: "synthesize", label: "Ranked action plan", kind: "work", phase: "Synthesis" },
  ];
  const edges = WORKERS.flatMap((worker) => [
    { id: `root-${worker}`, from: "repo-map", to: worker, label: null, kind: "flow" as const },
    { id: `${worker}-verify`, from: worker, to: `verify-${worker}`, label: null, kind: "flow" as const },
    { id: `verify-${worker}-sink`, from: `verify-${worker}`, to: "synthesize", label: null, kind: "flow" as const },
  ]);
  return { nodes, edges };
}

type PathCommand =
  | { command: "M"; end: { x: number; y: number } }
  | { command: "L"; end: { x: number; y: number } }
  | { command: "Q"; control: { x: number; y: number }; end: { x: number; y: number } };

/** Parse the rounded orthogonal path emitted by layoutWorkflowGraph. */
function parsePath(path: string): PathCommand[] {
  const commands: PathCommand[] = [];
  const pattern = /([MLQ])([^MLQ]*)/g;
  for (const match of path.matchAll(pattern)) {
    const command = match[1] as "M" | "L" | "Q";
    const numbers = (match[2] ?? "").trim().split(/\s+/).map(Number);
    if (command === "Q") {
      expect(numbers).toHaveLength(4);
      commands.push({
        command,
        control: { x: numbers[0]!, y: numbers[1]! },
        end: { x: numbers[2]!, y: numbers[3]! },
      });
    } else {
      expect(numbers).toHaveLength(2);
      commands.push({ command, end: { x: numbers[0]!, y: numbers[1]! } });
    }
  }
  return commands;
}

function expectOrthogonal(path: string): PathCommand[] {
  const commands = parsePath(path);
  expect(commands[0]?.command).toBe("M");
  let current = commands[0]?.end;
  expect(current).toBeDefined();
  for (const command of commands.slice(1)) {
    if (command.command === "L") {
      const start = current!;
      const horizontal = start.y === command.end.y;
      const vertical = start.x === command.end.x;
      expect(horizontal || vertical, `diagonal segment in ${path}`).toBe(true);
      current = command.end;
    } else if (command.command === "Q") {
      const start = current!;
      const control = command.control;
      const end = command.end;
      const bendStart = control.x === start.x || control.y === start.y;
      const bendEnd = end.x === control.x || end.y === control.y;
      expect(bendStart && bendEnd, `non-orthogonal bend in ${path}`).toBe(true);
      expect(Math.abs(control.x - start.x) + Math.abs(control.y - start.y)).toBeLessThanOrEqual(4);
      expect(Math.abs(control.x - end.x) + Math.abs(control.y - end.y)).toBeLessThanOrEqual(4);
      // A Q corner changes axis between the incoming and outgoing straight runs.
      expect(
        (control.x === start.x && end.y === control.y) || (control.y === start.y && end.x === control.x),
        `unexpected bend shape in ${path}`,
      ).toBe(true);
      current = end;
    }
  }
  return commands;
}

function straightSegments(commands: PathCommand[]): { horizontal: boolean; from: { x: number; y: number }; to: { x: number; y: number } }[] {
  const out: { horizontal: boolean; from: { x: number; y: number }; to: { x: number; y: number } }[] = [];
  let current = commands[0]?.end!;
  for (const command of commands.slice(1)) {
    const from = current;
    const to = command.end;
    if (from.x === to.x && from.y === to.y) {
      current = to;
      continue;
    }
    // Q endpoints sit on the straight run after the corner; only record L runs
    // cleanly by recombining Q end as the next start.
    if (command.command === "L") out.push({ horizontal: from.y === to.y, from, to });
    current = to;
  }
  return out;
}

function uniqueJunctions(layout: ReturnType<typeof layoutWorkflowGraph>): { x: number; y: number }[] {
  const points = new Map<string, { x: number; y: number }>();
  for (const edge of layout.edges.values()) {
    for (const point of edge.junctions ?? []) points.set(`${point.x},${point.y}`, point);
  }
  return [...points.values()].sort((a, b) => a.y - b.y || a.x - b.x);
}

describe("workflow graph layout", () => {
  it("routes fan-out and fan-in on shared straight buses with junction dots", () => {
    const graph = auditGraph();
    const layout = layoutWorkflowGraph(graph, "vertical", "loop");
    for (const edge of layout.edges.values()) expectOrthogonal(edge.path);

    const root = layout.positions.get("repo-map")!;
    const rootBottom = { x: root.x + root.width / 2, y: root.y + root.height };
    const firstWorker = layout.positions.get("dead-code")!;
    const workerTop = firstWorker.y;

    // Every root edge leaves from the same centered anchor; the trunk splits on
    // one shared horizontal bus instead of five parallel ports.
    const rootEdges = WORKERS.map((worker) => layout.edges.get(`root-${worker}`)!);
    for (const edge of rootEdges) {
      const commands = parsePath(edge.path);
      expect(commands[0]?.end).toEqual(rootBottom);
    }
    const rootHorizontalBuses = rootEdges
      .flatMap((edge) => straightSegments(parsePath(edge.path)).filter((segment) => segment.horizontal))
      .map((segment) => segment.from.y);
    const busY = rootBottom.y + 34;
    expect(rootHorizontalBuses.length).toBe(4);
    expect(new Set(rootHorizontalBuses)).toEqual(new Set([busY]));
    expect(busY).toBeLessThan(workerTop);

    // Worker -> verifier transitions are straight vertical lines with no jog.
    for (const worker of WORKERS) {
      const edge = layout.edges.get(`${worker}-verify`)!;
      const commands = expectOrthogonal(edge.path);
      expect(commands).toHaveLength(2);
      expect(commands[1]?.end.x).toBe(commands[0]?.end.x);
      expect(commands[1]?.end.y).toBeGreaterThan(commands[0]?.end.y ?? 0);
      expect(edge.junctions).toBeUndefined();
    }

    // All five verifiers merge into one trunk above the sink.
    const sink = layout.positions.get("synthesize")!;
    const sinkTop = { x: sink.x + sink.width / 2, y: sink.y };
    const sinkEdges = WORKERS.map((worker) => layout.edges.get(`verify-${worker}-sink`)!);
    for (const edge of sinkEdges) {
      const commands = expectOrthogonal(edge.path);
      expect(commands[commands.length - 1]?.end).toEqual(sinkTop);
    }
    const sinkHorizontalBuses = sinkEdges
      .flatMap((edge) => straightSegments(parsePath(edge.path)).filter((segment) => segment.horizontal))
      .map((segment) => segment.from.y);
    expect(sinkHorizontalBuses.length).toBe(4);
    expect(new Set(sinkHorizontalBuses)).toEqual(new Set([sinkTop.y - 28]));

    // Only true branch points (degree >= 3) get solid dots; outer bus corners do not.
    expect(uniqueJunctions(layout)).toEqual([
      { x: 304, y: busY },
      { x: 516, y: busY },
      { x: 728, y: busY },
      { x: 304, y: sinkTop.y - 28 },
      { x: 516, y: sinkTop.y - 28 },
      { x: 728, y: sinkTop.y - 28 },
    ]);
    const junctionOwners = [...layout.edges.values()].flatMap((edge) => edge.junctions ?? []);
    expect(junctionOwners).toHaveLength(6);
  });

  it("keeps every segment orthogonal in horizontal layout and routes straight aligned pairs", () => {
    const graph = auditGraph();
    const layout = layoutWorkflowGraph(graph, "horizontal", "loop");
    for (const edge of layout.edges.values()) expectOrthogonal(edge.path);

    const root = layout.positions.get("repo-map")!;
    const worker = layout.positions.get("dead-code")!;
    expect(root.x + root.width).toBeLessThan(worker.x);
    for (const name of WORKERS) {
      const edge = layout.edges.get(`${name}-verify`)!;
      const commands = parsePath(edge.path);
      expect(commands).toHaveLength(2);
      expect(commands[1]?.end.y).toBe(commands[0]?.end.y);
      expect(commands[1]?.end.x).toBeGreaterThan(commands[0]?.end.x ?? 0);
    }
    expect(uniqueJunctions(layout)).toHaveLength(6);
  });

  it("keeps loops, labels and exterior lanes orthogonal without crashing", () => {
    const graph: WorkflowGraphView = {
      nodes: [
        { id: "plan", label: "Plan", kind: "work", phase: null },
        { id: "ok", label: "Approve?", kind: "decision", phase: null },
        { id: "yes", label: "Build", kind: "work", phase: null },
        { id: "no", label: "Revise", kind: "work", phase: null },
      ],
      edges: [
        { id: "e1", from: "plan", to: "ok", label: null, kind: "flow" },
        { id: "e2", from: "ok", to: "yes", label: "true", kind: "flow" },
        { id: "e3", from: "ok", to: "no", label: "false", kind: "flow" },
        { id: "e4", from: "yes", to: "ok", label: "again", kind: "loop" },
        { id: "e5", from: "no", to: "plan", label: null, kind: "loop" },
      ],
    };
    for (const direction of ["vertical", "horizontal"] as const) {
      const layout = layoutWorkflowGraph(graph, direction, "loop");
      for (const edge of layout.edges.values()) expectOrthogonal(edge.path);
      expect(layout.edges.get("e2")?.label?.text).toBe("true");
      expect(layout.edges.get("e3")?.label?.text).toBe("false");
      expect(layout.edges.get("e4")?.loop).toBe(true);
      expect(layout.edges.get("e4")?.label?.text).toBe("again");
      expect(layout.edges.get("e5")?.loop).toBe(true);
      expect(layout.edges.get("e5")?.label?.text).toBe("loop");
    }
  });

  it("picks the orientation with the larger fitted viewport footprint", () => {
    const vertical: WorkflowGraphRect = { x: 0, y: 0, width: 1200, height: 300 };
    const horizontal: WorkflowGraphRect = { x: 0, y: 0, width: 600, height: 500 };
    expect(chooseWorkflowGraphDirection({ vertical, horizontal }, null)).toBe("vertical");
    expect(chooseWorkflowGraphDirection({ vertical, horizontal }, { width: 500, height: 900 })).toBe("horizontal");
    expect(chooseWorkflowGraphDirection({ vertical, horizontal }, { width: 1400, height: 400 })).toBe("vertical");
    const audit = auditGraph();
    const v = layoutWorkflowGraph(audit, "vertical", "loop");
    const h = layoutWorkflowGraph(audit, "horizontal", "loop");
    const bounds = { vertical: v.bounds, horizontal: h.bounds };
    expect(chooseWorkflowGraphDirection(bounds, { width: 800, height: 900 })).toBe("horizontal");
    expect(chooseWorkflowGraphDirection(bounds, { width: 1300, height: 800 })).toBe("vertical");
    // Toggling a synthetic tall narrow panel should prefer horizontal.
    const dirs: WorkflowGraphDirection[] = [
      chooseWorkflowGraphDirection({ vertical, horizontal }, { width: 420, height: 720 }),
      chooseWorkflowGraphDirection({ vertical, horizontal }, { width: 1600, height: 500 }),
    ];
    expect(dirs).toEqual(["horizontal", "vertical"]);
  });
});
