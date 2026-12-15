import { describe, expect, it } from "vitest";
import { colorHue } from "../src/renderer/src/ui/theme-hue.ts";
import { markHueOffset } from "../src/renderer/src/features/tsp/interactive/picker-model.ts";

describe("theme hue anchor", () => {
  it("extracts hue from hex and rgb accent colors", () => {
    expect(colorHue("#a48bff")).toBe(253);
    expect(colorHue("#3D5CF2")).toBe(230);
    expect(colorHue("rgb(107, 136, 255)")).toBe(228);
    expect(colorHue("rgba(164, 139, 255, 0.5)")).toBe(253);
    expect(colorHue("  #cc3a70  ")).toBe(338);
  });

  it("returns null for achromatic or unknown values", () => {
    expect(colorHue("#808080")).toBeNull();
    expect(colorHue("")).toBeNull();
    expect(colorHue("not-a-color")).toBeNull();
  });

  it("keeps picker mark hue offsets stable and inside the theme window", () => {
    for (const seed of ["local/deepseek", "anthropic/claude", "openai", "provider:google"]) {
      const offset = markHueOffset(seed);
      expect(Number.isInteger(offset)).toBe(true);
      expect(offset).toBeGreaterThanOrEqual(-90);
      expect(offset).toBeLessThanOrEqual(90);
      expect(markHueOffset(seed)).toBe(offset);
    }
    expect(markHueOffset("local/deepseek")).not.toBe(markHueOffset("openai"));
  });
});
