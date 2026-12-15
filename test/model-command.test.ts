// 模型命令解析：直接 id / 名称子串优先；口语化描述（「1017后缀的DeepSeek」）按关键词兜底。
import { describe, expect, it } from "vitest";
import type { ModelOption } from "../src/shared/ipc.ts";
import { groupModels } from "../src/renderer/src/features/composer/model-groups.ts";
import { modelSearchTokens, resolveModelCommand } from "../src/renderer/src/features/composer/slash-args.ts";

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
  model("local", "deepseek-v4.1-flash-1017", "DeepSeek V4.1 Flash 1017"),
  model("local", "deepseek-v4.1-flash-1214", "deepseek-v4.1-flash-1214"),
  model("local", "deepseek-v4.1-flash", "DeepSeek V4.1 Flash"),
  model("local", "gpt-5", "GPT-5"),
  model("local", "gpt-5-mini", "GPT-5 mini"),
];

describe("模型描述解析", () => {
  it("口语化后缀描述唯一命中目标模型", () => {
    for (const input of [
      "1017后缀的DeepSeek",
      "1017后缀的DeepSeek模型",
      "DeepSeek 1017",
      "DeepSeek with suffix 1017",
      "id以1017结尾的DeepSeek",
    ]) {
      expect(resolveModelCommand(input, models), input).toEqual({
        kind: "switch",
        key: { provider: "local", modelId: "deepseek-v4.1-flash-1017" },
        level: null,
      });
    }
    expect(modelSearchTokens("1017后缀的DeepSeek模型")).toEqual(["1017", "deepseek"]);
  });

  it("描述可带档位后缀，同时设置思考强度", () => {
    expect(resolveModelCommand("1017后缀的DeepSeek:max", models)).toEqual({
      kind: "switch",
      key: { provider: "local", modelId: "deepseek-v4.1-flash-1017" },
      level: "max",
    });
  });

  it("保留直接匹配与精确 id 优先规则", () => {
    expect(resolveModelCommand("deepseek-v4.1-flash-1017", models)).toEqual({
      kind: "switch",
      key: { provider: "local", modelId: "deepseek-v4.1-flash-1017" },
      level: null,
    });
    expect(resolveModelCommand("gpt-5", models)).toEqual({
      kind: "switch",
      key: { provider: "local", modelId: "gpt-5" },
      level: null,
    });
    expect(resolveModelCommand("no-such-model", models)).toEqual({ kind: "omp" });
  });

  it("多个候选时打开选择器，搜索词仍能匹配候选", () => {
    const action = resolveModelCommand("gpt", models);
    expect(action).toEqual({ kind: "picker", request: { query: "gpt", scope: "all" } });
    expect(groupModels(models, "5 gpt", []).flat.map((option) => option.key.modelId)).toEqual([
      "gpt-5",
      "gpt-5-mini",
    ]);
  });
});
