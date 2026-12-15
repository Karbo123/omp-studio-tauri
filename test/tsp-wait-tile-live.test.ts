// 已结束 wait 卡片里残留 running 磁贴的修正：用 omp 的真实 wait 录制（fixtures/tsp/task.jsonl：11 号 wait 卡片
// 返回时 FixText 还在跑，之后 13 号 wait 卡片才拿到它结束），以及没有后续 wait 卡片、只能靠当前 agent 节点的路径。
import { describe, expect, it } from "vitest";
import { applyMessage, createDocument, nodeRole, spansText, type DocNode } from "../src/shared/tsp/document.ts";
import { reconcileWaitTiles } from "../src/renderer/src/features/tsp/wait-tile-live.ts";
import { loadTspFixture, tspDocMessages } from "./tsp-fixtures.ts";

function node(doc: ReturnType<typeof createDocument>, id: string): DocNode {
  for (const surface of doc.surfaces.values()) {
    const found = surface.nodes.get(id);
    if (found) return found;
  }
  throw new Error(`missing node ${id}`);
}

function waitTitle(doc: ReturnType<typeof createDocument>, id: string): string {
  return spansText(node(doc, id).p["title"]);
}

describe("reconcileWaitTiles", () => {
  it("task.jsonl：旧 wait 卡片用后续 wait 快照把残留 running 磁贴改成完成并更新标题", () => {
    const doc = createDocument();
    for (const { message } of tspDocMessages(loadTspFixture("task"))) applyMessage(doc, message);
    expect(waitTitle(doc, "11")).toBe("waiting on 1 of 2 jobs 1 done");
    expect(node(doc, "11.tiles/3d3z83fdg7sw8").p["tone"]).toBe("accent");

    const changed = reconcileWaitTiles(doc);
    expect(changed.get("s:1")?.size).toBeGreaterThan(0);
    expect(waitTitle(doc, "11")).toBe("2 jobs settled 2 done");
    expect(node(doc, "11").p["tone"]).toBe("success");
    expect(node(doc, "11.tiles/3d3z83fdg7sw8").p["tone"]).toBe("success");
    expect(spansText(node(doc, "11.tiles/3d3z83fdg7sw8/head/0").p["spans"])).toBe("✓");
    expect(node(doc, "11.tiles/3d3z83fdg7sw8/head/clock").p).toEqual({ age: 5386, stopped: 5386, format: "short" });
    // 后面的 wait 卡片本来就正确，不改。
    expect(waitTitle(doc, "13")).toBe("1 job settled 1 done");
    // 幂等：再扫一遍没有可改的东西。
    expect(reconcileWaitTiles(doc).size).toBe(0);
  });

  it("没有后续 wait 快照时按当前 agent 节点的最终状态和用时修正", () => {
    const add = (id: string, parent: string, k: string, p: Record<string, unknown> = {}) =>
      ["add", id, parent, null, { id, k, p }] as const;
    const doc = createDocument();
    applyMessage(doc, { verb: "o", body: { id: "s:1", mode: "inline", title: "omp", role: "omp.session" } });
    applyMessage(doc, {
      verb: "f",
      body: {
        sf: "s:1",
        s: 1,
        ops: [
          add("main", "s:1", "col"),
          add("task", "main", "tool", { role: "omp.tool.task", status: "done" }),
          add("task.Alpha", "task", "agent", { name: "Alpha", status: "done", stats: { took: 382000 } }),
          add("wait", "main", "tool", {
            role: "omp.tool.wait",
            name: "wait",
            status: "done",
            tone: "info",
            title: [
              { t: "waiting on 1 of 2 jobs", s: "toolTitle strong" },
              { t: " 1 done", s: "success" },
            ],
          }),
          add("wait.tiles", "wait", "row", { role: "omp.job.tiles" }),
          add("wait.tiles/done", "wait.tiles", "col", { role: "omp.job.tile", tone: "success" }),
          add("wait.tiles/done/head", "wait.tiles/done", "row", { role: "omp.job.tile.head" }),
          add("wait.tiles/done/head/0", "wait.tiles/done/head", "text", {
            role: "omp.job.tile.dot",
            spans: [{ t: "✓", s: "success" }],
          }),
          add("wait.tiles/done/head/1", "wait.tiles/done/head", "text", {
            role: "omp.job.tile.title",
            spans: [{ t: "Beta" }],
          }),
          add("wait.tiles/done/head/clock", "wait.tiles/done/head", "elapsed", {
            age: 273000,
            stopped: 273000,
            format: "short",
          }),
          add("wait.tiles/stale", "wait.tiles", "col", { role: "omp.job.tile", tone: "accent" }),
          add("wait.tiles/stale/head", "wait.tiles/stale", "row", { role: "omp.job.tile.head" }),
          add("wait.tiles/stale/head/0", "wait.tiles/stale/head", "text", {
            role: "omp.job.tile.dot",
            spans: [{ t: "●", s: "accent" }],
          }),
          add("wait.tiles/stale/head/1", "wait.tiles/stale/head", "text", {
            role: "omp.job.tile.title",
            spans: [{ t: "Alpha" }],
          }),
          add("wait.tiles/stale/head/ring", "wait.tiles/stale/head", "meter", {
            role: "omp.job.tile.ring",
            style: "ring",
            value: 0.6,
            label: "60%",
          }),
          add("wait.tiles/stale/head/clock", "wait.tiles/stale/head", "elapsed", {
            age: 275000,
            stopped: 275000,
            format: "short",
          }),
          add("wait.tiles/stale/note-0", "wait.tiles/stale", "text", {
            role: "omp.job.tile.lead",
            spans: [{ t: "synthesizing review" }],
          }),
        ],
      },
    } as never);

    reconcileWaitTiles(doc);
    expect(waitTitle(doc, "wait")).toBe("2 jobs settled 2 done");
    expect(node(doc, "wait").p["tone"]).toBe("success");
    expect(node(doc, "wait.tiles/stale").p["tone"]).toBe("success");
    expect(spansText(node(doc, "wait.tiles/stale/head/0").p["spans"])).toBe("✓");
    expect(node(doc, "wait.tiles/stale/head/clock").p).toEqual({
      age: 382000,
      stopped: 382000,
      format: "short",
    });
    // 进度环已移除，节点表里也不再留着它。
    expect(node(doc, "wait.tiles/stale/head").c).not.toContain("wait.tiles/stale/head/ring");
    expect(doc.surfaces.get("s:1")?.nodes.has("wait.tiles/stale/head/ring")).toBe(false);
    // 说明文字保留。
    expect(() => node(doc, "wait.tiles/stale/note-0")).not.toThrow();
    expect(nodeRole(node(doc, "wait.tiles/stale/note-0"))).toBe("omp.job.tile.lead");
  });
});
