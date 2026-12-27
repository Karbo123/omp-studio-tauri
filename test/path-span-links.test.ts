import { describe, expect, it } from "vitest";
import { planSpanPathRuns, wholeSpanPathText } from "../src/renderer/src/features/tsp/span-paths.ts";

describe("TSP span path runs", () => {
  it("merges directory and file spans into one complete path", () => {
    const text = [
      { t: "docs/design/spec/", s: "dim" },
      { t: "4.5-sidebar.md", s: "strong", href: "file:///C:/repo/docs/design/spec/4.5-sidebar.md" },
    ];
    expect(planSpanPathRuns(text).get(0)).toEqual({
      start: 0,
      end: 1,
      text: "docs/design/spec/4.5-sidebar.md",
    });
  });

  it("keeps a selector suffix and skips hidden / external spans", () => {
    const text = [
      { t: "src/renderer/src/features/sidebar/", s: "dim" },
      { t: "sidebar.css", s: "strong" },
      { t: ":1-180", s: "dim" },
    ];
    expect(planSpanPathRuns(text).get(0)?.text).toBe(
      "src/renderer/src/features/sidebar/sidebar.css:1-180",
    );
    expect(
      planSpanPathRuns([
        { t: "docs/", s: "dim" },
        { t: "file.md", s: "strong", href: "https://example.com/file.md" },
      ]).size,
    ).toBe(0);
    expect(
      planSpanPathRuns([
        { t: "docs/", s: "dim" },
        { t: "file.md", s: "hide" },
      ]).size,
    ).toBe(0);
  });

  it("keeps bare :raw suffix when path and selector are separate spans", () => {
    const prefix = "~/dev-omp-studio-dynamic-workflows/omp-studio-tauri";
    expect(
      planSpanPathRuns([
        { t: `${prefix}/src/renderer/src/features/tsp/tsp.css:490-610`, s: "dim" },
        { t: ":raw", s: "dim" },
      ]).get(0)?.text,
    ).toBe(`${prefix}/src/renderer/src/features/tsp/tsp.css:490-610:raw`);
    expect(
      planSpanPathRuns([
        { t: `${prefix}/test/conversation-line-groups.test.ts`, s: "dim" },
        { t: ":raw", s: "dim" },
      ]).get(0)?.text,
    ).toBe(`${prefix}/test/conversation-line-groups.test.ts:raw`);
    expect(wholeSpanPathText(`${prefix}/test/conversation-line-groups.test.ts:raw`)).toBe(
      `${prefix}/test/conversation-line-groups.test.ts:raw`,
    );
  });

  it("does not merge unrelated adjacent spans", () => {
    expect(
      planSpanPathRuns([
        { t: "hello", s: "strong" },
        { t: "world", s: "dim" },
      ]).size,
    ).toBe(0);
    expect(wholeSpanPathText("docs/design/spec/4.5-sidebar.md")).toBe(
      "docs/design/spec/4.5-sidebar.md",
    );
    expect(wholeSpanPathText("hello world")).toBeNull();
  });
});
