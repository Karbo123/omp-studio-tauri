import { describe, expect, it } from "vitest";
import { modelBrandLogo } from "../src/renderer/src/features/settings/ProviderLogo.tsx";

describe("model brand logos", () => {
  it("maps model ids and display names to brand logos", () => {
    expect(modelBrandLogo("local", "deepseek-v4.1-flash-1214", "DeepSeek V4.1 Flash 1214")).toBe("deepseek");
    expect(modelBrandLogo("local", "qwen3.5-max", "Qwen3.5 Max")).toBe("qwen");
    expect(modelBrandLogo("local", "claude-sonnet-4", "Claude Sonnet 4")).toBe("anthropic");
    expect(modelBrandLogo("local", "glm-5", "GLM-5")).toBe("zhipu");
    expect(modelBrandLogo("local", "kimi-k2", "Kimi K2")).toBe("kimi");
    expect(modelBrandLogo("local", "doubao-seed-1.6", "Doubao Seed")).toBe("bytedance");
    expect(modelBrandLogo("local", "ernie-5.0", "文心 5.0")).toBe("baidu");
    expect(modelBrandLogo("local", "hunyuan-t1", "混元 T1")).toBe("hunyuan");
    expect(modelBrandLogo("local", "grok-4", "Grok 4")).toBe("xai");
    expect(modelBrandLogo("local", "gemini-3-pro", "Gemini 3 Pro")).toBe("gemini");
    expect(modelBrandLogo("local", "mistral-large", "Mistral Large")).toBe("mistral");
    expect(modelBrandLogo("local", "command-a", "Command A")).toBe("cohere");
    expect(modelBrandLogo("local", "nemotron-3", "Nemotron 3")).toBe("nvidia");
    expect(modelBrandLogo("local", "sonar-pro", "Sonar Pro")).toBe("perplexity");
    expect(modelBrandLogo("local", "phi-5", "Phi 5")).toBe("microsoft");
    expect(modelBrandLogo("local", "solar-pro", "Solar Pro")).toBe("upstage");
  });

  it("recognizes brands from display name and provider fallback, otherwise falls back to no logo", () => {
    expect(modelBrandLogo("local", "custom-deployment", "Claude Opus 5")).toBe("anthropic");
    expect(modelBrandLogo("anthropic", "custom-x", "Custom")).toBe("anthropic");
    expect(modelBrandLogo("deepseek", "whatever", "Whatever")).toBe("deepseek");
    expect(modelBrandLogo("openai-codex", "foo", "Foo")).toBe("codex");
    expect(modelBrandLogo("qwen-portal", "foo", "Foo")).toBe("qwen");
    expect(modelBrandLogo("local", "unknown-model", "Unknown Model")).toBeUndefined();
  });
});
