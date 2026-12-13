// 忙时 getTspSnapshot 会失败（主进程会话线程被 pty 数据排满，命令排在后面等超时；见 main 的 tsp/session.rs）。
// 失败后必须过几秒重拉：旧实现直接放弃，拉取期间攒的批次也一起丢掉，下一批又是空档 → 再拉 → 再超时，
// 画面会一直停在旧文档（用户看到"卡住"）。参考版的快照是同步的，不会失败。
import { afterEach, describe, expect, it, vi } from "vitest";
import type { TaskId } from "../src/shared/ipc.ts";
import {
  ensureTspDocument,
  peekTspDocument,
  releaseTspDocument,
} from "../src/renderer/src/features/tsp/tsp-store.ts";

const tid = (id: string): TaskId => id as TaskId;

interface Stub {
  getTspSnapshot(taskId: string): Promise<unknown>;
}

function stubStudio(stub: Stub): void {
  vi.stubGlobal("window", {
    studio: {
      onTspBatch: () => () => undefined,
      onTaskRemoved: () => () => undefined,
      releaseTspDocument: async () => undefined,
      getTspSnapshot: stub.getTspSnapshot,
    },
  });
}

const emptySnapshot = (taskId: string) => ({
  taskId,
  seq: 0,
  document: { surfaces: [], blobIds: [], revealSeq: 0 },
});

describe("tsp store resync retry", () => {
  afterEach(() => {
    vi.useRealTimers();
    vi.unstubAllGlobals();
  });

  it("retries a failed snapshot fetch until the mirror lands", async () => {
    vi.useFakeTimers();
    let calls = 0;
    stubStudio({
      getTspSnapshot: async (taskId) => {
        calls += 1;
        if (calls === 1) throw new Error("tsp snapshot timed out");
        return emptySnapshot(taskId);
      },
    });
    ensureTspDocument(tid("t1"));
    await vi.advanceTimersByTimeAsync(0);
    expect(calls).toBe(1);
    expect(peekTspDocument(tid("t1"))).toBeNull();
    await vi.advanceTimersByTimeAsync(2000);
    expect(calls).toBe(2);
    expect(peekTspDocument(tid("t1"))).not.toBeNull();
    releaseTspDocument(tid("t1"));
  });

  it("stops retrying once the view released the document", async () => {
    vi.useFakeTimers();
    let calls = 0;
    stubStudio({
      getTspSnapshot: async () => {
        calls += 1;
        throw new Error("tsp snapshot timed out");
      },
    });
    ensureTspDocument(tid("t2"));
    await vi.advanceTimersByTimeAsync(0);
    expect(calls).toBe(1);
    releaseTspDocument(tid("t2"));
    await vi.advanceTimersByTimeAsync(10_000);
    expect(calls).toBe(1);
  });
});
