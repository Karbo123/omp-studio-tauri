// meta.graph 契约：缺声明、agent 未绑定/绑定未知节点、声明了却没人绑定的节点都必须报错；
// 运行期发现的不匹配不能被脚本 try/catch 吞掉，要作为失败退回给模型修改。
import { createHash } from "node:crypto";
import { readFileSync, readdirSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { beforeAll, describe, expect, it } from "vitest";
// @ts-expect-error bundled plugin JS has no declaration file
import { installHostRuntime } from "../src-tauri/resources/omp-dynamic-workflows/src/omp-host.js";
// @ts-expect-error bundled plugin JS has no declaration file
import { parseWorkflowScript, runWorkflow } from "../src-tauri/resources/omp-dynamic-workflows/src/workflow.js";
// @ts-expect-error bundled plugin JS has no declaration file
import { generateAdversarialReviewWorkflow, generateMultiPerspectiveWorkflow } from "../src-tauri/resources/omp-dynamic-workflows/src/adversarial-review.js";
// @ts-expect-error bundled plugin JS has no declaration file
import { generateCodeReviewWorkflow } from "../src-tauri/resources/omp-dynamic-workflows/src/code-review.js";
// @ts-expect-error bundled plugin JS has no declaration file
import { generateCodebaseAuditWorkflow, generateDeepResearchWorkflow } from "../src-tauri/resources/omp-dynamic-workflows/src/deep-research.js";

const PLUGIN_SRC = fileURLToPath(new URL("../src-tauri/resources/omp-dynamic-workflows", import.meta.url));
const META = (graph: string) => `export const meta = { name: "graph_test", description: "graph contract", graph: ${graph} };`;
const ONE_NODE = `{ nodes: [{ id: "a", label: "A" }], edges: [] }`;
const TWO_NODES = `{ nodes: [{ id: "a" }, { id: "b" }], edges: [{ from: "a", to: "b" }] }`;

function parseError(script: string): Error {
  try {
    parseWorkflowScript(script);
  } catch (error) {
    return error as Error;
  }
  throw new Error("expected parseWorkflowScript to reject");
}

async function runWithStub(script: string, stub = { run: async () => "ok" }) {
  return runWorkflow(script, {
    agent: stub,
    persistLogs: false,
    mainModel: "local/test",
    agentRegistry: {},
  });
}

beforeAll(() => {
  const pass = (value: unknown) => value;
  installHostRuntime({
    pi: {},
    typebox: {
      Type: {
        String: () => ({}),
        Number: () => ({}),
        Boolean: () => ({}),
        Any: () => ({}),
        Literal: () => ({}),
        Optional: pass,
        Array: () => ({}),
        Union: () => ({}),
        Object: () => ({}),
        Unsafe: () => ({}),
      },
    },
  });
});

describe("workflow meta.graph contract", () => {
  it("accepts every built-in workflow generator and shipped authoring example", () => {
    const scripts = [
      generateDeepResearchWorkflow(),
      generateCodebaseAuditWorkflow("repo", ["dead-code", "bundle-size"]),
      generateAdversarialReviewWorkflow(),
      generateMultiPerspectiveWorkflow("topic", ["technical", "security"]),
      generateCodeReviewWorkflow(),
    ];
    for (const script of scripts) {
      const parsed = parseWorkflowScript(script);
      expect(parsed.meta.graph.nodes.length).toBeGreaterThan(0);
    }
    const examplesDir = join(PLUGIN_SRC, "skills/workflow-authoring/examples");
    for (const file of readdirSync(examplesDir).filter((name) => name.endsWith(".js"))) {
      expect(() => parseWorkflowScript(readFileSync(join(examplesDir, file), "utf8")), file).not.toThrow();
    }
    const bundledWorkflow = readFileSync(join(PLUGIN_SRC, "workflows/adversarial-project-comparison.js"), "utf8");
    expect(() => parseWorkflowScript(bundledWorkflow)).not.toThrow();
  });

  it("rejects missing meta.graph", () => {
    const error = parseError(`export const meta = { name: "x", description: "y" }; await agent("hi", { label: "a", graph: "a" }); return 1;`);
    expect(error.message).toContain("meta.graph is required");
    expect(error.message).toContain("call workflow again");
  });

  it("rejects literal agent calls missing graph, unknown graph ids, and unused declared nodes", () => {
    expect(parseError(`${META(ONE_NODE)} await agent("hi", { label: "a" });`).message).toContain(
      "missing graph",
    );
    expect(parseError(`${META(ONE_NODE)} await agent("hi", { label: "a", graph: "ghost" });`).message).toContain(
      'references graph node "ghost"',
    );
    expect(
      parseError(`${META(TWO_NODES)} await agent("hi", { label: "a", graph: "a" }); return 1;`).message,
    ).toContain('declares node(s) "b"');
  });

  it("rejects helper calls that omit the graph option", () => {
    const error = parseError(`${META(ONE_NODE)} return await verify("claim", { reviewers: 1 });`);
    expect(error.message).toContain("verify() call");
    expect(error.message).toContain("missing graph");
  });

  it("runs bound agents and reports graph mismatches from dynamic options at runtime", async () => {
    const valid = await runWithStub(
      `${META(TWO_NODES)} const a = await agent("one", { label: "a", graph: "a" }); const b = await agent("two", { label: "b", graph: "b" }); return a + b;`,
    );
    expect(valid.result).toBe("okok");

    let calls = 0;
    const stub = { run: async () => ((calls += 1), "ok") };
    await expect(
      runWithStub(`${META(ONE_NODE)} const g = "ghost"; return await agent("x", { label: "a", graph: g });`, stub),
    ).rejects.toMatchObject({ code: "SCRIPT_VALIDATION_ERROR" });
    expect(calls).toBe(0);

    await expect(
      runWithStub(`${META(ONE_NODE)} const opts = { label: "a" }; return await agent("x", opts);`, stub),
    ).rejects.toMatchObject({ code: "SCRIPT_VALIDATION_ERROR" });
    expect(calls).toBe(0);

    await expect(
      runWithStub(`${META(TWO_NODES)} const g = "a"; return await agent("x", { label: "a", graph: g });`, stub),
    ).rejects.toMatchObject({ code: "SCRIPT_VALIDATION_ERROR" });
    expect(calls).toBe(1);
  });

  it("keeps a runtime graph mismatch fatal even when the script catches it", async () => {
    const script = `${META(ONE_NODE)} const g = "ghost"; try { await agent("x", { label: "a", graph: g }); } catch {} return "swallowed";`;
    await expect(runWithStub(script)).rejects.toMatchObject({
      code: "SCRIPT_VALIDATION_ERROR",
      message: expect.stringContaining("Workflow graph mismatch"),
    });
  });

  it("uses meta.graph node model and thinkingLevel as per-agent defaults and reports them", async () => {
    const graph = `{ nodes: [
      { id: "a", label: "A", model: "local/model", thinkingLevel: "high" },
      { id: "b", label: "B" }
    ], edges: [] }`;
    const seen: Array<{ model?: string; thinkingLevel?: string }> = [];
    const starts: Array<{ graphId?: string; model?: string; thinkingLevel?: string }> = [];
    const script = `${META(graph)} const a = await agent("one", { label: "a", graph: "a" }); const b = await agent("two", { label: "b", graph: "b" }); return a + b;`;
    const result = await runWorkflow(script, {
      agent: {
        run: async (_prompt: string, options: { model?: string; thinkingLevel?: string }) => {
          seen.push(options);
          return "ok";
        },
      },
      persistLogs: false,
      mainModel: "local/main",
      agentRegistry: {},
      onAgentStart: (event: { graphId?: string; model?: string; thinkingLevel?: string }) => starts.push(event),
    });
    expect(result.result).toBe("okok");
    expect(seen[0]?.model).toBe("local/model");
    expect(seen[0]?.thinkingLevel).toBe("high");
    expect(seen[1]?.thinkingLevel).toBeUndefined();
    expect(starts.find((event) => event.graphId === "a")).toMatchObject({
      model: "local/model",
      thinkingLevel: "high",
    });
  });

  it("accepts explicit per-agent thinkingLevel and rejects invalid or conflicting values", async () => {
    const seen: Array<{ model?: string; thinkingLevel?: string }> = [];
    const script = `${META(ONE_NODE)} return await agent("x", { label: "a", graph: "a", model: "local/other", thinkingLevel: "low" });`;
    await runWorkflow(script, {
      agent: {
        run: async (_prompt: string, options: { model?: string; thinkingLevel?: string }) => {
          seen.push(options);
          return "ok";
        },
      },
      persistLogs: false,
      mainModel: "local/main",
      agentRegistry: {},
    });
    expect(seen[0]?.model).toBe("local/other");
    expect(seen[0]?.thinkingLevel).toBe("low");

    const nodeWithThinking = `{ nodes: [{ id: "a", label: "A", thinkingLevel: "high" }], edges: [] }`;
    const conflict = `${META(nodeWithThinking)} return await agent("x", { label: "a", graph: "a", thinkingLevel: "low" });`;
    await expect(runWithStub(conflict)).rejects.toMatchObject({
      code: "SCRIPT_VALIDATION_ERROR",
      message: expect.stringContaining("conflicts with meta.graph node"),
    });
    const invalid = `${META(ONE_NODE)} return await agent("x", { label: "a", graph: "a", thinkingLevel: "turbo" });`;
    await expect(runWithStub(invalid)).rejects.toMatchObject({
      code: "SCRIPT_VALIDATION_ERROR",
      message: expect.stringContaining("thinkingLevel must be one of"),
    });
  });

  it("keeps an explicit tier above a meta.graph node model default", async () => {
    const graph = `{ nodes: [{ id: "a", label: "A", model: "local/meta", thinkingLevel: "low" }], edges: [] }`;
    const seen: Array<{ model?: string; tier?: string; thinkingLevel?: string }> = [];
    const script = `${META(graph)} return await agent("one", { label: "a", graph: "a", tier: "cheap" });`;
    const result = await runWorkflow(script, {
      agent: {
        run: async (_prompt: string, options: { model?: string; tier?: string; thinkingLevel?: string }) => {
          seen.push(options);
          return "ok";
        },
      },
      persistLogs: false,
      mainModel: "local/main",
      agentRegistry: {},
    });
    expect(result.result).toBe("ok");
    expect(seen[0]?.model).toBeUndefined();
    expect(seen[0]?.tier).toBe("cheap");
    expect(seen[0]?.thinkingLevel).toBe("low");
  });

  it("replays journal entries hashed before thinkingLevel was added", async () => {
    const legacyHash = createHash("sha256")
      .update(
        JSON.stringify({
          prompt: "one",
          model: null,
          tier: null,
          phase: null,
          agentType: null,
          agentDef: null,
          schema: null,
        }),
      )
      .digest("hex");
    let ran = false;
    const result = await runWorkflow(`${META(ONE_NODE)} return await agent("one", { label: "a", graph: "a" });`, {
      runId: "legacy-run",
      resumeJournal: new Map([
        [
          "legacy-run:0",
          { index: 0, runId: "legacy-run", hash: legacyHash, result: "from-journal" },
        ],
      ]),
      agent: {
        run: async () => {
          ran = true;
          return "live";
        },
      },
      persistLogs: false,
      mainModel: "local/main",
      agentRegistry: {},
    });
    expect(ran).toBe(false);
    expect(result.result).toBe("from-journal");
  });

  it("replays legacy journal entries when the script sets an explicit thinkingLevel", async () => {
    const legacyHash = createHash("sha256")
      .update(
        JSON.stringify({
          prompt: "one",
          model: "local/m",
          tier: null,
          phase: null,
          agentType: null,
          agentDef: null,
          schema: null,
        }),
      )
      .digest("hex");
    let ran = false;
    const result = await runWorkflow(
      `${META(ONE_NODE)} return await agent("one", { label: "a", graph: "a", model: "local/m", thinkingLevel: "max" });`,
      {
        runId: "legacy-thinking-run",
        resumeJournal: new Map([
          [
            "legacy-thinking-run:0",
            { index: 0, runId: "legacy-thinking-run", hash: legacyHash, result: "from-journal" },
          ],
        ]),
        agent: {
          run: async () => {
            ran = true;
            return "live";
          },
        },
        persistLogs: false,
        mainModel: "local/main",
        agentRegistry: {},
      },
    );
    expect(ran).toBe(false);
    expect(result.result).toBe("from-journal");
  });

  it("re-runs a journal entry when thinkingLevel changes from a new-format hash", async () => {
    const oldHash = createHash("sha256")
      .update(
        JSON.stringify({
          prompt: "one",
          model: "local/m",
          tier: null,
          phase: null,
          agentType: null,
          agentDef: null,
          schema: null,
          thinkingLevel: "high",
        }),
      )
      .digest("hex");
    let ran = false;
    const result = await runWorkflow(
      `${META(ONE_NODE)} return await agent("one", { label: "a", graph: "a", model: "local/m", thinkingLevel: "max" });`,
      {
        runId: "thinking-change-run",
        resumeJournal: new Map([
          [
            "thinking-change-run:0",
            { index: 0, runId: "thinking-change-run", hash: oldHash, result: "from-journal" },
          ],
        ]),
        agent: {
          run: async () => {
            ran = true;
            return { text: "live" };
          },
        },
        persistLogs: false,
        mainModel: "local/main",
        agentRegistry: {},
      },
    );
    expect(ran).toBe(true);
    expect(result.result).toEqual({ text: "live" });
  });

  it("validates meta.graph node model and thinkingLevel literals", () => {
    const badThinking = `${META(`{ nodes: [{ id: "a", label: "A", thinkingLevel: "turbo" }], edges: [] }`)} return 1;`;
    expect(parseError(badThinking).message).toContain("thinkingLevel must be one of");
    const badModel = `${META(`{ nodes: [{ id: "a", label: "A", model: "  " }], edges: [] }`)} return 1;`;
    expect(parseError(badModel).message).toContain("model must be a non-empty string");
    const suffixConflict = `${META(`{ nodes: [{ id: "a", label: "A", model: "local/model:high", thinkingLevel: "low" }], edges: [] }`)} return 1;`;
    expect(parseError(suffixConflict).message).toContain("thinkingLevel conflicts with the thinking suffix");
    const ok = `${META(`{ nodes: [{ id: "a", label: "A", model: "local/model:high", thinkingLevel: "high" }], edges: [] }`)} return await agent("x", { label: "a", graph: "a" });`;
    expect(() => parseWorkflowScript(ok)).not.toThrow();
  });
});
