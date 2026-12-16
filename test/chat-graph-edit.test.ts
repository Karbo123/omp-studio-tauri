import { describe, expect, it } from "vitest";
import type { ProjectChatGraphNode, ProjectChatGraphView } from "../src/shared/ipc.ts";
import {
  filterProjectGraphHiddenNodes,
  layoutProjectChatGraph,
  projectGraphCurveIntersectsRect,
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
});
