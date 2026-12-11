// 任务行、历史会话行和项目头的菜单内容与动作（spec §4.2、§4.3）。返回要渲染的菜单元素和打开函数。
// 任务菜单和顶栏 ⋯ 是同一份（task-menu.tsx）。
import { useCallback, useRef, useState, type ReactNode } from "react";
import type { TFunction } from "../../../../shared/i18n/index.ts";
import type { Project, SessionSummary, TaskId, TaskState } from "../../../../shared/ipc.ts";
import { Branch, Close, Folder } from "../../icons.tsx";
import { Menu, type MenuAnchor, type MenuEntry } from "../../ui/Menu.tsx";
import { cleanupOrphans } from "../git/git-actions.ts";
import { refreshProjects } from "./projects-store.ts";
import { attempt, buildTaskMenu } from "./task-menu.tsx";
import { isTaskPinned, refreshHistorySessions } from "./use-history-sessions.ts";

interface OpenMenu {
  anchor: MenuAnchor;
  items: MenuEntry[];
  label: string;
}

interface MenusOptions {
  t: TFunction;
  selectedTaskId: TaskId | null;
  onRename(task: TaskState): void;
  /** 从任务菜单打开项目级 Chat Graph。 */
  onOpenChatGraph(task: TaskState): void;
}

export function useSidebarMenus({ t, selectedTaskId, onRename, onOpenChatGraph }: MenusOptions): {
  menu: ReactNode;
  openTaskMenu(task: TaskState, anchor: MenuAnchor): void;
  openSessionMenu(session: SessionSummary, anchor: MenuAnchor): void;
  openProjectMenu(project: Project, anchor: MenuAnchor): void;
} {
  const [open, setOpen] = useState<OpenMenu | null>(null);
  const close = useCallback(() => setOpen(null), []);

  const openTaskMenu = (task: TaskState, anchor: MenuAnchor) =>
    setOpen({
      anchor,
      label: t("task.more"),
      items: buildTaskMenu({
        t,
        task,
        pinned: isTaskPinned(task.id),
        selectedTaskId,
        onRename: () => onRename(task),
        onOpenChatGraph: () => onOpenChatGraph(task),
      }),
    });

  const resuming = useRef(new Set<string>());

  // 历史会话/归档行没有任务 id。要显示与任务行相同的完整菜单，先把会话恢复成任务；
  // 恢复是幂等的（已有任务会直接复用），菜单里的重命名、重开、会话树、请求记录等都依赖任务。
  const openSessionMenu = (session: SessionSummary, anchor: MenuAnchor) => {
    if (resuming.current.has(session.id)) return;
    resuming.current.add(session.id);
    void attempt(t, async () => {
      try {
        const task = await window.studio.resumeSession(session.id);
        refreshHistorySessions();
        void attempt(t, async () => {
          await refreshProjects();
        });
        openTaskMenu(task, anchor);
      } finally {
        resuming.current.delete(session.id);
      }
    });
  };

  const openProjectMenu = (project: Project, anchor: MenuAnchor) =>
    setOpen({
      anchor,
      label: t("sidebar.projectMenu"),
      items: [
        {
          id: "reveal",
          label: t("project.reveal"),
          icon: <Folder />,
          onSelect: () => void attempt(t, () => window.studio.revealProject(project.id)),
        },
        {
          id: "cleanupWorktrees",
          label: t("git.menu.cleanup"),
          icon: <Branch />,
          onSelect: () => void cleanupOrphans(t, project.id),
        },
        { kind: "separator", id: "sep-remove" },
        {
          // 只藏起来：任务不归档、在跑的照跑；再打开这个文件夹就回来（issue #9）。
          id: "remove",
          label: t("project.remove"),
          // × 而不是垃圾桶：只是从列表里拿掉，什么都不删。
          icon: <Close />,
          onSelect: () =>
            void attempt(t, async () => {
              await window.studio.removeProject(project.id);
              await refreshProjects();
            }),
        },
      ],
    });

  const menu =
    open === null ? null : <Menu anchor={open.anchor} items={open.items} label={open.label} onClose={close} />;
  return { menu, openTaskMenu, openSessionMenu, openProjectMenu };
}
