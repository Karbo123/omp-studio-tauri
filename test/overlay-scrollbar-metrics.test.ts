import { describe, expect, it } from "vitest";
import { measureScrollbar } from "../src/renderer/src/ui/scrollbar-metrics.ts";

describe("overlay scrollbar metrics", () => {
  it("is hidden when content fits the viewport", () => {
    expect(measureScrollbar(500, 500, 0, 800).scrollable).toBe(false);
    expect(measureScrollbar(501, 500, 0, 800).scrollable).toBe(false);
    expect(measureScrollbar(800, 500, 50, 800).scrollable).toBe(true);
  });

  it("tracks the full panel height even when the scroller ends above the composer", () => {
    const top = measureScrollbar(2000, 500, 0, 800);
    expect(top.thumbTop).toBe(0);
    expect(top.thumbHeight).toBe(200);
    expect(top.trackHeight).toBe(800);

    const middle = measureScrollbar(2000, 500, 750, 800);
    expect(middle.thumbTop).toBe(300);

    // 滚到底：滑块底边必须贴到加长轨道的底边（面板底边），而不是停在滚动区高度 500。
    const bottom = measureScrollbar(2000, 500, 1500, 800);
    expect(bottom.thumbTop + bottom.thumbHeight).toBe(800);
    expect(bottom.thumbTop).toBeGreaterThan(500 - bottom.thumbHeight);
  });

  it("keeps the old local track behavior and a minimum thumb size", () => {
    const localBottom = measureScrollbar(2000, 500, 1500, 0);
    expect(localBottom.trackHeight).toBe(500);
    expect(localBottom.thumbHeight).toBe(125);
    expect(localBottom.thumbTop + localBottom.thumbHeight).toBe(500);

    const minimum = measureScrollbar(1_000_000, 500, 999_500, 800);
    expect(minimum.thumbHeight).toBe(28);
    expect(minimum.thumbTop + minimum.thumbHeight).toBe(800);
  });

  it("clamps scroll offsets and handles a track shorter than the minimum thumb", () => {
    expect(measureScrollbar(2000, 500, -100, 800).thumbTop).toBe(0);
    expect(measureScrollbar(2000, 500, 9999, 800).thumbTop).toBe(600);

    const tiny = measureScrollbar(2000, 500, 1500, 20);
    expect(tiny.thumbHeight).toBe(20);
    expect(tiny.thumbTop).toBe(0);
  });
});
