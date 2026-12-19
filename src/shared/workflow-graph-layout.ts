// Pure geometry for the declared workflow logic graph. Ranks advance along a
// main axis (top-to-bottom or left-to-right); nodes, buses and lanes use the
// matching cross axis, so both directions share one routing model.
//
// Edges form a circuit-style orthogonal network: each node has one centered
// output/input anchor, fan-out shares one source trunk and a cross bus, and
// fan-in merges onto one target bus/trunk. Exterior lanes carry loops and
// rank-skipping edges. Every turn is a 90-degree bend with a shared radius.
import type { WorkflowGraphEdgeView, WorkflowRunView } from "./workflows.ts";

export type WorkflowGraphDirection = "vertical" | "horizontal";
export type WorkflowGraphViewportSize = { width: number; height: number };
export type WorkflowGraphRect = { x: number; y: number; width: number; height: number };

export const WORKFLOW_GRAPH_VIEWPORT_PADDING = 16;
/** Below this React Flow zoom the logic graph labels collapse to hover / click. */
export const WORKFLOW_EDGE_LABEL_MIN_ZOOM = 0.75;

const NODE_WIDTH = 184;
const NODE_HEIGHT = 54;

const ROUTE_RADIUS = 4;
const CROSS_GAP = 28;
const TRACK_GAP = 24;
const GAP_TOP = 34;
const GAP_BOTTOM = 28;
const EMPTY_GAP = 44;
const EMPTY_END_GAP = 24;
const EXTERIOR_GAP = 34;
const LANE_GAP = 18;

const LABEL_HEIGHT = 18;
const LABEL_MIN_WIDTH = 36;
const LABEL_MAX_WIDTH = 176;
const LABEL_STROKE_PAD = 3;
const LABEL_NODE_PAD = 3;
const LABEL_GAP = 6;
const LABEL_END_GAP = LABEL_STROKE_PAD + 1;
const LABEL_FRACTIONS = [0.5, 0.35, 0.65, 0.2, 0.8] as const;
const LABEL_OFFSETS = [4, 8, 12, 16, 20, 24, 28, 32, 36, 40, 48, 56, 64, 72, 80] as const;
const BOUNDS_PAD = 12;

type GapTrackRole = "exit" | "outBus" | "mid" | "inBus" | "entry";
const TRACK_ROLE_ORDER: Record<GapTrackRole, number> = { exit: 0, outBus: 1, mid: 2, inBus: 3, entry: 4 };

type Point = { x: number; y: number };
type Rect = WorkflowGraphRect;
type Segment = { a: Point; b: Point };
type MainCross = { main: number; cross: number };
type GapTrack =
  | { role: "exit"; edgeIndex: number }
  | { role: "entry"; edgeIndex: number }
  | { role: "mid"; edgeIndex: number }
  | { role: "outBus"; node: number }
  | { role: "inBus"; node: number };
type RankEdge = { from: number; to: number };
type LabelLeader = { x1: number; y1: number; x2: number; y2: number };
type RoutedLabel = {
  text: string;
  x: number;
  y: number;
  width: number;
  height: number;
  /** Short tether from the label to its own route segment when the chip sits beside the line. */
  leader: LabelLeader | null;
};
type CrossingGaps = { points: Point[]; bounds: Rect };
type EdgeLayout = {
  path: string;
  loop: boolean;
  label: RoutedLabel | null;
  gaps?: CrossingGaps;
  junctions?: Point[];
};
type RoutedEdge = {
  edge: WorkflowGraphEdgeView;
  order: number;
  loop: boolean;
  points: Point[];
  path: string;
  label: RoutedLabel | null;
  junctions: Point[];
};
type RouteSegment = Segment & { route: RoutedEdge };

function toPoint(direction: WorkflowGraphDirection, main: number, cross: number): Point {
  return direction === "vertical" ? { x: cross, y: main } : { x: main, y: cross };
}

function simplifyPolyline(points: readonly Point[]): Point[] {
  const out: Point[] = [];
  for (const point of points) {
    const last = out[out.length - 1];
    if (last !== undefined && last.x === point.x && last.y === point.y) continue;
    const before = out[out.length - 2];
    if (
      before !== undefined &&
      last !== undefined &&
      ((before.x === last.x && last.x === point.x) || (before.y === last.y && last.y === point.y))
    ) {
      out[out.length - 1] = point;
      continue;
    }
    out.push(point);
  }
  return out;
}

/** Pick the orientation that fills more of the measured graph viewport at the clearest zoom. */
export function chooseWorkflowGraphDirection(
  bounds: Record<WorkflowGraphDirection, Rect>,
  viewport: WorkflowGraphViewportSize | null,
): WorkflowGraphDirection {
  if (viewport === null || viewport.width <= 0 || viewport.height <= 0) return "vertical";
  const usableWidth = Math.max(1, viewport.width - WORKFLOW_GRAPH_VIEWPORT_PADDING * 2);
  const usableHeight = Math.max(1, viewport.height - WORKFLOW_GRAPH_VIEWPORT_PADDING * 2);
  const score = (rect: Rect): { zoom: number; area: number } => {
    const width = Math.max(1, rect.width);
    const height = Math.max(1, rect.height);
    const zoom = Math.min(1, Math.max(0, Math.min(usableWidth / width, usableHeight / height)));
    return { zoom, area: width * height * zoom * zoom };
  };
  const vertical = score(bounds.vertical);
  const horizontal = score(bounds.horizontal);
  if (horizontal.area > vertical.area + 1e-6) return "horizontal";
  if (vertical.area > horizontal.area + 1e-6) return "vertical";
  if (horizontal.zoom > vertical.zoom + 1e-6) return "horizontal";
  return "vertical";
}

/** Rounded orthogonal polyline; every turn gets the same small radius. */
function roundedPolyline(points: readonly Point[]): string {
  const first = points[0];
  if (first === undefined) return "";
  const out = [`M ${first.x} ${first.y}`];
  for (let index = 1; index < points.length - 1; index += 1) {
    const previous = points[index - 1];
    const current = points[index];
    const next = points[index + 1];
    if (previous === undefined || current === undefined || next === undefined) continue;
    const inLength = Math.hypot(current.x - previous.x, current.y - previous.y);
    const outLength = Math.hypot(next.x - current.x, next.y - current.y);
    const bend = Math.min(ROUTE_RADIUS, inLength / 2, outLength / 2);
    if (bend < 1) {
      out.push(`L ${current.x} ${current.y}`);
      continue;
    }
    const beforeX = current.x + ((previous.x - current.x) / inLength) * bend;
    const beforeY = current.y + ((previous.y - current.y) / inLength) * bend;
    const afterX = current.x + ((next.x - current.x) / outLength) * bend;
    const afterY = current.y + ((next.y - current.y) / outLength) * bend;
    out.push(`L ${beforeX} ${beforeY}`, `Q ${current.x} ${current.y} ${afterX} ${afterY}`);
  }
  const last = points[points.length - 1];
  if (last !== undefined) out.push(`L ${last.x} ${last.y}`);
  return out.join(" ");
}

function rectsOverlap(a: Rect, b: Rect, pad = 0): boolean {
  return (
    a.x < b.x + b.width + pad && a.x + a.width + pad > b.x && a.y < b.y + b.height + pad && a.y + a.height + pad > b.y
  );
}

/** Every segment is axis-aligned. The padding also covers the rounded bend and arrow. */
function segmentHitsRect(a: Point, b: Point, rect: Rect, pad: number): boolean {
  return (
    Math.max(a.x, b.x) >= rect.x - pad &&
    Math.min(a.x, b.x) <= rect.x + rect.width + pad &&
    Math.max(a.y, b.y) >= rect.y - pad &&
    Math.min(a.y, b.y) <= rect.y + rect.height + pad
  );
}

/** Leave a gap in every route sharing the shaft under a crossing so lines never look joined. */
function crossingGaps(
  segments: readonly RouteSegment[],
  direction: WorkflowGraphDirection,
): Map<RoutedEdge, CrossingGaps> {
  const horizontal = segments.filter(({ a, b }) => a.y === b.y && a.x !== b.x);
  const vertical = segments.filter(({ a, b }) => a.x === b.x && a.y !== b.y);
  const gaps = new Map<RoutedEdge, CrossingGaps>();
  const seen = new Map<RoutedEdge, Set<string>>();
  const addPoint = (route: RoutedEdge, point: Point): void => {
    let keys = seen.get(route);
    if (keys === undefined) {
      keys = new Set<string>();
      seen.set(route, keys);
      const xs = route.points.map((item) => item.x);
      const ys = route.points.map((item) => item.y);
      const minX = Math.min(...xs) - BOUNDS_PAD;
      const minY = Math.min(...ys) - BOUNDS_PAD;
      gaps.set(route, {
        points: [],
        bounds: {
          x: minX,
          y: minY,
          width: Math.max(...xs) + BOUNDS_PAD - minX,
          height: Math.max(...ys) + BOUNDS_PAD - minY,
        },
      });
    }
    const key = `${point.x},${point.y}`;
    if (keys.has(key)) return;
    keys.add(key);
    gaps.get(route)?.points.push(point);
  };
  for (const across of horizontal) {
    const y = across.a.y;
    const left = Math.min(across.a.x, across.b.x);
    const right = Math.max(across.a.x, across.b.x);
    for (const down of vertical) {
      const x = down.a.x;
      if (x <= left || x >= right) continue;
      if (y <= Math.min(down.a.y, down.b.y) || y >= Math.max(down.a.y, down.b.y)) continue;
      // Interior-interior crossings are not connected; keep a self-crossing
      // route continuous, but cut every route sharing the shaft below.
      if (across.route === down.route) continue;
      if (direction === "vertical") {
        for (const shaft of vertical) {
          if (shaft.a.x !== x) continue;
          if (y <= Math.min(shaft.a.y, shaft.b.y) || y >= Math.max(shaft.a.y, shaft.b.y)) continue;
          addPoint(shaft.route, { x, y });
        }
      } else {
        for (const shaft of horizontal) {
          if (shaft.a.y !== y) continue;
          if (x <= Math.min(shaft.a.x, shaft.b.x) || x >= Math.max(shaft.a.x, shaft.b.x)) continue;
          addPoint(shaft.route, { x, y });
        }
      }
    }
  }
  return gaps;
}

/** Solid dots only where three or more connected segments meet (T junctions), not at corners/crossings. */
function computeJunctions(routes: readonly RoutedEdge[]): void {
  const segments: RouteSegment[] = [];
  const candidates = new Map<string, Point>();
  for (const route of routes) {
    for (const point of route.points) candidates.set(`${point.x},${point.y}`, point);
    for (let index = 1; index < route.points.length; index += 1) {
      const a = route.points[index - 1];
      const b = route.points[index];
      if (a === undefined || b === undefined) continue;
      if (a.x === b.x && a.y === b.y) continue;
      segments.push({ a, b, route });
    }
  }
  for (const point of candidates.values()) {
    let left = false;
    let right = false;
    let up = false;
    let down = false;
    let hasHorizontal = false;
    let hasVertical = false;
    let horizontalEndpoint = false;
    let verticalEndpoint = false;
    const passing = new Set<RoutedEdge>();
    for (const segment of segments) {
      const { a, b } = segment;
      if (a.y === b.y) {
        if (point.y !== a.y) continue;
        const lo = Math.min(a.x, b.x);
        const hi = Math.max(a.x, b.x);
        if (point.x < lo || point.x > hi) continue;
        hasHorizontal = true;
        passing.add(segment.route);
        if (point.x === lo || point.x === hi) {
          horizontalEndpoint = true;
          if (point.x === lo) right = true;
          else left = true;
        } else {
          left = true;
          right = true;
        }
      } else if (a.x === b.x) {
        if (point.x !== a.x) continue;
        const lo = Math.min(a.y, b.y);
        const hi = Math.max(a.y, b.y);
        if (point.y < lo || point.y > hi) continue;
        hasVertical = true;
        passing.add(segment.route);
        if (point.y === lo || point.y === hi) {
          verticalEndpoint = true;
          if (point.y === lo) down = true;
          else up = true;
        } else {
          up = true;
          down = true;
        }
      }
    }
    if (!hasHorizontal || !hasVertical) continue;
    if (!horizontalEndpoint && !verticalEndpoint) continue;
    const degree = Number(left) + Number(right) + Number(up) + Number(down);
    if (degree < 3) continue;
    let owner: RoutedEdge | null = null;
    for (const route of passing) {
      if (
        owner === null ||
        (owner.loop && !route.loop) ||
        (owner.loop === route.loop && route.order < owner.order)
      ) {
        owner = route;
      }
    }
    if (owner !== null && !owner.junctions.some((item) => item.x === point.x && item.y === point.y)) {
      owner.junctions.push({ ...point });
    }
  }
}

function labelWidth(text: string): number {
  let width = 0;
  for (const char of text) {
    const code = char.codePointAt(0) ?? 0;
    width += code >= 0x2e80 ? 10 : 5.8;
  }
  return Math.min(LABEL_MAX_WIDTH, Math.max(LABEL_MIN_WIDTH, Math.ceil(width + 14)));
}

function collinearSameLine(a: RouteSegment, b: RouteSegment): boolean {
  const aHorizontal = Math.abs(a.a.y - a.b.y) < 0.75;
  const bHorizontal = Math.abs(b.a.y - b.b.y) < 0.75;
  if (aHorizontal !== bHorizontal) return false;
  return aHorizontal ? Math.abs(a.a.y - b.a.y) < 0.75 : Math.abs(a.a.x - b.a.x) < 0.75;
}

function segmentOverlapLength(a: RouteSegment, b: RouteSegment): number {
  const aHorizontal = Math.abs(a.a.y - a.b.y) < 0.75;
  const bHorizontal = Math.abs(b.a.y - b.b.y) < 0.75;
  if (aHorizontal !== bHorizontal) return 0;
  if (aHorizontal) {
    if (Math.abs(a.a.y - b.a.y) >= 0.75) return 0;
    const lo = Math.max(Math.min(a.a.x, a.b.x), Math.min(b.a.x, b.b.x));
    const hi = Math.min(Math.max(a.a.x, a.b.x), Math.max(b.a.x, b.b.x));
    return Math.max(0, hi - lo);
  }
  if (Math.abs(a.a.x - b.a.x) >= 0.75) return 0;
  const lo = Math.max(Math.min(a.a.y, a.b.y), Math.min(b.a.y, b.b.y));
  const hi = Math.min(Math.max(a.a.y, a.b.y), Math.max(b.a.y, b.b.y));
  return Math.max(0, hi - lo);
}

type LabelAnchor = {
  segment: RouteSegment;
  /** True when the shared trunk is on the start side: the chip may only extend past the target end. */
  blockedStart: boolean;
  /** True when the shared trunk is on the end side: the chip may only extend past the source end. */
  blockedEnd: boolean;
};

function routeLabelAnchors(route: RoutedEdge, segments: readonly RouteSegment[]): LabelAnchor[] {
  const own = segments.filter((segment) => segment.route === route);
  const sharedLine = (segment: RouteSegment): boolean =>
    segments.some((other) => other.route !== route && collinearSameLine(segment, other));
  const overlapsOther = (segment: RouteSegment): boolean =>
    segments.some((other) => other.route !== route && segmentOverlapLength(segment, other) > 0.5);
  const anchors: (LabelAnchor & { exclusive: boolean })[] = own.map((segment, index) => ({
    segment,
    blockedStart: index > 0 && sharedLine(own[index - 1]!),
    blockedEnd: index + 1 < own.length && sharedLine(own[index + 1]!),
    exclusive: !overlapsOther(segment),
  }));
  const exclusive = anchors.filter((anchor) => anchor.exclusive);
  return exclusive.length > 0 ? exclusive : anchors;
}

function segmentLabelCandidates(
  anchor: LabelAnchor,
  width: number,
  height: number,
): { rect: Rect; overlay: boolean }[] {
  const { a, b } = anchor.segment;
  const horizontal = Math.abs(a.y - b.y) < 0.75 && Math.abs(a.x - b.x) >= 0.75;
  const vertical = Math.abs(a.x - b.x) < 0.75 && Math.abs(a.y - b.y) >= 0.75;
  if (!horizontal && !vertical) return [];
  const minAlong = horizontal ? Math.min(a.x, b.x) : Math.min(a.y, b.y);
  const maxAlong = horizontal ? Math.max(a.x, b.x) : Math.max(a.y, b.y);
  const alongSize = horizontal ? width : height;
  const aAlong = horizontal ? a.x : a.y;
  const bAlong = horizontal ? b.x : b.y;
  const forward = bAlong >= aAlong;
  let lower = -Infinity;
  let upper = Infinity;
  if (anchor.blockedStart) {
    if (forward) lower = Math.max(lower, aAlong + LABEL_END_GAP);
    else upper = Math.min(upper, aAlong - LABEL_END_GAP - alongSize);
  }
  if (anchor.blockedEnd) {
    if (forward) upper = Math.min(upper, bAlong - LABEL_END_GAP - alongSize);
    else lower = Math.max(lower, bAlong + LABEL_END_GAP);
  }
  const starts: number[] = [];
  const pushStart = (start: number): void => {
    if (start < lower - 0.001 || start > upper + 0.001) return;
    if (!starts.includes(start)) starts.push(start);
  };
  for (const fraction of LABEL_FRACTIONS) {
    pushStart(minAlong + (maxAlong - minAlong) * fraction - alongSize / 2);
  }
  pushStart(minAlong + LABEL_END_GAP);
  pushStart(maxAlong - LABEL_END_GAP - alongSize);
  if (starts.length === 0) return [];

  const candidates: { rect: Rect; overlay: boolean }[] = [];
  const seen = new Set<string>();
  const add = (rect: Rect, overlay: boolean): void => {
    const key = `${rect.x},${rect.y},${rect.width},${rect.height}`;
    if (seen.has(key)) return;
    seen.add(key);
    candidates.push({ rect, overlay });
  };
  if (horizontal) {
    const y = a.y;
    for (const start of starts) add({ x: start, y: y - height / 2, width, height }, true);
    for (const offset of LABEL_OFFSETS) {
      for (const start of starts) {
        add({ x: start, y: y + offset, width, height }, false);
        add({ x: start, y: y - offset - height, width, height }, false);
      }
    }
  } else {
    const x = a.x;
    for (const start of starts) add({ x: x - width / 2, y: start, width, height }, true);
    for (const offset of LABEL_OFFSETS) {
      for (const start of starts) {
        add({ x: x - offset - width, y: start, width, height }, false);
        add({ x: x + offset, y: start, width, height }, false);
      }
    }
  }
  return candidates;
}

function rectToSegmentDistance(rect: Rect, segment: RouteSegment): number {
  const { a, b } = segment;
  if (Math.abs(a.y - b.y) < 0.75) {
    const minX = Math.min(a.x, b.x);
    const maxX = Math.max(a.x, b.x);
    const dx = rect.x + rect.width < minX ? minX - (rect.x + rect.width) : rect.x > maxX ? rect.x - maxX : 0;
    const dy = a.y < rect.y ? rect.y - a.y : a.y > rect.y + rect.height ? a.y - (rect.y + rect.height) : 0;
    return Math.hypot(dx, dy);
  }
  const minY = Math.min(a.y, b.y);
  const maxY = Math.max(a.y, b.y);
  const dx = a.x < rect.x ? rect.x - a.x : a.x > rect.x + rect.width ? a.x - (rect.x + rect.width) : 0;
  const dy = rect.y + rect.height < minY ? minY - (rect.y + rect.height) : rect.y > maxY ? rect.y - maxY : 0;
  return Math.hypot(dx, dy);
}

function labelPenalty(
  rect: Rect,
  route: RoutedEdge,
  anchorSegment: RouteSegment,
  nodeRects: readonly Rect[],
  segments: readonly RouteSegment[],
  placed: readonly RoutedLabel[],
): number {
  let penalty = 0;
  for (const node of nodeRects) {
    if (rectsOverlap(rect, node, LABEL_NODE_PAD)) penalty += 1000;
  }
  for (const segment of segments) {
    if (segment.route === route && segment === anchorSegment) continue;
    if (segmentHitsRect(segment.a, segment.b, rect, LABEL_STROKE_PAD)) penalty += 100;
  }
  for (const label of placed) {
    if (rectsOverlap(rect, label, LABEL_GAP)) penalty += 500;
  }
  return penalty;
}

function labelLeader(rect: Rect, segment: RouteSegment): LabelLeader | null {
  const { a, b } = segment;
  if (Math.abs(a.y - b.y) < 0.75) {
    const minX = Math.min(a.x, b.x);
    const maxX = Math.max(a.x, b.x);
    const y = a.y;
    const overlapLo = Math.max(minX, rect.x);
    const overlapHi = Math.min(maxX, rect.x + rect.width);
    if (overlapLo <= overlapHi && rect.y <= y && y <= rect.y + rect.height) return null;
    const anchorX =
      overlapLo <= overlapHi
        ? (overlapLo + overlapHi) / 2
        : Math.min(maxX, Math.max(minX, rect.x + rect.width / 2));
    const attachY = y < rect.y ? rect.y : y > rect.y + rect.height ? rect.y + rect.height : y;
    if (Math.abs(attachY - y) < 0.75) return null;
    return { x1: anchorX, y1: y, x2: anchorX, y2: attachY };
  }
  if (Math.abs(a.x - b.x) < 0.75) {
    const minY = Math.min(a.y, b.y);
    const maxY = Math.max(a.y, b.y);
    const x = a.x;
    const overlapLo = Math.max(minY, rect.y);
    const overlapHi = Math.min(maxY, rect.y + rect.height);
    if (overlapLo <= overlapHi && rect.x <= x && x <= rect.x + rect.width) return null;
    const anchorY =
      overlapLo <= overlapHi
        ? (overlapLo + overlapHi) / 2
        : Math.min(maxY, Math.max(minY, rect.y + rect.height / 2));
    const attachX = x < rect.x ? rect.x : x > rect.x + rect.width ? rect.x + rect.width : x;
    if (Math.abs(attachX - x) < 0.75) return null;
    return { x1: x, y1: anchorY, x2: attachX, y2: anchorY };
  }
  return null;
}

/** Barycenter sweeps keep edges between adjacent ranks short without changing the declared node set. */
function orderRanks(
  rankNodes: number[][],
  previous: readonly number[][],
  next: readonly number[][],
  nodeCount: number,
): void {
  const position = new Int32Array(nodeCount);
  for (const rank of rankNodes) rank.forEach((node, index) => (position[node] = index));
  const sortRank = (rankIndex: number, neighbours: readonly number[][]): void => {
    const list = rankNodes[rankIndex];
    if (list === undefined) return;
    const keys = new Map<number, number>();
    for (const node of list) {
      const adjacent = neighbours[node];
      if (adjacent === undefined || adjacent.length === 0) {
        keys.set(node, position[node] ?? 0);
        continue;
      }
      let sum = 0;
      for (const neighbour of adjacent) sum += position[neighbour] ?? 0;
      keys.set(node, sum / adjacent.length);
    }
    list.sort((a, b) => {
      const left = keys.get(a) ?? 0;
      const right = keys.get(b) ?? 0;
      if (left !== right) return left - right;
      const leftPosition = position[a] ?? 0;
      const rightPosition = position[b] ?? 0;
      if (leftPosition !== rightPosition) return leftPosition - rightPosition;
      return a - b;
    });
    list.forEach((node, index) => (position[node] = index));
  };
  for (let pass = 0; pass < 4; pass += 1) {
    for (let rank = 1; rank < rankNodes.length; rank += 1) sortRank(rank, previous);
    for (let rank = rankNodes.length - 2; rank >= 0; rank -= 1) sortRank(rank, next);
  }
}

export function layoutWorkflowGraph(
  graph: NonNullable<WorkflowRunView["graph"]>,
  direction: WorkflowGraphDirection,
  loopLabel: string,
): {
  positions: ReadonlyMap<string, Rect>;
  edges: ReadonlyMap<string, EdgeLayout>;
  bounds: { x: number; y: number; width: number; height: number };
} {
  const nodes = graph.nodes;
  if (nodes.length === 0) {
    return { positions: new Map(), edges: new Map(), bounds: { x: 0, y: 0, width: 0, height: 0 } };
  }

  const nodeIndex = new Map<string, number>();
  nodes.forEach((node, index) => {
    if (!nodeIndex.has(node.id)) nodeIndex.set(node.id, index);
  });

  const validEdges: number[] = [];
  for (let index = 0; index < graph.edges.length; index += 1) {
    const edge = graph.edges[index];
    if (edge === undefined) continue;
    if (!nodeIndex.has(edge.from) || !nodeIndex.has(edge.to)) continue;
    validEdges.push(index);
  }

  // Declared loops never take part in layering. Cycle detection runs only over
  // the remaining edges; the back edges it finds are loop-styled and routed
  // through exterior lanes, but a declared loop keeps that styling regardless.
  const layered = Array.from({ length: nodes.length }, () => [] as number[]);
  for (const index of validEdges) {
    const edge = graph.edges[index];
    if (edge === undefined || edge.kind === "loop" || edge.from === edge.to) continue;
    const from = nodeIndex.get(edge.from);
    if (from !== undefined) layered[from]?.push(index);
  }
  const state = new Uint8Array(nodes.length);
  const back = new Set<number>();
  const visit = (node: number): void => {
    state[node] = 1;
    for (const edgeIndex of layered[node] ?? []) {
      const edge = graph.edges[edgeIndex];
      if (edge === undefined) continue;
      const to = nodeIndex.get(edge.to);
      if (to === undefined) continue;
      const nextState = state[to] ?? 0;
      if (nextState === 1) back.add(edgeIndex);
      else if (nextState === 0) visit(to);
    }
    state[node] = 2;
  };
  for (let node = 0; node < nodes.length; node += 1) {
    if ((state[node] ?? 0) === 0) visit(node);
  }
  const loops = Array.from({ length: graph.edges.length }, () => false);
  for (const index of validEdges) {
    const edge = graph.edges[index];
    if (edge === undefined) continue;
    loops[index] = edge.kind === "loop" || edge.from === edge.to || back.has(index);
  }

  const indegree = new Int32Array(nodes.length);
  const rankOut = Array.from({ length: nodes.length }, () => [] as number[]);
  const rankEdges: RankEdge[] = [];
  for (const index of validEdges) {
    const edge = graph.edges[index];
    if (edge === undefined || edge.kind === "loop" || edge.from === edge.to || back.has(index)) continue;
    const from = nodeIndex.get(edge.from);
    const to = nodeIndex.get(edge.to);
    if (from === undefined || to === undefined) continue;
    rankEdges.push({ from, to });
    indegree[to] = (indegree[to] ?? 0) + 1;
    rankOut[from]?.push(to);
  }
  const ranks = new Int32Array(nodes.length);
  const queue: number[] = [];
  for (let node = 0; node < nodes.length; node += 1) {
    if ((indegree[node] ?? 0) === 0) queue.push(node);
  }
  for (let head = 0; head < queue.length; head += 1) {
    const node = queue[head];
    if (node === undefined) continue;
    const nextRank = (ranks[node] ?? 0) + 1;
    for (const to of rankOut[node] ?? []) {
      if (nextRank > (ranks[to] ?? 0)) ranks[to] = nextRank;
      const left = (indegree[to] ?? 0) - 1;
      indegree[to] = left;
      if (left === 0) queue.push(to);
    }
  }

  let maxRank = 0;
  for (const rank of ranks) maxRank = Math.max(maxRank, rank);
  const rankCount = maxRank + 1;
  const rankNodes = Array.from({ length: rankCount }, () => [] as number[]);
  for (let node = 0; node < nodes.length; node += 1) rankNodes[ranks[node] ?? 0]?.push(node);

  const previous = Array.from({ length: nodes.length }, () => [] as number[]);
  const next = Array.from({ length: nodes.length }, () => [] as number[]);
  for (const edge of rankEdges) {
    if ((ranks[edge.to] ?? 0) !== (ranks[edge.from] ?? 0) + 1) continue;
    if (!previous[edge.to]?.includes(edge.from)) previous[edge.to]?.push(edge.from);
    if (!next[edge.from]?.includes(edge.to)) next[edge.from]?.push(edge.to);
  }
  orderRanks(rankNodes, previous, next, nodes.length);

  const vertical = direction === "vertical";
  const crossSize = vertical ? NODE_WIDTH : NODE_HEIGHT;
  const mainSize = vertical ? NODE_HEIGHT : NODE_WIDTH;
  const rankExtents = rankNodes.map((rank) => rank.length * crossSize + Math.max(0, rank.length - 1) * CROSS_GAP);
  let maxCrossExtent = 0;
  for (const extent of rankExtents) maxCrossExtent = Math.max(maxCrossExtent, extent);
  const nodeCrossStart = new Int32Array(nodes.length);
  rankNodes.forEach((rank, rankIndex) => {
    const offset = Math.round((maxCrossExtent - (rankExtents[rankIndex] ?? 0)) / 2);
    rank.forEach((node, index) => {
      nodeCrossStart[node] = offset + index * (crossSize + CROSS_GAP);
    });
  });
  const centerCross = (node: number): number => (nodeCrossStart[node] ?? 0) + crossSize / 2;

  type EdgeRankInfo = { from: number; to: number; fromRank: number; toRank: number };
  const edgeRanks = new Map<number, EdgeRankInfo>();
  const adjOut = Array.from({ length: nodes.length }, () => [] as number[]);
  const adjIn = Array.from({ length: nodes.length }, () => [] as number[]);
  const laneEdges: number[] = [];
  const gapTracks: GapTrack[][] = Array.from({ length: rankCount + 1 }, () => [] as GapTrack[]);
  for (const index of validEdges) {
    const edge = graph.edges[index];
    if (edge === undefined) continue;
    const from = nodeIndex.get(edge.from);
    const to = nodeIndex.get(edge.to);
    if (from === undefined || to === undefined) continue;
    const fromRank = ranks[from] ?? 0;
    const toRank = ranks[to] ?? 0;
    edgeRanks.set(index, { from, to, fromRank, toRank });
    if (toRank === fromRank + 1) {
      adjOut[from]?.push(index);
      adjIn[to]?.push(index);
    } else {
      gapTracks[fromRank + 1]?.push({ role: "exit", edgeIndex: index });
      gapTracks[toRank]?.push({ role: "entry", edgeIndex: index });
      laneEdges.push(index);
    }
  }
  for (let node = 0; node < nodes.length; node += 1) {
    const rank = ranks[node] ?? 0;
    if ((adjOut[node]?.length ?? 0) >= 2) gapTracks[rank + 1]?.push({ role: "outBus", node });
    if ((adjIn[node]?.length ?? 0) >= 2) gapTracks[rank]?.push({ role: "inBus", node });
  }
  for (const index of validEdges) {
    const info = edgeRanks.get(index);
    if (info === undefined || info.toRank !== info.fromRank + 1) continue;
    if ((adjOut[info.from]?.length ?? 0) !== 1 || (adjIn[info.to]?.length ?? 0) !== 1) continue;
    if (centerCross(info.from) === centerCross(info.to)) continue;
    gapTracks[info.toRank]?.push({ role: "mid", edgeIndex: index });
  }

  const edgeCross = (edgeIndex: number, end: "from" | "to"): number => {
    const info = edgeRanks.get(edgeIndex);
    if (info === undefined) return 0;
    return centerCross(end === "from" ? info.from : info.to);
  };
  const trackSortValue = (track: GapTrack): number => {
    if (track.role === "outBus") return -centerCross(track.node);
    if (track.role === "inBus") return centerCross(track.node);
    if (track.role === "exit") return -edgeCross(track.edgeIndex, "from");
    if (track.role === "entry") return edgeCross(track.edgeIndex, "to");
    return -Math.abs(edgeCross(track.edgeIndex, "to") - edgeCross(track.edgeIndex, "from"));
  };
  const trackId = (track: GapTrack): string => ("node" in track ? `n:${track.node}` : `e:${track.edgeIndex}`);
  for (const tracks of gapTracks) {
    tracks.sort(
      (a, b) =>
        TRACK_ROLE_ORDER[a.role] - TRACK_ROLE_ORDER[b.role] ||
        trackSortValue(a) - trackSortValue(b) ||
        trackId(a).localeCompare(trackId(b)),
    );
  }

  const gapSizes = gapTracks.map((tracks, gap) => {
    if (tracks.length === 0) return gap === 0 || gap === rankCount ? EMPTY_END_GAP : EMPTY_GAP;
    return GAP_TOP + (tracks.length - 1) * TRACK_GAP + GAP_BOTTOM;
  });
  const rankMainStart = new Int32Array(rankCount);
  let mainCursor = gapSizes[0] ?? 0;
  rankMainStart[0] = mainCursor;
  for (let rank = 1; rank < rankCount; rank += 1) {
    mainCursor += mainSize + (gapSizes[rank] ?? 0);
    rankMainStart[rank] = mainCursor;
  }
  const gapStart = new Int32Array(rankCount + 1);
  for (let gap = 1; gap <= rankCount; gap += 1) {
    gapStart[gap] = (rankMainStart[gap - 1] ?? 0) + mainSize;
  }

  const outBusTrack = new Map<number, number>();
  const inBusTrack = new Map<number, number>();
  const exitTrack = new Map<number, number>();
  const entryTrack = new Map<number, number>();
  const midTrack = new Map<number, number>();
  gapTracks.forEach((tracks, gap) => {
    tracks.forEach((track, index) => {
      const main = (gapStart[gap] ?? 0) + GAP_TOP + index * TRACK_GAP;
      if (track.role === "outBus") outBusTrack.set(track.node, main);
      else if (track.role === "inBus") inBusTrack.set(track.node, main);
      else if (track.role === "exit") exitTrack.set(track.edgeIndex, main);
      else if (track.role === "entry") entryTrack.set(track.edgeIndex, main);
      else midTrack.set(track.edgeIndex, main);
    });
  });

  const laneByEdge = new Map<number, number>();
  const laneBase = maxCrossExtent + EXTERIOR_GAP;
  laneEdges.sort((a, b) => {
    const aInfo = edgeRanks.get(a);
    const bInfo = edgeRanks.get(b);
    const span = (info: EdgeRankInfo | undefined): number =>
      info === undefined ? 0 : Math.abs(info.fromRank + 1 - info.toRank);
    return span(aInfo) - span(bInfo) || a - b;
  });
  laneEdges.forEach((edgeIndex, index) => laneByEdge.set(edgeIndex, laneBase + index * LANE_GAP));

  const routed: RoutedEdge[] = [];
  for (const index of validEdges) {
    const edge = graph.edges[index];
    if (edge === undefined) continue;
    const info = edgeRanks.get(index);
    if (info === undefined) continue;
    const { from, to, fromRank, toRank } = info;
    const sourceMain = (rankMainStart[fromRank] ?? 0) + mainSize;
    const targetMain = rankMainStart[toRank] ?? 0;
    const sourceCross = centerCross(from);
    const targetCross = centerCross(to);
    const points: MainCross[] = [];
    if (toRank === fromRank + 1) {
      const outs = adjOut[from]?.length ?? 0;
      const ins = adjIn[to]?.length ?? 0;
      points.push({ main: sourceMain, cross: sourceCross });
      if (outs >= 2) {
        const bus = outBusTrack.get(from);
        if (bus === undefined) continue;
        points.push({ main: bus, cross: sourceCross });
        if (sourceCross !== targetCross) points.push({ main: bus, cross: targetCross });
        points.push({ main: targetMain, cross: targetCross });
      } else if (ins >= 2) {
        const bus = inBusTrack.get(to);
        if (bus === undefined) continue;
        points.push({ main: bus, cross: sourceCross });
        if (sourceCross !== targetCross) points.push({ main: bus, cross: targetCross });
        points.push({ main: targetMain, cross: targetCross });
      } else if (sourceCross !== targetCross) {
        const mid = midTrack.get(index);
        if (mid === undefined) continue;
        points.push({ main: mid, cross: sourceCross });
        points.push({ main: mid, cross: targetCross });
        points.push({ main: targetMain, cross: targetCross });
      } else {
        points.push({ main: targetMain, cross: targetCross });
      }
    } else {
      const exit = exitTrack.get(index);
      const entry = entryTrack.get(index);
      const lane = laneByEdge.get(index);
      if (exit === undefined || entry === undefined || lane === undefined) continue;
      points.push(
        { main: sourceMain, cross: sourceCross },
        { main: exit, cross: sourceCross },
        { main: exit, cross: lane },
        { main: entry, cross: lane },
        { main: entry, cross: targetCross },
        { main: targetMain, cross: targetCross },
      );
    }
    const simplified = simplifyPolyline(points.map((point) => toPoint(direction, point.main, point.cross)));
    if (simplified.length === 0) continue;
    routed.push({
      edge,
      order: routed.length,
      loop: loops[index] ?? false,
      points: simplified,
      path: roundedPolyline(simplified),
      label: null,
      junctions: [],
    });
  }
  computeJunctions(routed);

  const positions = new Map<string, Rect>();
  nodes.forEach((node, index) => {
    const point = toPoint(direction, rankMainStart[ranks[index]!]!, nodeCrossStart[index]!);
    positions.set(node.id, { ...point, width: NODE_WIDTH, height: NODE_HEIGHT });
  });
  const nodeRects = [...positions.values()];
  const segments: RouteSegment[] = [];
  for (const route of routed) {
    for (let index = 1; index < route.points.length; index += 1) {
      segments.push({ a: route.points[index - 1]!, b: route.points[index]!, route });
    }
  }

  const placed: RoutedLabel[] = [];
  for (const route of routed) {
    const text = route.edge.label ?? (route.loop ? loopLabel : null);
    if (text === null) continue;
    const width = labelWidth(text);
    const height = LABEL_HEIGHT;
    const anchors = routeLabelAnchors(route, segments);
    let best: { rect: Rect; anchor: LabelAnchor | null; penalty: number; score: number } | null = null;
    for (const anchor of anchors) {
      for (const candidate of segmentLabelCandidates(anchor, width, height)) {
        const penalty = labelPenalty(candidate.rect, route, anchor.segment, nodeRects, segments, placed);
        const score = rectToSegmentDistance(candidate.rect, anchor.segment);
        if (
          best === null ||
          penalty < best.penalty ||
          (penalty === best.penalty && score < best.score)
        ) {
          best = { rect: candidate.rect, anchor, penalty, score };
        }
      }
    }
    if (best === null) {
      const point = route.points[0] ?? { x: 0, y: 0 };
      best = {
        rect: { x: point.x - width / 2, y: point.y - height / 2, width, height },
        anchor: anchors[0] ?? null,
        penalty: 0,
        score: 0,
      };
    }
    const leader = best.anchor === null ? null : labelLeader(best.rect, best.anchor.segment);
    const label: RoutedLabel = {
      text,
      x: best.rect.x,
      y: best.rect.y,
      width: best.rect.width,
      height: best.rect.height,
      leader,
    };
    route.label = label;
    placed.push(label);
  }

  const gaps = crossingGaps(segments, direction);
  const edges = new Map<string, EdgeLayout>();
  for (const route of routed) {
    const cut = gaps.get(route);
    edges.set(route.edge.id, {
      path: route.path,
      loop: route.loop,
      label: route.label,
      ...(cut && { gaps: cut }),
      ...(route.junctions.length > 0 && { junctions: route.junctions }),
    });
  }

  let minX = Infinity;
  let minY = Infinity;
  let maxX = -Infinity;
  let maxY = -Infinity;
  const include = (x: number, y: number, width: number, height: number): void => {
    minX = Math.min(minX, x);
    minY = Math.min(minY, y);
    maxX = Math.max(maxX, x + width);
    maxY = Math.max(maxY, y + height);
  };
  for (const rect of nodeRects) include(rect.x, rect.y, rect.width, rect.height);
  for (const route of routed) {
    for (const point of route.points) include(point.x, point.y, 0, 0);
  }
  for (const label of placed) include(label.x, label.y, label.width, label.height);

  return {
    positions,
    edges,
    bounds: {
      x: minX - BOUNDS_PAD,
      y: minY - BOUNDS_PAD,
      width: maxX - minX + BOUNDS_PAD * 2,
      height: maxY - minY + BOUNDS_PAD * 2,
    },
  };
}
