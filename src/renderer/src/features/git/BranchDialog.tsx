// 切换分支（Git 菜单"切换分支…"）：搜索框 + 选择菜单。本地分支在前（当前的打 ✓），下面是本地没有的远端分支；
// 输入的名字没有对应分支时最后一项是"新建分支 <名字>"。Enter 选第一项，↓ 进列表。选了就 `git switch`（主进程，不带 force）。
import { useEffect, useRef, useState, type KeyboardEvent } from "react";
import type { GitBranches, GitSwitchTarget } from "../../../../shared/git.ts";
import type { TaskId } from "../../../../shared/ipc.ts";
import { useT } from "../../i18n/use-t.ts";
import { Search } from "../../icons.tsx";
import { TextField } from "../../ui/controls.tsx";
import { Dialog } from "../../ui/Dialog.tsx";
import { reportError } from "../../ui/errors.ts";
import { MenuList, type MenuAction, type MenuEntry } from "../../ui/Menu.tsx";
import { chooseBranches } from "./branch-model.ts";
import { switchBranch } from "./git-actions.ts";
import { closeGitDialog } from "./git-dialog-store.ts";

export function BranchDialog({ taskId, open }: { taskId: TaskId; open: boolean }) {
  const t = useT();
  const [branches, setBranches] = useState<GitBranches | null>(null);
  const [query, setQuery] = useState("");
  const list = useRef<HTMLDivElement>(null);

  useEffect(() => {
    let live = true;
    window.studio
      .listGitBranches(taskId)
      .then((result) => {
        if (live) setBranches(result);
      })
      .catch((error: unknown) => {
        if (!live) return;
        reportError(t, error);
        closeGitDialog();
      });
    return () => {
      live = false;
    };
  }, [taskId, t]);

  const pick = (target: GitSwitchTarget | null) => {
    closeGitDialog();
    if (target !== null) void switchBranch(t, taskId, target);
  };

  const actions: MenuAction[] = [];
  const entries: MenuEntry[] = [];
  if (branches !== null) {
    const choice = chooseBranches(branches, query);
    for (const item of choice.local) {
      const action: MenuAction = {
        id: `local:${item.name}`,
        label: item.name,
        checked: item.current,
        testId: "git-branch-local",
        onSelect: () => pick(item.current ? null : { kind: "local", name: item.name }),
      };
      actions.push(action);
      entries.push(action);
    }
    const remote = choice.remote;
    if (remote.length > 0) entries.push({ kind: "label", id: "remote", label: t("git.branch.remote") });
    for (const branch of remote) {
      const action: MenuAction = {
        id: `remote:${branch.ref}`,
        label: branch.ref,
        checked: false,
        testId: "git-branch-remote",
        onSelect: () => pick({ kind: "remote", ref: branch.ref }),
      };
      actions.push(action);
      entries.push(action);
    }
    const createName = choice.create;
    if (createName !== null) {
      const action: MenuAction = {
        id: "create",
        label: t("git.branch.create", { name: createName }),
        checked: false,
        testId: "git-branch-create",
        onSelect: () => pick({ kind: "create", name: createName }),
      };
      if (entries.length > 0) entries.push({ kind: "separator", id: "sep-create" });
      actions.push(action);
      entries.push(action);
    }
  }

  const onKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    if (event.key === "Enter" && !event.nativeEvent.isComposing) {
      event.preventDefault();
      actions[0]?.onSelect();
    } else if (event.key === "ArrowDown") {
      event.preventDefault();
      list.current?.querySelector<HTMLElement>('[role^="menuitem"]')?.focus();
    }
  };

  return (
    <Dialog open={open} onClose={closeGitDialog} title={t("git.branch.title")} testId="git-branch-dialog" lockHeight>
      <TextField
        type="search"
        width="100%"
        leading={<Search size={14} />}
        value={query}
        placeholder={t("git.branch.search")}
        aria-label={t("git.branch.search")}
        data-autofocus=""
        onChange={setQuery}
        onKeyDown={onKeyDown}
        testId="git-branch-search"
      />
      <div ref={list} className="git-branch-list ui-scroll-fade">
        {entries.length > 0 && (
          <MenuList items={entries} label={t("git.branch.title")} onPicked={() => undefined} testId="git-branch-menu" />
        )}
      </div>
    </Dialog>
  );
}
