// omp 19.8：作业改成 hud 作业行 + 页签弹窗；/btw 便签和运行中插话的旁路回答共用 omp.btw.aside。
import { describe, expect, it } from "vitest";
import { applyMessage, createDocument, liveSurfaces, nodeRole, treeNodes } from "../src/shared/tsp/document.ts";
import {
  agentStatuses,
  deriveTspJobs,
  findJobsOverlayItem,
  mergeTspJobs,
} from "../src/shared/tsp/jobs.ts";
import {
  findBtwNotes,
  isBtwHiddenNode,
  parseBtwEntry,
  type BtwNote,
} from "../src/shared/tsp/btw.ts";
import type { Job } from "../src/shared/ui/jobs.ts";
import { sectionHeadChildId } from "../src/renderer/src/features/tsp/props-util.ts";
import { loadTspFixture, tspDocMessages } from "./tsp-fixtures.ts";

function replayMerged(name: string): Job[][] {
  const doc = createDocument();
  let jobs: Job[] = [];
  let now = 1_000_000;
  const steps: Job[][] = [];
  for (const { message } of tspDocMessages(loadTspFixture(name))) {
    applyMessage(doc, message);
    now += 1000;
    const agents = agentStatuses(doc);
    jobs = mergeTspJobs(jobs, deriveTspJobs(doc, agents, now), agents, now);
    steps.push(jobs);
  }
  return steps;
}

describe("进行中的思考头部（omp 19.8.12，不写 p.head）", () => {
  it("aside-19：第一个子 row 充当头部，sparkle 与 Thinking… + elapsed 同一行", () => {
    const doc = createDocument();
    for (const { message } of tspDocMessages(loadTspFixture("aside-19"))) {
      applyMessage(doc, message);
      for (const surface of liveSurfaces(doc)) {
        const live = [...treeNodes(surface)].find((node) => nodeRole(node) === "omp.thinking.live");
        if (live === undefined) continue;
        expect(live.p.head).toBeUndefined();
        const head = sectionHeadChildId(live, (id) => surface.nodes.get(id));
        expect(head).toBe(live.c[0]);
        expect(surface.nodes.get(head!)?.k).toBe("row");
        expect(live.c.filter((id) => id !== head)).toHaveLength(1);
        return;
      }
    }
    throw new Error("aside-19 has no live thinking node");
  });

  it("旧格式仍按 p.head 找头部", () => {
    const doc = createDocument();
    for (const { message } of tspDocMessages(loadTspFixture("agent-progress"))) {
      applyMessage(doc, message);
      for (const surface of liveSurfaces(doc)) {
        const live = [...treeNodes(surface)].find((node) => nodeRole(node) === "omp.thinking.live");
        if (live === undefined) continue;
        expect(live.p.head).toBeTypeOf("string");
        expect(sectionHeadChildId(live, (id) => surface.nodes.get(id))).toBe(live.p.head);
        return;
      }
    }
    throw new Error("agent-progress has no live thinking node");
  });
});

describe("jobs-19.jsonl（omp 19.8.12）", () => {
  const steps = replayMerged("jobs-19");

  it("弹窗没开过也数得出作业：hud 作业行给出 id、名字", () => {
    const first = steps.find((jobs) => jobs.length === 2)!;
    expect(first.map((job) => [job.type, job.status])).toEqual([
      ["bash", "running"],
      ["bash", "running"],
    ]);
    expect(first.every((job) => /^sh-\d+$/.test(job.id) && job.label !== job.id)).toBe(true);
  });

  it("页签弹窗里按作业 id 找得到 select 的目标：id 是页签条、item 是作业 id", () => {
    const doc = createDocument();
    let target: { sf: string; list: string; item: string } | null = null;
    const id = steps.find((jobs) => jobs.length === 2)![1]!.id;
    for (const { message } of tspDocMessages(loadTspFixture("jobs-19"))) {
      applyMessage(doc, message);
      target ??= findJobsOverlayItem(doc, id);
    }
    expect(target).toMatchObject({ sf: "s:1", item: id });
    expect(target!.list).toMatch(/\/tabs$/);
  });

  it("页签上的取消（close-tab）之后那个作业记成已取消，另一个还在跑", () => {
    expect(steps.at(-1)!.map((job) => job.status).sort()).toEqual(["cancelled", "running"]);
  });
});

function replayNotes(name: string) {
  const doc = createDocument();
  const steps: BtwNote[][] = [];
  for (const { message } of tspDocMessages(loadTspFixture(name))) {
    applyMessage(doc, message);
    steps.push(findBtwNotes(doc));
  }
  return { doc, steps };
}

const asides = (doc: ReturnType<typeof createDocument>) =>
  [...liveSurfaces(doc)].flatMap((surface) =>
    [...treeNodes(surface)]
      .filter((node) => nodeRole(node) === "omp.btw.aside")
      .map((node) => isBtwHiddenNode(node, (id) => surface.nodes.get(id))),
  );

describe("btw-19.8.jsonl / aside-19.jsonl（omp 19.8.12）", () => {
  it("第一个字到之前就认得出问题、状态 running；答完 complete，btw-stop 之后 cancelled", () => {
    const { steps } = replayNotes("btw-19.8");
    const first = steps.find((notes) => notes.length === 1)!;
    expect(first[0]!.turns).toEqual([
      { kind: "question", question: "Reply with exactly: pong", status: "running", answer: "", error: undefined },
    ]);
    expect(steps.at(-1)!.map((note) => note.turns.map((turn) => [turn.question, turn.answer, turn.status]))).toEqual([
      [["Reply with exactly: pong", "pong", "complete"]],
      [["Write 60 numbered sentences about rivers.", "", "cancelled"]],
    ]);
  });

  it("/btw 的便签不画（studio 有自己的面板）；运行中插话的旁路回答照画，也不会混进 /btw 的话题", () => {
    expect(asides(replayNotes("btw-19.8").doc)).toEqual([true, true]);
    const aside = replayNotes("aside-19");
    expect(asides(aside.doc).length).toBeGreaterThanOrEqual(2);
    expect(asides(aside.doc)).not.toContain(true);
    expect(aside.steps.every((notes) => notes.length === 0)).toBe(true);
  });

  it("磁盘记录里的 <inject> 块显示成引用，不露标签", () => {
    const entry = {
      id: "abc",
      question: "q",
      answer: "Sure.\n<inject>\nrun the tests\n</inject>",
      status: "complete",
      createdAt: 1,
      updatedAt: 2,
    };
    expect(parseBtwEntry(JSON.stringify(entry))?.answer).toBe("Sure.\n\n> run the tests");
  });
});
