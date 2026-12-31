import { describe, expect, it } from "vitest";
import {
  exceedsContextWindow,
  needsModelSwitchConfirm,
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

describe("model switch confirmation", () => {
  it("asks only while running and only for a different model", () => {
    expect(needsModelSwitchConfirm(true, modelA, modelB)).toBe(true);
    expect(needsModelSwitchConfirm(true, modelA, modelA)).toBe(false);
    expect(needsModelSwitchConfirm(false, modelA, modelB)).toBe(false);
    expect(needsModelSwitchConfirm(true, null, modelB)).toBe(true);
    expect(sameModelKey(modelA, { provider: "local", modelId: "model-a" })).toBe(true);
    expect(sameModelKey(null, modelA)).toBe(false);
  });

  it("detects context overrun against the target model window", () => {
    expect(exceedsContextWindow(300_000, 200_000)).toBe(true);
    expect(exceedsContextWindow(200_000, 200_000)).toBe(false);
    expect(exceedsContextWindow(100_000, 1_000_000)).toBe(false);
    expect(exceedsContextWindow(null, 200_000)).toBe(false);
    expect(exceedsContextWindow(300_000, null)).toBe(false);
    expect(exceedsContextWindow(300_000, 0)).toBe(false);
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
