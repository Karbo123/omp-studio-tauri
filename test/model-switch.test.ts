import { describe, expect, it } from "vitest";
import {
  hasPendingChange,
  pendingApplyPlan,
  sameModelKey,
  samePendingTarget,
} from "../src/renderer/src/features/composer/model-switch.ts";
import type { ModelKey, TaskThinkingLevel } from "../src/shared/ipc.ts";

const modelA: ModelKey = { provider: "local", modelId: "model-a" };
const modelB: ModelKey = { provider: "local", modelId: "model-b" };
const pending = (key: ModelKey, thinkingLevel: TaskThinkingLevel | null = null) => ({
  model: { key },
  thinkingLevel,
});

describe("pending model switch targets", () => {
  it("compares model keys", () => {
    expect(sameModelKey(modelA, { provider: "local", modelId: "model-a" })).toBe(true);
    expect(sameModelKey(modelA, modelB)).toBe(false);
    expect(sameModelKey(null, modelA)).toBe(false);
  });

  it("detects whether a staged target still differs from the running session", () => {
    expect(hasPendingChange(modelA, "high", pending(modelB))).toBe(true);
    expect(hasPendingChange(modelA, "high", pending(modelB, "high"))).toBe(true);
    expect(hasPendingChange(modelA, "high", pending(modelA, "low"))).toBe(true);
    expect(hasPendingChange(modelA, "high", pending(modelA, "high"))).toBe(false);
    expect(hasPendingChange(modelA, "high", pending(modelA))).toBe(false);
    expect(hasPendingChange(modelA, null, pending(modelA, null))).toBe(false);
    expect(hasPendingChange(null, "high", pending(modelB))).toBe(true);
  });

  it("plans next-turn application: switch model, then reapply thinking when requested", () => {
    expect(pendingApplyPlan(modelA, "high", pending(modelB))).toEqual({
      applyModel: true,
      applyThinking: null,
    });
    expect(pendingApplyPlan(modelA, "high", pending(modelB, "low"))).toEqual({
      applyModel: true,
      applyThinking: "low",
    });
    // 切模型时即使用户选的档位和旧模型一样，也要在新模型上重设一次。
    expect(pendingApplyPlan(modelA, "high", pending(modelB, "high"))).toEqual({
      applyModel: true,
      applyThinking: "high",
    });
    expect(pendingApplyPlan(modelA, "high", pending(modelA))).toEqual({
      applyModel: false,
      applyThinking: null,
    });
    expect(pendingApplyPlan(modelA, "high", pending(modelA, "high"))).toEqual({
      applyModel: false,
      applyThinking: null,
    });
    expect(pendingApplyPlan(modelA, "high", pending(modelA, "low"))).toEqual({
      applyModel: false,
      applyThinking: "low",
    });
  });

  it("compares pending targets by model and thinking level", () => {
    expect(samePendingTarget(pending(modelB, "high"), pending(modelB, "high"))).toBe(true);
    expect(samePendingTarget(pending(modelB, "high"), pending(modelB, null))).toBe(false);
    expect(samePendingTarget(pending(modelB), pending(modelA))).toBe(false);
    expect(samePendingTarget(undefined, pending(modelB))).toBe(false);
  });
});
