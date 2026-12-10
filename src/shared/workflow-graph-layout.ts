// Pure geometry for the declared workflow logic graph. Ranks advance along a
// main axis (top-to-bottom or left-to-right); nodes, channels, ports and lanes
// use the matching cross axis, so both directions share one routing model.
// Adjacent transitions get compact channels inside their rank gap, while
// loops, back edges and rank-skipping edges use free exterior lanes.
import type { WorkflowGraphEdgeView, WorkflowRunView } from "./workflows.ts";

export type WorkflowGraphDirection = "vertical" | "horizontal";

const NODE_WIDTH = 184;
const NODE_HEIGHT = 54;

const ROUTE_RADIUS = 4;
const CROSS_GAP = 28;
const TRACK_GAP = 26;
const GAP_TOP = 36;
const GAP_BOTTOM = 28;
const EMPTY_GAP = 40;
const EMPTY_END_GAP = 24;
const EXTERIOR_GAP = 34;
const LANE_GAP = 18;
const PORT_MARGIN = 12;
const PORT_PITCH = 10;

const LABEL_HEIGHT = 18;
const LABEL_MIN_WIDTH = 36;
const LABEL_MAX_WIDTH = 120;
const LABEL_OFFSET = ROUTE_RADIUS + 6;
const LABEL_STROKE_PAD = ROUTE_RADIUS + 2;
const LABEL_NODE_PAD = 4;
const LABEL_GAP = 6;
const LABEL_FRACTIONS = [0.5, 0.35, 0.65, 0.2, 0.8] as const;
const LABEL_DISTANCES = [LABEL_OFFSET, LABEL_OFFSET + 28, LABEL_OFFSET + 56] as const;
const LABEL_FIELD_SHIFTS = [0, -20, 20] as const;
const BOUNDS_PAD = 12;

const TRACK_ROLE_ORDER: Record<TrackRole, number> = { exit: 0, through: 1, entry: 2 };

type Point = { x: number; y: number };
type Rect = { x: number; y: number; width: number; height: number };
type Segment = { a: Point; b: Point };
type MainCross = { main: number; cross: number };
type TrackRole = "exit" | "through" | "entry";
type Track = { edgeIndex: number; role: TrackRole };
type RankEdge = { from: number; to: number };
type RoutedLabel = { text: string; x: number; y: number; width: number; height: number };
type CrossingGaps = { points: Point[]; bounds: Rect };
type EdgeLayout = { path: string; loop: boolean; label: RoutedLabel | null; gaps?: CrossingGaps };
type RoutedEdge = {
  edge: WorkflowGraphEdgeView;
  loop: boolean;
  points: Point[];
  path: string;
  label: RoutedLabel | null;
  laneAnchor: Point | null;
};
type RouteSegment = Segment & { route: RoutedEdge };

function toPoint(direction: WorkflowGraphDirection, main: number, cross: number): Point {
  return direction === "vertical" ? { x: cross, y: main } : { x: main, y: cross };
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

/** Leave a gap under each crossing so unrelated arrows never look joined. */
function crossingGaps(
  segments: readonly RouteSegment[],
  direction: WorkflowGraphDirection,
): Map<RoutedEdge, CrossingGaps> {
  const horizontal = segments.filter(({ a, b }) => a.y === b.y);
  const vertical = segments.filter(({ a, b }) => a.x === b.x);
  const gaps = new Map<RoutedEdge, CrossingGaps>();
  for (const across of horizontal) {
    const y = across.a.y;
    const left = Math.min(across.a.x, across.b.x);
    const right = Math.max(across.a.x, across.b.x);
    for (const down of vertical) {
      const x = down.a.x;
      if (across.route === down.route || x <= left || x >= right) continue;
      if (y <= Math.min(down.a.y, down.b.y) || y >= Math.max(down.a.y, down.b.y)) continue;
      const shaft = direction === "vertical" ? down : across;
      const route = (across.route.loop === down.route.loop ? shaft : across.route.loop ? across : down).route;
      let gap = gaps.get(route);
      if (gap === undefined) {
        const xs = route.points.map((point) => point.x);
        const ys = route.points.map((point) => point.y);
        const minX = Math.min(...xs) - BOUNDS_PAD;
        const minY = Math.min(...ys) - BOUNDS_PAD;
        gap = {
          points: [],
          bounds: {
            x: minX,
            y: minY,
            width: Math.max(...xs) + BOUNDS_PAD - minX,
            height: Math.max(...ys) + BOUNDS_PAD - minY,
          },
        };
        gaps.set(route, gap);
      }
      gap.points.push({ x, y });
    }
  }
  return gaps;
}

function labelWidth(text: string): number {
  let width = 0;
  for (const char of text) {
    const code = char.codePointAt(0) ?? 0;
    width += code >= 0x2e80 ? 10 : 5.8;
  }
  return Math.min(LABEL_MAX_WIDTH, Math.max(LABEL_MIN_WIDTH, Math.ceil(width + 14)));
}

/** A shared grid and alternating offsets keep opposing shafts at least 4px apart. */
function firstPort(start: number, size: number, count: number, offset: number): number {
  const span = (count - 1) * PORT_PITCH;
  return Math.round((start + (size - span) / 2 - offset) / PORT_PITCH) * PORT_PITCH + offset;
}

function labelCandidates(points: readonly Point[], width: number, height: number): Rect[] {
  const candidates: Rect[] = [];
  const seen = new Set<string>();
  const add = (rect: Rect): void => {
    const key = `${rect.x},${rect.y},${rect.width},${rect.height}`;
    if (seen.has(key)) return;
    seen.add(key);
    candidates.push(rect);
  };
  for (let index = 0; index < points.length - 1; index += 1) {
    const a = points[index];
    const b = points[index + 1];
    if (a === undefined || b === undefined) continue;
    const dx = b.x - a.x;
    const dy = b.y - a.y;
    const horizontal = Math.abs(dy) < 0.75 && Math.abs(dx) >= 0.75;
    const vertical = Math.abs(dx) < 0.75 && Math.abs(dy) >= 0.75;
    if (!horizontal && !vertical) continue;
    for (const fraction of LABEL_FRACTIONS) {
      const x = a.x + dx * fraction;
      const y = a.y + dy * fraction;
      for (const distance of LABEL_DISTANCES) {
        if (horizontal) {
          add({ x: x - width / 2, y: y - distance - height, width, height });
          add({ x: x - width / 2, y: y + distance, width, height });
        } else {
          add({ x: x - distance - width, y: y - height / 2, width, height });
          add({ x: x + distance, y: y - height / 2, width, height });
        }
      }
    }
  }
  return candidates;
}

function labelHits(
  rect: Rect,
  nodes: readonly Rect[],
  segments: readonly Segment[],
  placed: readonly RoutedLabel[],
): boolean {
  for (const node of nodes) if (rectsOverlap(rect, node, LABEL_NODE_PAD)) return true;
  for (const segment of segments) if (segmentHitsRect(segment.a, segment.b, rect, LABEL_STROKE_PAD)) return true;
  for (const label of placed) if (rectsOverlap(rect, label, LABEL_GAP)) return true;
  return false;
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

  const outgoing = Array.from({ length: nodes.length }, () => [] as number[]);
  const incoming = Array.from({ length: nodes.length }, () => [] as number[]);
  for (const index of validEdges) {
    const edge = graph.edges[index]!;
    outgoing[nodeIndex.get(edge.from)!]!.push(index);
    incoming[nodeIndex.get(edge.to)!]!.push(index);
  }
  let maxPorts = 0;
  for (let node = 0; node < nodes.length; node += 1) {
    maxPorts = Math.max(maxPorts, outgoing[node]!.length, incoming[node]!.length);
  }
  const vertical = direction === "vertical";
  const crossSize = Math.max(vertical ? NODE_WIDTH : NODE_HEIGHT, 2 * PORT_MARGIN + maxPorts * PORT_PITCH);
  const mainSize = vertical ? NODE_HEIGHT : NODE_WIDTH;
  const nodeWidth = vertical ? crossSize : mainSize;
  const nodeHeight = vertical ? mainSize : crossSize;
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

  const tracksByGap = Array.from({ length: rankCount + 1 }, () => [] as Track[]);
  const laneEdges: number[] = [];
  for (const index of validEdges) {
    const edge = graph.edges[index];
    if (edge === undefined) continue;
    const from = nodeIndex.get(edge.from);
    const to = nodeIndex.get(edge.to);
    if (from === undefined || to === undefined) continue;
    const fromRank = ranks[from] ?? 0;
    const toRank = ranks[to] ?? 0;
    if (toRank === fromRank + 1) {
      tracksByGap[toRank]?.push({ edgeIndex: index, role: "through" });
    } else {
      tracksByGap[fromRank + 1]?.push({ edgeIndex: index, role: "exit" });
      tracksByGap[toRank]?.push({ edgeIndex: index, role: "entry" });
      laneEdges.push(index);
    }
  }

  const gapSizes = tracksByGap.map((tracks, gap) => {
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

  const throughTrack = new Map<number, number>();
  const exitTrack = new Map<number, number>();
  const entryTrack = new Map<number, number>();
  const nodeAtEnd = (edgeIndex: number, end: "from" | "to"): number => nodeIndex.get(graph.edges[edgeIndex]![end])!;
  const crossAtEnd = (edgeIndex: number, end: "from" | "to"): number => nodeCrossStart[nodeAtEnd(edgeIndex, end)]!;
  for (const [gap, tracks] of tracksByGap.entries()) {
    tracks.sort((a, b) => {
      const role = TRACK_ROLE_ORDER[a.role] - TRACK_ROLE_ORDER[b.role];
      if (role !== 0) return role;
      const aFrom = crossAtEnd(a.edgeIndex, "from");
      const bFrom = crossAtEnd(b.edgeIndex, "from");
      const aTo = crossAtEnd(a.edgeIndex, "to");
      const bTo = crossAtEnd(b.edgeIndex, "to");
      if (a.role === "exit") return bFrom - aFrom || bTo - aTo;
      if (a.role === "entry") return aTo - bTo || aFrom - bFrom;
      const aRight = aTo > aFrom;
      const bRight = bTo > bFrom;
      if (aRight !== bRight) return Number(aRight) - Number(bRight);
      return aRight ? bFrom - aFrom || bTo - aTo : aFrom - bFrom || aTo - bTo;
    });
    tracks.forEach((track, index) => {
      const main = gapStart[gap]! + GAP_TOP + index * TRACK_GAP;
      const positions = track.role === "exit" ? exitTrack : track.role === "entry" ? entryTrack : throughTrack;
      positions.set(track.edgeIndex, main);
    });
  }

  const exitPort = new Int32Array(graph.edges.length);
  const entryPort = new Int32Array(graph.edges.length);
  for (let node = 0; node < nodes.length; node += 1) {
    const start = nodeCrossStart[node]!;
    const exits = outgoing[node]!;
    const entries = incoming[node]!;
    // Ports on the exterior side follow their track order to avoid crossing at the turn.
    exits.sort((a, b) => {
      const aTrack = exitTrack.get(a);
      const bTrack = exitTrack.get(b);
      if (aTrack !== undefined || bTrack !== undefined) return (bTrack ?? Infinity) - (aTrack ?? Infinity);
      return crossAtEnd(a, "to") - crossAtEnd(b, "to") || a - b;
    });
    entries.sort((a, b) => {
      const aTrack = entryTrack.get(a);
      const bTrack = entryTrack.get(b);
      if (aTrack !== undefined || bTrack !== undefined) return (aTrack ?? -Infinity) - (bTrack ?? -Infinity);
      return crossAtEnd(a, "from") - crossAtEnd(b, "from") || a - b;
    });
    const firstExit = firstPort(start, crossSize, exits.length, 0);
    const firstEntry = firstPort(start, crossSize, entries.length, PORT_PITCH / 2);
    exits.forEach((edgeIndex, slot) => (exitPort[edgeIndex] = firstExit + slot * PORT_PITCH));
    entries.forEach((edgeIndex, slot) => (entryPort[edgeIndex] = firstEntry + slot * PORT_PITCH));
  }

  const laneByEdge = new Map<number, number>();
  const laneBase = maxCrossExtent + EXTERIOR_GAP;
  laneEdges.sort((a, b) => {
    // Shorter return paths stay inside longer ones, even when the outer loop was declared first.
    const span = (index: number): number =>
      Math.abs(ranks[nodeAtEnd(index, "from")]! + 1 - ranks[nodeAtEnd(index, "to")]!);
    return span(a) - span(b) || a - b;
  });
  laneEdges.forEach((edgeIndex, index) => laneByEdge.set(edgeIndex, laneBase + index * LANE_GAP));

  const routed: RoutedEdge[] = [];
  for (const index of validEdges) {
    const edge = graph.edges[index];
    if (edge === undefined) continue;
    const from = nodeIndex.get(edge.from);
    const to = nodeIndex.get(edge.to);
    if (from === undefined || to === undefined) continue;
    const fromRank = ranks[from] ?? 0;
    const toRank = ranks[to] ?? 0;
    const sourceMain = (rankMainStart[fromRank] ?? 0) + mainSize;
    const targetMain = rankMainStart[toRank] ?? 0;
    const sourceCross = exitPort[index] ?? 0;
    const targetCross = entryPort[index] ?? 0;
    const points: MainCross[] = [];
    let laneAnchor: Point | null = null;
    if (toRank === fromRank + 1) {
      const track = throughTrack.get(index);
      if (track === undefined) continue;
      const sourceStart = nodeCrossStart[from]!;
      const targetStart = nodeCrossStart[to]!;
      const throughCount = tracksByGap[toRank]?.filter((track) => track.role === "through").length ?? 0;
      if (throughCount === 1 && sourceStart === targetStart) {
        const center = sourceStart + crossSize / 2;
        points.push({ main: sourceMain, cross: center }, { main: targetMain, cross: center });
      } else {
        points.push(
          { main: sourceMain, cross: sourceCross },
          { main: track, cross: sourceCross },
          { main: track, cross: targetCross },
          { main: targetMain, cross: targetCross },
        );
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
      laneAnchor = toPoint(direction, (exit + entry) / 2, lane);
    }
    const screenPoints: Point[] = [];
    for (const point of points) {
      const screen = toPoint(direction, point.main, point.cross);
      const previousPoint = screenPoints[screenPoints.length - 1];
      if (previousPoint !== undefined && previousPoint.x === screen.x && previousPoint.y === screen.y) continue;
      screenPoints.push(screen);
    }
    routed.push({
      edge,
      loop: loops[index] ?? false,
      points: screenPoints,
      path: roundedPolyline(screenPoints),
      label: null,
      laneAnchor,
    });
  }

  const positions = new Map<string, Rect>();
  nodes.forEach((node, index) => {
    const point = toPoint(direction, rankMainStart[ranks[index]!]!, nodeCrossStart[index]!);
    positions.set(node.id, { ...point, width: nodeWidth, height: nodeHeight });
  });
  const nodeRects = [...positions.values()];
  const segments: RouteSegment[] = [];
  for (const route of routed) {
    for (let index = 1; index < route.points.length; index += 1) {
      segments.push({ a: route.points[index - 1]!, b: route.points[index]!, route });
    }
  }

  let routeMinX = Infinity;
  let routeMinY = Infinity;
  let routeMaxX = -Infinity;
  let routeMaxY = -Infinity;
  for (const rect of nodeRects) {
    routeMinX = Math.min(routeMinX, rect.x);
    routeMinY = Math.min(routeMinY, rect.y);
    routeMaxX = Math.max(routeMaxX, rect.x + rect.width);
    routeMaxY = Math.max(routeMaxY, rect.y + rect.height);
  }
  for (const segment of segments) {
    routeMinX = Math.min(routeMinX, segment.a.x, segment.b.x);
    routeMinY = Math.min(routeMinY, segment.a.y, segment.b.y);
    routeMaxX = Math.max(routeMaxX, segment.a.x, segment.b.x);
    routeMaxY = Math.max(routeMaxY, segment.a.y, segment.b.y);
  }
  const routeMinMain = direction === "vertical" ? routeMinY : routeMinX;
  const routeMaxCross = direction === "vertical" ? routeMaxX : routeMaxY;
  const labelFieldCross = routeMaxCross + LABEL_STROKE_PAD + LABEL_GAP;
  let fallbackMain = routeMinMain;

  const placed: RoutedLabel[] = [];
  for (const route of routed) {
    const text = route.edge.label ?? (route.loop ? loopLabel : null);
    if (text === null) continue;
    const width = labelWidth(text);
    const height = LABEL_HEIGHT;
    const candidates = labelCandidates(route.points, width, height);
    const anchor = route.laneAnchor;
    if (anchor !== null) {
      for (const shift of LABEL_FIELD_SHIFTS) {
        candidates.push(
          direction === "vertical"
            ? { x: labelFieldCross, y: anchor.y - height / 2 + shift, width, height }
            : { x: anchor.x - width / 2 + shift, y: labelFieldCross, width, height },
        );
      }
    }
    let rect: Rect | null = null;
    for (const candidate of candidates) {
      if (labelHits(candidate, nodeRects, segments, placed)) continue;
      rect = candidate;
      break;
    }
    const placeFallback = (): Rect => {
      const step = (direction === "vertical" ? height : width) + LABEL_GAP;
      for (;;) {
        const candidate =
          direction === "vertical"
            ? { x: labelFieldCross, y: fallbackMain, width, height }
            : { x: fallbackMain, y: labelFieldCross, width, height };
        fallbackMain += step;
        if (!labelHits(candidate, nodeRects, segments, placed)) return candidate;
      }
    };
    const chosen = rect ?? placeFallback();
    const label = { text, x: chosen.x, y: chosen.y, width: chosen.width, height: chosen.height };
    route.label = label;
    placed.push(label);
  }

  const gaps = crossingGaps(segments, direction);
  const edges = new Map<string, EdgeLayout>();
  for (const route of routed) {
    const cut = gaps.get(route);
    edges.set(route.edge.id, { path: route.path, loop: route.loop, label: route.label, ...(cut && { gaps: cut }) });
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
