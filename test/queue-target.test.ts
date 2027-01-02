import { describe, expect, it } from "vitest";
import type { TFunction } from "../src/shared/i18n/index.ts";
import { queueTargetDisplay } from "../src/renderer/src/features/composer/QueueTarget.tsx";

const translate = ((key: string) => {
  if (key === "model.thinking") return "思考";
  if (key === "thinking.high") return "高";
  if (key === "thinking.auto") return "自动";
  return key;
}) as TFunction;

describe("queued-message target pill", () => {
  it("shows model name with ellipsis text and full provider/model + thinking tooltip", () => {
    const display = queueTargetDisplay(
      { provider: "local", modelId: "deepseek-v4.1-flash", name: "DeepSeek V4.1 Flash 超长名字" },
      "high",
      translate,
    );
    expect(display).toEqual({
      modelText: "DeepSeek V4.1 Flash 超长名字",
      levelText: "高",
      title: "DeepSeek V4.1 Flash 超长名字 · local/deepseek-v4.1-flash\n思考: 高",
    });
  });

  it("includes thinking even when model is missing, and hides the pill when both are absent", () => {
    expect(queueTargetDisplay(null, "auto", translate)).toEqual({
      modelText: null,
      levelText: "自动",
      title: "思考: 自动",
    });
    expect(
      queueTargetDisplay({ provider: "", modelId: "DeepSeek V4.1 Flash", name: "DeepSeek V4.1 Flash" }, "high", translate),
    ).toEqual({
      modelText: "DeepSeek V4.1 Flash",
      levelText: "高",
      title: "DeepSeek V4.1 Flash\n思考: 高",
    });
    expect(queueTargetDisplay(null, null, translate)).toBeNull();
    expect(queueTargetDisplay(null, undefined, translate)).toBeNull();
  });
});
