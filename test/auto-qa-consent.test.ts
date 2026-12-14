// Auto-QA 上报征求同意（report_issue）：认出 picker 的副标题、取出将发送的内容。
import { describe, expect, it } from "vitest";
import { autoQaConsentReport } from "../src/shared/tsp/auto-qa-consent.ts";

// 真实线格式（omp 19.4.8）：title = 随机搞笑话的第一行，subtitle = 其余行。
const SUBTITLE = [
  "Mail it to the devs? Just the tool name + the grievance, nothing personal.",
  "",
  "Tool: edit (tool)",
  'The edit tool reported "match failed" on three edits that were actually fine.',
  "Model: deepseek-v4.1-flash · omp 19.4.8",
  "",
  "Yes also sends later reports without asking; review them with `omp grievances`.",
].join("\n");

describe("autoQaConsentReport", () => {
  it("取出将发送的内容（Tool / 描述 / Model 一段）", () => {
    const report = autoQaConsentReport(SUBTITLE);
    expect(report).toContain("Tool: edit (tool)");
    expect(report).toContain("match failed");
    expect(report).not.toContain("Mail it to the devs");
    expect(report).not.toContain("omp grievances");
  });

  it("别的 picker 不误报", () => {
    expect(autoQaConsentReport("This removes the goal record. Accumulated usage stays in the session log.")).toBeNull();
    expect(autoQaConsentReport("Session-only switch — role models stay unchanged")).toBeNull();
    expect(autoQaConsentReport("")).toBeNull();
  });

  it("格式漂移时退回整段，仍认得出来", () => {
    const drifted = [
      "Something odd happened.",
      "",
      "Yes also sends later reports without asking; review them with `omp grievances`.",
    ].join("\n");
    expect(autoQaConsentReport(drifted)).toBe(drifted);
  });
});
