import { describe, expect, it } from "vitest";
import { discardRemovesFile } from "../src/shared/git.ts";
import { groupChanges } from "../src/shared/ui/review-model.ts";

describe("评审丢弃整个文件的确认文案依据", () => {
  it("没有提交、或暂存区是新增/复制时，丢弃会把文件从磁盘删掉", () => {
    expect(discardRemovesFile(null, false)).toBe(true);
    expect(discardRemovesFile("added", true)).toBe(true);
    expect(discardRemovesFile("copied", true)).toBe(true);
    expect(discardRemovesFile("modified", true)).toBe(false);
    expect(discardRemovesFile(null, true)).toBe(false);
  });

  it("已暂存的新文件在未暂存一侧也带着暂存区状态，丢弃时按它判断", () => {
    const groups = groupChanges([
      { path: "new.txt", oldPath: null, staged: "added", unstaged: "modified" },
      { path: "old.txt", oldPath: null, staged: null, unstaged: "modified" },
    ]);
    const entries = groups.flatMap((group) => group.entries);
    expect(entries.find((entry) => entry.area === "unstaged" && entry.path === "new.txt")?.staged).toBe("added");
    expect(entries.find((entry) => entry.area === "staged" && entry.path === "new.txt")?.staged).toBe("added");
    expect(entries.find((entry) => entry.path === "old.txt")?.staged).toBeNull();
  });
});
