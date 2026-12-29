import { describe, expect, it, vi } from "vitest";
import type { TaskId } from "../src/shared/ipc.ts";
import { registerHistoryChunk, revealHistoryEntry } from "../src/renderer/src/features/tsp/history-reveal.ts";

describe("history reveal registry", () => {
  it("finds a lazy chunk by history message id and cleans up on unmount", () => {
    const mount = vi.fn();
    const element = {} as HTMLElement;
    const taskId = "task-1" as TaskId;
    const cleanup = registerHistoryChunk(taskId, ["e1", "e2"], { element, mount });

    expect(revealHistoryEntry(taskId, "history:e1")?.element).toBe(element);
    expect(revealHistoryEntry(taskId, "history:e2")?.element).toBe(element);
    expect(revealHistoryEntry(taskId, "history:other")).toBeNull();
    expect(revealHistoryEntry("task-2" as TaskId, "history:e1")).toBeNull();
    expect(revealHistoryEntry(taskId, "main/4")).toBeNull();

    revealHistoryEntry(taskId, "history:e1")?.mount();
    expect(mount).toHaveBeenCalledTimes(1);

    cleanup();
    expect(revealHistoryEntry(taskId, "history:e1")).toBeNull();
    expect(revealHistoryEntry(taskId, "history:e2")).toBeNull();
  });
});
