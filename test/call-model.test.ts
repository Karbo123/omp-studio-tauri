import { describe, expect, it } from "vitest";
import type { TspAssistantCall } from "../src/shared/ipc.ts";
import {
  buildCallModelLookup,
  callModelInfo,
  modelInfoFromSpec,
  resolveModelName,
  type CallModelInfo,
  type CallModelNode,
} from "../src/renderer/src/features/tsp/call-model.ts";

const modelNames = {
  "local/model-one": "Model One",
  "anthropic/claude": "Claude Sonnet",
  "model-one": "Model One",
};

const live: CallModelInfo = {
  provider: "local",
  modelId: "live-model",
  modelName: "Live Model",
  thinkingLevel: "auto",
};

const call = (overrides: Partial<TspAssistantCall>): TspAssistantCall => ({
  provider: "local",
  model: "model-one",
  thinkingLevel: "high",
  timestamp: 1000,
  toolCallIds: [],
  ...overrides,
});

describe("assistant call model lookup", () => {
  it("resolves assistant columns by timestamp and tool cards by toolCall id", () => {
    const calls = [
      call({ thinkingLevel: "high", toolCallIds: ["call_1", "call_2"] }),
      call({
        provider: "anthropic",
        model: "claude",
        thinkingLevel: "low",
        timestamp: 2000,
        toolCallIds: ["call_3"],
      }),
    ];
    const nodes: CallModelNode[] = [
      { kind: "assistant", id: "a1", at: 1000 },
      { kind: "tool", id: "t1", key: "call_1" },
      { kind: "tool", id: "t2", key: "call_2" },
      { kind: "assistant", id: "a2", at: 2000 },
      { kind: "tool", id: "t3", key: "call_3" },
      { kind: "tool", id: "t4", key: "not-a-key" },
      { kind: "other", id: "u1", role: "omp.user" },
    ];
    const lookup = buildCallModelLookup({
      nodes,
      calls,
      modelNames,
      live,
      allowLiveFallback: true,
    });
    expect(lookup.assistant.get("a1")).toEqual({
      provider: "local",
      modelId: "model-one",
      modelName: "Model One",
      thinkingLevel: "high",
    });
    expect(lookup.assistant.get("a2")).toEqual({
      provider: "anthropic",
      modelId: "claude",
      modelName: "Claude Sonnet",
      thinkingLevel: "low",
    });
    expect(lookup.tools.get("t1")).toEqual(lookup.assistant.get("a1"));
    expect(lookup.tools.get("t2")).toEqual(lookup.assistant.get("a1"));
    expect(lookup.tools.get("t3")).toEqual(lookup.assistant.get("a2"));
    // 例外：调用记录里没有这个 toolCall id 时，跟它前面的助手调用走（切换了模型也仍然对）。
    expect(lookup.tools.get("t4")).toEqual(lookup.assistant.get("a2"));
  });

  it("falls back to the task's live model only for the last, not-yet-persisted assistant column", () => {
    const calls = [call({ timestamp: 1000 })];
    const nodes: CallModelNode[] = [
      { kind: "assistant", id: "a1", at: 1000 },
      { kind: "tool", id: "t1", key: "call_1" },
      { kind: "assistant", id: "a2", at: 9999 },
      { kind: "tool", id: "t2", key: "call_live" },
    ];
    const lookup = buildCallModelLookup({
      nodes,
      calls,
      modelNames,
      live,
      allowLiveFallback: true,
    });
    expect(lookup.assistant.get("a1")?.modelId).toBe("model-one");
    expect(lookup.assistant.get("a2")).toEqual(live);
    expect(lookup.tools.get("t2")).toEqual(live);

    const focused = buildCallModelLookup({
      nodes,
      calls,
      modelNames,
      live,
      allowLiveFallback: false,
    });
    expect(focused.assistant.has("a2")).toBe(false);
    expect(focused.tools.has("t2")).toBe(false);
    // 更早的助手列即使时间戳对不上，也不能拿正在跑的新模型兜底。
    const earlier: CallModelNode[] = [
      { kind: "assistant", id: "old", at: 500 },
      { kind: "assistant", id: "last", at: 1000 },
    ];
    const earlierLookup = buildCallModelLookup({
      nodes: earlier,
      calls: [call({ timestamp: 1000 })],
      modelNames,
      live,
      allowLiveFallback: true,
    });
    expect(earlierLookup.assistant.has("old")).toBe(false);
    expect(earlierLookup.assistant.get("last")?.modelId).toBe("model-one");
  });

  it("matches old assistant columns without timestamps by ordinal and handles missing names", () => {
    const calls = [call({ timestamp: null, model: "unknown" }), call({ timestamp: null, model: "model-one" })];
    const lookup = buildCallModelLookup({
      nodes: [
        { kind: "assistant", id: "a1", at: null },
        { kind: "assistant", id: "a2" },
      ],
      calls,
      modelNames,
      live: null,
      allowLiveFallback: true,
    });
    expect(lookup.assistant.get("a1")?.modelName).toBeNull();
    expect(lookup.assistant.get("a2")?.modelName).toBe("Model One");
    expect(resolveModelName("local", "unknown", modelNames)).toBeNull();
    expect(resolveModelName("", "model-one", modelNames)).toBe("Model One");
    expect(callModelInfo(calls[1]!, modelNames).thinkingLevel).toBe("high");
  });

  it("parses subagent model strings and thinking tokens into the same display info", () => {
    expect(modelInfoFromSpec("local/model-one:max", null, modelNames)).toEqual({
      provider: "local",
      modelId: "model-one",
      modelName: "Model One",
      thinkingLevel: "max",
    });
    expect(modelInfoFromSpec("anthropic/claude", "thinkingHigh", modelNames)).toEqual({
      provider: "anthropic",
      modelId: "claude",
      modelName: "Claude Sonnet",
      thinkingLevel: "high",
    });
    expect(modelInfoFromSpec(null, "thinkingLow", modelNames)).toEqual({
      provider: "",
      modelId: "",
      modelName: null,
      thinkingLevel: "low",
    });
    expect(modelInfoFromSpec(null, null, modelNames)).toBeNull();
    expect(modelInfoFromSpec("", "", modelNames)).toBeNull();
  });
});
