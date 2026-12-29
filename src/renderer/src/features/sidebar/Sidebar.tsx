// 侧栏（spec §3.2、第 4 章）：竖排三行（搜索 / 新任务 / 打开文件夹）、"等你确认"条、按视图整理的任务列表
// （路径 / 语义 / 标签 / 最近 / 归档；多选模式批量置顶 / 归档 / 删除）、下半是当前项目的文件区（SidebarFiles）、
// 底部是设置和（更新下载好后才有的）新版本标签。
// 从顶栏下面开始，不画标题栏；底色 --bg-sidebar 与顶栏连成一片。宽度由外层容器给。
import { reportError } from "../../ui/errors.ts";
import { publishVisibleTaskIds } from "./visible-order-store.ts";
import { onStudioCommand } from "../palette/studio-command.ts";
import { memo, useCallback, useDeferredValue, useEffect, useMemo, useRef, useState } from "react";
import type { ProjectId, SessionSummary, TaskId, TaskState } from "../../../../shared/ipc.ts";
import {
  defaultSidebarFilesShare,
  setFolderOrder,
  setPinnedFolders,
  setSidebarFlatten,
  setSidebarView,
  useShellValue,
} from "../../app/shell-store.ts";
import { useLocale, useT } from "../../i18n/use-t.ts";
import { shortcutLabel } from "../../app/platform-keys.ts";
import {
  selectTask,
  showView,
  useAppInfo,
  useDownloadedVersion,
  useMainView,
  useSelectedTaskId,
  useTasksState,
} from "../../store/index.ts";
import { Close } from "../../icons.tsx";
import { Button, IconButton, TextField } from "../../ui/controls.tsx";
import { OverlayScrollbar } from "../../ui/OverlayScrollbar.tsx";
import type { MenuAnchor } from "../../ui/Menu.tsx";
import { useInstallUpdate } from "../settings/use-install-update.tsx";
import { openChatGraph } from "../chat-graph/chat-graph-store.ts";
import { archiveItemsWithUndo, archiveWithUndo, useHiddenSessions, useHiddenTasks } from "./archive-store.ts";
import { batchPin } from "./batch-actions.ts";
import { confirmDeleteMany, type DeleteTarget } from "./delete-session.tsx";
import { FolderPlusIcon, GearIcon, PlusIcon, SearchIcon } from "./icons.tsx";
import { FlatList, FolderList, SidebarViewHead, type SidebarEffectiveView } from "./HistorySection.tsx";
import { SemanticFolders } from "./SemanticFolders.tsx";
import { TagBar } from "./TagBar.tsx";
import {
  defaultOpen,
  flatLimitKey,
  folderNavId,
  initialFlat,
  initialPerFolder,
  moreNavId,
  olderNavId,
  semanticFolderKey,
  semanticFolderNavId,
  semanticUnclassifiedKey,
  semanticUnclassifiedNavId,
  showMoreStep,
} from "./list-view.ts";
import { refreshProjects, useProjectsState } from "./projects-store.ts";
import { addProjectAsDraft, startDraftInFolder } from "./sidebar-actions.ts";
import { startDraft } from "../empty/index.ts";
import { isDefaultFolder } from "../empty/default-folder.ts";
import {
  adoptNewFolders,
  buildArchived,
  buildPathFolders,
  buildRecentItems,
  buildSemanticFolders,
  buildTagsItems,
  canPinItems,
  moveFolder,
  moveKeyInOrder,
  nextWaitingTask,
  orderKeyOfItem,
  pathOrderGroup,
  pinTarget,
  projectLabels,
  rangeKeys,
  sectionFolders,
  semanticOrderGroup,
  semanticUnclassifiedOrderGroup,
  sessionIdOfItem,
  sessionTitle,
  tagsOrderGroup,
  taskTitle,
  tagKey,
  toggleKey,
  usedTags,
  visibleItems,
  waitingTasks,
  type SemanticFolderView,
  type SidebarFolder,
  type SidebarInput,
  type SidebarItem,
} from "../../../../shared/ui/sidebar-model.ts";
import { useCoarseClock } from "./task-time.ts";
import type { RowHandlers, SelectModifiers } from "./TaskRow.tsx";
import { refreshHistorySessions, useHistorySessions, useHistorySessionsLoaded } from "./use-history-sessions.ts";
import { useSidebarMenus } from "./use-sidebar-menus.tsx";
import { OrganizeDialogs } from "./organize-dialogs.tsx";
import { applySidebarOrganize, refreshSidebarOrganize, useSidebarOrganize } from "./sidebar-organize-store.ts";
import { SidebarFiles } from "../file-preview/SidebarFiles.tsx";
import "./sidebar.css";

const noneCollapsed: ReadonlySet<string> = new Set();
const noKeys: ReadonlySet<string> = new Set();
const MAX_SEMANTIC_FOLDER_DEPTH = 4;

function SidebarBody({ selectedTaskId }: { selectedTaskId: TaskId | null }) {
  const t = useT();
  const locale = useLocale();
  const listRef = useRef<HTMLDivElement>(null);
  const view = useMainView();
  const tasksState = useTasksState();
  const downloadedVersion = useDownloadedVersion();
  const installing = useInstallUpdate();
  const projectsState = useProjectsState();
  const hidden = useHiddenTasks();
  const hiddenSessions = useHiddenSessions();
  const organizeState = useSidebarOrganize();
  const organizeData = organizeState.data;
  const chatsDir = useAppInfo()?.chatsDir ?? null;
  const defaultLabel = t("empty.defaultFolder");

  const [openOverride, setOpenOverride] = useState<Record<string, boolean>>({});
  const [limits, setLimits] = useState<Record<string, number>>({});
  // 收起了分叉的行（SidebarItem.key）：默认都展开；和文件夹的展开状态一样只在内存，重开应用回到全部展开。
  const [collapsedForks, setCollapsedForks] = useState<ReadonlySet<string>>(() => new Set());
  // 语义文件夹的收起状态：默认全部展开；只在内存。
  const [semanticCollapsed, setSemanticCollapsed] = useState<ReadonlySet<string>>(() => new Set());
  // 路径视图底部的"更早"展开着：和文件夹的展开一样只在内存，默认收起。
  const [olderOpen, setOlderOpen] = useState(false);
  const [createFolderSignal, setCreateFolderSignal] = useState(0);
  const [tabStop, setTabStop] = useState("");
  const [renamingId, setRenamingId] = useState<TaskState["id"] | null>(null);
  const [selectedTags, setSelectedTags] = useState<string[]>([]);
  // 斜杠命令 /rename（不带新名字）：当前任务的行进入就地改名；侧栏收起时 App 同时把它展开。
  useEffect(
    () =>
      onStudioCommand((command) => {
        if (command === "rename" && selectedTaskId !== null) setRenamingId(selectedTaskId);
      }),
    [selectedTaskId],
  );
  const [query, setQuery] = useState("");
  const searching = query.trim() !== "";
  // 任务列表变了（新建、恢复、第一轮结束后会话挂上任务、回溯换会话文件）就重取历史会话，挂上任务的会话从历史里消失。
  const historyKey = useMemo(
    () =>
      tasksState.list
        .map((task) => `${task.id}:${task.lastTurn === null ? 0 : 1}:${task.sessionFile ?? ""}`)
        .join(","),
    [tasksState.list],
  );

  useEffect(() => {
    void refreshProjects();
    refreshSidebarOrganize();
    // 拖入文件夹时主进程已经把它加入项目。
    return window.studio.onProjectDropped(() => void refreshProjects());
  }, []);
  // 恢复历史会话会让主进程自动加入新项目、重新显示移出列表的项目：任务指向列表里没有的项目时重新取一次。
  const unknownProject = useMemo(
    () =>
      projectsState.loaded &&
      tasksState.list.some((task) => !projectsState.list.some((project) => project.id === task.projectId)),
    [projectsState, tasksState.list],
  );
  useEffect(() => {
    if (unknownProject) void refreshProjects();
  }, [unknownProject]);

  const sidebarView = useShellValue("sidebarView");
  const flatten = useShellValue("sidebarFlatten");
  const filesOpen = useShellValue("sidebarFilesOpen");
  const filesShare = useShellValue("sidebarFilesShare") ?? defaultSidebarFilesShare;
  const folderOrder = useShellValue("folderOrder");
  const pinnedFolders = useShellValue("pinnedFolders");
  const shellLoaded = useShellValue("loaded");
  const sessions = useHistorySessions(searching, historyKey);
  const sessionsLoaded = useHistorySessionsLoaded();
  const [refreshingList, setRefreshingList] = useState(false);
  const refreshList = () => {
    if (refreshingList) return;
    setRefreshingList(true);
    refreshSidebarOrganize();
    void Promise.allSettled([refreshHistorySessions(), refreshProjects()]).finally(() => setRefreshingList(false));
  };
  // "归档"不记进外壳状态：重开应用回到平常的列表。最后一条归档的恢复后自己回到平常的列表。
  const [showArchived, setShowArchived] = useState(false);
  const hasArchived = useMemo(() => sessions.some((session) => session.archived), [sessions]);
  const effectiveView: SidebarEffectiveView = showArchived && hasArchived ? "archived" : sidebarView;
  useEffect(() => {
    if (!hasArchived && showArchived) setShowArchived(false);
  }, [hasArchived, showArchived]);

  const baseInput = useMemo<SidebarInput>(
    () => ({
      projects: projectsState.list,
      tasks: tasksState.list,
      sessions,
      hidden,
      query,
      defaultCwd: chatsDir,
      folderOrder,
      hiddenSessions,
      flatten,
      itemOrder: organizeData.itemOrder,
    }),
    [
      projectsState.list,
      tasksState.list,
      sessions,
      hidden,
      query,
      chatsDir,
      folderOrder,
      hiddenSessions,
      flatten,
      organizeData.itemOrder,
    ],
  );
  const folders = useMemo(() => buildPathFolders(baseInput), [baseInput]);
  const archived = useMemo(() => buildArchived({ sessions, query }), [sessions, query]);
  const recent = useMemo(() => buildRecentItems(baseInput), [baseInput]);
  const semanticTree = useMemo(
    () => buildSemanticFolders(baseInput, organizeData, sessions, flatten),
    [baseInput, organizeData, sessions, flatten],
  );
  const tagList = useMemo(() => usedTags(baseInput, organizeData, sessions), [baseInput, organizeData, sessions]);
  const tagItems = useMemo(
    () => buildTagsItems(baseInput, organizeData, selectedTags, sessions, flatten),
    [baseInput, organizeData, selectedTags, sessions, flatten],
  );
  const allTagItems = useMemo(
    () => (effectiveView === "tags" ? buildTagsItems(baseInput, organizeData, [], sessions, flatten) : []),
    [effectiveView, baseInput, organizeData, sessions, flatten],
  );

  // 标签字典变短（最后一个会话移除了标签）时，把已选筛选里的旧名字丢掉。
  useEffect(() => {
    setSelectedTags((current) => {
      const keys = new Set(organizeData.tags.map(tagKey));
      const next = current.filter((tag) => keys.has(tagKey(tag)));
      return next.length === current.length ? current : next;
    });
  }, [organizeData.tags]);

  // 新出现的文件夹（新开的项目、终端里新目录的会话）一出现就记进顺序的最前面，之后不再因为活动挪动。
  // 等项目、任务、历史会话、外壳状态都读回来再记：否则还没读到的目录会被当成新的，存盘的顺序也会被默认值盖掉。
  const ready = shellLoaded && projectsState.loaded && tasksState.loaded && sessionsLoaded && chatsDir !== null;
  useEffect(() => {
    if (!ready || searching) return;
    const next = adoptNewFolders(folderOrder, folders);
    if (next !== null) setFolderOrder(next);
  }, [ready, searching, folderOrder, folders]);

  // 置顶段（ShellState.pinnedFolders）在最上面，很久没动的收进底部的"更早"（2026-12-18）。"现在"按小时取，时钟每跳一次不重算。
  const hourNow = useCoarseClock((now) => Math.floor(now / 3_600_000)) * 3_600_000;
  const sections = useMemo(
    () => sectionFolders(folders, pinnedFolders, hourNow, selectedTaskId, searching),
    [folders, pinnedFolders, hourNow, selectedTaskId, searching],
  );
  const defaultFolder = useMemo(() => folders.find((folder) => folder.isDefault) ?? null, [folders]);
  // 只在同一段里挪：置顶段改 pinnedFolders，中间和"更早"改 folderOrder（别的段的文件夹在存储里原地不动）。
  const onMoveFolder = useCallback(
    (folder: SidebarFolder, section: readonly SidebarFolder[], to: number) =>
      pinnedFolders.includes(folder.key)
        ? setPinnedFolders(moveFolder(pinnedFolders, section, folder.key, to))
        : setFolderOrder(moveFolder(folderOrder, section, folder.key, to)),
    [folderOrder, pinnedFolders],
  );
  const waiting = useMemo(
    () => waitingTasks(tasksState.list, projectsState.list, hidden),
    [projectsState.list, tasksState.list, hidden],
  );

  const taskSessions = useMemo(() => {
    const map = new Map<TaskId, SessionSummary>();
    for (const session of sessions) if (session.taskId !== null) map.set(session.taskId, session);
    return map;
  }, [sessions]);
  const sessionIdOfTask = useCallback(
    (taskId: TaskId) => taskSessions.get(taskId)?.id ?? null,
    [taskSessions],
  );
  const sessionFolderId = useCallback(
    (sessionId: string) => organizeData.sessionFolders[sessionId] ?? null,
    [organizeData],
  );
  const tagsOfItem = useCallback(
    (item: SidebarItem) => {
      const sessionId = sessionIdOfItem(item, taskSessions);
      return sessionId === null ? undefined : organizeData.sessionTags[sessionId];
    },
    [taskSessions, organizeData],
  );

  const labelOf = (projectId: ProjectId) => {
    const project = projectsState.list.find((candidate) => candidate.id === projectId);
    if (project === undefined) return "";
    return isDefaultFolder(project.path, chatsDir)
      ? defaultLabel
      : (projectLabels(projectsState.list).get(projectId) ?? "");
  };

  /** 任务行 / 任务菜单的 Chat Graph：优先任务自己的 cwd（worktree、/move 之后和项目路径不同）；没有再用项目路径。 */
  const openTaskGraph = (task: TaskState) => {
    const project = projectsState.list.find((candidate) => candidate.id === task.projectId);
    const cwd = task.cwd !== "" ? task.cwd : (project?.path ?? "");
    if (cwd === "") return;
    openChatGraph(cwd, project === undefined ? task.title : labelOf(project.id) || project.name, { taskId: task.id });
  };

  // 搜索时忽略折叠，匹配的行都要看得见；否则用户点过的优先，没点过的看有没有选中/在跑/等你确认的任务。
  const isOpen = useCallback(
    (folder: SidebarFolder) => searching || (openOverride[folder.key] ?? defaultOpen(folder, selectedTaskId)),
    [searching, openOverride, selectedTaskId],
  );
  // 分叉的收起同理：搜索时全部展开。
  const foldedForks = searching ? noneCollapsed : collapsedForks;
  // 因为选中 / 在跑 / 等你确认而展开的文件夹记成"展开"：任务跑完、换了选中项都不再自己收起，只有用户点了才折叠。
  const autoOpened = useMemo(
    () =>
      folders
        .filter((folder) => openOverride[folder.key] === undefined && defaultOpen(folder, selectedTaskId))
        .map((folder) => folder.key)
        .join("\n"),
    [folders, openOverride, selectedTaskId],
  );
  useEffect(() => {
    if (autoOpened === "") return;
    setOpenOverride((current) => {
      const next = { ...current };
      for (const key of autoOpened.split("\n")) next[key] ??= true;
      return next;
    });
  }, [autoOpened]);

  // ───── 多选 ─────
  const [selectionMode, setSelectionMode] = useState(false);
  const [selectedKeys, setSelectedKeys] = useState<ReadonlySet<string>>(() => new Set());
  const anchorRef = useRef<string | null>(null);
  const exitSelection = useCallback(() => {
    setSelectionMode(false);
    setSelectedKeys(new Set());
    anchorRef.current = null;
  }, []);

  const onViewChange = (next: SidebarEffectiveView) => {
    exitSelection();
    if (next === "archived") {
      setShowArchived(true);
      return;
    }
    setShowArchived(false);
    setSidebarView(next);
  };
  const onQueryChange = (next: string) => {
    if (next !== query) exitSelection();
    setQuery(next);
  };
  const onToggleTag = (tag: string) => {
    exitSelection();
    const key = tagKey(tag);
    setSelectedTags((current) => {
      if (current.some((selected) => tagKey(selected) === key)) {
        return current.filter((selected) => tagKey(selected) !== key);
      }
      return [...current, tag];
    });
  };
  const onClearTags = () => {
    exitSelection();
    setSelectedTags([]);
  };
  const toggleSemanticCollapse = useCallback((key: string, open: boolean) => {
    setSemanticCollapsed((current) => {
      const next = new Set(current);
      if (open) next.delete(key);
      else next.add(key);
      return next;
    });
  }, []);

  // ───── 当前视图的可见行（roving tabindex / 范围选择 / 显示更多） ─────
  const navIds = useMemo(() => {
    if (effectiveView === "path") {
      const folderNav = (folder: SidebarFolder) => {
        if (!isOpen(folder)) return [folderNavId(folder)];
        const limit = searching ? Infinity : (limits[folder.key] ?? initialPerFolder);
        const { shown, remaining } = visibleItems(folder.items, limit, selectedTaskId, foldedForks);
        return [
          folderNavId(folder),
          ...shown.map((item) => item.key),
          ...(remaining > 0 ? [moreNavId(folder.key)] : []),
        ];
      };
      return [
        ...(defaultFolder !== null ? folderNav(defaultFolder) : []),
        ...[...sections.pinned, ...sections.recent].flatMap(folderNav),
        ...(sections.older.length > 0 ? [olderNavId] : []),
        ...(olderOpen ? sections.older.flatMap(folderNav) : []),
      ];
    }
    if (effectiveView === "semantic") {
      const ids: string[] = [];
      const visit = (view: SemanticFolderView) => {
        ids.push(semanticFolderNavId(view.id));
        if (!(searching || !semanticCollapsed.has(view.id))) return;
        for (const child of view.folders) visit(child);
        const key = semanticFolderKey(view.id);
        const limit = searching ? Infinity : (limits[key] ?? initialPerFolder);
        const { shown, remaining } = visibleItems(view.items, limit, selectedTaskId, foldedForks);
        ids.push(...shown.map((item) => item.key));
        if (remaining > 0) ids.push(moreNavId(key));
      };
      for (const folder of semanticTree.folders) visit(folder);
      if (semanticTree.unclassified.length > 0) {
        ids.push(semanticUnclassifiedNavId());
        if (searching || !semanticCollapsed.has(semanticUnclassifiedKey)) {
          const limit = searching ? Infinity : (limits[semanticUnclassifiedKey] ?? initialPerFolder);
          const { shown, remaining } = visibleItems(
            semanticTree.unclassified,
            limit,
            selectedTaskId,
            foldedForks,
          );
          ids.push(...shown.map((item) => item.key));
          if (remaining > 0) ids.push(moreNavId(semanticUnclassifiedKey));
        }
      }
      return ids;
    }
    const flatItems = effectiveView === "archived" ? archived : effectiveView === "recent" ? recent : tagItems;
    const limit = searching ? Infinity : (limits[flatLimitKey] ?? initialFlat);
    const { shown, remaining } = visibleItems(flatItems, limit, selectedTaskId, foldedForks);
    return [...shown.map((item) => item.key), ...(remaining > 0 ? [moreNavId(flatLimitKey)] : [])];
  }, [
    effectiveView,
    defaultFolder,
    sections,
    olderOpen,
    isOpen,
    searching,
    limits,
    selectedTaskId,
    foldedForks,
    semanticTree,
    semanticCollapsed,
    archived,
    recent,
    tagItems,
  ]);
  const selectableKeys = useMemo(
    () => navIds.filter((id) => id.startsWith("task:") || id.startsWith("session:")),
    [navIds],
  );
  const selectableKeySet = useMemo(() => new Set(selectableKeys), [selectableKeys]);
  const itemLookup = useMemo(() => {
    const map = new Map<string, SidebarItem>();
    const add = (items: readonly SidebarItem[]) => {
      for (const item of items) if (!map.has(item.key)) map.set(item.key, item);
    };
    if (effectiveView === "path") {
      for (const folder of folders) add(folder.items);
    } else if (effectiveView === "semantic") {
      const walk = (node: SemanticFolderView) => {
        add(node.items);
        for (const child of node.folders) walk(child);
      };
      for (const folder of semanticTree.folders) walk(folder);
      add(semanticTree.unclassified);
    } else if (effectiveView === "tags") add(tagItems);
    else if (effectiveView === "recent") add(recent);
    else add(archived);
    return map;
  }, [effectiveView, folders, semanticTree, tagItems, recent, archived]);
  const reorderGroups = useMemo(() => {
    const map = new Map<string, readonly SidebarItem[]>();
    if (effectiveView === "path") {
      for (const folder of folders) map.set(pathOrderGroup(folder.key), folder.items);
    } else if (effectiveView === "semantic") {
      const walk = (node: SemanticFolderView) => {
        map.set(semanticOrderGroup(node.id), node.items);
        for (const child of node.folders) walk(child);
      };
      for (const folder of semanticTree.folders) walk(folder);
      map.set(semanticUnclassifiedOrderGroup, semanticTree.unclassified);
    } else if (effectiveView === "tags") {
      map.set(tagsOrderGroup, allTagItems);
    }
    return map;
  }, [effectiveView, folders, semanticTree, allTagItems]);
  // 语义视图拖拽落点：分组键 → 目标文件夹 id（null = 未分类）。只有当前渲染出的语义分组能接跨文件夹拖拽。
  const semanticDropFolders = useMemo(() => {
    const map = new Map<string, string | null>();
    if (effectiveView !== "semantic") return map;
    const walk = (node: SemanticFolderView) => {
      map.set(semanticOrderGroup(node.id), node.id);
      for (const child of node.folders) walk(child);
    };
    for (const folder of semanticTree.folders) walk(folder);
    map.set(semanticUnclassifiedOrderGroup, null);
    return map;
  }, [effectiveView, semanticTree]);
  // 语义文件夹拖拽校验用：父级 / 深度 / 子树高度 / 同级顺序；只在拖拽时读，普通渲染不额外计算子节点数组。
  const semanticFolderInfo = useMemo(() => {
    const byId = new Map<string, { name: string; parentId: string | null }>();
    for (const folder of organizeData.folders) {
      byId.set(folder.id, { name: folder.name, parentId: folder.parentId });
    }
    const children = new Map<string | null, string[]>();
    for (const folder of organizeData.folders) {
      const list = children.get(folder.parentId);
      if (list === undefined) children.set(folder.parentId, [folder.id]);
      else list.push(folder.id);
    }
    const depthOf = (id: string): number => {
      let depth = 0;
      let current = byId.get(id)?.parentId ?? null;
      let guard = 0;
      while (current !== null && guard < 256) {
        depth += 1;
        current = byId.get(current)?.parentId ?? null;
        guard += 1;
      }
      return depth;
    };
    const subtreeOf = (id: string): Set<string> => {
      const subtree = new Set<string>();
      const stack = [id];
      while (stack.length > 0) {
        const current = stack.pop();
        if (current === undefined || subtree.has(current)) continue;
        subtree.add(current);
        for (const child of children.get(current) ?? []) stack.push(child);
      }
      return subtree;
    };
    const heightOf = (id: string, seen: Set<string>): number => {
      if (seen.has(id)) return 0;
      const nextSeen = new Set(seen);
      nextSeen.add(id);
      let height = 0;
      for (const child of children.get(id) ?? []) {
        height = Math.max(height, 1 + heightOf(child, nextSeen));
      }
      return height;
    };
    const info = new Map<
      string,
      { name: string; parentId: string | null; depth: number; height: number; subtree: Set<string> }
    >();
    for (const [id, folder] of byId) {
      info.set(id, {
        name: folder.name,
        parentId: folder.parentId,
        depth: depthOf(id),
        height: heightOf(id, new Set()),
        subtree: subtreeOf(id),
      });
    }
    return { info, children };
  }, [organizeData.folders]);
  // 折叠文件夹 / 收起分叉 / 显示更多让选中的行看不见时，从选择集合里裁掉（锚点同理）。
  useEffect(() => {
    setSelectedKeys((current) => {
      if (current.size === 0) return current;
      const next = new Set([...current].filter((key) => selectableKeySet.has(key)));
      return next.size === current.size ? current : next;
    });
    if (anchorRef.current !== null && !selectableKeySet.has(anchorRef.current)) anchorRef.current = null;
  }, [selectableKeySet]);

  const selectedItems = useMemo(
    () =>
      selectableKeys
        .filter((key) => selectedKeys.has(key))
        .map((key) => itemLookup.get(key))
        .filter((item): item is SidebarItem => item !== undefined),
    [selectableKeys, selectedKeys, itemLookup],
  );

  const handleSelectionClick = (key: string, modifiers: SelectModifiers): boolean => {
    if (selectionMode) {
      if (modifiers.range) {
        const anchor = anchorRef.current;
        if (anchor !== null && selectableKeySet.has(anchor)) {
          setSelectedKeys(new Set(rangeKeys(selectableKeys, anchor, key)));
        } else {
          setSelectedKeys(new Set([key]));
          anchorRef.current = key;
        }
        return true;
      }
      if (modifiers.toggle) {
        setSelectedKeys((current) => toggleKey(current, key));
        anchorRef.current = key;
        return true;
      }
      setSelectedKeys((current) => toggleKey(current, key));
      return true;
    }
    if (!modifiers.toggle && !modifiers.range) return false;
    if (modifiers.toggle) {
      setSelectionMode(true);
      setSelectedKeys(new Set([key]));
      anchorRef.current = key;
      return true;
    }
    const anchor = anchorRef.current;
    setSelectionMode(true);
    if (anchor !== null && selectableKeySet.has(anchor)) {
      setSelectedKeys(new Set(rangeKeys(selectableKeys, anchor, key)));
      anchorRef.current = anchor;
    } else {
      setSelectedKeys(new Set([key]));
      anchorRef.current = key;
    }
    return true;
  };

  const deleteTargetOf = (item: SidebarItem): DeleteTarget =>
    item.kind === "task"
      ? { kind: "task", taskId: item.task.id, title: taskTitle(item.task) || t("task.untitled") }
      : { kind: "session", sessionId: item.session.id, title: sessionTitle(item.session) ?? t("task.untitled") };

  const runBatchPin = (items: readonly SidebarItem[]) => {
    if (items.length === 0) return;
    exitSelection();
    void batchPin(items, t);
  };
  const runBatchArchive = (items: readonly SidebarItem[]) => {
    if (items.length === 0) return;
    exitSelection();
    archiveItemsWithUndo(items, selectedTaskId, t);
  };
  const runBatchDelete = (items: readonly SidebarItem[]) => {
    if (items.length === 0) return;
    exitSelection();
    confirmDeleteMany(items.map(deleteTargetOf));
  };

  const { menu, openTaskMenu, openSessionMenu, openFolderMenu, openBatchMenu } = useSidebarMenus({
    t,
    selectedTaskId,
    sessions,
    sessionIdOfTask,
    sessionFolderId,
    onBatchStart: exitSelection,
    onRename: (task) => setRenamingId(task.id),
    onOpenChatGraph: openTaskGraph,
  });

  const openBatchForRow = (key: string, anchor: MenuAnchor) => {
    let keys = selectedKeys;
    if (!keys.has(key)) {
      const next = new Set([key]);
      setSelectedKeys(next);
      anchorRef.current = key;
      keys = next;
    }
    const items = selectableKeys
      .filter((candidate) => keys.has(candidate))
      .map((candidate) => itemLookup.get(candidate))
      .filter((item): item is SidebarItem => item !== undefined);
    if (items.length > 0) openBatchMenu(items, anchor);
  };

  const selectTaskRow = (task: TaskState, modifiers: SelectModifiers) => {
    const key = `task:${task.id}`;
    if (effectiveView !== "archived" && handleSelectionClick(key, modifiers)) return;
    anchorRef.current = key;
    void selectTask(task.id)
      .then(() => {
        // 键盘 Enter 选中才进输入框；方向键浏览时焦点留在侧栏。
        if (modifiers.viaKeyboard) document.querySelector<HTMLElement>("[data-composer-input]")?.focus();
      })
      .catch((error: unknown) => reportError(t, error));
  };
  const selectSessionRow = (session: SessionSummary, modifiers: SelectModifiers) => {
    const key = `session:${session.id}`;
    if (effectiveView !== "archived" && handleSelectionClick(key, modifiers)) return;
    anchorRef.current = key;
    void window.studio
      .resumeSession(session.id)
      // 恢复会让主进程重新显示移出列表的文件夹、加入新项目。
      .then((task) => Promise.all([selectTask(task.id), refreshProjects()]))
      .catch((error: unknown) => {
        // 会话可能已在终端 omp 或磁盘上被移动 / 删除：列表已经过期，马上重取让失效行消失。
        void refreshHistorySessions();
        void refreshProjects();
        reportError(t, error, (message) => t("history.resumeFailed", { message }));
      });
  };
  const openTaskRowMenu = (task: TaskState, anchor: MenuAnchor) => {
    if (selectionMode) openBatchForRow(`task:${task.id}`, anchor);
    else openTaskMenu(task, anchor);
  };
  const openSessionRowMenu = (session: SessionSummary, anchor: MenuAnchor) => {
    if (selectionMode) openBatchForRow(`session:${session.id}`, anchor);
    else openSessionMenu(session, anchor);
  };

  // 行的回调：一份稳定的对象（只在语言变了时换新），回调里读最新状态，任务行的 memo 才有用。
  const latest = useRef({
    selectedTaskId,
    selectTaskRow,
    selectSessionRow,
    openTaskRowMenu,
    openSessionRowMenu,
  });
  latest.current = {
    selectedTaskId,
    selectTaskRow,
    selectSessionRow,
    openTaskRowMenu,
    openSessionRowMenu,
  };
  const rows = useMemo<RowHandlers>(
    () => ({
      t,
      locale,
      onSelectTask: (task, modifiers) => latest.current.selectTaskRow(task, modifiers),
      onSelectSession: (session, modifiers) => latest.current.selectSessionRow(session, modifiers),
      onFocusItem: setTabStop,
      onToggleForks: (key) =>
        setCollapsedForks((current) => {
          const next = new Set(current);
          if (!next.delete(key)) next.add(key);
          return next;
        }),
      onOpenMenu: (task, anchor) => latest.current.openTaskRowMenu(task, anchor),
      onOpenSessionMenu: (session, anchor) => latest.current.openSessionRowMenu(session, anchor),
      onStartRename: (task) => setRenamingId(task.id),
      onCommitRename: (task, title) => {
        setRenamingId(null);
        const next = title?.trim() ?? "";
        if (next !== "" && next !== task.title)
          void window.studio.renameTask(task.id, next).catch((error: unknown) => reportError(t, error));
      },
      onArchive: (task) => archiveWithUndo(task.id, latest.current.selectedTaskId, t),
    }),
    [t, locale, latest],
  );

  const selectedNav = selectedTaskId === null ? "" : `task:${selectedTaskId}`;
  const tabStopId = navIds.includes(tabStop) ? tabStop : navIds.includes(selectedNav) ? selectedNav : (navIds[0] ?? "");
  const visibleTaskKey = useMemo(
    () =>
      navIds
        .filter((id) => id.startsWith("task:"))
        .map((id) => id.slice("task:".length))
        .join("\n"),
    [navIds],
  );
  useEffect(() => {
    publishVisibleTaskIds(visibleTaskKey === "" ? [] : (visibleTaskKey.split("\n") as TaskId[]));
  }, [visibleTaskKey]);

  const headerDelete = () => runBatchDelete(selectedItems);

  // ───── 行拖拽排序（路径 / 语义 / 标签视图；同一分组、同一父行下的兄弟互换） ─────
  // 语义视图额外允许跨文件夹自由拖拽：落到另一个文件夹的行上 = 移入并插到该行前 / 后；
  // 落到文件夹头或该文件夹的空白处 = 移入并放到最前（未分类也可以作为落点）。
  // Windows WebView2 上 Tauri 的 drag-drop 处理器会拦截页面 HTML5 DnD（页面收不到 drag 事件），
  // 因此这里用 pointer 事件实现：按下行主体 -> 移动超过阈值进入拖拽 -> 松手提交。
  const rowDragRef = useRef<{
    groupKey: string;
    sourceKey: string;
    parentKey: string;
    sessionId: string | null;
    element: Element;
    pointerId: number;
    startX: number;
    startY: number;
    dragging: boolean;
  } | null>(null);
  type RowDrop =
    | {
        kind: "row";
        targetKey: string;
        edge: "before" | "after";
        groupKey: string;
        parentKey: string;
        element: Element;
      }
    | { kind: "folder"; groupKey: string; folderId: string | null; element: Element };
  const rowDropRef = useRef<RowDrop | null>(null);
  const rowDragClickSuppressUntil = useRef(0);
  const clearRowDrop = () => {
    const current = rowDropRef.current;
    if (current !== null) {
      current.element.removeAttribute(current.kind === "row" ? "data-drop" : "data-sem-drop");
      rowDropRef.current = null;
    }
  };
  const clearRowDragVisuals = () => {
    rowDragRef.current?.element.removeAttribute("data-dragging");
    rowDragRef.current = null;
    clearRowDrop();
  };
  const releaseRowCapture = (element: Element, pointerId: number) => {
    try {
      if ((element as HTMLElement).hasPointerCapture?.(pointerId))
        (element as HTMLElement).releasePointerCapture(pointerId);
    } catch {
      // 指针已释放
    }
  };
  // ───── 文件夹整体拖拽（路径视图排序；语义视图排序 / 改父级 / 移入子文件夹） ─────
  // 同样用 pointer 事件：Windows WebView2 上 Tauri 会拦截页面 HTML5 DnD，HTML5 draggable 拖不起来。
  type FolderDrag = {
    kind: "path" | "semantic";
    folderKey: string;
    element: Element;
    pointerId: number;
    startX: number;
    startY: number;
    dragging: boolean;
  };
  const folderDragRef = useRef<FolderDrag | null>(null);
  type FolderDrop =
    | { kind: "path"; targetKey: string; edge: "before" | "after"; element: Element }
    | {
        kind: "semantic";
        mode: "reorder";
        targetId: string;
        parentId: string | null;
        edge: "before" | "after";
        element: Element;
      }
    | { kind: "semantic"; mode: "into"; targetId: string; element: Element };
  const folderDropRef = useRef<FolderDrop | null>(null);
  const clearFolderDrop = () => {
    const current = folderDropRef.current;
    if (current === null) return;
    if (current.kind === "path") current.element.removeAttribute("data-drop");
    else if (current.mode === "reorder") current.element.removeAttribute("data-folder-drop");
    else current.element.removeAttribute("data-sem-folder-drop");
    folderDropRef.current = null;
  };
  const clearFolderDragVisuals = () => {
    const active = folderDragRef.current;
    if (active !== null) {
      active.element.removeAttribute(active.kind === "path" ? "data-dragging" : "data-folder-dragging");
    }
    folderDragRef.current = null;
    clearFolderDrop();
  };
  const clearAllDragVisuals = () => {
    clearRowDragVisuals();
    clearFolderDragVisuals();
  };
  const semanticFolderTargetAllowed = (sourceId: string, parentId: string | null): boolean => {
    const source = semanticFolderInfo.info.get(sourceId);
    if (source === undefined) return false;
    let targetDepth = 0;
    if (parentId !== null) {
      const parent = semanticFolderInfo.info.get(parentId);
      if (parent === undefined) return false;
      if (source.subtree.has(parentId)) return false;
      targetDepth = parent.depth + 1;
    }
    if (targetDepth + source.height > MAX_SEMANTIC_FOLDER_DEPTH) return false;
    const key = source.name.trim().toLowerCase();
    for (const siblingId of semanticFolderInfo.children.get(parentId) ?? []) {
      if (siblingId === sourceId) continue;
      const sibling = semanticFolderInfo.info.get(siblingId);
      if (sibling !== undefined && sibling.name.trim().toLowerCase() === key) return false;
    }
    return true;
  };
  const semanticFolderBeforeId = (
    parentId: string | null,
    targetId: string,
    sourceId: string,
  ): string | null => {
    const siblings = semanticFolderInfo.children.get(parentId) ?? [];
    const at = siblings.indexOf(targetId);
    if (at === -1) return null;
    for (let index = at + 1; index < siblings.length; index += 1) {
      const candidate = siblings[index];
      if (candidate !== undefined && candidate !== sourceId) return candidate;
    }
    return null;
  };
  const beginFolderDrag = (target: Element, event: React.PointerEvent<HTMLDivElement>): boolean => {
    const head = target.closest<HTMLElement>(".sb-group-head");
    if (head === null) return false;
    const section = head.closest<HTMLElement>(".sb-folder[data-folder-key], .sb-sem-folder[data-folder-id]");
    if (section === null) return false;
    let kind: FolderDrag["kind"];
    let folderKey: string;
    if (section.classList.contains("sb-folder")) {
      if (section.hasAttribute("data-default")) return false;
      const key = section.getAttribute("data-folder-key") ?? "";
      if (key === "" || !folders.some((folder) => folder.key === key && !folder.isDefault)) return false;
      kind = "path";
      folderKey = key;
    } else {
      if (effectiveView !== "semantic") return false;
      if (head.querySelector("input") !== null) return false;
      const id = section.getAttribute("data-folder-id") ?? "";
      if (id === "" || !semanticFolderInfo.info.has(id)) return false;
      kind = "semantic";
      folderKey = id;
    }
    rowDragClickSuppressUntil.current = 0;
    folderDragRef.current = {
      kind,
      folderKey,
      element: section,
      pointerId: event.pointerId,
      startX: event.clientX,
      startY: event.clientY,
      dragging: false,
    };
    return true;
  };
  const moveFolderDrag = (event: React.PointerEvent<HTMLDivElement>, active: FolderDrag) => {
    if (!active.dragging) {
      if (Math.hypot(event.clientX - active.startX, event.clientY - active.startY) < 5) return;
      active.dragging = true;
      try {
        event.currentTarget.setPointerCapture(active.pointerId);
      } catch {
        // 指针已离开窗口等情况：仍可由 pointerup / pointercancel 收尾
      }
      rowDragClickSuppressUntil.current = performance.now() + 180;
      active.element.setAttribute(active.kind === "path" ? "data-dragging" : "data-folder-dragging", "true");
    }
    event.preventDefault();
    const under = document.elementFromPoint(event.clientX, event.clientY);
    if (active.kind === "path") {
      const section = under?.closest<HTMLElement>(".sb-folder[data-folder-key]") ?? null;
      const sourceSection = active.element.getAttribute("data-folder-section");
      if (
        section === null ||
        section === active.element ||
        section.hasAttribute("data-default") ||
        sourceSection === null ||
        section.getAttribute("data-folder-section") !== sourceSection
      ) {
        clearFolderDrop();
        return;
      }
      const targetKey = section.getAttribute("data-folder-key") ?? "";
      if (targetKey === "" || targetKey === active.folderKey) {
        clearFolderDrop();
        return;
      }
      const head = section.querySelector<HTMLElement>(".sb-group-head") ?? section;
      const box = head.getBoundingClientRect();
      const edge: "before" | "after" = event.clientY < box.top + box.height / 2 ? "before" : "after";
      const current = folderDropRef.current;
      if (
        current?.kind === "path" &&
        current.element === section &&
        current.targetKey === targetKey &&
        current.edge === edge
      ) {
        return;
      }
      clearFolderDrop();
      section.setAttribute("data-drop", edge);
      folderDropRef.current = { kind: "path", targetKey, edge, element: section };
      return;
    }
    const section = under?.closest<HTMLElement>(".sb-sem-folder[data-folder-id]") ?? null;
    if (section === null) {
      clearFolderDrop();
      return;
    }
    const targetId = section.getAttribute("data-folder-id") ?? "";
    if (targetId === "" || targetId === active.folderKey) {
      clearFolderDrop();
      return;
    }
    const header = under?.closest<HTMLElement>(".sb-sem-head") ?? null;
    const onHeader =
      header !== null &&
      header.closest<HTMLElement>(".sb-sem-folder[data-folder-id]") === section;
    let mode: "reorder" | "into" = "into";
    let edge: "before" | "after" = "before";
    let parentId: string | null = targetId;
    if (onHeader && header !== null) {
      const box = header.getBoundingClientRect();
      const rel = (event.clientY - box.top) / Math.max(1, box.height);
      if (rel <= 0.3) {
        mode = "reorder";
        edge = "before";
        parentId = semanticFolderInfo.info.get(targetId)?.parentId ?? null;
      } else if (rel >= 0.7) {
        mode = "reorder";
        edge = "after";
        parentId = semanticFolderInfo.info.get(targetId)?.parentId ?? null;
      }
    }
    if (!semanticFolderTargetAllowed(active.folderKey, parentId)) {
      clearFolderDrop();
      return;
    }
    if (mode === "reorder") {
      const current = folderDropRef.current;
      if (
        current?.kind === "semantic" &&
        current.mode === "reorder" &&
        current.element === section &&
        current.targetId === targetId &&
        current.parentId === parentId &&
        current.edge === edge
      ) {
        return;
      }
      clearFolderDrop();
      section.setAttribute("data-folder-drop", edge);
      folderDropRef.current = {
        kind: "semantic",
        mode: "reorder",
        targetId,
        parentId,
        edge,
        element: section,
      };
      return;
    }
    const current = folderDropRef.current;
    if (current?.kind === "semantic" && current.mode === "into" && current.element === section) {
      return;
    }
    clearFolderDrop();
    section.setAttribute("data-sem-folder-drop", "into");
    folderDropRef.current = { kind: "semantic", mode: "into", targetId, element: section };
  };
  const finishFolderDrag = (event: React.PointerEvent<HTMLDivElement>, active: FolderDrag) => {
    releaseRowCapture(event.currentTarget, event.pointerId);
    if (!active.dragging) {
      folderDragRef.current = null;
      clearFolderDrop();
      return;
    }
    event.preventDefault();
    rowDragClickSuppressUntil.current = performance.now() + 180;
    const drop = folderDropRef.current;
    const { kind, folderKey } = active;
    clearFolderDragVisuals();
    if (drop === null) return;
    if (kind === "path") {
      if (drop.kind !== "path") return;
      const moving = folders.find((folder) => folder.key === folderKey);
      if (moving === undefined || moving.isDefault) return;
      const section = [sections.pinned, sections.recent, sections.older].find((candidate) =>
        candidate.some((folder) => folder.key === folderKey),
      );
      if (section === undefined || !section.some((folder) => folder.key === drop.targetKey)) return;
      const rest = section.filter((folder) => folder.key !== folderKey).map((folder) => folder.key);
      const at = rest.indexOf(drop.targetKey);
      if (at === -1) return;
      const to = at + (drop.edge === "after" ? 1 : 0);
      onMoveFolder(moving, section, to);
      return;
    }
    if (drop.kind !== "semantic") return;
    if (drop.mode === "into") {
      if (!semanticFolderTargetAllowed(folderKey, drop.targetId)) return;
      const targetId = drop.targetId;
      window.studio.moveSemanticFolder(folderKey, targetId, null).then(
        (snapshot) => {
          applySidebarOrganize(snapshot);
          setSemanticCollapsed((current) => {
            if (!current.has(targetId)) return current;
            const updated = new Set(current);
            updated.delete(targetId);
            return updated;
          });
        },
        (error: unknown) => reportError(t, error),
      );
      return;
    }
    if (!semanticFolderTargetAllowed(folderKey, drop.parentId)) return;
    const beforeId =
      drop.edge === "before"
        ? drop.targetId
        : semanticFolderBeforeId(drop.parentId, drop.targetId, folderKey);
    window.studio
      .moveSemanticFolder(folderKey, drop.parentId, beforeId)
      .then(applySidebarOrganize, (error: unknown) => reportError(t, error));
  };
  const onRowPointerDown = (event: React.PointerEvent<HTMLDivElement>) => {
    if (selectionMode || searching || event.button !== 0 || !event.isPrimary) return;
    if (rowDragRef.current !== null || folderDragRef.current !== null) return;
    const target = event.target as Element | null;
    if (
      target?.closest(
        ".sb-row-more, .sb-fork-toggle, .sb-group-action, .sb-group-new, .sb-group-more, .sb-group-graph, input, textarea, select, [role='button']",
      )
    )
      return;
    if (target !== null && beginFolderDrag(target, event)) return;
    const row = target?.closest<HTMLElement>(".sb-row[data-reorder-group]");
    if (!row) return;
    const groupKey = row.getAttribute("data-reorder-group") ?? "";
    const sourceKey = row.getAttribute("data-reorder-key") ?? "";
    if (sourceKey === "" || !reorderGroups.has(groupKey)) return;
    const sourceItem = itemLookup.get(sourceKey);
    rowDragClickSuppressUntil.current = 0;
    rowDragRef.current = {
      groupKey,
      sourceKey,
      parentKey: row.getAttribute("data-reorder-parent") ?? "",
      sessionId: sourceItem === undefined ? null : sessionIdOfItem(sourceItem, taskSessions),
      element: row,
      pointerId: event.pointerId,
      startX: event.clientX,
      startY: event.clientY,
      dragging: false,
    };
  };
  const onRowPointerMove = (event: React.PointerEvent<HTMLDivElement>) => {
    const active = rowDragRef.current;
    if (active === null || active.pointerId !== event.pointerId) {
      const folderActive = folderDragRef.current;
      if (folderActive !== null && folderActive.pointerId === event.pointerId) {
        moveFolderDrag(event, folderActive);
      }
      return;
    }
    if (!active.dragging) {
      if (Math.hypot(event.clientX - active.startX, event.clientY - active.startY) < 5) return;
      active.dragging = true;
      try {
        event.currentTarget.setPointerCapture(active.pointerId);
      } catch {
        // 指针已离开窗口等情况：仍可由 pointerup / pointercancel 收尾
      }
      rowDragClickSuppressUntil.current = performance.now() + 180;
      active.element.setAttribute("data-dragging", "true");
    }
    event.preventDefault();
    const under = document.elementFromPoint(event.clientX, event.clientY);
    const row = under?.closest<HTMLElement>(".sb-row[data-reorder-group]") ?? null;
    if (row !== null) {
      if (row === active.element) {
        clearRowDrop();
        return;
      }
      const groupKey = row.getAttribute("data-reorder-group") ?? "";
      const targetKey = row.getAttribute("data-reorder-key") ?? "";
      const parentKey = row.getAttribute("data-reorder-parent") ?? "";
      const sibling = groupKey === active.groupKey && parentKey === active.parentKey;
      const crossSemantic =
        effectiveView === "semantic" &&
        groupKey !== active.groupKey &&
        active.sessionId !== null &&
        semanticDropFolders.has(groupKey);
      if (
        targetKey === "" ||
        targetKey === active.sourceKey ||
        (!sibling && !crossSemantic)
      ) {
        clearRowDrop();
        return;
      }
      const box = row.getBoundingClientRect();
      const edge: "before" | "after" = event.clientY < box.top + box.height / 2 ? "before" : "after";
      const current = rowDropRef.current;
      if (
        current?.kind === "row" &&
        current.element === row &&
        current.edge === edge &&
        current.groupKey === groupKey &&
        current.parentKey === parentKey
      ) {
        return;
      }
      clearRowDrop();
      row.setAttribute("data-drop", edge);
      rowDropRef.current = { kind: "row", targetKey, edge, groupKey, parentKey, element: row };
      return;
    }
    if (effectiveView === "semantic" && active.sessionId !== null) {
      const section = under?.closest<HTMLElement>(".sb-sem-folder[data-sem-drop-group]") ?? null;
      const groupKey = section?.getAttribute("data-sem-drop-group") ?? "";
      if (section !== null && semanticDropFolders.has(groupKey)) {
        const current = rowDropRef.current;
        if (current?.kind === "folder" && current.element === section && current.groupKey === groupKey) {
          return;
        }
        clearRowDrop();
        const folderId = semanticDropFolders.get(groupKey) ?? null;
        section.setAttribute("data-sem-drop", "into");
        rowDropRef.current = { kind: "folder", groupKey, folderId, element: section };
        return;
      }
    }
    clearRowDrop();
  };
  const onRowPointerUp = (event: React.PointerEvent<HTMLDivElement>) => {
    const active = rowDragRef.current;
    if (active === null || active.pointerId !== event.pointerId) {
      const folderActive = folderDragRef.current;
      if (folderActive !== null && folderActive.pointerId === event.pointerId) {
        finishFolderDrag(event, folderActive);
      }
      return;
    }
    releaseRowCapture(event.currentTarget, event.pointerId);
    if (!active.dragging) {
      rowDragRef.current = null;
      clearRowDrop();
      return;
    }
    event.preventDefault();
    rowDragClickSuppressUntil.current = performance.now() + 180;
    const drop = rowDropRef.current;
    const { groupKey: sourceGroupKey, sourceKey, sessionId } = active;
    clearRowDragVisuals();
    if (drop === null) return;
    if (drop.kind === "folder") {
      if (effectiveView !== "semantic" || sessionId === null) return;
      const source = itemLookup.get(sourceKey);
      if (source === undefined) return;
      const sourceOrderKey = orderKeyOfItem(source, taskSessions);
      const targetItems = reorderGroups.get(drop.groupKey) ?? [];
      const seen = new Set<string>();
      const keys: string[] = [];
      for (const item of targetItems) {
        const key = orderKeyOfItem(item, taskSessions);
        if (seen.has(key) || key === sourceOrderKey) continue;
        seen.add(key);
        keys.push(key);
      }
      const next = [sourceOrderKey, ...keys];
      const collapseKey = drop.folderId ?? semanticUnclassifiedKey;
      window.studio.moveSemanticSession(sessionId, drop.folderId, next).then(
        (snapshot) => {
          applySidebarOrganize(snapshot);
          setSemanticCollapsed((current) => {
            if (!current.has(collapseKey)) return current;
            const updated = new Set(current);
            updated.delete(collapseKey);
            return updated;
          });
        },
        (error: unknown) => reportError(t, error),
      );
      return;
    }
    const { targetKey, edge, groupKey, parentKey } = drop;
    const groupItems = reorderGroups.get(groupKey);
    const source = itemLookup.get(sourceKey);
    const target = itemLookup.get(targetKey);
    if (groupItems === undefined || source === undefined || target === undefined) return;
    const sourceOrderKey = orderKeyOfItem(source, taskSessions);
    const targetOrderKey = orderKeyOfItem(target, taskSessions);
    const seen = new Set<string>();
    const current: string[] = [];
    for (const item of groupItems) {
      const key = orderKeyOfItem(item, taskSessions);
      if (seen.has(key)) continue;
      seen.add(key);
      current.push(key);
    }
    if (!seen.has(sourceOrderKey)) current.push(sourceOrderKey);
    const next = moveKeyInOrder(current, sourceOrderKey, targetOrderKey, edge);
    if (groupKey === sourceGroupKey && parentKey === active.parentKey) {
      window.studio.setSidebarItemOrder(groupKey, next).then(applySidebarOrganize, (error: unknown) =>
        reportError(t, error),
      );
      return;
    }
    if (effectiveView !== "semantic" || sessionId === null) return;
    const folderId = semanticDropFolders.get(groupKey);
    if (folderId === undefined) return;
    window.studio.moveSemanticSession(sessionId, folderId, next).then(applySidebarOrganize, (error: unknown) =>
      reportError(t, error),
    );
  };

  const onListKeyDown = (event: React.KeyboardEvent<HTMLDivElement>) => {
    if (selectionMode && event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      exitSelection();
      return;
    }
    if (selectionMode && event.key === "Delete") {
      if (selectedItems.length === 0) return;
      event.preventDefault();
      headerDelete();
      return;
    }
    const keys = ["ArrowUp", "ArrowDown", "Home", "End"];
    if (!keys.includes(event.key) || event.altKey || event.ctrlKey || event.metaKey) return;
    const items = [...event.currentTarget.querySelectorAll<HTMLElement>("[data-nav]")];
    const at = items.indexOf(document.activeElement as HTMLElement);
    if (at === -1) return;
    event.preventDefault();
    const to =
      event.key === "Home"
        ? 0
        : event.key === "End"
          ? items.length - 1
          : Math.min(items.length - 1, Math.max(0, at + (event.key === "ArrowDown" ? 1 : -1)));
    items[to]?.focus();
  };

  const onShowMore = (key: string) =>
    setLimits((current) => ({
      ...current,
      [key]: (current[key] ?? (key === flatLimitKey ? initialFlat : initialPerFolder)) + showMoreStep,
    }));

  const firstWaiting = nextWaitingTask(waiting, selectedTaskId);
  const pinLabel = t(pinTarget(selectedItems) === "pin" ? "task.pin" : "task.unpin");
  const canPin = canPinItems(selectedItems, taskSessions);
  const searchingEmpty =
    searching &&
    ((effectiveView === "archived" && archived.length === 0) ||
      (effectiveView === "recent" && recent.length === 0) ||
      (effectiveView === "tags" && tagItems.length === 0) ||
      (effectiveView === "semantic" &&
        semanticTree.folders.length === 0 &&
        semanticTree.unclassified.length === 0));

  return (
    <nav className="sb" aria-label={t("sidebar.label")} data-testid="sidebar">
      <div className="sb-actions">
        <TextField
          size="sm"
          width="100%"
          role="searchbox"
          testId="sidebar-search"
          value={query}
          placeholder={t("sidebar.search")}
          aria-label={t("sidebar.search")}
          leading={<SearchIcon />}
          trailing={
            query !== "" ? (
              <IconButton className="sb-search-clear" label={t("sidebar.clearSearch")} onClick={() => onQueryChange("")}>
                <Close size={12} />
              </IconButton>
            ) : (
              <span className="ui-affix" aria-hidden="true">
                {shortcutLabel(selectedTaskId === null ? "Ctrl F" : "Ctrl Shift F")}
              </span>
            )
          }
          onChange={onQueryChange}
          onKeyDown={(event) => {
            if (event.nativeEvent.isComposing) return;
            if (event.key === "Escape" && query !== "") {
              event.preventDefault();
              event.stopPropagation();
              onQueryChange("");
            } else if (event.key === "ArrowDown") {
              // 从搜索框直接进结果列表。
              const first = listRef.current?.querySelector<HTMLElement>("[data-nav]");
              if (first) {
                event.preventDefault();
                first.focus();
              }
            }
          }}
        />

        <button
          type="button"
          className="sb-new"
          data-testid="sidebar-new-task"
          // 草稿页（没选任务的对话区）就是"新任务"：和任务行的选中一样用 aria-current 标出来。
          aria-current={view === "conversation" && selectedTaskId === null ? "page" : undefined}
          onClick={() => startDraft(null)}
        >
          <PlusIcon />
          <span className="sb-new-label">{t("sidebar.newTask")}</span>
          <span className="sb-new-hint" aria-hidden="true">
            {shortcutLabel("Ctrl N")}
          </span>
        </button>

        <button
          type="button"
          className="sb-new"
          data-testid="sidebar-open-folder"
          onClick={() => void addProjectAsDraft(t)}
        >
          <FolderPlusIcon />
          <span className="sb-new-label">{t("sidebar.openFolder")}</span>
          <span className="sb-new-hint" aria-hidden="true">
            {shortcutLabel("Ctrl Shift O")}
          </span>
        </button>
      </div>

      {/* 只有一个在等时带上项目名；项目找不到（名字为空）时不写空的"· "（2026-10-29：原来是"1 个任务在等你 ·"） */}
      {firstWaiting !== null && (
        <button
          type="button"
          className="sb-waiting"
          data-testid="waiting-strip"
          onClick={() => void selectTask(firstWaiting.id).catch((error: unknown) => reportError(t, error))}
        >
          <span className="sb-waiting-diamond" aria-hidden="true" />
          <span className="sb-waiting-text">
            {waiting.length !== 1
              ? t("sidebar.waitingMany", { n: waiting.length })
              : labelOf(firstWaiting.projectId) === ""
                ? t("sidebar.waitingOneBare")
                : t("sidebar.waitingOne", { project: labelOf(firstWaiting.projectId) })}
          </span>
        </button>
      )}

      <SidebarViewHead
        view={effectiveView}
        hasArchived={hasArchived}
        flatten={flatten}
        refreshing={refreshingList}
        selectionMode={selectionMode}
        selectedCount={selectedItems.length}
        canPin={canPin}
        pinLabel={pinLabel}
        t={t}
        onViewChange={onViewChange}
        onToggleFlatten={() => setSidebarFlatten(!flatten)}
        onRefresh={refreshList}
        onNewFolder={() => setCreateFolderSignal((current) => current + 1)}
        onBatchPin={() => runBatchPin(selectedItems)}
        onBatchArchive={() => runBatchArchive(selectedItems)}
        onBatchDelete={headerDelete}
        onExitSelection={exitSelection}
      />
      {!selectionMode && effectiveView === "tags" && (
        <TagBar tags={tagList} selected={selectedTags} onToggle={onToggleTag} onClear={onClearTags} t={t} />
      )}
      {/* 文件区展开时两块按占比分高度（SidebarFiles 的分隔线拖动时直接改这两个 flex-grow） */}
      <div className="sb-list-host" style={filesOpen ? { flexGrow: 100 - filesShare } : undefined}>
        <div
          className="sb-list ui-scroll-fade"
          ref={listRef}
          onKeyDown={onListKeyDown}
          onClick={(event) => {
            if (event.target === event.currentTarget && selectionMode) exitSelection();
          }}
          onPointerDown={onRowPointerDown}
          onPointerMove={onRowPointerMove}
          onPointerUp={onRowPointerUp}
          onPointerCancel={clearAllDragVisuals}
          onClickCapture={(event) => {
            if (performance.now() < rowDragClickSuppressUntil.current) {
              event.preventDefault();
              event.stopPropagation();
            }
          }}
        >
          {tasksState.error !== null && (
            <p className="sb-note sb-note-error">{t("sidebar.loadFailed", { message: tasksState.error })}</p>
          )}
          {projectsState.error !== null && (
            <div className="sb-no-projects">
              <p className="sb-note sb-note-error">
                {t("sidebar.projectsFailed", { message: projectsState.error })}
              </p>
              <Button size="sm" onClick={() => void refreshProjects()}>
                {t("common.retry")}
              </Button>
            </div>
          )}
          {effectiveView === "semantic" && (
            <SemanticFolders
              tree={semanticTree}
              organize={organizeData}
              searching={searching}
              collapsed={semanticCollapsed}
              onToggleCollapse={toggleSemanticCollapse}
              createSignal={createFolderSignal}
              limits={limits}
              onShowMore={onShowMore}
              collapsedForks={foldedForks}
              selectedTaskId={selectedTaskId}
              tabStopId={tabStopId}
              renamingId={renamingId}
              selectionMode={selectionMode}
              reorderable={!searching && !selectionMode}
              checkedKeys={selectedKeys}
              tagsOfItem={tagsOfItem}
              rows={rows}
            />
          )}
          {effectiveView === "path" && (
            <FolderList
              defaultFolder={defaultFolder}
              sections={sections}
              olderOpen={olderOpen}
              onToggleOlder={setOlderOpen}
              searching={searching}
              isOpen={isOpen}
              limits={limits}
              collapsedForks={foldedForks}
              selectedTaskId={selectedTaskId}
              tabStopId={tabStopId}
              renamingId={renamingId}
              rows={rows}
              selectionMode={selectionMode}
              reorderable={!searching && !selectionMode}
              checkedKeys={selectedKeys}
              tagsOfItem={tagsOfItem}
              onToggle={(folder, open) => setOpenOverride((current) => ({ ...current, [folder.key]: open }))}
              onShowMore={onShowMore}
              onNewTask={(folder) => {
                if (folder.isDefault && folder.project === null) startDraft(null);
                else void startDraftInFolder(folder, t);
              }}
              onOpenFolderMenu={openFolderMenu}
              onMoveFolder={onMoveFolder}
            />
          )}
          {effectiveView === "archived" && (
            <FlatList
              items={archived}
              searching={searching}
              limits={limits}
              collapsedForks={foldedForks}
              selectedTaskId={selectedTaskId}
              tabStopId={tabStopId}
              renamingId={renamingId}
              rows={rows}
              selectionMode={false}
              checkedKeys={noKeys}
              tagsOfItem={tagsOfItem}
              onShowMore={onShowMore}
            />
          )}
          {effectiveView === "recent" && (
            <FlatList
              items={recent}
              searching={searching}
              limits={limits}
              collapsedForks={foldedForks}
              selectedTaskId={selectedTaskId}
              tabStopId={tabStopId}
              renamingId={renamingId}
              rows={rows}
              selectionMode={selectionMode}
              checkedKeys={selectedKeys}
              tagsOfItem={tagsOfItem}
              onShowMore={onShowMore}
            />
          )}
          {effectiveView === "tags" && (
            <>
              {organizeData.tags.length === 0 && (
                <p className="sb-note" data-testid="sidebar-tags-empty">
                  {t("sidebar.tagsEmpty")}
                </p>
              )}
              <FlatList
                items={tagItems}
                searching={searching}
                limits={limits}
                collapsedForks={foldedForks}
                selectedTaskId={selectedTaskId}
                tabStopId={tabStopId}
                renamingId={renamingId}
                rows={rows}
                selectionMode={selectionMode}
                reorderGroup={!searching && !selectionMode ? tagsOrderGroup : null}
                checkedKeys={selectedKeys}
                tagsOfItem={tagsOfItem}
                onShowMore={onShowMore}
              />
            </>
          )}
          {searchingEmpty && (
            <p className="sb-note" role="status">
              {t("sidebar.searchNone")}
            </p>
          )}
        </div>
        <OverlayScrollbar target={listRef} />
      </div>
      <SidebarFiles />

      <div className="sb-bottom">
        <button
          type="button"
          className="sb-settings"
          data-active={view === "settings"}
          aria-pressed={view === "settings"}
          // 再点一次退出设置，回到进入前的对话（同设置页里的 Esc）。
          onClick={() => showView(view === "settings" ? "conversation" : "settings")}
        >
          <GearIcon />
          <span>{t("sidebar.settings")}</span>
        </button>
        {downloadedVersion !== null && (
          <button
            type="button"
            className="sb-update"
            title={t("sidebar.updateTip")}
            disabled={installing.busy}
            onClick={installing.requestInstall}
            data-testid="sidebar-update"
          >
            <span className="sb-update-dot" aria-hidden="true" />
            <span className="sb-update-text">{t("sidebar.update", { version: downloadedVersion })}</span>
          </button>
        )}
      </div>
      {installing.dialog}
      {menu}
      <OrganizeDialogs />
    </nav>
  );
}

const SidebarInner = memo(SidebarBody);

// 切任务时侧栏不再跟 selectedTaskId 同步整棵重渲染：用户有 300+ 历史会话时，列表模型 + 所有可见行
// 在每次切 tab 的输入事件里同步重算会占住主线程（实测切 88MB / 235MB 会话时是点击处理里的主要部分之一）。
// 外层只订阅 selectedTaskId 并用 useDeferredValue 降级更新：对话和顶栏先切，侧栏选中态 / 自动展开随后后台补上；
// Sidebar 自己订阅的任务、会话、菜单状态变化照旧立即渲染。
export const Sidebar = memo(function Sidebar() {
  const selectedTaskId = useSelectedTaskId();
  const deferredSelectedTaskId = useDeferredValue(selectedTaskId);
  return <SidebarInner selectedTaskId={deferredSelectedTaskId} />;
});
