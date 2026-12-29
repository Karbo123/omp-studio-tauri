// 草稿文件夹菜单的项目排序（纯函数）：和侧栏路径视图一致，默认文件夹单独第一（调用方画），这里只管其余已打开文件夹：
// 排除移出列表（hidden）的目录和默认文件夹；置顶按 pinnedFolders 的顺序排最前，其余按 folderOrder，
// 还没记进 folderOrder 的新文件夹排最前（同 shared/ui/sidebar-model.ts 的 buildPathFolders）。
import type { Project } from "../../../../shared/ipc.ts";
import { folderKey } from "../../../../shared/ui/sidebar-model.ts";
import { isDefaultFolder } from "./default-folder.ts";

export function orderDraftProjects(
  projects: readonly Project[],
  chatsDir: string | null,
  pinnedFolders: readonly string[],
  folderOrder: readonly string[],
): Project[] {
  const shown = projects.filter(
    (candidate) => !candidate.hidden && !(chatsDir !== null && isDefaultFolder(candidate.path, chatsDir)),
  );
  const byKey = new Map(shown.map((candidate) => [folderKey(candidate.path), candidate]));
  const used = new Set<string>();
  const pinned: Project[] = [];
  for (const key of pinnedFolders) {
    const hit = byKey.get(key);
    if (hit !== undefined && !used.has(hit.id)) {
      pinned.push(hit);
      used.add(hit.id);
    }
  }
  const position = new Map(folderOrder.map((key, index) => [key, index]));
  const rest = shown
    .filter((candidate) => !used.has(candidate.id))
    .sort((a, b) => {
      const pa = position.get(folderKey(a.path));
      const pb = position.get(folderKey(b.path));
      if ((pa === undefined) !== (pb === undefined)) return pa === undefined ? -1 : 1;
      return (pa ?? 0) - (pb ?? 0);
    });
  return [...pinned, ...rest];
}
