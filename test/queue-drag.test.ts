// 排队消息拖拽资格：同类型（插话 / 稍后）至少两条才允许重排；只有一条时不应显示抓手或允许拖动。
import { describe, expect, it } from "vitest";
import { canReorderQueueKind } from "../src/renderer/src/features/tsp/queue-drag-model.ts";

const row = (followUp: boolean) => ({ followUp });

describe("canReorderQueueKind", () => {
  it("rejects single items and mixed-kind singletons", () => {
    expect(canReorderQueueKind([], false)).toBe(false);
    expect(canReorderQueueKind([row(false)], false)).toBe(false);
    expect(canReorderQueueKind([row(true)], true)).toBe(false);
    expect(canReorderQueueKind([row(false), row(true)], false)).toBe(false);
    expect(canReorderQueueKind([row(false), row(true)], true)).toBe(false);
  });

  it("allows reorder once a kind has at least two rows", () => {
    expect(canReorderQueueKind([row(false), row(false)], false)).toBe(true);
    expect(canReorderQueueKind([row(true), row(true), row(false)], true)).toBe(true);
    expect(canReorderQueueKind([row(true), row(true), row(false)], false)).toBe(false);
  });
});
