import { describe, expect, it } from "vitest";
import { countInterruptibleTasks } from "../src/shared/workflows.ts";
import type { WorkflowRunView } from "../src/shared/workflows.ts";

function workflow(status: WorkflowRunView["status"], owned = true): WorkflowRunView {
  return { status, owned } as WorkflowRunView;
}

describe("countInterruptibleTasks", () => {
  it("counts an idle task that still has an owned running workflow", () => {
    expect(countInterruptibleTasks([{ status: "idle", workflows: [workflow("running")] }])).toBe(1);
    expect(countInterruptibleTasks([{ status: "idle", workflows: [workflow("pending")] }])).toBe(1);
  });

  it("ignores paused, finished, and inherited workflows on idle tasks", () => {
    expect(
      countInterruptibleTasks([
        { status: "idle", workflows: [workflow("paused"), workflow("completed"), workflow("failed")] },
        { status: "idle", workflows: [workflow("running", false)] },
        { status: "idle" },
      ]),
    ).toBe(0);
  });

  it("counts running, starting, and needs_you tasks once even with a running workflow", () => {
    expect(
      countInterruptibleTasks([
        { status: "running", workflows: [workflow("running")] },
        { status: "starting" },
        { status: "needs_you" },
        { status: "error" },
        { status: "stopped" },
      ]),
    ).toBe(3);
  });
});
