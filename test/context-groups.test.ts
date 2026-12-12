// Context 详情的分组 / 顺序基础：omp 19.x 会把工具拆成 systemTools / builtInTools / toolOutput/tool-N 等行。
// 六类视图必须把它们并回六类，且工具分项不能单独出现（activate 不了，只会显示空内容）。
import { describe, expect, it } from "vitest";
import type { ContextDetailCategory, ContextReportRow } from "../src/shared/ipc.ts";
import {
  contextGroupOf,
  groupContextDetail,
  groupContextRows,
  isContextBreakdownKey,
} from "../src/renderer/src/features/composer/context-groups.ts";

const row = (key: string, label: string, tokens: number): ContextReportRow => ({ key, label, tokens });

describe("context groups", () => {
  it("merges omp rows into the fixed six groups and drops tool breakdown rows", () => {
    const grouped = groupContextRows([
      row("systemPrompt", "System Prompt", 5000),
      row("instructionFiles", "Instruction Files", 0),
      row("skills", "Skills", 221),
      row("builtInTools", "Built-in Tools", 7300),
      row("customTools", "Custom Tools", 0),
      row("userMessages", "User Messages", 97),
      row("assistantMessages", "Assistant Messages", 1),
      row("toolOutput", "Tool Output", 1),
      row("toolOutput%2Ftool-0", "bash", 1),
      row("buffer", "Buffer", 524000),
      row("free", "Free Space", 512000),
    ]);
    expect(grouped.map((entry) => entry.key)).toEqual([
      "systemPrompt",
      "systemTools",
      "memoryFiles",
      "skills",
      "messages",
      "customAgents",
      "buffer",
      "free",
    ]);
    expect(grouped.find((entry) => entry.key === "systemTools")?.tokens).toBe(7300);
    expect(grouped.find((entry) => entry.key === "messages")?.tokens).toBe(99);
    expect(grouped.some((entry) => isContextBreakdownKey(entry.key))).toBe(false);
  });

  it("merges detail entries by group and skips breakdown categories", () => {
    const category = (key: string, label: string, tokens: number, text: string): ContextDetailCategory => ({
      key,
      label,
      tokens,
      entries: [{ label: text, text }],
    });
    const grouped = groupContextDetail([
      category("builtInTools", "Built-in Tools", 10, "tool"),
      category("toolOutput", "Tool Output", 1, "output"),
      category("toolOutput%2Ftool-0", "bash", 1, "bash output"),
    ]);
    expect(grouped.map((entry) => entry.key)).toEqual(["systemTools", "messages"]);
    expect(grouped.find((entry) => entry.key === "messages")?.entries.map((entry) => entry.text)).toEqual([
      "output",
    ]);
  });

  it("maps raw omp categories to the six-group keys", () => {
    expect(contextGroupOf("builtInTools")).toBe("systemTools");
    expect(contextGroupOf("instructionFiles")).toBe("memoryFiles");
    expect(contextGroupOf("toolOutput%2Ftool-0")).toBeNull();
    expect(isContextBreakdownKey("toolCalls%2Fcall-1")).toBe(true);
    expect(isContextBreakdownKey("toolOutput")).toBe(false);
  });
});
