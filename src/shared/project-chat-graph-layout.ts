// 项目会话图（Chat Graph）的布局：纯计算，渲染进程和单测共用。
// 宏观上一条连续分支 = 一段固定倾角斜线 + 标准圆弧倒角 + 一条水平尾段；轮次只画在水平线上，分叉子曲线从父曲线某个轮次刻度的精确坐标出发。
// 读法：当前选中任务所在会话在 lane 0，分叉向下方的新 lane 生长；同会话的分叉和跨会话子会话都各自起一条子曲线。
// 收起一个分叉点 = 隐藏它的全部子孙（含跨会话子分支），曲线和刻度按剩下的轮次重排。
import type { ProjectChatGraphNode, ProjectChatGraphView } from "./ipc.ts";

/** 画布四周留白。 */
export const projectGraphPad = 16;
/** 相邻两条 lane 的垂直间距。 */
export const projectGraphLaneHeight = 74;
/** 自动布局给每条曲线的最小跨度：文档要求 120（放得下刻度与标题）。 */
const projectGraphMinAutoSpan = 120;
/** 刻度到曲线水平段两端的统一留白：弯头内侧与末端视觉一致。 */
export const projectGraphCurveEdgePad = 12;
/** 同一曲线上相邻刻度之间的最小舒适间距（再挤就分不清是哪一轮了）。 */
const projectGraphMinTickGap = 12;
/** 端点圆点半径（画布和标题避让共用）。 */
export const projectGraphEndpointRadius = 4.5;
/** 标题在水平段左侧的内边距。 */
const projectGraphTitlePaddingLeft = 8;
const projectGraphTitlePaddingRight = 8;
/** 弧长查找表的分段数（65 个采样点）。 */
const projectGraphCurveSamples = 64;
/** 分叉斜线固定倾角，及倒角基础半径。 */
const projectGraphFilletAngle = Math.PI / 3;
const projectGraphFilletBaseRadius = 20;

/**
 * 会话标题的显示文本：去掉 omp 标题槽开头的 Nerd Font 私有区图标、格式 / 控制字符和替换字符，
 * 这些字符在 Studio 的字体里没有字形，会显示成 tofu 方块。
 */
export function projectGraphSessionTitle(title: string | null | undefined, fallback: string): string {
  const raw = title?.trim() || fallback;
  return raw.replace(/^[\s\p{Cc}\p{Cf}\p{Co}]+/u, "").replace(/^\uFFFD+/u, "") || fallback;
}

/** Session id → 稳定色相（0..359）。同一个会话每次打开、每个主题下色相都一致。 */
export function projectGraphSessionHue(sessionId: string): number {
  let hash = 2166136261;
  for (let index = 0; index < sessionId.length; index += 1) {
    hash ^= sessionId.charCodeAt(index);
    hash = Math.imul(hash, 16777619);
  }
  return (hash >>> 0) % 360;
}

/** 仅用于布局阶段的宽度估算；画布会按实际 zoom 和 measureText 精确裁剪。 */
function estimateTitleWidth(title: string): number {
  let width = 0;
  for (const char of title) width += (char.codePointAt(0) ?? 0) >= 0x2e80 ? 11 : 6.2;
  return width;
}

/** 圆圈旁的摘要最多几个字：中文按 1 个字、其他按半个字算。 */
const branchSummaryWidth = 5;
/** 这个码位往上（CJK、全角标点）按一个"字"算，其余按半个。 */
const wideCharFrom = 0x2e80;

/** 消息 → 节点上的摘要：空白折成一个空格，超过 `width` 个字截断加 "…"。会话图和会话树共用同一套口径。 */
export function sessionBranchSummary(text: string, width = branchSummaryWidth): string {
  const flat = text.replace(/\s+/g, " ").trim();
  let used = 0;
  let end = 0;
  for (const char of flat) {
    const size = (char.codePointAt(0) ?? 0) >= wideCharFrom ? 1 : 0.5;
    if (used + size > width) return `${flat.slice(0, end)}…`;
    used += size;
    end += char.length;
  }
  return flat;
}

export interface ProjectChatGraphPoint {
  x: number;
  y: number;
}

export interface ProjectChatGraphCurveAdjustment {
  /** 根曲线起点水平偏移（子曲线起点固定吸附父曲线）。 */
  startDx?: number;
  /** 根曲线起点垂直偏移。 */
  startDy?: number;
  /** 终点水平偏移（拖拽改变显示长度）。 */
  endDx?: number;
  /** 终点垂直偏移（拖拽改变终点高度）。 */
  endDy?: number;
}

export type ProjectChatGraphAdjustments = Readonly<Record<string, ProjectChatGraphCurveAdjustment>>;

/**
 * 拖拽端点时按布局的同一套规则夹紧：起点不能出左上留白，终点高度不能压到相邻 lane，
 * 终点水平偏移不能把曲线缩到比自动布局的最小跨度还短。拖拽过程中就夹住，避免超界后回拉有死区。
 */
export function clampCurveAdjustment(
  curve: Pick<ProjectChatGraphCurve, "nodeKeys" | "lane" | "p0" | "parentCurveId">,
  next: ProjectChatGraphCurveAdjustment,
): ProjectChatGraphCurveAdjustment {
  const laneSlack = projectGraphLaneHeight * 0.45;
  const endDy = next.endDy === undefined ? undefined : Math.min(laneSlack, Math.max(-laneSlack, next.endDy));
  const laneY = projectGraphPad + curve.lane * projectGraphLaneHeight;
  const endY = Math.max(projectGraphPad, laneY + (endDy ?? 0));
  const drop = Math.abs(endY - curve.p0.y);
  const dropSpan =
    drop / Math.tan(projectGraphFilletAngle) +
    projectGraphFilletBaseRadius * Math.tan(projectGraphFilletAngle / 2) +
    2 * projectGraphCurveEdgePad;
  const tickSpan = 2 * projectGraphCurveEdgePad + Math.max(0, curve.nodeKeys.length - 1) * projectGraphMinTickGap;
  const minSpan = Math.max(projectGraphMinAutoSpan, dropSpan + 60, Math.min(960, tickSpan));
  const minEndDx = minSpan - projectGraphCurveWidth(curve.nodeKeys.length);
  return {
    ...(next.startDx === undefined ? {} : { startDx: Math.max(-projectGraphPad, next.startDx) }),
    ...(next.startDy === undefined ? {} : { startDy: Math.max(-(curve.lane * projectGraphLaneHeight), next.startDy) }),
    ...(next.endDx === undefined ? {} : { endDx: Math.max(minEndDx, next.endDx) }),
    ...(endDy === undefined ? {} : { endDy }),
  };
}

export interface ProjectChatGraphCubicSample {
  t: number;
  point: ProjectChatGraphPoint;
  /** 从起点到这里的累计弧长。 */
  distance: number;
}

export interface ProjectChatGraphSampledPath {
  /** 曲线总弧长。 */
  length: number;
  /** 65 个采样点（含首尾），供弧长参数化用。 */
  samples: readonly ProjectChatGraphCubicSample[];
}

export interface ProjectChatGraphCurveTick {
  nodeKey: string;
  /** 刻度中心（画布坐标）。 */
  point: ProjectChatGraphPoint;
  /** 单位切向量。 */
  tangent: ProjectChatGraphPoint;
  /** 单位法向量（切向量逆时针 90°）。 */
  normal: ProjectChatGraphPoint;
  /** 归一化弧长参数 0..1。 */
  u: number;
}

/** 曲线按轮次边界切出的绘制段；`active` 单独决定实线/虚线。 */
export interface ProjectChatGraphCurveSegment {
  path: string;
  active: boolean;
  /** 这一段从哪个轮次开始（用于调试/不变量检查；起止段可能为 null）。 */
  fromNodeKey: string | null;
  toNodeKey: string | null;
}

export interface ProjectChatGraphCurve {
  /** 曲线起点节点 key（也是曲线 id）。 */
  id: string;
  sessionId: string;
  /** 几何 lane（用于标题/锚点垂直位置），不决定颜色。 */
  lane: number;
  startNodeKey: string;
  nodeKeys: string[];
  /** 父曲线；根曲线为 null。 */
  parentCurveId: string | null;
  /** 子曲线吸附在父曲线的哪个轮次上。 */
  anchorNodeKey: string | null;
  crossSession: boolean;
  /** 曲线上是否至少有一段在当前生效路径上；逐段的实线/虚线看 `segments[].active`。 */
  active: boolean;
  /** 会话色相：由 session id 哈希决定，同一个 session 的所有曲线共用。 */
  colorHue: number;
  p0: ProjectChatGraphPoint;
  p1: ProjectChatGraphPoint;
  /** 圆弧起点。 */
  arcStart: ProjectChatGraphPoint;
  /** 圆弧半径。 */
  arcRadius: number;
  /** 圆弧与水平线的切点 x；水平段从这里向右延伸。 */
  tangentX: number;
  /** 实际弧长（斜线 + 圆弧 + 水平段）。 */
  length: number;
  /** 弧长采样点，供卡片避让等屏幕几何计算。 */
  samples: readonly ProjectChatGraphCubicSample[];
  /** 清洗后的完整会话标题；画布按当前缩放裁剪后显示。 */
  title: string;
  titleFull: string;
  /** 标题布局起点，严格在 x_tangent 右侧（根曲线在左端点右侧）。 */
  titleStartX: number;
  titleY: number;
  /** 当前可用宽度；标题渲染不得越过曲线右端。 */
  titleMaxWidth: number;
  /** 标题在水平线上方（弯头内侧）还是下方。 */
  titleAbove: boolean;
  /** 和其他标题包围盒碰撞时隐藏次级标题。 */
  titleHidden: boolean;
  /** 估算标题宽度，用来把 fitView 的边界算进去。 */
  titleWidth: number;
  ticks: ProjectChatGraphCurveTick[];
  /** 按轮次边界拆开的实线 / 虚线绘制段。 */
  segments: ProjectChatGraphCurveSegment[];
}

export interface ProjectChatGraphLayoutNode {
  nodeKey: string;
  sessionId: string;
  taskId: ProjectChatGraphNode["taskId"];
  entryId: string;
  /** user / assistant（合并后的 AI Output）/ summary（压缩点或分支摘要）。 */
  kind: ProjectChatGraphNode["kind"];
  summarySource?: ProjectChatGraphNode["summarySource"];
  compactionMethod?: ProjectChatGraphNode["compactionMethod"];
  tokensBefore?: number;
  tokensAfter?: number;
  /** 这条消息的时间戳（毫秒）；没有为 null。 */
  timestamp: number | null;
  /** 会话内第几条用户消息（1 起；收起分支也不变）。 */
  turn: number;
  /** 这条轮次在所属曲线里的序号（1 起）。 */
  turnIndex: number;
  /** 圆圈旁的摘要（中文 5 字 / 英文 10 字符，复用会话树的分支摘要口径）。 */
  summary: string;
  /** 预览文字（悬停提示 / 消息卡片标题）。 */
  text: string;
  /** 完整原文（复制 / 卡片正文）。 */
  fullText?: string;
  /** AI Output 合并区间边界。 */
  firstEntryId?: string;
  lastEntryId?: string;
  label: string | null;
  /** 会话最后一轮的结果（颜色点 / 状态）。 */
  status: ProjectChatGraphNode["lastTurn"];
  /** 当前分支上最后一个用户节点。 */
  current: boolean;
  /** 这一轮已有助手回复，可以「分叉（回复后）」。 */
  hasReply: boolean;
  onCurrentBranch: boolean;
  /** 所有子节点数（同会话分叉 + 跨会话子分支）；> 1 才能收起。 */
  branches: number;
  /** 这个分叉点收起了（子孙都没画）。 */
  collapsed: boolean;
  /** 因为这里收起而没画的节点数。 */
  hidden: number;
  /** 跨会话分叉子会话的第一轮（它的父节点在另一个会话里）。 */
  crossSession: boolean;
  lane: number;
  /** 所属曲线 id。 */
  curveId: string;
  /** 刻度中心（画布坐标）。 */
  x: number;
  y: number;
}

export interface ProjectChatGraphLayout {
  nodes: ProjectChatGraphLayoutNode[];
  curves: ProjectChatGraphCurve[];
  /** 画布内容大小（留白算在内）。 */
  width: number;
  height: number;
  /** 画出来的节点数 / 图里的节点总数。 */
  visible: number;
  total: number;
}

/** 初始水平跨度：轮次越多越长，但亚线性，100+ 轮也不会拉出超长链条。 */
export function projectGraphCurveWidth(turns: number): number {
  return Math.min(640, Math.max(120, 80 + 28 * Math.sqrt(Math.max(1, turns))));
}

/** 鼠标附近刻度的平滑高度包络：0..1，中心 1，按“刻度序号距离”向两侧高斯衰减。 */
export function projectGraphTickEnvelope(indexDistance: number, sigma: number): number {
  if (!Number.isFinite(indexDistance) || sigma <= 0) return 0;
  return Math.exp(-0.5 * (indexDistance / sigma) ** 2);
}

export interface ProjectGraphCurveGeometry {
  arcStart: ProjectChatGraphPoint;
  arcRadius: number;
  tangentX: number;
  length: number;
  samples: readonly ProjectChatGraphCubicSample[];
}

/**
 * 一条分支的几何：固定 60° 斜线 → 标准圆弧倒角 → 纯水平线。
 * 根曲线 / 同 lane 曲线没有阶跃，整条都是水平线。
 */
export function buildProjectGraphCurveGeometry(
  p0: ProjectChatGraphPoint,
  p1: ProjectChatGraphPoint,
): ProjectGraphCurveGeometry {
  const span = p1.x - p0.x;
  const samples: ProjectChatGraphCubicSample[] = [];
  let distance = 0;
  let previous = p0;
  const push = (t: number, point: ProjectChatGraphPoint): void => {
    if (samples.length > 0) distance += Math.hypot(point.x - previous.x, point.y - previous.y);
    samples.push({ t, point, distance });
    previous = point;
  };
  const horizontal = (): ProjectGraphCurveGeometry => {
    for (let index = 0; index <= projectGraphCurveSamples; index += 1) {
      const t = index / projectGraphCurveSamples;
      push(t, { x: p0.x + span * t, y: p0.y });
    }
    return { arcStart: p0, arcRadius: 0, tangentX: p0.x, length: distance, samples };
  };
  if (p0.y === p1.y || span <= 0) return horizontal();

  const direction = Math.sign(p1.y - p0.y);
  const dy = Math.abs(p1.y - p0.y);
  // 斜线与目标水平线 y1 的虚拟交点；圆弧切点会落在这个交点右侧 R/√3。
  const virtualX = p0.x + dy / Math.tan(projectGraphFilletAngle);
  const diagonalLength = dy / Math.sin(projectGraphFilletAngle);
  const horizontalRoom = Math.max(0, p1.x - virtualX);
  const radius = Math.max(0, Math.min(projectGraphFilletBaseRadius, diagonalLength * 0.45, horizontalRoom * 0.4));
  const tangentOffset = radius * Math.tan(projectGraphFilletAngle / 2);
  const arcStart = {
    x: virtualX - tangentOffset * Math.cos(projectGraphFilletAngle),
    y: p1.y - direction * tangentOffset * Math.sin(projectGraphFilletAngle),
  };
  const tangentX = virtualX + tangentOffset;
  if (radius <= 0.01) {
    push(0, p0);
    push(0.5, { x: virtualX, y: p1.y });
    push(1, p1);
    return { arcStart: { x: virtualX, y: p1.y }, arcRadius: 0, tangentX: virtualX, length: distance, samples };
  }

  // 斜线采样。
  push(0, p0);
  for (let index = 1; index <= 16; index += 1) {
    const t = index / 16;
    push(0.25 * t, { x: p0.x + (arcStart.x - p0.x) * t, y: p0.y + (arcStart.y - p0.y) * t });
  }
  // 圆弧采样：圆心在切点正上方/下方 R，起止角分别为 150° / 90°（向下弯）或 -150° / -90°（向上弯）。
  const center = { x: tangentX, y: p1.y - direction * radius };
  const startAngle = direction > 0 ? (5 * Math.PI) / 6 : (-5 * Math.PI) / 6;
  const sweep = direction > 0 ? -projectGraphFilletAngle : projectGraphFilletAngle;
  for (let index = 1; index <= 24; index += 1) {
    const angle = startAngle + sweep * (index / 24);
    push(0.25 + 0.5 * (index / 24), {
      x: center.x + radius * Math.cos(angle),
      y: center.y + radius * Math.sin(angle),
    });
  }
  // 水平线采样。
  for (let index = 1; index <= 16; index += 1) {
    const t = index / 16;
    push(0.75 + 0.25 * t, { x: tangentX + (p1.x - tangentX) * t, y: p1.y });
  }
  return { arcStart, arcRadius: radius, tangentX, length: distance, samples };
}

/** 弧长 s 处的点（按 LUT 线性插值）。 */
export function projectGraphPointAtLength(curve: ProjectChatGraphSampledPath, s: number): ProjectChatGraphPoint {
  const distance = Math.min(curve.length, Math.max(0, s));
  let lo = 0;
  let hi = curve.samples.length - 1;
  while (lo < hi) {
    const mid = (lo + hi) >> 1;
    if (curve.samples[mid]!.distance < distance) lo = mid + 1;
    else hi = mid;
  }
  const index = Math.max(1, lo);
  const before = curve.samples[index - 1]!;
  const after = curve.samples[index]!;
  const span = after.distance - before.distance;
  const t = span === 0 ? 0 : (distance - before.distance) / span;
  return {
    x: before.point.x + (after.point.x - before.point.x) * t,
    y: before.point.y + (after.point.y - before.point.y) * t,
  };
}

/**
 * 指针沿曲线定位最近的刻度：先把指针投影到曲线折线上，只要指针在曲线
 * `maxDistance` 范围内，就按曲线上的位置找最近刻度。
 *
 * 不能只比较指针到刻度点的距离：压缩 / 合并后的曲线节点很少，刻度间距会远大于
 * 悬停吸附半径，指针落在线条中段时会出现一整段“悬浮没有刻度”的死区。
 */
export function projectGraphNearestTickOnCurve(
  curve: Pick<ProjectChatGraphCurve, "samples" | "ticks">,
  point: ProjectChatGraphPoint,
  maxDistance: number,
): string | null {
  if (curve.ticks.length === 0 || curve.samples.length === 0 || !Number.isFinite(maxDistance) || maxDistance < 0) {
    return null;
  }
  let closest: ProjectChatGraphPoint | null = null;
  let closestDistanceSq = maxDistance * maxDistance;
  const samples = curve.samples;
  if (samples.length === 1) {
    const only = samples[0]!.point;
    const distanceSq = (point.x - only.x) ** 2 + (point.y - only.y) ** 2;
    if (distanceSq <= closestDistanceSq) {
      closestDistanceSq = distanceSq;
      closest = only;
    }
  } else {
    for (let index = 1; index < samples.length; index += 1) {
      const before = samples[index - 1]!.point;
      const after = samples[index]!.point;
      const dx = after.x - before.x;
      const dy = after.y - before.y;
      const lengthSq = dx * dx + dy * dy;
      const t =
        lengthSq === 0
          ? 0
          : Math.min(1, Math.max(0, ((point.x - before.x) * dx + (point.y - before.y) * dy) / lengthSq));
      const x = before.x + dx * t;
      const y = before.y + dy * t;
      const distanceSq = (point.x - x) ** 2 + (point.y - y) ** 2;
      if (distanceSq <= closestDistanceSq) {
        closestDistanceSq = distanceSq;
        closest = { x, y };
      }
    }
  }
  if (closest === null) return null;
  let nearestKey: string | null = null;
  let nearestDistanceSq = Infinity;
  for (const tick of curve.ticks) {
    const distanceSq = (tick.point.x - closest.x) ** 2 + (tick.point.y - closest.y) ** 2;
    if (distanceSq < nearestDistanceSq) {
      nearestDistanceSq = distanceSq;
      nearestKey = tick.nodeKey;
    }
  }
  return nearestKey;
}

/** 摘要胶囊相对曲线长度开始淡出 / 完全显现的阈值（曲线屏幕长度 / 胶囊屏幕宽度）。 */
export const projectGraphSummaryFadeStartRatio = 2.4;
export const projectGraphSummaryFadeFullRatio = 3.6;

/**
 * 摘要胶囊的显现系数 0..1：曲线很短（缩得很小）时胶囊固定屏幕尺寸会显得过大，
 * 因此按曲线屏幕长度与胶囊宽度的比例淡出/淡入；中间用 smoothstep 消除阈值处的突变。
 */
export function projectGraphSummaryReveal(curveScreenSpan: number, pillScreenWidth: number): number {
  if (!Number.isFinite(curveScreenSpan) || !Number.isFinite(pillScreenWidth) || pillScreenWidth <= 0) return 0;
  const start = pillScreenWidth * projectGraphSummaryFadeStartRatio;
  const full = pillScreenWidth * projectGraphSummaryFadeFullRatio;
  const t = Math.min(1, Math.max(0, (curveScreenSpan - start) / (full - start)));
  return t * t * (3 - 2 * t);
}

/** 从起点到水平段 x 的路径：保留斜线和圆弧，剩下的水平部分截到 x。 */
function projectGraphCurvePrefixPath(curve: ProjectChatGraphCurve, endX: number): string {
  if (curve.arcRadius <= 0.01) {
    return `M ${curve.p0.x} ${curve.p0.y} L ${curve.tangentX} ${curve.p1.y} L ${endX} ${curve.p1.y}`;
  }
  const sweep = curve.p0.y < curve.p1.y ? 0 : 1;
  return `M ${curve.p0.x} ${curve.p0.y} L ${curve.arcStart.x} ${curve.arcStart.y} A ${curve.arcRadius} ${curve.arcRadius} 0 0 ${sweep} ${curve.tangentX} ${curve.p1.y} L ${endX} ${curve.p1.y}`;
}

/** 按轮次边界切段：前缀段、轮次之间的水平段、末轮后的尾段。 */
function buildCurveSegments(
  curve: ProjectChatGraphCurve,
  ticks: readonly ProjectChatGraphCurveTick[],
  activeNodes: ReadonlySet<string>,
): ProjectChatGraphCurveSegment[] {
  if (ticks.length === 0) return [];
  const segments: ProjectChatGraphCurveSegment[] = [];
  const first = ticks[0] as ProjectChatGraphCurveTick;
  const last = ticks[ticks.length - 1] as ProjectChatGraphCurveTick;
  segments.push({
    path: projectGraphCurvePrefixPath(curve, first.point.x),
    active: activeNodes.has(first.nodeKey),
    fromNodeKey: null,
    toNodeKey: first.nodeKey,
  });
  for (let index = 1; index < ticks.length; index += 1) {
    const before = ticks[index - 1] as ProjectChatGraphCurveTick;
    const after = ticks[index] as ProjectChatGraphCurveTick;
    segments.push({
      path: `M ${before.point.x} ${curve.p1.y} L ${after.point.x} ${curve.p1.y}`,
      active: activeNodes.has(before.nodeKey) && activeNodes.has(after.nodeKey),
      fromNodeKey: before.nodeKey,
      toNodeKey: after.nodeKey,
    });
  }
  segments.push({
    path: `M ${last.point.x} ${curve.p1.y} L ${curve.p1.x} ${curve.p1.y}`,
    active: activeNodes.has(last.nodeKey),
    fromNodeKey: last.nodeKey,
    toNodeKey: null,
  });
  return segments;
}

/**
 * 只保留和指定会话连通的那一张图（跨会话 fork 的父子关系按无向连通分量处理）。
 * 项目里互不相干的根会话不会混进当前会话的图；找不到会话时原样返回。
 */
export function filterProjectGraphComponent(view: ProjectChatGraphView, sessionId: string): ProjectChatGraphView {
  const sessionIds = new Set(view.sessions.map((session) => session.id));
  if (!sessionIds.has(sessionId)) return view;
  const sessionById = new Map(view.sessions.map((session) => [session.id, session]));
  const children = new Map<string, string[]>();
  for (const session of view.sessions) {
    if (session.parentId === null || !sessionIds.has(session.parentId)) continue;
    const siblings = children.get(session.parentId);
    if (siblings === undefined) children.set(session.parentId, [session.id]);
    else siblings.push(session.id);
  }
  const included = new Set<string>();
  const stack = [sessionId];
  while (stack.length > 0) {
    const id = stack.pop();
    if (id === undefined || included.has(id)) continue;
    included.add(id);
    const session = sessionById.get(id);
    if (session?.parentId !== null && session?.parentId !== undefined && sessionIds.has(session.parentId)) {
      stack.push(session.parentId);
    }
    stack.push(...(children.get(id) ?? []));
  }
  const sessions = view.sessions.filter((session) => included.has(session.id));
  const nodes = view.nodes.filter((node) => included.has(node.sessionId));
  const nodeKeys = new Set(nodes.map((node) => node.nodeKey));
  const edges = view.edges.filter((edge) => nodeKeys.has(edge.source) && nodeKeys.has(edge.target));
  return { ...view, sessions, nodes, edges };
}

/**
 * Chat Graph 画布编辑的“移除线条”：从视图里去掉隐藏的节点（不删任何会话文件）。
 * 被移除节点的子节点保留为新的孤立根；指向已移除节点的父引用一并清空，布局不会把它们挂回隐藏位置。
 */
export function filterProjectGraphHiddenNodes(
  view: ProjectChatGraphView,
  hidden: ReadonlySet<string>,
): ProjectChatGraphView {
  if (hidden.size === 0) return view;
  const nodes = view.nodes.filter((node) => !hidden.has(node.nodeKey));
  if (nodes.length === view.nodes.length) return view;
  const nodeKeys = new Set(nodes.map((node) => node.nodeKey));
  const sessionIds = new Set(nodes.map((node) => node.sessionId));
  const sessions = view.sessions.filter((session) => sessionIds.has(session.id));
  const edges = view.edges.filter((edge) => nodeKeys.has(edge.source) && nodeKeys.has(edge.target));
  const crossEdges = new Set(
    edges.filter((edge) => edge.crossSession).map((edge) => edge.target),
  );
  const parentSessionOf = new Map(sessions.map((session) => [session.id, session.parentId] as const));
  const cleanNodes = nodes.map((node) => {
    let next = node;
    if (node.parentEntryId !== null && !nodeKeys.has(`${node.sessionId}:${node.parentEntryId}`)) {
      next = { ...next, parentEntryId: null };
    }
    if (node.crossSessionFrom !== null) {
      const parentSessionId = parentSessionOf.get(node.sessionId) ?? null;
      const hasKeptCrossEdge = crossEdges.has(node.nodeKey);
      const parentKey =
        parentSessionId === null ? null : `${parentSessionId}:${node.crossSessionFrom}`;
      if (!hasKeptCrossEdge && (parentKey === null || !nodeKeys.has(parentKey))) {
        next = { ...next, crossSessionFrom: null };
      }
    }
    return next;
  });
  return { ...view, sessions, nodes: cleanNodes, edges };
}

/**
 * 选中线条对「完整会话」的覆盖情况。会话文件按 sessionId 删除会删掉整个文件及其所有分支，
 * 因此只有选中线条覆盖该会话在完整图（未折叠、未从画布移除、未按连通分量过滤）里的全部节点时，
 * 才允许把它算作 complete；partial 的会话一律不能删文件，只能隐藏选中的线条。
 */
export interface ProjectGraphSessionSelectionCoverage {
  /** 选中线条覆盖了该会话全部节点的会话 id。 */
  completeSessionIds: string[];
  /** 只选中了该会话部分节点的会话 id。 */
  partialSessionIds: string[];
}

export function projectGraphSessionSelectionCoverage(
  fullView: ProjectChatGraphView,
  selectedCurves: readonly Pick<ProjectChatGraphCurve, "sessionId" | "nodeKeys">[],
): ProjectGraphSessionSelectionCoverage {
  const selectedKeys = new Set<string>();
  const selectedSessions = new Set<string>();
  for (const curve of selectedCurves) {
    selectedSessions.add(curve.sessionId);
    for (const key of curve.nodeKeys) selectedKeys.add(key);
  }
  const nodesBySession = new Map<string, string[]>();
  for (const node of fullView.nodes) {
    const keys = nodesBySession.get(node.sessionId);
    if (keys === undefined) nodesBySession.set(node.sessionId, [node.nodeKey]);
    else keys.push(node.nodeKey);
  }
  const completeSessionIds: string[] = [];
  const partialSessionIds: string[] = [];
  for (const sessionId of selectedSessions) {
    const keys = nodesBySession.get(sessionId) ?? [];
    if (keys.length > 0 && keys.every((key) => selectedKeys.has(key))) completeSessionIds.push(sessionId);
    else partialSessionIds.push(sessionId);
  }
  return { completeSessionIds, partialSessionIds };
}

/**
 * 真正允许删除会话文件的 session id 列表：只要选中线条中存在任何一个只选中了部分线条的会话，
 * 就返回空数组（整次操作退回画布隐藏），绝不把部分选择提升为整份会话文件删除。
 */
export function deletableGraphSessionIds(
  fullView: ProjectChatGraphView,
  selectedCurves: readonly Pick<ProjectChatGraphCurve, "sessionId" | "nodeKeys">[],
): string[] {
  const coverage = projectGraphSessionSelectionCoverage(fullView, selectedCurves);
  return coverage.partialSessionIds.length === 0 ? coverage.completeSessionIds : [];
}

/** 图坐标里的矩形（框选）；left/right 按 min/max 处理。 */
export interface ProjectChatGraphRect {
  left: number;
  top: number;
  right: number;
  bottom: number;
}

function segmentIntersectsRect(
  a: ProjectChatGraphPoint,
  b: ProjectChatGraphPoint,
  left: number,
  top: number,
  right: number,
  bottom: number,
): boolean {
  let t0 = 0;
  let t1 = 1;
  const dx = b.x - a.x;
  const dy = b.y - a.y;
  const clips: readonly [number, number][] = [
    [-dx, a.x - left],
    [dx, right - a.x],
    [-dy, a.y - top],
    [dy, bottom - a.y],
  ];
  for (const [p, q] of clips) {
    if (p === 0) {
      if (q < 0) return false;
      continue;
    }
    const ratio = q / p;
    if (p < 0) {
      if (ratio > t1) return false;
      if (ratio > t0) t0 = ratio;
    } else {
      if (ratio < t0) return false;
      if (ratio < t1) t1 = ratio;
    }
  }
  return t0 <= t1;
}

/** 框选命中：只要曲线的任意一段落在矩形里（包含穿过矩形）就算选中。 */
export function projectGraphCurveIntersectsRect(
  curve: ProjectChatGraphCurve,
  rect: ProjectChatGraphRect,
): boolean {
  const left = Math.min(rect.left, rect.right);
  const right = Math.max(rect.left, rect.right);
  const top = Math.min(rect.top, rect.bottom);
  const bottom = Math.max(rect.top, rect.bottom);
  const samples = curve.samples;
  for (const sample of samples) {
    const { x, y } = sample.point;
    if (x >= left && x <= right && y >= top && y <= bottom) return true;
  }
  for (let index = 1; index < samples.length; index += 1) {
    if (
      segmentIntersectsRect(
        samples[index - 1]!.point,
        samples[index]!.point,
        left,
        top,
        right,
        bottom,
      )
    ) {
      return true;
    }
  }
  // 极短的退化曲线：采样点全在矩形边界外但端点穿过矩形的情况由线段裁剪覆盖；这里再兜底检查端点。
  const points = [curve.p0, curve.p1];
  return points.some((point) => point.x >= left && point.x <= right && point.y >= top && point.y <= bottom);
}

/** SVG path：60° 斜线 → 圆形倒角 → 水平尾段；根曲线没有阶跃。 */
export function projectGraphCurvePath(curve: ProjectChatGraphCurve): string {
  if (curve.arcRadius <= 0.01) {
    return `M ${curve.p0.x} ${curve.p0.y} L ${curve.tangentX} ${curve.p1.y} L ${curve.p1.x} ${curve.p1.y}`;
  }
  // SVG sweep=1 是屏幕坐标的顺时针；向下弯的圆心在上方，从 150° 到 90° 需要逆时针，即 sweep=0。
  const sweep = curve.p0.y < curve.p1.y ? 0 : 1;
  return `M ${curve.p0.x} ${curve.p0.y} L ${curve.arcStart.x} ${curve.arcStart.y} A ${curve.arcRadius} ${curve.arcRadius} 0 0 ${sweep} ${curve.tangentX} ${curve.p1.y} L ${curve.p1.x} ${curve.p1.y}`;
}

/**
 * 同一会话的多个分支曲线里只让一条带会话标题：优先当前节点所在曲线，其次当前生效分支，
 * 再其次最新节点所在曲线。否则同一 session 的 abandoned 分支会重复画同一个标题，像多个 session。
 */
function sessionTitleCurveOwners(
  curves: readonly ProjectChatGraphCurve[],
  nodes: ReadonlyMap<string, ProjectChatGraphLayoutNode>,
): Map<string, string> {
  const bySession = new Map<string, ProjectChatGraphCurve[]>();
  for (const curve of curves) {
    const list = bySession.get(curve.sessionId);
    if (list === undefined) bySession.set(curve.sessionId, [curve]);
    else list.push(curve);
  }
  const lastTimestamp = (curve: ProjectChatGraphCurve): number => {
    let latest = -Infinity;
    for (const key of curve.nodeKeys) {
      const timestamp = nodes.get(key)?.timestamp;
      if (typeof timestamp === "number" && timestamp > latest) latest = timestamp;
    }
    return latest;
  };
  const owners = new Map<string, string>();
  for (const [sessionId, list] of bySession) {
    let owner = list.find((curve) => curve.nodeKeys.some((key) => nodes.get(key)?.current === true));
    if (owner === undefined) {
      const active = list.filter((curve) => curve.active);
      const candidates = active.length > 0 ? active : list;
      for (const curve of candidates) {
        if (owner === undefined || lastTimestamp(curve) > lastTimestamp(owner)) owner = curve;
      }
    }
    if (owner !== undefined) owners.set(sessionId, owner.id);
  }
  return owners;
}

/**
 * 图 → 曲线布局。`collapsed` 里是收起的节点 nodeKey（只有 `branches > 1` 的节点有效）。
 * `adjustments` 是用户拖拽后的视图状态（按曲线 id 存，只影响显示，不写会话文件）。
 */
export function layoutProjectChatGraph(
  graph: ProjectChatGraphView,
  collapsed: ReadonlySet<string> = new Set(),
  adjustments: ProjectChatGraphAdjustments = {},
): ProjectChatGraphLayout {
  const items = graph.nodes;
  const byKey = new Map(graph.nodes.map((node) => [node.nodeKey, node]));
  const sessionById = new Map(graph.sessions.map((session) => [session.id, session]));
  const currentSessionId = graph.currentSessionId ?? null;

  const currentChain = new Set<string>();
  for (let id = currentSessionId; id !== null && !currentChain.has(id);) {
    currentChain.add(id);
    id = sessionById.get(id)?.parentId ?? null;
  }

  const children = new Map<string, string[]>();
  const parentOf = new Map<string, string>();
  const addChild = (parent: string, child: string): void => {
    if (parent === child) return;
    const siblings = children.get(parent);
    if (siblings === undefined) children.set(parent, [child]);
    else if (!siblings.includes(child)) siblings.push(child);
    if (!parentOf.has(child)) parentOf.set(child, parent);
  };
  // 跨会话边以主进程给的 `graph.edges` 为准：三级分叉 S1 → S2 → S3 里，S3 的锚点可能画在 S1
  // （S2 已经把它当共享前缀去重掉了），只看直接父会话会接到一个不存在的 nodeKey 上，曲线和 lane 都会断。
  // 旧数据没有边时退回「直接父会话 + crossSessionFrom」。
  const crossParentOf = new Map<string, { sessionId: string; nodeKey: string; entryId: string }>();
  for (const edge of graph.edges) {
    if (!edge.crossSession) continue;
    const source = byKey.get(edge.source);
    const target = byKey.get(edge.target);
    if (source === undefined || target === undefined || crossParentOf.has(target.nodeKey)) continue;
    crossParentOf.set(target.nodeKey, {
      sessionId: source.sessionId,
      nodeKey: source.nodeKey,
      entryId: source.entryId,
    });
  }
  for (const node of items) {
    if (node.crossSessionFrom === null || crossParentOf.has(node.nodeKey)) continue;
    const parentSessionId = sessionById.get(node.sessionId)?.parentId ?? null;
    if (parentSessionId !== null) {
      crossParentOf.set(node.nodeKey, {
        sessionId: parentSessionId,
        nodeKey: `${parentSessionId}:${node.crossSessionFrom}`,
        entryId: node.crossSessionFrom,
      });
    }
  }
  for (const node of items) {
    if (node.parentEntryId !== null) addChild(`${node.sessionId}:${node.parentEntryId}`, node.nodeKey);
  }
  for (const [child, cross] of crossParentOf) addChild(cross.nodeKey, child);

  // 活跃链路取所有 session 当前叶子路径的并集，并做祖先闭包：
  // 只要某个节点在任意活跃链路上，它通往根的所有前缀都必须是实线。
  const activeNodes = new Set<string>();
  for (const node of items) if (node.onCurrentBranch) activeNodes.add(node.nodeKey);
  for (const node of items) {
    if (!activeNodes.has(node.nodeKey)) continue;
    let parent = parentOf.get(node.nodeKey);
    while (parent !== undefined && !activeNodes.has(parent)) {
      activeNodes.add(parent);
      parent = parentOf.get(parent);
    }
  }
  // 会话文件末尾可能是 model_change / session_exit 等元数据；旧版本或解析不到叶子时，整条会话会没有 active 节点。
  // 图里的会话都是未归档、仍可打开的会话，这时退到最后一个节点所在的路径，避免整条曲线被误画成虚线。
  const sessionOf = new Map(items.map((node) => [node.nodeKey, node.sessionId] as const));
  const sessionsWithActive = new Set<string>();
  for (const key of activeNodes) {
    const sessionId = sessionOf.get(key);
    if (sessionId !== undefined) sessionsWithActive.add(sessionId);
  }
  for (const session of graph.sessions) {
    if (sessionsWithActive.has(session.id)) continue;
    // 明确回溯到第一条消息之前：整条会话都不在当前分支上，不要把末尾节点兜底点亮。
    if (session.rewoundToRoot === true) continue;
    const last = items.findLast((node) => node.sessionId === session.id);
    if (last === undefined) continue;
    let key: string | undefined = last.nodeKey;
    while (key !== undefined && !activeNodes.has(key)) {
      activeNodes.add(key);
      key = parentOf.get(key);
    }
  }

  // 收起：分叉点的全部子孙不画；记下每个分叉点藏了几个（只数它自己藏出来的节点）。
  const hidden = new Set<string>();
  const hiddenBy = new Map<string, number>();
  for (const node of items) {
    if (!collapsed.has(node.nodeKey)) continue;
    const direct = children.get(node.nodeKey) ?? [];
    if (direct.length < 2) continue;
    const stack = [...direct];
    let count = 0;
    while (stack.length > 0) {
      const key = stack.pop() as string;
      if (hidden.has(key)) continue;
      hidden.add(key);
      count += 1;
      stack.push(...(children.get(key) ?? []));
    }
    hiddenBy.set(node.nodeKey, count);
  }

  // 主续线 = 最早创建的同会话孩子（同时间按图里的节点顺序）：水平骨干永远是先发出的那条原始主线，
  // 之后回溯长出来的分支从分叉点向下分叉，不会把最早发出的骨干折下去。跨会话孩子永远另起一条曲线。
  const orderOf = new Map(items.map((node, index) => [node.nodeKey, index] as const));
  const earliestOf = (keys: readonly string[]): string | undefined => {
    let best: string | undefined;
    for (const key of keys) {
      if (best === undefined) {
        best = key;
        continue;
      }
      const left = byKey.get(key)?.timestamp ?? null;
      const right = byKey.get(best)?.timestamp ?? null;
      if (left === right) {
        if ((orderOf.get(key) ?? 0) < (orderOf.get(best) ?? 0)) best = key;
      } else if (left === null) {
        continue;
      } else if (right === null || left < right) {
        best = key;
      }
    }
    return best;
  };
  const continuation = new Map<string, string | undefined>();
  for (const [parent, ids] of children) {
    const sameSession = ids.filter((key) => !hidden.has(key) && byKey.get(key)?.crossSessionFrom === null);
    continuation.set(parent, earliestOf(sameSession));
  }

  // 兄弟分支按确定性规则排序：最早的主续线 → 其余同会话分支 → 跨会话分叉 → 时间戳 → nodeKey。
  // 不依赖会话文件里节点的先后（旧文件、跨会话拼进来时顺序不稳定），同一张图每次打开都长得一样。
  for (const [parent, ids] of children) {
    const main = continuation.get(parent);
    const rankOf = (key: string): number => {
      if (key === main) return 0;
      return byKey.get(key)?.crossSessionFrom != null ? 2 : 1;
    };
    ids.sort((a, b) => {
      const rank = rankOf(a) - rankOf(b);
      if (rank !== 0) return rank;
      const left = byKey.get(a)?.timestamp ?? null;
      const right = byKey.get(b)?.timestamp ?? null;
      if (left !== right) {
        if (left === null) return 1;
        if (right === null) return -1;
        return left - right;
      }
      return a < b ? -1 : a > b ? 1 : 0;
    });
  }

  // lane：主孩子接父节点的 lane，其余孩子的**整棵子树**各占一段连续的 lane 区间。
  // 这样一条分支的子孙不会被别的分支插在中间（不同会话的颜色不会互相穿插），独立根树也按连通分量紧凑堆叠。
  const lanes = new Map<string, number>();
  const lanesNeededCache = new Map<string, number>();
  const lanesNeeded = (key: string, seen: ReadonlySet<string> = new Set()): number => {
    const cached = lanesNeededCache.get(key);
    if (cached !== undefined) return cached;
    if (seen.has(key)) return 1;
    const next = new Set(seen);
    next.add(key);
    const ids = (children.get(key) ?? []).filter((child) => !hidden.has(child));
    const main = continuation.get(key);
    let total = main === undefined ? 1 : lanesNeeded(main, next);
    for (const child of ids) if (child !== main) total += lanesNeeded(child, next);
    lanesNeededCache.set(key, total);
    return total;
  };
  const assignLanes = (key: string, base: number, seen: ReadonlySet<string> = new Set()): void => {
    if (lanes.has(key) || seen.has(key)) return;
    const next = new Set(seen);
    next.add(key);
    lanes.set(key, base);
    const ids = (children.get(key) ?? []).filter((child) => !hidden.has(child));
    const main = continuation.get(key);
    let cursor = base + (main === undefined ? 1 : lanesNeeded(main, next));
    for (const child of ids) {
      if (child === main) continue;
      assignLanes(child, cursor, next);
      cursor += lanesNeeded(child, next);
    }
    if (main !== undefined) assignLanes(main, base, next);
  };

  const visibleItems = items.filter((node) => !hidden.has(node.nodeKey));
  const roots = visibleItems.filter((node) => !parentOf.has(node.nodeKey));
  const orderedRoots = [
    ...roots.filter((node) => currentChain.has(node.sessionId)),
    ...roots.filter((node) => !currentChain.has(node.sessionId)),
  ];
  let nextLane = 0;
  let placed = false;
  // 独立根树 = 一个连通分量：分量之间留 1 个 lane 的紧凑间隙（不额外摊开，但也不贴在一起）。
  for (const node of orderedRoots) {
    if (placed) nextLane += 1;
    assignLanes(node.nodeKey, nextLane);
    nextLane += lanesNeeded(node.nodeKey);
    placed = true;
  }
  for (const node of visibleItems) {
    if (lanes.has(node.nodeKey)) continue;
    if (placed) nextLane += 1;
    assignLanes(node.nodeKey, nextLane);
    nextLane += lanesNeeded(node.nodeKey);
    placed = true;
  }

  // 轮次只看 User Input：AI Output 和它前面的用户消息共用一个 turn 编号。
  // 跨会话分叉的子会话从父会话分叉点的轮次接着数，它第一条新提问不会又回到 Turn 1。
  const sessionItems = new Map<string, ProjectChatGraphNode[]>();
  for (const node of items) {
    const list = sessionItems.get(node.sessionId);
    if (list === undefined) sessionItems.set(node.sessionId, [node]);
    else list.push(node);
  }
  const crossAnchorOf = new Map<string, { sessionId: string; nodeKey: string; entryId: string }>();
  for (const node of items) {
    if (crossAnchorOf.has(node.sessionId)) continue;
    const cross = crossParentOf.get(node.nodeKey);
    if (cross !== undefined) crossAnchorOf.set(node.sessionId, cross);
  }
  const turnOf = new Map<string, number>();
  const turnBase = new Map<string, number>();
  const computedSessions = new Set<string>();
  const computeSession = (sessionId: string): void => {
    if (computedSessions.has(sessionId)) return;
    // 先标记：会话头互相指认的坏数据不该把递归挂死。
    computedSessions.add(sessionId);
    const base = baseOf(sessionId);
    const anchor = crossAnchorOf.get(sessionId);
    let turn = base;
    for (const node of sessionItems.get(sessionId) ?? []) {
      // 刚 fork 还没发消息时画的那个锚点和父会话是同一条消息（同一个 entryId）：轮次照抄父会话，不再 +1。
      const placeholder = anchor !== undefined && anchor.entryId === node.entryId;
      if (!placeholder && node.kind === "user") turn += 1;
      turnOf.set(node.nodeKey, placeholder ? base : node.kind === "user" ? turn : Math.max(1, turn));
    }
  };
  function baseOf(sessionId: string): number {
    const cached = turnBase.get(sessionId);
    if (cached !== undefined) return cached;
    turnBase.set(sessionId, 0);
    const anchor = crossAnchorOf.get(sessionId);
    if (anchor === undefined) return 0;
    computeSession(anchor.sessionId);
    const base = turnOf.get(anchor.nodeKey) ?? 0;
    turnBase.set(sessionId, base);
    return base;
  }
  for (const sessionId of sessionItems.keys()) computeSession(sessionId);

  const drawn = new Map<string, ProjectChatGraphLayoutNode>();
  for (const node of visibleItems) {
    drawn.set(node.nodeKey, {
      nodeKey: node.nodeKey,
      sessionId: node.sessionId,
      taskId: node.taskId,
      entryId: node.entryId,
      kind: node.kind,
      ...(node.summarySource === undefined ? {} : { summarySource: node.summarySource }),
      ...(node.compactionMethod === undefined ? {} : { compactionMethod: node.compactionMethod }),
      ...(node.tokensBefore === undefined ? {} : { tokensBefore: node.tokensBefore }),
      ...(node.tokensAfter === undefined ? {} : { tokensAfter: node.tokensAfter }),
      timestamp: node.timestamp,
      turn: turnOf.get(node.nodeKey) ?? 0,
      turnIndex: 0,
      summary: sessionBranchSummary(node.text),
      text: node.text,
      ...(node.fullText === undefined ? {} : { fullText: node.fullText }),
      ...(node.firstEntryId === undefined ? {} : { firstEntryId: node.firstEntryId }),
      ...(node.lastEntryId === undefined ? {} : { lastEntryId: node.lastEntryId }),
      label: node.label,
      status: node.lastTurn,
      current: node.current,
      hasReply: node.hasReply,
      onCurrentBranch: node.onCurrentBranch,
      branches: (children.get(node.nodeKey) ?? []).length,
      collapsed: hiddenBy.has(node.nodeKey),
      hidden: hiddenBy.get(node.nodeKey) ?? 0,
      crossSession: node.crossSessionFrom !== null,
      lane: lanes.get(node.nodeKey) ?? 0,
      curveId: "",
      x: 0,
      y: 0,
    });
  }

  // 曲线起点：根、跨会话子会话、以及不是父节点主孩子的同会话分叉。
  const startCache = new Map<string, string>();
  const curveStartOf = (key: string): string => {
    const cached = startCache.get(key);
    if (cached !== undefined) return cached;
    const node = byKey.get(key);
    const parentKey = parentOf.get(key);
    let start = key;
    if (
      node !== undefined &&
      parentKey !== undefined &&
      !hidden.has(parentKey) &&
      node.crossSessionFrom === null &&
      continuation.get(parentKey) === key
    ) {
      start = curveStartOf(parentKey);
    }
    startCache.set(key, start);
    return start;
  };

  const chainByStart = new Map<string, string[]>();
  const starts = visibleItems.filter((node) => curveStartOf(node.nodeKey) === node.nodeKey).map((node) => node.nodeKey);
  for (const start of starts) {
    const chain: string[] = [];
    const seen = new Set<string>();
    let key: string | undefined = start;
    while (key !== undefined && !seen.has(key) && !hidden.has(key)) {
      seen.add(key);
      chain.push(key);
      const next = continuation.get(key);
      key = next !== undefined && !hidden.has(next) ? next : undefined;
    }
    chainByStart.set(start, chain);
  }

  const curveByStart = new Map<string, ProjectChatGraphCurve>();
  const buildCurve = (startKey: string): ProjectChatGraphCurve => {
    const existing = curveByStart.get(startKey);
    if (existing !== undefined) return existing;
    const nodeKeys = chainByStart.get(startKey) ?? [startKey];
    const first = drawn.get(startKey);
    const last = drawn.get(nodeKeys.at(-1) ?? startKey);
    if (first === undefined || last === undefined) throw new Error(`missing layout node ${startKey}`);
    const adjustment = adjustments[startKey] ?? {};
    const parentKey = parentOf.get(startKey);
    let parentCurve: ProjectChatGraphCurve | null = null;
    let p0: ProjectChatGraphPoint;
    if (parentKey !== undefined && !hidden.has(parentKey) && byKey.has(parentKey)) {
      parentCurve = buildCurve(curveStartOf(parentKey));
      const anchor = parentCurve.ticks.find((tick) => tick.nodeKey === parentKey);
      p0 = anchor?.point ?? { x: projectGraphPad, y: projectGraphPad + first.lane * projectGraphLaneHeight };
    } else {
      p0 = {
        x: Math.max(projectGraphPad, projectGraphPad + (adjustment.startDx ?? 0)),
        y: Math.max(projectGraphPad, projectGraphPad + first.lane * projectGraphLaneHeight + (adjustment.startDy ?? 0)),
      };
    }
    // 终点高度：只允许在所属 lane 内小幅上下调（超过半个 lane 就会压到相邻轨道上）。
    const laneY = projectGraphPad + last.lane * projectGraphLaneHeight;
    const laneSlack = projectGraphLaneHeight * 0.45;
    const endY = Math.max(projectGraphPad, laneY + Math.min(laneSlack, Math.max(-laneSlack, adjustment.endDy ?? 0)));
    // 垂直落差会吃掉一段水平长度：60° 斜线的水平投影 + 倒角 + 两端留白。
    // 跨度必须同时容得下这段落差、所有刻度（至少 minTickGap 间距）和标题，否则刻度会挤在一起、标题宽度算成 0 而消失。
    const drop = Math.abs(endY - p0.y);
    const dropSpan =
      drop / Math.tan(projectGraphFilletAngle) +
      projectGraphFilletBaseRadius * Math.tan(projectGraphFilletAngle / 2) +
      2 * projectGraphCurveEdgePad;
    const tickSpan = 2 * projectGraphCurveEdgePad + Math.max(0, nodeKeys.length - 1) * projectGraphMinTickGap;
    const span = Math.max(
      // 文档下界 120：再短就放不下刻度与标题（拖拽另有 projectGraphMinCurveLength 的保底）。
      projectGraphMinAutoSpan,
      projectGraphCurveWidth(nodeKeys.length) + (adjustment.endDx ?? 0),
      dropSpan + 60,
      Math.min(960, tickSpan),
    );
    const p1 = { x: p0.x + span, y: endY };
    const geometry = buildProjectGraphCurveGeometry(p0, p1);
    const isChild = parentCurve !== null;
    // 刻度只在倒角切点之后的水平段上；左右留白相同，避免弯头内侧显得比末端空。
    const usableStart = geometry.tangentX + projectGraphCurveEdgePad;
    const usableEnd = p1.x - projectGraphCurveEdgePad;
    const usable = Math.max(1, usableEnd - usableStart);
    const curveSpan = Math.max(1, p1.x - p0.x);
    const ticks: ProjectChatGraphCurveTick[] = nodeKeys.map((nodeKey, index) => {
      const x =
        nodeKeys.length === 1 ? usableStart + usable / 2 : usableStart + (index / (nodeKeys.length - 1)) * usable;
      return {
        nodeKey,
        point: { x, y: p1.y },
        tangent: { x: 1, y: 0 },
        normal: { x: 0, y: 1 },
        u: (x - p0.x) / curveSpan,
      };
    });

    const titleAbove = p0.y < p1.y;
    // 旧主进程结果可能还没有标题；退到首条用户消息，也比露出 session id 的前 8 位哈希更像标题。
    const titleFull = projectGraphSessionTitle(
      sessionById.get(first.sessionId)?.title,
      first.text.trim() || first.sessionId.slice(0, 8),
    );
    // 标题从倒角切点（根曲线为左端点圆点）之后开始，最右不越过终点圆点。
    const titleStartX =
      geometry.tangentX +
      (isChild ? projectGraphTitlePaddingLeft : projectGraphEndpointRadius + projectGraphTitlePaddingLeft);
    const titleMaxWidth = Math.max(0, p1.x - projectGraphEndpointRadius - projectGraphTitlePaddingRight - titleStartX);
    const titleWidth = Math.min(titleMaxWidth, estimateTitleWidth(titleFull));
    const titleY = p1.y + (titleAbove ? -18 : 18);
    const curve: ProjectChatGraphCurve = {
      id: startKey,
      sessionId: first.sessionId,
      lane: first.lane,
      colorHue: projectGraphSessionHue(first.sessionId),
      active: nodeKeys.some((key) => activeNodes.has(key)),
      startNodeKey: startKey,
      nodeKeys,
      parentCurveId: parentCurve?.id ?? null,
      anchorNodeKey: parentKey ?? null,
      crossSession: first.crossSession,
      p0,
      p1,
      arcStart: geometry.arcStart,
      arcRadius: geometry.arcRadius,
      tangentX: geometry.tangentX,
      length: geometry.length,
      samples: geometry.samples,
      title: titleFull,
      titleFull,
      titleStartX,
      titleY,
      titleMaxWidth,
      titleAbove,
      titleHidden: false,
      titleWidth,
      ticks,
      segments: [],
    };
    curve.segments = buildCurveSegments(curve, ticks, activeNodes);
    for (const [index, tick] of ticks.entries()) {
      const node = drawn.get(tick.nodeKey);
      if (node === undefined) continue;
      node.curveId = curve.id;
      node.turnIndex = index + 1;
      node.x = tick.point.x;
      node.y = tick.point.y;
    }
    curveByStart.set(startKey, curve);
    return curve;
  };

  for (const start of starts) buildCurve(start);
  const startOrder = new Map(starts.map((key, index) => [key, index]));
  const curves = [...curveByStart.values()].sort((a, b) => (startOrder.get(a.id) ?? 0) - (startOrder.get(b.id) ?? 0));

  // 同区域标题防重叠：先排激活分支，再排根/长子；撞了先翻到曲线另一侧，两侧都撞才隐藏。
  // 同一 session 的多条分支只保留一个会话标题，避免重复标题被误认为多个 session。
  const titleOwners = sessionTitleCurveOwners(curves, drawn);
  for (const curve of curves) {
    if (titleOwners.get(curve.sessionId) !== curve.id) curve.titleHidden = true;
  }
  const titleBoxes: { left: number; right: number; top: number; bottom: number }[] = [];
  const titleOrder = [...curves].sort(
    (a, b) => Number(b.active) - Number(a.active) || (startOrder.get(a.id) ?? 0) - (startOrder.get(b.id) ?? 0),
  );
  const titleBox = (curve: ProjectChatGraphCurve, above: boolean) => {
    const left = curve.titleStartX;
    const right = Math.min(left + curve.titleWidth, curve.p1.x - projectGraphEndpointRadius);
    const top = above ? curve.p1.y - 30 : curve.p1.y + 16;
    return { left, right, top, bottom: top + 15 };
  };
  const titleCollides = (box: { left: number; right: number; top: number; bottom: number }) =>
    titleBoxes.some(
      (other) => box.left < other.right && box.right > other.left && box.top < other.bottom && box.bottom > other.top,
    );
  for (const curve of titleOrder) {
    if (curve.titleHidden || curve.titleWidth <= 0 || curve.titleMaxWidth <= 0) continue;
    const primary = titleBox(curve, curve.titleAbove);
    if (!titleCollides(primary)) {
      titleBoxes.push(primary);
      continue;
    }
    const flipped = titleBox(curve, !curve.titleAbove);
    if (!titleCollides(flipped)) {
      curve.titleAbove = !curve.titleAbove;
      curve.titleY = curve.p1.y + (curve.titleAbove ? -18 : 18);
      titleBoxes.push(flipped);
      continue;
    }
    curve.titleHidden = true;
  }

  let minX = Number.POSITIVE_INFINITY;
  let maxX = Number.NEGATIVE_INFINITY;
  let minY = Number.POSITIVE_INFINITY;
  let maxY = Number.NEGATIVE_INFINITY;
  for (const curve of curves) {
    minX = Math.min(minX, curve.p0.x, curve.p1.x, curve.titleStartX);
    maxX = Math.max(maxX, curve.p0.x, curve.p1.x, curve.titleStartX + curve.titleWidth);
    minY = Math.min(minY, curve.p0.y, curve.p1.y, curve.titleY - 14);
    maxY = Math.max(maxY, curve.p0.y, curve.p1.y, curve.titleY + 14);
  }
  const hasCurves = curves.length > 0 && Number.isFinite(minX);
  const width = hasCurves ? Math.max(projectGraphPad * 2, maxX - Math.min(0, minX) + projectGraphPad) : 0;
  const height = hasCurves ? Math.max(projectGraphPad * 2, maxY - Math.min(0, minY) + projectGraphPad) : 0;

  return {
    nodes: [...drawn.values()],
    curves,
    width,
    height,
    visible: visibleItems.length,
    total: graph.nodes.length,
  };
}
