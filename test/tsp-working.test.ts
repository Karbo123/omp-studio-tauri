// 运行状态行 / 压缩提示里的私用区图标字形（Nerd Font 等系统字体没有，显示成方框）：
// 状态文字统一经 stripIconGlyphs 去掉，保留可读文字。
import { describe, expect, it } from "vitest";
import { applyMessage, createDocument } from "../src/shared/tsp/document.ts";
import { deriveComposerFacts } from "../src/shared/tsp/composer-facts.ts";
import { deriveWorkingLabel } from "../src/shared/tsp/working.ts";
import type { TspNode, TspOp } from "../src/shared/tsp/tsp.generated.ts";

function add(id: string, parent: string, k: "row" | "col" | "shimmer" | "progress", p: Record<string, unknown>): TspOp {
  return ["add", id, parent, null, { id, k, p } as TspNode];
}

function withWorkingLabel(label: string) {
  const doc = createDocument();
  applyMessage(doc, { verb: "o", body: { id: "s:1", mode: "inline", title: "omp", role: "omp.session" } });
  applyMessage(doc, {
    verb: "f",
    body: {
      sf: "s:1",
      s: 1,
      ops: [
        add("dock", "s:1", "col", {}),
        add("w", "dock", "row", { role: "omp.working" }),
        add("w.label", "w", "shimmer", {
          role: "omp.working.label",
          spans: [{ t: label, s: "muted" }],
        }),
      ],
    },
  });
  return doc;
}

describe("deriveWorkingLabel", () => {
  it("strips private-use icon glyphs before the label text", () => {
    expect(deriveWorkingLabel(withWorkingLabel("\uE123 Soft compacting…"))).toBe("Soft compacting…");
    expect(deriveWorkingLabel(withWorkingLabel("  \uF0E7\uF06A Running sleep 10  "))).toBe("Running sleep 10");
  });
});

describe("deriveComposerFacts compaction label", () => {
  it("strips private-use icon glyphs from the compaction label", () => {
    const doc = withWorkingLabel("\uE0B0 Compacting context…");
    applyMessage(doc, {
      verb: "f",
      body: {
        sf: "s:1",
        s: 2,
        ops: [add("w.progress", "w", "progress", {})],
      },
    });
    expect(deriveComposerFacts(doc).compaction?.label).toBe("Compacting context…");
  });
});
