import { describe, expect, it } from "vitest";
import type { ModelOption } from "../src/shared/ipc.ts";
import {
  fullModelId,
  groupModels,
  hasReadableModelName,
  pinnedKeys,
} from "../src/renderer/src/features/composer/model-groups.ts";

const model = (provider: string, modelId: string, name: string): ModelOption => ({
  key: { provider, modelId },
  name,
  contextWindow: null,
  reasoning: true,
  acceptsImages: false,
  maxTokens: null,
  thinkingEfforts: null,
  cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
  intelligence: null,
  catalogTps: null,
});

const models: ModelOption[] = [
  model("deepseek", "deepseek-v4-flash", "DeepSeek V4 Flash"),
  model("deepseek", "deepseek-v4-flash-max", "deepseek-v4-flash-max"),
  model("local", "gpt-5-mini", "GPT-5 mini"),
  model("local", "gpt-5", "GPT-5"),
];

describe("model row display", () => {
  it("fullModelId joins provider and model id", () => {
    expect(fullModelId(models[0]!)).toBe("deepseek/deepseek-v4-flash");
  });

  it("hasReadableModelName hides placeholder names that just repeat the id", () => {
    expect(hasReadableModelName(models[0]!)).toBe(true);
    expect(hasReadableModelName(model("deepseek", "deepseek-v4-flash", "  "))).toBe(false);
    expect(hasReadableModelName(model("deepseek", "deepseek-v4-flash", "deepseek-v4-flash"))).toBe(false);
    expect(hasReadableModelName(model("deepseek", "deepseek-v4-flash", "deepseek/deepseek-v4-flash"))).toBe(false);
  });
});

describe("groupModels search", () => {
  it("finds models by provider/id as well as name, then by provider and id tokens", () => {
    expect(groupModels(models, "deepseek/deepseek-v4", []).flat.map(fullModelId)).toEqual([
      "deepseek/deepseek-v4-flash",
      "deepseek/deepseek-v4-flash-max",
    ]);
    expect(groupModels(models, "LOCAL/GPT-5", []).flat.map(fullModelId)).toEqual([
      "local/gpt-5",
      "local/gpt-5-mini",
    ]);
    expect(groupModels(models, "deepseek max", []).flat.map(fullModelId)).toEqual([
      "deepseek/deepseek-v4-flash-max",
    ]);
  });

  it("keeps pinned rows first without a query and filters within a provider scope", () => {
    const pinned = pinnedKeys({ provider: "local", modelId: "gpt-5" }, [models[0]], []);
    const rows = groupModels(models, "", pinned);
    expect(rows.pinned.map(fullModelId)).toEqual(["local/gpt-5", "deepseek/deepseek-v4-flash"]);
    expect(rows.rest.map(fullModelId)).toEqual(["deepseek/deepseek-v4-flash-max", "local/gpt-5-mini"]);
    expect(groupModels(models, "deepseek", [], "deepseek").flat.map(fullModelId)).toEqual([
      "deepseek/deepseek-v4-flash",
      "deepseek/deepseek-v4-flash-max",
    ]);
  });
});
