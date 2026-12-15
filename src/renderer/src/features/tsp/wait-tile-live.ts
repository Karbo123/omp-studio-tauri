// 已完成 wait 卡片里还写着"运行中"的磁贴：omp 在 wait 返回时把磁贴冻结成快照；如果 wait 返回时某个子代理还在跑、
// 之后才结束，那张历史卡片上的磁贴会一直停在 running/进度环（omp 自己的 TSP 文档也一样，见 fixtures/tsp/task.jsonl
// 的 11 号 wait 卡片与 13 号后续 wait 卡片）。这里在渲染进程镜像上按"后面的 wait 快照 / 当前 agent 节点"修正显示：
// 状态点、色调、进度环、结束用时，以及仍然写着 waiting on 的卡片标题。只在渲染进程做，不碰主进程文档和 omp 会话文件。
import { isRecord } from "../../../../shared/type-guards.ts";
import { listAgents, type AgentStatus } from "../../../../shared/tsp/agent-hub.ts";
import {
  liveSurfaces,
  nodeRole,
  spansText,
  treeNodes,
  type DocNode,
  type DocSurface,
  type TspDocument,
} from "../../../../shared/tsp/document.ts";

const TILE_ROLE = "omp.job.tile";
const TILE_DOT_ROLE = "omp.job.tile.dot";
const TILE_TITLE_ROLE = "omp.job.tile.title";
const TILE_RING_ROLE = "omp.job.tile.ring";
const WAIT_ROLE = "omp.tool.wait";
const WAIT_AGENT_ROLE = "omp.wait.agent";

type TileStatus = "running" | "completed" | "failed" | "cancelled";

interface TileInfo {
  title: string;
  status: TileStatus | null;
  durationMs: number | null;
}

interface TileRef {
  id: string;
  title: string;
}

interface WaitCard {
  node: DocNode;
  tiles: TileRef[];
  done: boolean;
}

const TILE_TONE: Record<TileStatus, string> = {
  running: "accent",
  completed: "success",
  failed: "error",
  cancelled: "warning",
};

const TILE_GLYPH: Record<TileStatus, string> = {
  running: "●",
  completed: "✓",
  failed: "✕",
  cancelled: "■",
};

const TILE_SPAN_TONE: Record<TileStatus, string> = {
  running: "accent",
  completed: "success",
  failed: "error",
  cancelled: "warning",
};

function finiteNumber(value: unknown): number | null {
  return typeof value === "number" && Number.isFinite(value) ? value : null;
}

function nodeText(node: DocNode): string {
  const { text, spans } = node.p;
  if (typeof text === "string") return text;
  return Array.isArray(spans) ? spansText(spans) : "";
}

/** 节点子树里第一个满足条件的节点（含自己）。 */
function findInSubtree(surface: DocSurface, from: string, predicate: (node: DocNode) => boolean): DocNode | null {
  for (const node of treeNodes(surface, from)) if (predicate(node)) return node;
  return null;
}

function statusFromGlyph(glyph: string): TileStatus | null {
  switch (glyph.trim()) {
    case "✓":
      return "completed";
    case "✕":
    case "✗":
      return "failed";
    case "■":
      return "cancelled";
    case "●":
      return "running";
    default:
      return null;
  }
}

function statusFromTone(tone: unknown): TileStatus | null {
  switch (tone) {
    case "success":
      return "completed";
    case "error":
      return "failed";
    case "warning":
      return "cancelled";
    case "accent":
    case "info":
      return "running";
    default:
      return null;
  }
}

function tileStatus(surface: DocSurface, tile: DocNode): TileStatus | null {
  const fromTone = statusFromTone(tile.p["tone"]);
  if (fromTone !== null) return fromTone;
  const dot = findInSubtree(surface, tile.id, (node) => nodeRole(node) === TILE_DOT_ROLE);
  return dot ? statusFromGlyph(nodeText(dot)) : null;
}

function tileDuration(surface: DocSurface, tile: DocNode): number | null {
  const clock = findInSubtree(surface, tile.id, (node) => node.k === "elapsed");
  if (!clock) return null;
  return finiteNumber(clock.p["stopped"]) ?? finiteNumber(clock.p["age"]);
}

function tileInfo(surface: DocSurface, tile: DocNode): TileInfo {
  const title = findInSubtree(surface, tile.id, (node) => nodeRole(node) === TILE_TITLE_ROLE);
  return {
    title: title ? nodeText(title).trim() : "",
    status: tileStatus(surface, tile),
    durationMs: tileDuration(surface, tile),
  };
}

function isWaitCard(node: DocNode): boolean {
  return nodeRole(node) === WAIT_ROLE || (node.k === "tool" && node.p["name"] === "wait");
}

function collectWaitCards(surface: DocSurface): WaitCard[] {
  const cards: WaitCard[] = [];
  for (const node of treeNodes(surface)) {
    if (!isWaitCard(node)) continue;
    const tiles: TileRef[] = [];
    for (const child of treeNodes(surface, node.id)) {
      if (child.id === node.id || nodeRole(child) !== TILE_ROLE) continue;
      const info = tileInfo(surface, child);
      if (info.title !== "") tiles.push({ id: child.id, title: info.title });
    }
    if (tiles.length > 0) cards.push({ node, tiles, done: node.p["status"] === "done" });
  }
  return cards;
}

/** 当前文档里的子代理状态（按名字取最活的一份，同 listAgents）。 */
function currentAgentTiles(doc: TspDocument): Map<string, TileInfo> {
  const out = new Map<string, TileInfo>();
  for (const agent of listAgents(doc)) {
    let status: TileStatus | null = null;
    const raw: AgentStatus = agent.status;
    if (raw === "done") status = "completed";
    else if (raw === "failed") status = "failed";
    else if (raw === "aborted") status = "cancelled";
    const took = agent.stats.took;
    out.set(agent.name, {
      title: agent.name,
      status,
      durationMs: took !== null && took > 0 ? took : null,
    });
  }
  return out;
}

function sameSpans(a: unknown, b: readonly Record<string, unknown>[]): boolean {
  if (!Array.isArray(a) || a.length !== b.length) return false;
  return a.every((entry, index) => {
    const other = b[index]!;
    return (
      isRecord(entry) &&
      entry["t"] === other["t"] &&
      entry["s"] === other["s"] &&
      Object.keys(entry).length === Object.keys(other).length
    );
  });
}

function replaceNode(surface: DocSurface, node: DocNode, changed: Set<string>): void {
  surface.nodes.set(node.id, node);
  changed.add(node.id);
}

/** 改节点 props；内容没变时不动节点（保持 React 订阅用的对象身份）。 */
function patchProps(
  surface: DocSurface,
  node: DocNode,
  patch: Record<string, unknown>,
  changed: Set<string>,
): boolean {
  let differs = false;
  for (const [key, value] of Object.entries(patch)) {
    if (JSON.stringify(node.p[key]) !== JSON.stringify(value)) {
      differs = true;
      break;
    }
  }
  if (!differs) return false;
  replaceNode(surface, { ...node, p: { ...node.p, ...patch } }, changed);
  return true;
}

/** 已结束的磁贴去掉完成度环：标题行少一个子节点；环节点从节点表里删掉，避免留下孤儿。 */
function removeRing(surface: DocSurface, tileId: string, changed: Set<string>): void {
  const ring = findInSubtree(surface, tileId, (node) => nodeRole(node) === TILE_RING_ROLE);
  if (!ring) return;
  if (ring.parent !== null) {
    const parent = surface.nodes.get(ring.parent);
    if (parent) {
      const children = parent.c.filter((id) => id !== ring.id);
      if (children.length !== parent.c.length) {
        replaceNode(surface, { ...parent, c: children }, changed);
      }
    }
  }
  if (surface.nodes.delete(ring.id)) changed.add(ring.id);
}

function settleTile(surface: DocSurface, tileId: string, target: TileInfo, changed: Set<string>): void {
  const tile = surface.nodes.get(tileId);
  if (!tile || target.status === null || target.status === "running") return;
  const status = target.status;
  patchProps(surface, tile, { tone: TILE_TONE[status] }, changed);

  const dot = findInSubtree(surface, tileId, (node) => nodeRole(node) === TILE_DOT_ROLE);
  if (dot) {
    const spans = [{ t: TILE_GLYPH[status], s: TILE_SPAN_TONE[status] }];
    if (!sameSpans(dot.p["spans"], spans)) patchProps(surface, dot, { spans }, changed);
  }
  removeRing(surface, tileId, changed);

  const clock = findInSubtree(surface, tileId, (node) => node.k === "elapsed");
  if (clock) {
    const currentStopped = finiteNumber(clock.p["stopped"]);
    const currentAge = finiteNumber(clock.p["age"]);
    const duration = target.durationMs ?? currentStopped ?? currentAge;
    if (duration !== null && (currentAge !== duration || currentStopped !== duration)) {
      patchProps(surface, clock, { age: duration, stopped: duration }, changed);
    }
  }
}

const WAIT_TITLE = /^waiting on (?:(\d+) of )?(\d+) (jobs?)$/;

/** 磁贴状态修正后，把仍写着 waiting on 的卡片标题换成当前计数（只改 omp 会画的那种 jobs 标题）。 */
function updateWaitHeader(surface: DocSurface, card: WaitCard, changed: Set<string>): void {
  const node = surface.nodes.get(card.node.id);
  if (!node || node.p["status"] !== "done") return;
  const titleProp = node.p["title"];
  if (!Array.isArray(titleProp) || titleProp.length === 0) return;
  const first = titleProp[0];
  if (!isRecord(first) || typeof first["t"] !== "string") return;
  const match = WAIT_TITLE.exec(first["t"]);
  if (!match) return;
  const total = Number(match[2]);
  if (!Number.isFinite(total) || total !== card.tiles.length) return;
  // 卡片里另有不在 job 磁贴里的 agent 行时，标题计数不算它们的完成状态，保持原样。
  for (const childId of node.c) {
    const child = surface.nodes.get(childId);
    if (child && nodeRole(child) === WAIT_AGENT_ROLE) return;
  }
  const counts = { running: 0, completed: 0, failed: 0, cancelled: 0 };
  for (const tile of card.tiles) {
    const current = surface.nodes.get(tile.id);
    if (!current) return;
    const status = tileStatus(surface, current);
    if (status === null) return;
    counts[status] += 1;
  }
  const noun = match[3]!;
  const headline =
    counts.running === 0
      ? `${total} ${noun} settled`
      : counts.running === total
        ? `waiting on ${total} ${noun}`
        : `waiting on ${counts.running} of ${total} ${noun}`;
  const spans: Record<string, unknown>[] = [{ ...first, t: headline }];
  if (counts.completed > 0) spans.push({ s: "success", t: ` ${counts.completed} done` });
  if (counts.failed > 0) spans.push({ s: "error", t: ` ${counts.failed} failed` });
  if (counts.cancelled > 0) spans.push({ s: "warning", t: ` ${counts.cancelled} cancelled` });
  const tone = counts.failed > 0 ? "warning" : counts.running > 0 ? "info" : "success";
  if (sameSpans(titleProp, spans) && node.p["tone"] === tone) return;
  patchProps(surface, node, { title: spans, tone }, changed);
}

/**
 * 修正渲染进程文档里已结束 wait 卡片上的残留 running 磁贴。按 surface 文档顺序从后往前扫：一张卡片用后面的 wait 快照
 * 与当前 agent 节点把仍 running 的磁贴改成已结束；每个 surface 返回改动过的节点 id（给 store 发订阅通知）。
 * 幂等：第二次调用没有可改的东西，返回空。
 */
export function reconcileWaitTiles(doc: TspDocument): Map<string, Set<string>> {
  const changedBySurface = new Map<string, Set<string>>();
  const agents = currentAgentTiles(doc);
  for (const surface of liveSurfaces(doc)) {
    const cards = collectWaitCards(surface);
    if (cards.length === 0) continue;
    const changed = new Set<string>();
    const laterTiles = new Map<string, TileInfo>();
    for (let index = cards.length - 1; index >= 0; index -= 1) {
      const card = cards[index]!;
      // 还在跑的 wait 卡片由 omp 自己更新磁贴；只修正已经结束的卡片。
      if (card.done) {
        for (const tile of card.tiles) {
          const current = surface.nodes.get(tile.id);
          if (!current) continue;
          const info = tileInfo(surface, current);
          if (info.status !== "running") continue;
          const later = laterTiles.get(tile.title);
          const target =
            later && later.status !== null && later.status !== "running"
              ? later
              : (agents.get(tile.title) ?? null);
          if (target && target.status !== null && target.status !== "running") {
            settleTile(surface, tile.id, target, changed);
          }
        }
        updateWaitHeader(surface, card, changed);
      }
      for (const tile of card.tiles) {
        const current = surface.nodes.get(tile.id);
        if (!current) continue;
        const info = tileInfo(surface, current);
        if (!laterTiles.has(tile.title)) laterTiles.set(tile.title, info);
      }
    }
    if (changed.size > 0) changedBySurface.set(surface.id, changed);
  }
  return changedBySurface;
}
