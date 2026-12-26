// 切换分支对话框的选项：搜索本地分支和当地没有的远端分支；输入新名字且没有同名分支时最后一项是新建。
import { describe, expect, it } from "vitest";
import { chooseBranches } from "../src/renderer/src/features/git/branch-model.ts";

const branches = {
  current: "main",
  local: ["main", "功能/新", "release"],
  remote: [
    { ref: "origin/team/远端", name: "team/远端" },
    { ref: "origin/feature", name: "feature" },
  ],
};

describe("chooseBranches", () => {
  it("lists every branch with the current one marked when the query is blank", () => {
    const choice = chooseBranches(branches, "  ");
    expect(choice.local).toEqual([
      { name: "main", current: true },
      { name: "功能/新", current: false },
      { name: "release", current: false },
    ]);
    expect(choice.remote).toEqual(branches.remote);
    expect(choice.create).toBeNull();
  });

  it("filters local names and remote refs case-insensitively", () => {
    expect(chooseBranches(branches, "功能").local).toEqual([{ name: "功能/新", current: false }]);
    const remote = chooseBranches(branches, "TEAM");
    expect(remote.local).toEqual([]);
    expect(remote.remote).toEqual([{ ref: "origin/team/远端", name: "team/远端" }]);
    expect(remote.create).toBe("TEAM");
  });

  it("offers creating only a trimmed name that matches no local or remote branch name", () => {
    expect(chooseBranches(branches, " 新-分支 ").create).toBe("新-分支");
    expect(chooseBranches(branches, "release").create).toBeNull();
    expect(chooseBranches(branches, "team/远端").create).toBeNull();
    // 远端分支的完整 ref 不是本地分支名，仍可新建（和官方行为一致）。
    expect(chooseBranches(branches, "origin/main").create).toBe("origin/main");
    // 本地没有的远端分支名（不带 remote 前缀）也算已存在。
    expect(chooseBranches(branches, "feature").create).toBeNull();
    // 同名远端分支本身不在本地：仍允许新建同名本地分支。
    expect(chooseBranches(branches, "feature").remote).toEqual([{ ref: "origin/feature", name: "feature" }]);
  });

  it("marks no local branch current on detached HEAD", () => {
    expect(chooseBranches({ ...branches, current: null }, "").local.some((item) => item.current)).toBe(false);
  });
});
