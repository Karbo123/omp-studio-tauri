// 新任务草稿文件夹菜单的排序：和侧栏路径视图一致（默认文件夹单独画、hidden 不列、置顶按 pinnedFolders、其余按 folderOrder，新文件夹排前）。
import { describe, expect, it } from "vitest";
import type { Project, ProjectId } from "../src/shared/ipc.ts";
import { orderDraftProjects } from "../src/renderer/src/features/empty/draft-folders.ts";
import { folderKey } from "../src/shared/ui/sidebar-model.ts";

function project(id: string, path: string, extra: Partial<Project> = {}): Project {
  const name = path.split(/[\\/]+/).filter((part) => part !== "").pop() ?? path;
  return { id: id as ProjectId, path, name, hidden: false, ...extra };
}

describe("orderDraftProjects", () => {
  const defaultDir = "C:\\Users\\me\\omp-studio\\chats";

  it("lists opened projects in sidebar order and omits hidden / default folders", () => {
    const projects = [
      project("default", defaultDir),
      project("hidden", "C:\\work\\hidden", { hidden: true }),
      project("a", "C:\\work\\a"),
      project("b", "C:\\work\\b"),
      project("c", "C:\\work\\c"),
      project("d", "C:\\work\\d"),
    ];
    const ordered = orderDraftProjects(
      projects,
      defaultDir,
      [folderKey("C:\\work\\b"), folderKey(defaultDir), folderKey("C:\\work\\hidden"), folderKey("C:\\work\\b")],
      [folderKey("C:\\work\\c"), folderKey("C:\\work\\a")],
    );
    expect(ordered.map((item) => item.id)).toEqual(["b", "d", "c", "a"]);
  });

  it("ignores pins that no longer match a visible project", () => {
    const projects = [project("a", "C:\\work\\a"), project("b", "C:\\work\\b")];
    const ordered = orderDraftProjects(
      projects,
      defaultDir,
      [folderKey("C:\\work\\removed"), folderKey("C:\\work\\b")],
      [folderKey("C:\\work\\a")],
    );
    expect(ordered.map((item) => item.id)).toEqual(["b", "a"]);
  });

  it("keeps project order when neither pinned nor in folderOrder", () => {
    const projects = [project("a", "C:\\work\\a"), project("b", "C:\\work\\b")];
    const ordered = orderDraftProjects(projects, null, [], []);
    expect(ordered.map((item) => item.id)).toEqual(["a", "b"]);
  });
});
