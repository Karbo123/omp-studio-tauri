// Menu 位置计算：右键菜单按“右下 → 右上 → 左下 → 左上”找能完整放下的方向，都不行才限高滚动（取可用高度最大的一侧）；
// 按钮菜单仍贴按钮。
import { describe, expect, it } from "vitest";
import { placeMenu } from "../src/renderer/src/ui/menu-place.ts";

const viewport = { width: 1200, height: 800 };

describe("placeMenu", () => {
  it("right-click: prefers bottom-right when the menu fits there", () => {
    expect(placeMenu({ x: 100, y: 200 }, 200, 300, viewport)).toEqual({ left: 100, top: 200, maxHeight: undefined });
  });

  it("right-click: flips above when only the top side fits", () => {
    // below = 192 < 507; above = 592 >= 507 -> bottom-left of the menu at the cursor
    expect(placeMenu({ x: 100, y: 600 }, 200, 507, viewport)).toEqual({ left: 100, top: 93, maxHeight: undefined });
  });

  it("right-click: flips to the left when the menu does not fit to the right", () => {
    expect(placeMenu({ x: 1100, y: 200 }, 200, 300, viewport)).toEqual({ left: 900, top: 200, maxHeight: undefined });
  });

  it("right-click: scrolls on the side with the most height when no direction fits", () => {
    // above = 292 > below = 92 -> bottom of the menu at the cursor, height 292
    expect(placeMenu({ x: 600, y: 300 }, 200, 507, { width: 1200, height: 400 })).toEqual({
      left: 600,
      top: 8,
      maxHeight: 292,
    });
    // below = 592 > above = 192 -> top-left at the cursor, height 592
    expect(placeMenu({ x: 100, y: 200 }, 200, 700, viewport)).toEqual({ left: 100, top: 200, maxHeight: 592 });
  });

  it("right-click: keeps the scroll fallback inside the viewport", () => {
    expect(placeMenu({ x: 1150, y: 300 }, 200, 507, { width: 1200, height: 400 })).toEqual({
      left: 950,
      top: 8,
      maxHeight: 292,
    });
  });

  it("bottom-bar pointer menus open above the clicked x and clamp inside the viewport", () => {
    expect(placeMenu({ x: 700, y: 780, flipY: 740 }, 350, 360, { width: 1000, height: 800 })).toEqual({
      left: 642,
      top: 380,
      maxHeight: undefined,
    });
    expect(placeMenu({ x: 120, y: 780, flipY: 740 }, 350, 360, { width: 1000, height: 800 })).toEqual({
      left: 120,
      top: 380,
      maxHeight: undefined,
    });
  });

  it("button menus stay anchored below the button, then above it, then scroll", () => {
    expect(placeMenu({ x: 100, y: 100, flipY: 60 }, 200, 300, viewport)).toEqual({
      left: 100,
      top: 100,
      maxHeight: undefined,
    });
    expect(placeMenu({ x: 100, y: 700, flipY: 690 }, 200, 300, viewport)).toEqual({
      left: 100,
      top: 390,
      maxHeight: undefined,
    });
    expect(placeMenu({ x: 100, y: 700, flipY: 100 }, 200, 300, viewport)).toEqual({
      left: 100,
      top: 700,
      maxHeight: 92,
    });
    expect(placeMenu({ x: 100, y: 400, flipY: 500 }, 200, 600, viewport)).toEqual({
      left: 100,
      top: 8,
      maxHeight: 492,
    });
  });
});
