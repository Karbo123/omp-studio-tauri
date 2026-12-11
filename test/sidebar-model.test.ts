import { describe, expect, it } from "vitest";
import type { TaskState } from "../src/shared/ipc.ts";
import { dotKind } from "../src/shared/ui/sidebar-model.ts";
import type { WorkflowRunView } from "../src/shared/workflows.ts";

function task(overrides: Partial<TaskState>): TaskState {
  return {
    status: "idle",
    unread: false,
    lastTurn: null,
    workflows: [],
    ...overrides,
  } as unknown as TaskState;
}

function run(status: WorkflowRunView["status"]): WorkflowRunView {
  return { status } as WorkflowRunView;
}

describe("dotKind", () => {
  it("treats a running workflow as running", () => {
    expect(dotKind(task({ workflows: [run("running")] }))).toBe("running");
    expect(dotKind(task({ workflows: [run("pending")] }))).toBe("running");
  });

  it("ignores paused or finished workflows", () => {
    for (const status of ["paused", "completed", "failed", "aborted"] as const) {
      expect(dotKind(task({ workflows: [run(status)] }))).toBe("none");
    }
  });

  it("keeps waiting and errors ahead of a running workflow", () => {
    expect(dotKind(task({ status: "needs_you", workflows: [run("running")] }))).toBe("waiting");
    expect(dotKind(task({ status: "error", workflows: [run("running")] }))).toBe("error");
  });
});
