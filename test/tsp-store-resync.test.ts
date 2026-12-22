// 忙时 getTspSnapshot 会失败（主进程会话线程被 pty 数据排满，命令排在后面等超时；见 main 的 tsp/session.rs）。
// 失败后必须过几秒重拉：旧实现直接放弃，拉取期间攒的批次也一起丢掉，下一批又是空档 → 再拉 → 再超时，
// 画面会一直停在旧文档（用户看到"卡住"）。参考版的快照是同步的，不会失败。
//
// 还有一类静默断流：批次根本没在推（镜像被清、窗口隐藏判定卡住……），onBatch 不来，丢帧重拉触发不了；
// 兜底是 checkStaleMirrors 的周期检查：镜像落后主进程、又连续两次检查都没前进，就重拉快照。
import { afterEach, describe, expect, it, vi } from "vitest";
import type { TaskId } from "../src/shared/ipc.ts";

const tid = (id: string): TaskId => id as TaskId;

interface Stub {
  getTspSnapshot(taskId: string): Promise<unknown>;
  getTspSeq?(taskId: string): Promise<number>;
  getTspBlob?(taskId: string, blobId: string): Promise<{ mime: string | null; bytes: Uint8Array } | null>;
}

function stubStudio(stub: Stub): void {
  vi.stubGlobal("window", {
    studio: {
      onTspBatch: () => () => undefined,
      onTaskRemoved: () => () => undefined,
      releaseTspDocument: async () => undefined,
      getTspSnapshot: stub.getTspSnapshot,
      getTspSeq: stub.getTspSeq ?? (async () => 0),
      getTspBlob: stub.getTspBlob ?? (async () => null),
    },
  });
}

/** 每个用例一份全新的模块实例：模块级镜像 / 定时器状态不跨用例。静态 import 拿不到可重置的实例，
 * 这里就是要测模块装载边界（vitest 允许用 vi.resetModules 重新装载）。 */
async function loadStore() {
  vi.resetModules();
  return await import("../src/renderer/src/features/tsp/tsp-store.ts");
}

const emptySnapshot = (taskId: string, seq: number) => ({
  taskId,
  seq,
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
        return emptySnapshot(taskId, 0);
      },
    });
    const store = await loadStore();
    store.ensureTspDocument(tid("t1"));
    await vi.advanceTimersByTimeAsync(0);
    expect(calls).toBe(1);
    expect(store.peekTspDocument(tid("t1"))).toBeNull();
    await vi.advanceTimersByTimeAsync(2000);
    expect(calls).toBe(2);
    expect(store.peekTspDocument(tid("t1"))).not.toBeNull();
    store.releaseTspDocument(tid("t1"));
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
    const store = await loadStore();
    store.ensureTspDocument(tid("t2"));
    await vi.advanceTimersByTimeAsync(0);
    expect(calls).toBe(1);
    store.releaseTspDocument(tid("t2"));
    await vi.advanceTimersByTimeAsync(10_000);
    expect(calls).toBe(1);
  });

  it("retries a transient null blob fetch instead of leaving the image empty forever", async () => {
    vi.useFakeTimers();
    vi.spyOn(URL, "createObjectURL").mockReturnValue("blob:test-image");
    vi.spyOn(URL, "revokeObjectURL").mockImplementation(() => undefined);
    const blobId = "a".repeat(64);
    let blobCalls = 0;
    stubStudio({
      getTspSnapshot: async (taskId) => ({
        taskId,
        seq: 2,
        document: { surfaces: [], blobIds: [blobId], revealSeq: 0 },
      }),
      getTspBlob: async () => {
        blobCalls += 1;
        if (blobCalls === 1) return null;
        return { mime: "image/png", bytes: new Uint8Array([0x89, 0x50, 0x4e, 0x47]) };
      },
    });
    const store = await loadStore();
    store.ensureTspDocument(tid("t4"));
    await vi.advanceTimersByTimeAsync(0);
    const listener = vi.fn();
    const unsubscribe = store.watchTspBlob(tid("t4"), blobId, listener);
    await vi.advanceTimersByTimeAsync(0);
    expect(blobCalls).toBe(1);
    expect(store.peekTspBlob(tid("t4"), blobId)).toBeNull();
    await vi.advanceTimersByTimeAsync(300);
    expect(blobCalls).toBe(2);
    expect(store.peekTspBlob(tid("t4"), blobId)).toMatchObject({ kind: "raster", url: "blob:test-image" });
    expect(listener).toHaveBeenCalledTimes(1);
    unsubscribe();
    store.releaseTspDocument(tid("t4"));
  });

  it("resyncs when batches stop arriving while the main process moved on", async () => {
    vi.useFakeTimers();
    let snapshots = 0;
    let mainSeq = 3;
    stubStudio({
      getTspSnapshot: async (taskId) => {
        snapshots += 1;
        return emptySnapshot(taskId, mainSeq);
      },
      getTspSeq: async () => mainSeq,
    });
    const store = await loadStore();
    store.ensureTspDocument(tid("t3"));
    await vi.advanceTimersByTimeAsync(0);
    expect(snapshots).toBe(1);
    expect(store.peekTspDocument(tid("t3"))).not.toBeNull();
    // 主进程前进，但一条批次都没推（镜像被清、窗口判定卡住之类的静默断流）。
    mainSeq = 9;
    await vi.advanceTimersByTimeAsync(4000);
    expect(snapshots).toBe(1); // 第一次检查只记下落后
    await vi.advanceTimersByTimeAsync(4000);
    expect(snapshots).toBe(2); // 还是没前进：重拉快照
    await vi.advanceTimersByTimeAsync(4000);
    expect(snapshots).toBe(2); // 追上了，不再重拉
    store.releaseTspDocument(tid("t3"));
  });
});
