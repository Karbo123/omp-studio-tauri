// 侧栏 / 右栏开合与拖对话列宽期间的 hold：只有在最后一个 hold / 拖动结束后才通知 settled（各观察者这时统一量一次）。
import { describe, expect, it, vi } from "vitest";
import {
  holdPaneMotion,
  onPaneMotionSettled,
  paneMotionHeld,
  setColumnDragHeld,
} from "../src/renderer/src/ui/pane-motion.ts";

describe("paneMotionHeld / onPaneMotionSettled", () => {
  it("waits for the last overlapping hold and releases only once", () => {
    expect(paneMotionHeld()).toBe(false);
    const settled = vi.fn();
    const off = onPaneMotionSettled(settled);
    const first = holdPaneMotion();
    const second = holdPaneMotion();
    expect(paneMotionHeld()).toBe(true);
    first();
    expect(settled).not.toHaveBeenCalled();
    first();
    expect(paneMotionHeld()).toBe(true);
    second();
    expect(settled).toHaveBeenCalledTimes(1);
    expect(paneMotionHeld()).toBe(false);
    off();
  });

  it("keeps held while dragging the column and settles when the drag ends", () => {
    const settled = vi.fn();
    const off = onPaneMotionSettled(settled);
    setColumnDragHeld(true);
    expect(paneMotionHeld()).toBe(true);
    const hold = holdPaneMotion();
    hold();
    expect(settled).not.toHaveBeenCalled();
    setColumnDragHeld(false);
    expect(paneMotionHeld()).toBe(false);
    expect(settled).toHaveBeenCalledTimes(1);
    off();
  });

  it("unsubscribe stops future notifications", () => {
    const settled = vi.fn();
    const off = onPaneMotionSettled(settled);
    off();
    const hold = holdPaneMotion();
    hold();
    expect(settled).not.toHaveBeenCalled();
  });
});
