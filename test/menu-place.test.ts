// Menu 位置计算：右键菜单贴鼠标（放不下自己滚、贴底才翻上去），按钮菜单仍贴按钮。
import { describe, expect, it } from "vitest";
import { placeMenu } from "../src/renderer/src/ui/menu-place.ts";

const viewport = { width: 1200, height: 800 };

describe("placeMenu", () => {
  it("right-click: top-left at the cursor when the menu fits below", () => {
    expect(placeMenu({ x: 100, y: 200 }, 200, 300, viewport)).toEqual({ left: 100, top: 200, maxHeight: undefined });
  });

  it("right-click: keeps the top-left at the cursor and scrolls when the menu is taller than the space below", () => {
    // below = 800 - 8 - 400
    expect(placeMenu({ x: 100, y: 400 }, 200, 507, viewport)).toEqual({ left: 100, top: 400, maxHeight: 392 });
  });

  it("right-click: flips above the cursor when less than the minimum fits below", () => {
    // below = 42 < 120; above = 742 >= 507 -> bottom stays at the cursor
    expect(placeMenu({ x: 100, y: 750 }, 200, 507, viewport)).toEqual({ left: 100, top: 243, maxHeight: undefined });
  });

  it("right-click: pins to the top edge with a scroll when neither side fits", () => {
    expect(placeMenu({ x: 100, y: 380 }, 200, 507, { width: 1200, height: 400 })).toEqual({
      left: 100,
      top: 8,
      maxHeight: 384,
    });
  });

  it("clamps horizontally to the viewport, including right-aligned anchors", () => {
    expect(placeMenu({ x: 1150, y: 100 }, 200, 300, viewport)).toEqual({ left: 992, top: 100, maxHeight: undefined });
    expect(placeMenu({ x: 1150, y: 100, align: "end" }, 200, 300, viewport)).toEqual({
      left: 950,
      top: 100,
      maxHeight: undefined,
    });
  });

  it("button menus stay anchored below the button, then above it, then scroll", () => {
    // fits below
    expect(placeMenu({ x: 100, y: 100, flipY: 60 }, 200, 300, viewport)).toEqual({
      left: 100,
      top: 100,
      maxHeight: undefined,
    });
    // below = 92 < 300, above = 682 >= 300 -> above the button
    expect(placeMenu({ x: 100, y: 700, flipY: 690 }, 200, 300, viewport)).toEqual({
      left: 100,
      top: 390,
      maxHeight: undefined,
    });
    // both sides too short, below is not smaller than above -> scroll below
    expect(placeMenu({ x: 100, y: 700, flipY: 100 }, 200, 300, viewport)).toEqual({
      left: 100,
      top: 700,
      maxHeight: 92,
    });
    // both sides too short, above is larger -> scroll above
    expect(placeMenu({ x: 100, y: 400, flipY: 500 }, 200, 600, viewport)).toEqual({
      left: 100,
      top: 8,
      maxHeight: 492,
    });
  });
});
