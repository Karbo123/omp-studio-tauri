// 侧栏的"任务"列表（spec §4.2–§4.5）：studio 任务和 omp 里还没挂在任务上的会话合在这一个列表里。
// 标题右边换成视图按钮（路径 / 语义 / 标签 / 最近，有归档时加归档）+ 刷新按钮 + 展平开关；多选模式下整行换成批量操作头。
// 列表主体：路径视图按真实文件夹分组（FolderList）；标签 / 最近 / 归档是平铺或分叉嵌套的一列（FlatList）；
// 语义视图由 SemanticFolders 自己画。分叉缩进在原会话下面，原会话行可收起分叉；搜索时只列匹配的行。
import { useState } from "react";
import type { Project, SidebarView, TaskId } from "../../../../shared/ipc.ts";
import type { MenuAnchor } from "../../ui/Menu.tsx";
import type { TFunction } from "../../../../shared/i18n/index.ts";
import {
  visibleItems,
  type SidebarFolder,
  type SidebarItem,
} from "../../../../shared/ui/sidebar-model.ts";
import { ChevronDown, Close, Folder, Pin, Tag, Trash } from "../../icons.tsx";
import { IconButton } from "../../ui/controls.tsx";
import { Menu, anchorBelowEnd, type MenuEntry } from "../../ui/Menu.tsx";
import { FolderGroup, type DropEdge } from "./FolderGroup.tsx";
import { ItemRow } from "./ItemRow.tsx";
import { ArchiveIcon, FolderTreeIcon, ListFlatIcon, RefreshIcon, SessionIcon } from "./icons.tsx";
import { flatLimitKey, initialFlat, initialPerFolder, moreNavId, showMoreStep } from "./list-view.ts";
import type { RowHandlers } from "./TaskRow.tsx";

export type SidebarEffectiveView = SidebarView | "archived";

function viewLabel(view: SidebarEffectiveView, t: TFunction): string {
  switch (view) {
    case "path":
      return t("sidebar.viewPath");
    case "semantic":
      return t("sidebar.viewSemantic");
    case "tags":
      return t("sidebar.viewTags");
    case "recent":
      return t("sidebar.viewRecent");
    case "archived":
      return t("sidebar.viewArchived");
  }
}

function viewIcon(view: SidebarEffectiveView) {
  switch (view) {
    case "path":
      return <Folder />;
    case "semantic":
      return <FolderTreeIcon />;
    case "tags":
      return <Tag />;
    case "recent":
      return <SessionIcon />;
    case "archived":
      return <ArchiveIcon />;
  }
}

interface SidebarViewHeadProps {
  view: SidebarEffectiveView;
  /** 有归档的会话（不看搜索）：视图菜单里才出现"归档"。 */
  hasArchived: boolean;
  flatten: boolean;
  refreshing: boolean;
  selectionMode: boolean;
  selectedCount: number;
  canPin: boolean;
  /** 置顶按钮的文案：全部已置顶时是"取消置顶"，否则"置顶"。 */
  pinLabel: string;
  t: TFunction;
  onViewChange(view: SidebarEffectiveView): void;
  onToggleFlatten(): void;
  onRefresh(): void;
  onBatchPin(): void;
  onBatchArchive(): void;
  onBatchDelete(): void;
  onExitSelection(): void;
}

/**
 * 列表头部（在滚动区外，滚动时不动）：「任务」+ 视图按钮 + 刷新 + 展平开关；
 * 多选模式下整行换成「已选 n 项」+ 置顶 / 归档 / 删除 + 退出多选。
 */
export function SidebarViewHead(props: SidebarViewHeadProps) {
  const { t, view } = props;
  const [anchor, setAnchor] = useState<MenuAnchor | null>(null);

  if (props.selectionMode) {
    const pinDisabled = props.selectedCount === 0 || !props.canPin;
    const pinTip =
      props.selectedCount > 0 && !props.canPin ? t("sidebar.batchPinNoSession") : props.pinLabel;
    return (
      <div className="sb-select-head" data-testid="sidebar-select-head">
        <span className="sb-select-count">{t("sidebar.selectedCount", { n: props.selectedCount })}</span>
        <div className="sb-select-actions">
          <IconButton
            label={props.pinLabel}
            tip={pinTip}
            disabled={pinDisabled}
            testId="sidebar-select-pin"
            onClick={props.onBatchPin}
          >
            <Pin size={16} />
          </IconButton>
          <IconButton
            label={t("task.archive")}
            disabled={props.selectedCount === 0}
            testId="sidebar-select-archive"
            onClick={props.onBatchArchive}
          >
            <ArchiveIcon />
          </IconButton>
          <IconButton
            className="sb-select-delete"
            label={t("task.delete")}
            disabled={props.selectedCount === 0}
            testId="sidebar-select-delete"
            onClick={props.onBatchDelete}
          >
            <Trash size={16} />
          </IconButton>
          <span className="sb-select-sep" aria-hidden="true" />
          <IconButton label={t("sidebar.exitSelection")} testId="sidebar-exit-selection" onClick={props.onExitSelection}>
            <Close size={14} />
          </IconButton>
        </div>
      </div>
    );
  }

  const flattenDisabled = view === "recent" || view === "archived";
  const flattenTip = flattenDisabled ? t("sidebar.flattenDisabledTip") : t("sidebar.flattenTip");
  const label = viewLabel(view, t);
  const entries: MenuEntry[] = [
    {
      id: "viewPath",
      label: t("sidebar.viewPath"),
      note: t("sidebar.viewPathNote"),
      icon: viewIcon("path"),
      checked: view === "path",
      testId: "sidebar-view-path",
      onSelect: () => props.onViewChange("path"),
    },
    {
      id: "viewSemantic",
      label: t("sidebar.viewSemantic"),
      note: t("sidebar.viewSemanticNote"),
      icon: viewIcon("semantic"),
      checked: view === "semantic",
      testId: "sidebar-view-semantic",
      onSelect: () => props.onViewChange("semantic"),
    },
    {
      id: "viewTags",
      label: t("sidebar.viewTags"),
      note: t("sidebar.viewTagsNote"),
      icon: viewIcon("tags"),
      checked: view === "tags",
      testId: "sidebar-view-tags",
      onSelect: () => props.onViewChange("tags"),
    },
    {
      id: "viewRecent",
      label: t("sidebar.viewRecent"),
      note: t("sidebar.viewRecentNote"),
      icon: viewIcon("recent"),
      checked: view === "recent",
      testId: "sidebar-view-recent",
      onSelect: () => props.onViewChange("recent"),
    },
    ...(props.hasArchived
      ? [
          { kind: "separator" as const, id: "sep-archived" },
          {
            id: "viewArchived",
            label: t("sidebar.viewArchived"),
            note: t("sidebar.viewArchivedNote"),
            icon: viewIcon("archived"),
            checked: view === "archived",
            testId: "sidebar-view-archived",
            onSelect: () => props.onViewChange("archived"),
          },
        ]
      : []),
  ];

  return (
    <div className="sb-history-head" data-testid="sidebar-history-head">
      <p className="sb-group-title">{t("sidebar.searchHistory")}</p>
      <div className="sb-view-group">
        <button
          type="button"
          className="sb-view-btn"
          data-testid="sidebar-view-toggle"
          aria-haspopup="menu"
          aria-expanded={anchor !== null}
          aria-label={`${t("sidebar.viewMenu")}: ${label}`}
          title={t("sidebar.viewMenu")}
          onClick={(event) => setAnchor(anchorBelowEnd(event.currentTarget))}
        >
          {viewIcon(view)}
          <span className="sb-view-name">{label}</span>
          <span className="sb-view-chevron" aria-hidden="true">
            <ChevronDown size={12} />
          </span>
        </button>
        <button
          type="button"
          className="sb-refresh-btn"
          data-testid="sidebar-refresh"
          data-refreshing={props.refreshing || undefined}
          aria-label={t("sidebar.refresh")}
          title={`${t("sidebar.refresh")}\n${t("sidebar.refreshTip")}`}
          disabled={props.refreshing}
          onClick={props.onRefresh}
        >
          <span className="sb-refresh-icon">
            <RefreshIcon />
          </span>
        </button>
        <button
          type="button"
          className="sb-flatten-btn"
          data-testid="sidebar-flatten"
          aria-pressed={props.flatten}
          aria-label={t("sidebar.flatten")}
          disabled={flattenDisabled}
          title={`${t("sidebar.flatten")}\n${flattenTip}`}
          onClick={props.onToggleFlatten}
        >
          <ListFlatIcon />
        </button>
      </div>
      {anchor !== null && (
        <Menu
          anchor={anchor}
          items={entries}
          label={t("sidebar.viewMenu")}
          testId="sidebar-view-menu"
          onClose={() => setAnchor(null)}
        />
      )}
    </div>
  );
}

interface FlatListProps {
  items: readonly SidebarItem[];
  searching: boolean;
  limits: Readonly<Record<string, number>>;
  collapsedForks: ReadonlySet<string>;
  selectedTaskId: TaskId | null;
  tabStopId: string;
  renamingId: TaskId | null;
  rows: RowHandlers;
  selectionMode: boolean;
  checkedKeys: ReadonlySet<string>;
  tagsOfItem(item: SidebarItem): readonly string[] | undefined;
  reorderGroup?: string | null | undefined;
  onShowMore(key: string): void;
}

/** 平铺 / 分叉嵌套的一列（标签 / 最近 / 归档）：共用初始 40 条与每次 +20 的"显示更多"。 */
export function FlatList(props: FlatListProps) {
  const { rows } = props;
  const limit = props.searching ? Infinity : (props.limits[flatLimitKey] ?? initialFlat);
  const { shown, remaining, forks } = visibleItems(props.items, limit, props.selectedTaskId, props.collapsedForks);
  const moreId = moreNavId(flatLimitKey);
  return (
    <>
      {shown.map((item) => (
        <ItemRow
          key={item.key}
          item={item}
          forks={forks.get(item.key)}
          collapsed={props.collapsedForks.has(item.key)}
          selectedTaskId={props.selectedTaskId}
          tabStopId={props.tabStopId}
          renamingId={props.renamingId}
          selectionMode={props.selectionMode}
          checked={props.checkedKeys.has(item.key)}
          tags={props.tagsOfItem(item)}
          reorderGroup={props.reorderGroup}
          rows={rows}
        />
      ))}
      {remaining > 0 && (
        <button
          type="button"
          className="sb-show-more sb-show-more-flat"
          data-nav={moreId}
          data-testid="sidebar-history-more"
          tabIndex={props.tabStopId === moreId ? 0 : -1}
          onFocus={() => rows.onFocusItem(moreId)}
          onClick={() => props.onShowMore(flatLimitKey)}
        >
          {rows.t("sidebar.showMore", { n: Math.min(remaining, showMoreStep) })}
        </button>
      )}
    </>
  );
}

interface FolderListProps {
  folders: readonly SidebarFolder[];
  searching: boolean;
  isOpen(folder: SidebarFolder): boolean;
  limits: Readonly<Record<string, number>>;
  collapsedForks: ReadonlySet<string>;
  selectedTaskId: TaskId | null;
  tabStopId: string;
  renamingId: TaskId | null;
  rows: RowHandlers;
  selectionMode: boolean;
  reorderable: boolean;
  checkedKeys: ReadonlySet<string>;
  tagsOfItem(item: SidebarItem): readonly string[] | undefined;
  onToggle(folder: SidebarFolder, open: boolean): void;
  onShowMore(key: string): void;
  onNewTask(folder: SidebarFolder): void;
  onOpenProjectMenu(project: Project, anchor: MenuAnchor): void;
  onMoveFolder(folder: SidebarFolder, to: number): void;
}

/** 路径视图：默认文件夹固定第一（不可拖），其余文件夹可拖动 / Alt+↑↓ 重排。 */
export function FolderList(props: FolderListProps) {
  const { rows, searching } = props;
  const { t } = rows;
  const [dragging, setDragging] = useState<string | null>(null);
  const [drop, setDrop] = useState<{ key: string; edge: DropEdge } | null>(null);
  const movable = props.folders.filter((folder) => !folder.isDefault);
  const dropIndex = (moving: string, target: string, edge: DropEdge): number => {
    if (moving === target) return movable.findIndex((folder) => folder.key === moving);
    const rest = movable.map((folder) => folder.key).filter((key) => key !== moving);
    const at = rest.indexOf(target);
    return at === -1 ? 0 : at + (edge === "after" ? 1 : 0);
  };
  const endDrag = () => {
    setDragging(null);
    setDrop(null);
  };

  return (
    <>
      {props.folders.map((folder) => (
        <FolderGroup
          key={folder.key}
          folder={folder}
          open={props.isOpen(folder)}
          limit={searching ? Infinity : (props.limits[folder.key] ?? initialPerFolder)}
          collapsedForks={props.collapsedForks}
          selectedTaskId={props.selectedTaskId}
          tabStopId={props.tabStopId}
          renamingId={props.renamingId}
          selectionMode={props.selectionMode}
          reorderable={props.reorderable}
          checkedKeys={props.checkedKeys}
          tagsOfItem={props.tagsOfItem}
          rows={rows}
          onToggle={props.onToggle}
          onShowMore={(target) => props.onShowMore(target.key)}
          onNewTask={props.onNewTask}
          onOpenProjectMenu={props.onOpenProjectMenu}
          dragging={dragging === folder.key}
          dropEdge={dragging !== null && drop?.key === folder.key ? drop.edge : undefined}
          onDragStart={() => setDragging(folder.key)}
          onDragOver={(edge) => {
            if (dragging === null || folder.isDefault) return false;
            // 拖到自己头上：不画插入线、不接放，避免松手后重排成"移到自身"的无效操作。
            if (dragging === folder.key) {
              if (drop !== null) setDrop(null);
              return false;
            }
            if (drop?.key !== folder.key || drop.edge !== edge) setDrop({ key: folder.key, edge });
            return true;
          }}
          onDrop={() => {
            const moving = movable.find((candidate) => candidate.key === dragging);
            if (moving !== undefined && drop !== null && moving.key !== drop.key)
              props.onMoveFolder(moving, dropIndex(moving.key, drop.key, drop.edge));
            endDrag();
          }}
          onDragEnd={endDrag}
          onMoveBy={(delta) => {
            const at = movable.indexOf(folder);
            if (at !== -1) props.onMoveFolder(folder, at + delta);
          }}
        />
      ))}
      {props.folders.length === 0 && searching && (
        <p className="sb-note" role="status">
          {t("sidebar.searchNone")}
        </p>
      )}
    </>
  );
}
