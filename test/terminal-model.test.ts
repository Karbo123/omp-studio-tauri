// 多终端标签的键解析和 Studio 终端配色：标签键同时被主进程和渲染进程使用，格式一旦不一致会立刻互相找不到。
import { describe, expect, it } from "vitest";
import {
  TERMINAL_SLOT_SEP,
  terminalSlotBase,
  terminalSlotKey,
  terminalSlotTab,
  type DraftKey,
  type TaskId,
} from "../src/shared/ipc.ts";
import { buildTerminalPalette, chunkInput } from "../src/shared/ui/terminal-model.ts";

describe("terminal slot keys", () => {
  it("round-trips task and draft base keys with tab suffixes", () => {
    const taskId = "task-abc" as TaskId;
    const draft = "new:project-1" as DraftKey;
    const taskSlot = terminalSlotKey(taskId, "2");
    const draftSlot = terminalSlotKey(draft, "17");
    expect(taskSlot).toBe(`task-abc${TERMINAL_SLOT_SEP}2`);
    expect(draftSlot).toBe(`new:project-1${TERMINAL_SLOT_SEP}17`);
    expect(terminalSlotBase(taskSlot)).toBe(taskId);
    expect(terminalSlotBase(draftSlot)).toBe(draft);
    expect(terminalSlotTab(taskSlot)).toBe("2");
    expect(terminalSlotTab(draftSlot)).toBe("17");
    // 没有标签后缀的基础键原样返回基础键，tab 为 null（关闭整组 / 旧调用兼容）。
    expect(terminalSlotBase("task-1")).toBe("task-1");
    expect(terminalSlotTab("task-1")).toBeNull();
  });
});

describe("terminal palette", () => {
  it("uses the Studio tool surface for the xterm background", () => {
    const tokens: Record<string, string> = {
      "--bg-tool": "rgb(31, 31, 29)",
      "--text": "rgb(233, 233, 230)",
      "--text-2": "rgb(168, 167, 162)",
      "--text-3": "rgb(145, 143, 138)",
      "--accent": "rgb(164, 139, 255)",
      "--selection-bg": "rgba(164, 139, 255, 0.3)",
    };
    const palette = buildTerminalPalette((token) => tokens[token] ?? "rgb(128, 128, 128)");
    expect(palette.background).toBe("rgb(31, 31, 29)");
    expect(palette.foreground).toBe("rgb(233, 233, 230)");
  });
});

describe("terminal input chunking", () => {
  it("does not split surrogate pairs at the limit", () => {
    expect(chunkInput("ab😀cd", 4)).toEqual(["ab😀", "cd"]);
    expect(chunkInput("abcd", 2)).toEqual(["ab", "cd"]);
  });
});
