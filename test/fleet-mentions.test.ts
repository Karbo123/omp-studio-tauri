import { describe, expect, it } from "vitest";
import { splitMarks } from "../src/renderer/src/markdown/marks.ts";
import { fleetStatusIcon, mdMarks } from "../src/renderer/src/features/tsp/span-tokens.ts";

describe("fleet mention marks", () => {
  it("agent:// 与 job:// 提及保留 id、种类和状态，画成带词色的胶囊", () => {
    const marks = mdMarks([
      { t: "Scout", href: "agent://Scout", status: "running" },
      { t: "7", href: "job://7", status: "failed" },
      { t: "plain", s: "accent" },
    ])!;
    expect(marks.map((mark) => mark.fleet)).toEqual([
      { kind: "agent", id: "Scout", href: "agent://Scout", status: "running" },
      { kind: "job", id: "7", href: "job://7", status: "failed" },
      undefined,
    ]);
    expect(marks[0]!.className).toBe("tsp-fleet tsp-t-info");
    expect(marks[1]!.className).toBe("tsp-fleet tsp-t-error");
    const pieces = splitMarks("see Scout and 7 now", marks).filter((piece) => piece.fleet !== undefined);
    expect(pieces.map((piece) => [piece.text, piece.fleet?.kind, piece.fleet?.status])).toEqual([
      ["Scout", "agent", "running"],
      ["7", "job", "failed"],
    ]);
    expect(fleetStatusIcon("running")).toBe("running");
    expect(fleetStatusIcon("failed")).toBe("failed");
    expect(fleetStatusIcon(undefined)).toBe("activity");
  });

  it("不带状态的提及和空 id 的处理", () => {
    const marks = mdMarks([
      { t: "Scout", href: "agent://Scout" },
      { t: "x", href: "agent://" },
      { t: "y", href: "https://example.com" },
    ])!;
    expect(marks).toHaveLength(1);
    expect(marks[0]!.fleet).toEqual({ kind: "agent", id: "Scout", href: "agent://Scout" });
    expect(marks[0]!.className).toBe("tsp-fleet tsp-t-accent");
  });
});
