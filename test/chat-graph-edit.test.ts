import { describe, expect, it } from "vitest";
import type { ProjectChatGraphNode, ProjectChatGraphView } from "../src/shared/ipc.ts";
import {
  deletableGraphSessionIds,
  filterProjectGraphHiddenNodes,
  layoutProjectChatGraph,
  projectGraphCurveIntersectsRect,
  projectGraphNearestTickOnCurve,
  projectGraphSessionSelectionCoverage,
  projectGraphSummaryReveal,
} from "../src/shared/project-chat-graph-layout.ts";

function node(
  sessionId: string,
  entryId: string,
  kind: ProjectChatGraphNode["kind"],
  parentEntryId: string | null,
  extra: Partial<ProjectChatGraphNode> = {},
): ProjectChatGraphNode {
  return {
    nodeKey: `${sessionId}:${entryId}`,
    sessionId,
    taskId: null,
    entryId,
    kind,
    timestamp: 1,
    text: entryId,
    label: null,
    parentEntryId,
    crossSessionFrom: null,
    onCurrentBranch: true,
    current: false,
    hasReply: false,
    lastTurn: null,
    ...extra,
  };
}

function session(
  id: string,
  parentId: string | null,
  extra: Partial<ProjectChatGraphView["sessions"][number]> = {},
): ProjectChatGraphView["sessions"][number] {
  return {
    id,
    taskId: null,
    title: id,
    file: `${id}.jsonl`,
    cwd: "C:/work/project",
    modifiedAt: 1,
    startedAt: 1,
    parentId,
    lastTurn: null,
    ...extra,
  };
}

function graph(): ProjectChatGraphView {
  return {
    cwd: "C:/work/project",
    sessions: [session("s1", null), session("s2", "s1", { title: "child" })],
    nodes: [
      node("s1", "u1", "user", null),
      node("s1", "a1", "assistant", "u1"),
      node("s1", "u2", "user", "a1"),
      node("s1", "a2", "assistant", "u2"),
      node("s1", "b1", "user", "a1"),
      node("s1", "b2", "assistant", "b1"),
      node("s2", "c1", "user", null, { crossSessionFrom: "a1" }),
    ],
    edges: [
      { source: "s1:u1", target: "s1:a1", crossSession: false },
      { source: "s1:a1", target: "s1:u2", crossSession: false },
      { source: "s1:u2", target: "s1:a2", crossSession: false },
      { source: "s1:a1", target: "s1:b1", crossSession: false },
      { source: "s1:b1", target: "s1:b2", crossSession: false },
      { source: "s1:a1", target: "s2:c1", crossSession: true },
    ],
    skippedSessions: 0,
    currentSessionId: "s2",
  };
}

describe("Chat Graph canvas edits", () => {
  it("removes hidden lines and leaves descendants as isolated roots", () => {
    const hidden = filterProjectGraphHiddenNodes(graph(), new Set(["s1:a1"]));
    expect(hidden.nodes.some((item) => item.nodeKey === "s1:a1")).toBe(false);
    expect(hidden.edges.some((edge) => edge.source === "s1:a1" || edge.target === "s1:a1")).toBe(false);
    // 被移除父节点的后续轮次不再指向不存在的节点，而是新的根 / 孤立线。
    const u2 = hidden.nodes.find((item) => item.nodeKey === "s1:u2");
    expect(u2?.parentEntryId).toBeNull();
    const b1 = hidden.nodes.find((item) => item.nodeKey === "s1:b1");
    expect(b1?.parentEntryId).toBeNull();
    const c1 = hidden.nodes.find((item) => item.nodeKey === "s2:c1");
    expect(c1?.crossSessionFrom).toBeNull();
    const keptKeys = new Set(hidden.nodes.map((item) => item.nodeKey));
    expect(hidden.edges.every((edge) => keptKeys.has(edge.source) && keptKeys.has(edge.target))).toBe(true);
    expect(hidden.edges).toContainEqual({ source: "s1:u2", target: "s1:a2", crossSession: false });
    const layout = layoutProjectChatGraph(hidden);
    const rootCurveIds = layout.curves.map((curve) => curve.startNodeKey).sort();
    expect(rootCurveIds).toContain("s1:u2");
    expect(rootCurveIds).toContain("s1:b1");
    expect(rootCurveIds).toContain("s2:c1");
    expect(layout.curves.some((curve) => curve.nodeKeys.includes("s1:a1"))).toBe(false);
  });

  it("drops sessions whose nodes are all hidden", () => {
    const hidden = filterProjectGraphHiddenNodes(graph(), new Set(["s2:c1"]));
    expect(hidden.sessions.map((item) => item.id)).toEqual(["s1"]);
    expect(hidden.nodes.some((item) => item.sessionId === "s2")).toBe(false);
    expect(hidden.edges.some((edge) => edge.crossSession)).toBe(false);
  });

  it("selects a line when the marquee only crosses part of it", () => {
    const view = { ...graph(), sessions: [session("s1", null)], edges: [], nodes: graph().nodes.filter((n) => n.sessionId === "s1") };
    const layout = layoutProjectChatGraph(view);
    const curve = layout.curves[0]!;
    expect(
      projectGraphCurveIntersectsRect(curve, {
        left: curve.p0.x - 10,
        top: curve.p0.y - 1,
        right: curve.p0.x + 5,
        bottom: curve.p0.y + 1,
      }),
    ).toBe(true);
    expect(
      projectGraphCurveIntersectsRect(curve, {
        left: curve.p0.x + 5,
        top: curve.p0.y + 40,
        right: curve.p0.x + 40,
        bottom: curve.p0.y + 60,
      }),
    ).toBe(false);
  });

  it("keeps summary metadata on layout nodes", () => {
    const summaryGraph: ProjectChatGraphView = {
      cwd: "C:/work/project",
      sessions: [session("s1", null, { title: "compressed" })],
      nodes: [
        node("s1", "comp", "summary", null, {
          summarySource: "compaction",
          compactionMethod: "snapcompact",
          tokensBefore: 48000,
          tokensAfter: 6100,
          text: "Summary text",
          fullText: "Summary text full",
          current: true,
        }),
      ],
      edges: [],
      skippedSessions: 0,
    };
    const layout = layoutProjectChatGraph(summaryGraph);
    expect(layout.curves).toHaveLength(1);
    const layoutNode = layout.nodes[0]!;
    expect(layoutNode.kind).toBe("summary");
    expect(layoutNode.summarySource).toBe("compaction");
    expect(layoutNode.compactionMethod).toBe("snapcompact");
    expect(layoutNode.tokensBefore).toBe(48000);
    expect(layoutNode.tokensAfter).toBe(6100);
    expect(layout.curves[0]!.ticks.map((tick) => tick.nodeKey)).toEqual(["s1:comp"]);
  });

  it("finds a hover tick anywhere along a sparse merged/compressed curve", () => {
    const sparseGraph: ProjectChatGraphView = {
      cwd: "C:/work/project",
      sessions: [session("s1", null, { title: "merged" })],
      nodes: [
        node("s1", "comp", "summary", null, { summarySource: "compaction", current: true }),
        node("s1", "a1", "assistant", "comp"),
        node("s1", "u1", "user", "a1"),
        node("s1", "u2", "user", "u1"),
      ],
      edges: [
        { source: "s1:comp", target: "s1:a1", crossSession: false },
        { source: "s1:a1", target: "s1:u1", crossSession: false },
        { source: "s1:u1", target: "s1:u2", crossSession: false },
      ],
      skippedSessions: 0,
    };
    const curve = layoutProjectChatGraph(sparseGraph).curves[0]!;
    expect(curve.ticks).toHaveLength(4);
    const first = curve.ticks[0]!.point;
    const second = curve.ticks[1]!.point;
    const midpoint = { x: (first.x + second.x) / 2, y: first.y };
    // 模拟 zoom=4 时的 24px 吸附半径（图坐标 6）：中点在两条刻度之间，离任一刻度都超过 6。
    expect(Math.hypot(midpoint.x - first.x, midpoint.y - first.y)).toBeGreaterThan(6);
    expect(projectGraphNearestTickOnCurve(curve, midpoint, 6)).toBe(curve.ticks[0]!.nodeKey);
    expect(projectGraphNearestTickOnCurve(curve, { x: midpoint.x, y: midpoint.y + 20 }, 6)).toBeNull();
  });

  it("shows the session title only once across branches of one session", () => {
    const branched: ProjectChatGraphView = {
      cwd: "C:/work/project",
      sessions: [session("s1", null, { title: "one session" })],
      nodes: [
        node("s1", "u1", "user", null, { onCurrentBranch: true }),
        node("s1", "a1", "assistant", "u1", { onCurrentBranch: true }),
        node("s1", "b1", "user", "a1", { onCurrentBranch: false }),
        node("s1", "a2", "assistant", "a1", { onCurrentBranch: true }),
        node("s1", "u2", "user", "a2", { onCurrentBranch: true, current: true }),
      ],
      edges: [
        { source: "s1:u1", target: "s1:a1", crossSession: false },
        { source: "s1:a1", target: "s1:b1", crossSession: false },
        { source: "s1:a1", target: "s1:a2", crossSession: false },
        { source: "s1:a2", target: "s1:u2", crossSession: false },
      ],
      skippedSessions: 0,
    };
    const layout = layoutProjectChatGraph(branched);
    const curves = layout.curves.filter((curve) => curve.sessionId === "s1");
    expect(curves.length).toBeGreaterThan(1);
    const titled = curves.filter((curve) => !curve.titleHidden);
    expect(titled).toHaveLength(1);
    const currentCurve = curves.find((curve) => curve.nodeKeys.includes("s1:u2"));
    expect(currentCurve).toBeDefined();
    expect(titled[0]!.id).toBe(currentCurve!.id);
  });

  it("fades summary pills out proportionally when the curve is too small", () => {
    const pill = 44;
    expect(projectGraphSummaryReveal(pill * 1.5, pill)).toBe(0);
    expect(projectGraphSummaryReveal(pill * 2.39, pill)).toBe(0);
    const mid = projectGraphSummaryReveal(pill * 3, pill);
    expect(mid).toBeGreaterThan(0);
    expect(mid).toBeLessThan(1);
    expect(projectGraphSummaryReveal(pill * 3.6, pill)).toBe(1);
    expect(projectGraphSummaryReveal(pill * 10, pill)).toBe(1);
    expect(projectGraphSummaryReveal(Number.NaN, pill)).toBe(0);
    expect(projectGraphSummaryReveal(200, 0)).toBe(0);
  });

  it("never treats selecting dashed branches as permission to delete their shared session file", () => {
    const view = branchedSessionGraph();
    const layout = layoutProjectChatGraph(view);
    expect(layout.curves).toHaveLength(5);
    const main = layout.curves.find((curve) => curve.id === "s1:u0")!;
    const dashed = layout.curves.filter((curve) => curve.id !== main.id);
    expect(dashed).toHaveLength(4);
    expect(dashed.every((curve) => !curve.active)).toBe(true);
    expect(dashed.every((curve) => curve.sessionId === main.sessionId)).toBe(true);

    // 用户事故场景：只选 4 条孤立虚线，未选实线 → 会话文件绝不能被删除。
    expect(projectGraphSessionSelectionCoverage(view, dashed)).toEqual({
      completeSessionIds: [],
      partialSessionIds: ["s1"],
    });
    expect(deletableGraphSessionIds(view, dashed)).toEqual([]);

    // 只有把该会话的全部线条都选中，才允许显式选择彻底删除会话文件。
    expect(projectGraphSessionSelectionCoverage(view, layout.curves)).toEqual({
      completeSessionIds: ["s1"],
      partialSessionIds: [],
    });
    expect(deletableGraphSessionIds(view, layout.curves)).toEqual(["s1"]);
  });

  it("treats collapsed branches as unselected even when the visible curve keeps the same id", () => {
    const view = branchedSessionGraph();
    const collapsed = layoutProjectChatGraph(view, new Set(["s1:a0"]));
    expect(collapsed.curves.map((curve) => curve.id)).toEqual(["s1:u0"]);
    expect(collapsed.curves[0]!.nodeKeys).not.toContain("s1:m2");
    expect(deletableGraphSessionIds(view, collapsed.curves)).toEqual([]);
  });

  it("treats previously hidden canvas lines as unselected", () => {
    const view = branchedSessionGraph();
    const visible = filterProjectGraphHiddenNodes(view, new Set(["s1:m2"]));
    const visibleLayout = layoutProjectChatGraph(visible);
    expect(visibleLayout.curves.length).toBeGreaterThan(0);
    expect(projectGraphSessionSelectionCoverage(view, visibleLayout.curves)).toEqual({
      completeSessionIds: [],
      partialSessionIds: ["s1"],
    });
    expect(deletableGraphSessionIds(view, visibleLayout.curves)).toEqual([]);
  });

  it("blocks file deletion when a stale full selection misses a branch added after the graph was loaded", () => {
    const view = branchedSessionGraph();
    const layout = layoutProjectChatGraph(view);
    expect(deletableGraphSessionIds(view, layout.curves)).toEqual(["s1"]);
    // 模拟画布打开后同一个会话文件又长出一条未选中的分支（后台任务继续写 / 别的窗口改动）。
    view.nodes.push(
      node("s1", "late", "user", "a0", { timestamp: 30, onCurrentBranch: false }),
      node("s1", "latea", "assistant", "late", { timestamp: 31, onCurrentBranch: false }),
    );
    view.edges.push(
      { source: "s1:a0", target: "s1:late", crossSession: false },
      { source: "s1:late", target: "s1:latea", crossSession: false },
    );
    expect(deletableGraphSessionIds(view, layout.curves)).toEqual([]);
  });

  it("blocks file deletion when a mixed selection contains any partial session", () => {
    const view = branchedSessionGraph();
    view.sessions.push(session("s2", null, { title: "two" }));
    view.nodes.push(node("s2", "u", "user", null), node("s2", "a", "assistant", "u"));
    view.edges.push({ source: "s2:u", target: "s2:a", crossSession: false });
    const s1Curves = layoutProjectChatGraph(view).curves.filter((curve) => curve.sessionId === "s1");
    const selected = [...s1Curves, { sessionId: "s2", nodeKeys: ["s2:u"] }];
    expect(projectGraphSessionSelectionCoverage(view, selected)).toEqual({
      completeSessionIds: ["s1"],
      partialSessionIds: ["s2"],
    });
    // 混合选择里 s1 虽然完整，但 s2 只选中了一部分：整次操作不允许删除任何会话文件。
    expect(deletableGraphSessionIds(view, selected)).toEqual([]);
  });
});

function branchedSessionGraph(): ProjectChatGraphView {
  const nodes: ProjectChatGraphNode[] = [
    node("s1", "u0", "user", null, { timestamp: 1 }),
    node("s1", "a0", "assistant", "u0", { timestamp: 2 }),
    node("s1", "m1", "user", "a0", { timestamp: 3 }),
    node("s1", "m2", "assistant", "m1", { timestamp: 4, current: true }),
  ];
  const edges: ProjectChatGraphView["edges"] = [
    { source: "s1:u0", target: "s1:a0", crossSession: false },
    { source: "s1:a0", target: "s1:m1", crossSession: false },
    { source: "s1:m1", target: "s1:m2", crossSession: false },
  ];
  for (let index = 1; index <= 4; index += 1) {
    const id = `d${index}`;
    nodes.push(
      node("s1", id, "user", "a0", { timestamp: 10 + index, onCurrentBranch: false }),
      node("s1", `${id}a`, "assistant", id, { timestamp: 20 + index, onCurrentBranch: false }),
    );
    edges.push(
      { source: "s1:a0", target: `s1:${id}`, crossSession: false },
      { source: `s1:${id}`, target: `s1:${id}a`, crossSession: false },
    );
  }
  return {
    cwd: "C:/work/project",
    sessions: [session("s1", null)],
    nodes,
    edges,
    skippedSessions: 0,
    currentSessionId: "s1",
  };
}
