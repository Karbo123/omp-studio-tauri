// 任务行、历史会话行、项目头和批量选择的菜单内容与动作（spec §4.2、§4.3）。返回要渲染的菜单元素和打开函数。
// 任务菜单和顶栏 ⋯ 是同一份（task-menu.tsx）；批量菜单只提供置顶 / 归档 / 删除。
import { useCallback, useMemo, useRef, useState, type ReactNode } from "react";
import type { TFunction } from "../../../../shared/i18n/index.ts";
import type { SessionSummary, TaskId, TaskState } from "../../../../shared/ipc.ts";
import { errorDetail } from "../../../../shared/ui/errors.ts";
import {
  canPinItems,
  pinTarget,
  sessionTitle,
  taskTitle,
  togglePinnedFolder,
  type SidebarFolder,
  type SidebarItem,
} from "../../../../shared/ui/sidebar-model.ts";
import { setPinnedFolders, useShellValue } from "../../app/shell-store.ts";
import { Branch, Close, CopyIcon, Folder, Pin, Restart, Trash } from "../../icons.tsx";
import { Menu, type MenuAnchor, type MenuEntry } from "../../ui/Menu.tsx";
import { pushToast } from "../dialogs/index.ts";
import { cleanupOrphans } from "../git/git-actions.ts";
import { archiveEntriesWithUndo, archiveItemsWithUndo } from "./archive-store.ts";
import { batchPin } from "./batch-actions.ts";
import { confirmDelete, confirmDeleteMany, type DeleteTarget } from "./delete-session.tsx";
import { ArchiveIcon } from "./icons.tsx";
import { refreshProjects } from "./projects-store.ts";
import { attempt, buildTaskMenu } from "./task-menu.tsx";
import { isTaskPinned, refreshHistorySessions } from "./use-history-sessions.ts";

interface OpenMenu {
  anchor: MenuAnchor;
  items: MenuEntry[];
  label: string;
  testId?: string | undefined;
}

interface MenusOptions {
  t: TFunction;
  selectedTaskId: TaskId | null;
  /** 全部会话：用来把任务映射到挂在它上面的会话、算批量置顶是否可用。 */
  sessions: readonly SessionSummary[];
  /** 任务所属会话 id；任务还没有会话为 null。 */
  sessionIdOfTask(taskId: TaskId): string | null;
  /** 会话当前的语义文件夹归属（null = 未分类）。 */
  sessionFolderId(sessionId: string): string | null;
  /** 批量动作发起时调用：清空选择并退出多选模式。 */
  onBatchStart(): void;
  onRename(task: TaskState): void;
  /** 从任务菜单打开项目级 Chat Graph。 */
  onOpenChatGraph(task: TaskState): void;
}

/** 会话恢复不成任务时（目录没了、会话文件不在）的菜单：只放不依赖任务的动作，第一项写明原因。
 *  以前这里只弹一个 toast，用户看到的是一行"⋯ 点了没反应"。 */
function buildSessionFallbackMenu(
  t: TFunction,
  session: SessionSummary,
  reason: string,
  selectedTaskId: TaskId | null,
): MenuEntry[] {
  return [
    {
      id: "restart",
      label: t("task.restart"),
      icon: <Restart />,
      disabled: true,
      disabledReason: reason,
      onSelect: () => {},
    },
    {
      id: "archive",
      label: t("task.archive"),
      icon: <ArchiveIcon />,
      onSelect: () =>
        archiveEntriesWithUndo([{ kind: "session", sessionId: session.id }], selectedTaskId, t),
    },
    {
      id: "copyId",
      label: t("task.copyId"),
      icon: <CopyIcon />,
      onSelect: () =>
        void attempt(t, async () => {
          await navigator.clipboard.writeText(session.id);
          pushToast({ message: t("common.copied") });
        }),
    },
    { kind: "separator", id: "sep-delete" },
    {
      id: "delete",
      label: t("task.delete"),
      icon: <Trash />,
      tone: "danger",
      testId: "task-menu-delete",
      onSelect: () => confirmDelete({ kind: "session", sessionId: session.id, title: sessionTitle(session) ?? "" }),
    },
  ];
}

function deleteTargetOf(item: SidebarItem, t: TFunction): DeleteTarget {
  if (item.kind === "task") {
    return { kind: "task", taskId: item.task.id, title: taskTitle(item.task) || t("task.untitled") };
  }
  return { kind: "session", sessionId: item.session.id, title: sessionTitle(item.session) ?? t("task.untitled") };
}

/** 批量操作菜单：仅置顶 / 取消置顶、归档、删除会话…。 */
export function buildBatchMenu(options: {
  t: TFunction;
  items: readonly SidebarItem[];
  taskSessions: ReadonlyMap<TaskId, SessionSummary>;
  selectedTaskId: TaskId | null;
  onBatchStart(): void;
}): MenuEntry[] {
  const { t, items, selectedTaskId, onBatchStart } = options;
  const target = pinTarget(items);
  const canPin = canPinItems(items, options.taskSessions);
  return [
    {
      id: "pin",
      label: t(target === "pin" ? "task.pin" : "task.unpin"),
      icon: <Pin />,
      testId: "sidebar-batch-pin",
      disabled: !canPin,
      disabledReason: canPin ? undefined : t("sidebar.batchPinNoSession"),
      onSelect: () => {
        onBatchStart();
        void batchPin(items, t);
      },
    },
    {
      id: "archive",
      label: t("task.archive"),
      icon: <ArchiveIcon />,
      testId: "sidebar-batch-archive",
      onSelect: () => {
        onBatchStart();
        archiveItemsWithUndo(items, selectedTaskId, t);
      },
    },
    { kind: "separator", id: "sep-delete" },
    {
      id: "delete",
      label: t("task.delete"),
      icon: <Trash />,
      tone: "danger",
      testId: "sidebar-batch-delete",
      onSelect: () => {
        onBatchStart();
        confirmDeleteMany(items.map((item) => deleteTargetOf(item, t)));
      },
    },
  ];
}

export function useSidebarMenus({
  t,
  selectedTaskId,
  sessions,
  sessionIdOfTask,
  sessionFolderId,
  onBatchStart,
  onRename,
  onOpenChatGraph,
}: MenusOptions): {
  menu: ReactNode;
  openTaskMenu(task: TaskState, anchor: MenuAnchor, explicitSessionId?: string | null): void;
  openSessionMenu(session: SessionSummary, anchor: MenuAnchor): void;
  openFolderMenu(folder: SidebarFolder, anchor: MenuAnchor): void;
  openBatchMenu(items: readonly SidebarItem[], anchor: MenuAnchor): void;
} {
  const [open, setOpen] = useState<OpenMenu | null>(null);
  const pinnedFolders = useShellValue("pinnedFolders");
  const close = useCallback(() => setOpen(null), []);
  const taskSessions = useMemo(() => {
    const byTask = new Map<TaskId, SessionSummary>();
    for (const session of sessions) if (session.taskId !== null) byTask.set(session.taskId, session);
    return byTask;
  }, [sessions]);

  const openTaskMenu = (task: TaskState, anchor: MenuAnchor, explicitSessionId?: string | null) => {
    const sessionId = explicitSessionId !== undefined ? explicitSessionId : sessionIdOfTask(task.id);
    setOpen({
      anchor,
      label: t("task.more"),
      items: buildTaskMenu({
        t,
        task,
        pinned: isTaskPinned(task.id),
        selectedTaskId,
        sessionId,
        currentFolderId: sessionId === null ? null : sessionFolderId(sessionId),
        onRename: () => onRename(task),
        onOpenChatGraph: () => onOpenChatGraph(task),
      }),
    });
  };

  const openBatchMenu = (items: readonly SidebarItem[], anchor: MenuAnchor) =>
    setOpen({
      anchor,
      label: t("sidebar.batchMenu"),
      testId: "sidebar-batch-menu",
      items: buildBatchMenu({ t, items, taskSessions, selectedTaskId, onBatchStart }),
    });

  const resuming = useRef(new Set<string>());

  // 历史会话/归档行没有任务 id。要显示与任务行相同的完整菜单，先把会话恢复成任务；
  // 恢复是幂等的（已有任务会直接复用），菜单里的重命名、重开、会话树、请求记录等都依赖任务。
  // 恢复不了（目录没了、会话文件不在）就退到会话自己的菜单：归档、复制 ID、删除仍然能用。
  const openSessionMenu = (session: SessionSummary, anchor: MenuAnchor) => {
    if (resuming.current.has(session.id)) return;
    resuming.current.add(session.id);
    void attempt(t, async () => {
      try {
        const task = await window.studio.resumeSession(session.id);
        void refreshHistorySessions();
        void attempt(t, async () => {
          await refreshProjects();
        });
        // 恢复后的任务可能还没在会话列表里映射到 session.id，直接把它传进菜单（标签 / 语义归属立即可用）。
        openTaskMenu(task, anchor, session.id);
      } catch (error) {
        setOpen({
          anchor,
          label: t("task.more"),
          items: buildSessionFallbackMenu(t, session, errorDetail(error), selectedTaskId),
        });
      } finally {
        resuming.current.delete(session.id);
      }
    });
  };

  // 文件夹头：置顶 / 取消置顶（所有非默认文件夹都有，2026-12-18）；studio 项目再加打开位置、清理工作树、从列表移除。
  const openFolderMenu = (folder: SidebarFolder, anchor: MenuAnchor) => {
    const { project } = folder;
    const pinned = pinnedFolders.includes(folder.key);
    const items: MenuEntry[] = [];
    if (!folder.isDefault) {
      items.push({
        id: "pin",
        label: t(pinned ? "sidebar.unpinFolder" : "sidebar.pinFolder"),
        icon: <Pin />,
        testId: "sidebar-folder-pin",
        onSelect: () => setPinnedFolders(togglePinnedFolder(pinnedFolders, folder.key)),
      });
    }
    if (project !== null) {
      if (items.length > 0) items.push({ kind: "separator", id: "sep-pin" });
      items.push(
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
          // 只藏起来：任务不归档、在跑的照跑；再打开这个文件夹就回来（issue #9）。置顶留着，再打开还在置顶段。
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
      );
    }
    if (items.length === 0) return;
    setOpen({ anchor, label: t("sidebar.projectMenu"), items });
  };

  const menu =
    open === null ? null : (
      <Menu
        anchor={open.anchor}
        items={open.items}
        label={open.label}
        testId={open.testId}
        onClose={close}
      />
    );
  return { menu, openTaskMenu, openSessionMenu, openFolderMenu, openBatchMenu };
}
