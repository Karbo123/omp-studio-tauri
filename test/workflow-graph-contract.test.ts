// meta.graph 契约：缺声明、agent 未绑定/绑定未知节点、声明了却没人绑定的节点都必须报错；
// 运行期发现的不匹配不能被脚本 try/catch 吞掉，要作为失败退回给模型修改。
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
});
