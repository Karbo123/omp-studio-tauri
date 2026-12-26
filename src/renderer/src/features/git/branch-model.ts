// 切换分支对话框的选项（纯逻辑，单测覆盖）：按名字子串（不区分大小写）过滤本地分支和远端分支；
// 输入的名字和已有本地 / 远端分支都不重名时，最后一项是"新建分支 <名字>"。
import type { GitBranches } from "../../../../shared/git.ts";

export interface BranchChoice {
  /** 本地分支，当前所在的分支打勾。 */
  local: { name: string; current: boolean }[];
  /** 本地没有的远端分支（ref 如 origin/feature）。 */
  remote: { ref: string; name: string }[];
  /** 输入的新分支名（已去首尾空白）；没输入或已有同名分支时为 null。 */
  create: string | null;
}

export function chooseBranches(branches: GitBranches, query: string): BranchChoice {
  const needle = query.trim();
  const lower = needle.toLowerCase();
  const exists = branches.local.includes(needle) || branches.remote.some((branch) => branch.name === needle);
  return {
    local: branches.local
      .filter((name) => name.toLowerCase().includes(lower))
      .map((name) => ({ name, current: name === branches.current })),
    remote: branches.remote.filter((branch) => branch.ref.toLowerCase().includes(lower)),
    create: needle !== "" && !exists ? needle : null,
  };
}
