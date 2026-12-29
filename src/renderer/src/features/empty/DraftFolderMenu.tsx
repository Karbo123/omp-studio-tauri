// 新任务草稿输入框下方左侧的文件夹选择（spec §4.7 / §4.14，所有者要求）：点击文件夹标签弹出菜单。
// 上面是已打开的文件夹（同左侧路径视图：默认文件夹第一，其余按置顶 / 文件夹顺序，不含移出列表的；当前项右侧写"当前"），
// 最下面一条"打开文件夹"和侧栏同名按钮走同一个 addProjectAsDraft（弹系统文件夹选择器并切草稿项目）。
// 菜单外观、键盘行为全部复用 ui/Menu；标签样式复用 .place-chip + PathLabel。
import { useMemo, useState } from "react";
import type { Project } from "../../../../shared/ipc.ts";
import { projectLabels } from "../../../../shared/ui/sidebar-model.ts";
import { useShellValue } from "../../app/shell-store.ts";
import { useT } from "../../i18n/use-t.ts";
import { ChevronDown, Folder } from "../../icons.tsx";
import { useAppInfo } from "../../store/index.ts";
import { anchorBelowAtPointer, Menu, type MenuAnchor, type MenuEntry } from "../../ui/Menu.tsx";
import { FolderPlusIcon } from "../sidebar/icons.tsx";
import { useProjectsState } from "../sidebar/projects-store.ts";
import { addProjectAsDraft } from "../sidebar/sidebar-actions.ts";
import { startDraft } from "./actions.ts";
import { isDefaultFolder } from "./default-folder.ts";
import { orderDraftProjects } from "./draft-folders.ts";
import { PathLabel } from "./ProjectLabel.tsx";
import "./empty.css";

/** 草稿状态行的文件夹按钮：图标 + 最后两级路径 + 下拉箭头，点开文件夹菜单。 */
export function DraftFolderButton({ project, path }: { project: Project | null; path: string }) {
  const t = useT();
  const chatsDir = useAppInfo()?.chatsDir ?? null;
  const projectsState = useProjectsState();
  const folderOrder = useShellValue("folderOrder");
  const pinnedFolders = useShellValue("pinnedFolders");
  const [menu, setMenu] = useState<MenuAnchor | null>(null);

  const items = useMemo<MenuEntry[]>(() => {
    const labels = projectLabels(projectsState.list);
    const ordered = orderDraftProjects(
      projectsState.list,
      chatsDir,
      pinnedFolders,
      folderOrder,
    );
    const defaultCurrent =
      project === null || (chatsDir !== null && isDefaultFolder(project.path, chatsDir));
    const next: MenuEntry[] = [];
    if (chatsDir !== null) {
      next.push({
        id: "folder:default",
        label: t("empty.defaultFolder"),
        icon: <Folder />,
        title: chatsDir,
        ...(defaultCurrent ? { shortcut: t("empty.folderCurrent") } : {}),
        testId: "draft-folder-default",
        onSelect: () => startDraft(null),
      });
    }
    for (const candidate of ordered) {
      const current = !defaultCurrent && project?.id === candidate.id;
      next.push({
        id: `folder:${candidate.id}`,
        label: labels.get(candidate.id) ?? candidate.name,
        icon: <Folder />,
        title: candidate.path,
        ...(current ? { shortcut: t("empty.folderCurrent") } : {}),
        testId: `draft-folder-${candidate.id}`,
        onSelect: () => startDraft(candidate.id),
      });
    }
    next.push({ kind: "separator", id: "sep-open" });
    next.push({
      id: "open-folder",
      label: t("sidebar.openFolder"),
      icon: <FolderPlusIcon />,
      testId: "draft-folder-open",
      onSelect: () => void addProjectAsDraft(t),
    });
    return next;
  }, [project, projectsState.list, chatsDir, folderOrder, pinnedFolders, t]);

  return (
    <>
      <button
        type="button"
        className="place-chip"
        data-testid="draft-folder-menu"
        aria-haspopup="menu"
        aria-expanded={menu !== null}
        aria-label={`${t("empty.folderMenu")} · ${path}`}
        title={path}
        onClick={(event) => setMenu(anchorBelowAtPointer(event.currentTarget, event.clientX))}
      >
        <PathLabel path={path} />
        <ChevronDown size={12} />
      </button>
      {menu && <div className="draft-folder-scrim" />}
      {menu && (
        <Menu
          anchor={menu}
          items={items}
          label={t("empty.folderMenu")}
          onClose={() => setMenu(null)}
          testId="draft-folder-picker"
        />
      )}
    </>
  );
}
