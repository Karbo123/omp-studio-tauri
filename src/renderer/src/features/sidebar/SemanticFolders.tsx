// 语义视图：自建嵌套文件夹树 + 底部「未分类」组（平时始终显示，包含 0 计数；搜索时只在有匹配时显示）。
// 文件夹按创建顺序；默认全部展开，收起状态由调用方保存在内存里；搜索时全部展开、模型已剪掉无匹配的分支。
// 新建 / 重命名都是就地输入（Enter / blur 提交，Esc 取消）；校验在同级文件夹里做（空名 / 重名 / >40 字符），不调 IPC。
// 文件夹菜单用标准 Menu（右键与 ⋯ 都可打开）；删除走 ConfirmDialog，成功后用返回的完整快照更新共享 store。
import { useEffect, useRef, useState, type ReactNode } from "react";
import type { SidebarOrganize, TaskId } from "../../../../shared/ipc.ts";
import {
  semanticOrderGroup,
  semanticUnclassifiedOrderGroup,
  visibleItems,
  type SemanticFolderView,
  type SemanticTree,
  type SidebarItem,
} from "../../../../shared/ui/sidebar-model.ts";
import { Dots, Folder, Pencil, Plus, Trash } from "../../icons.tsx";
import { IconButton } from "../../ui/controls.tsx";
import { ConfirmDialog } from "../../ui/Dialog.tsx";
import { reportError } from "../../ui/errors.ts";
import { Menu, anchorBelow, type MenuAnchor } from "../../ui/Menu.tsx";
import { Reveal } from "../../ui/Reveal.tsx";
import { applySidebarOrganize } from "./sidebar-organize-store.ts";
import { ChevronIcon } from "./icons.tsx";
import { ItemRow } from "./ItemRow.tsx";
import {
  initialPerFolder,
  moreNavId,
  semanticFolderKey,
  semanticFolderNavId,
  semanticUnclassifiedKey,
  semanticUnclassifiedNavId,
  showMoreStep,
} from "./list-view.ts";
import type { RowHandlers } from "./TaskRow.tsx";

const MAX_FOLDER_CHARS = 40;
/** root 深度 0，最深 4（共 5 层）。 */
const MAX_FOLDER_DEPTH = 4;

type Draft =
  | { mode: "create"; parentId: string | null; value: string; error: string | null }
  | { mode: "rename"; id: string; parentId: string | null; value: string; error: string | null };

interface SemanticFoldersProps {
  tree: SemanticTree;
  organize: SidebarOrganize;
  searching: boolean;
  /** 收起的文件夹 id（和未分类的 key）；默认都展开。 */
  collapsed: ReadonlySet<string>;
  onToggleCollapse(key: string, open: boolean): void;
  /** Sidebar 的「新建文件夹」按钮每次点击 +1：打开根层的新建输入。 */
  createSignal: number;
  limits: Readonly<Record<string, number>>;
  onShowMore(key: string): void;
  collapsedForks: ReadonlySet<string>;
  selectedTaskId: TaskId | null;
  tabStopId: string;
  renamingId: TaskId | null;
  selectionMode: boolean;
  /** 行可以拖拽重排（非搜索 / 非多选模式）。 */
  reorderable: boolean;
  checkedKeys: ReadonlySet<string>;
  tagsOfItem(item: SidebarItem): readonly string[] | undefined;
  rows: RowHandlers;
}

function countView(view: SemanticFolderView): number {
  return view.items.length + view.folders.reduce((sum, child) => sum + countView(child), 0);
}

function FolderNameDraft({
  value,
  placeholder,
  ariaLabel,
  invalid,
  onChange,
  onSubmit,
  onCancel,
}: {
  value: string;
  placeholder: string;
  ariaLabel: string;
  invalid: boolean;
  onChange(value: string): void;
  onSubmit(value: string): void;
  onCancel(): void;
}) {
  const submitted = useRef<string | null>(null);
  return (
    <input
      className="sb-rename sb-sem-input"
      aria-label={ariaLabel}
      aria-invalid={invalid || undefined}
      placeholder={placeholder}
      value={value}
      spellCheck={false}
      autoFocus
      data-autofocus=""
      onFocus={(event) => event.currentTarget.select()}
      onChange={(event) => {
        submitted.current = null;
        onChange(event.currentTarget.value);
      }}
      onKeyDown={(event) => {
        if (event.key === "Enter" && !event.nativeEvent.isComposing) {
          event.preventDefault();
          if (submitted.current === value) return;
          submitted.current = value;
          onSubmit(value);
        } else if (event.key === "Escape") {
          event.preventDefault();
          event.stopPropagation();
          submitted.current = value;
          onCancel();
        }
      }}
      onBlur={(event) => {
        if (submitted.current === value) return;
        submitted.current = value;
        onSubmit(event.currentTarget.value);
      }}
    />
  );
}

export function SemanticFolders(props: SemanticFoldersProps) {
  const { tree, organize, rows, selectionMode, checkedKeys, tagsOfItem } = props;
  const { t } = rows;
  const [draft, setDraft] = useState<Draft | null>(null);
  const [menu, setMenu] = useState<{ anchor: MenuAnchor; folder: SemanticFolderView } | null>(null);
  const [pendingDelete, setPendingDelete] = useState<{ id: string; name: string } | null>(null);
  const lastSignal = useRef(props.createSignal);

  // 头部「＋ 新建文件夹」按钮：signal 变了就打开根层输入。
  useEffect(() => {
    if (props.createSignal === lastSignal.current) return;
    lastSignal.current = props.createSignal;
    setDraft({ mode: "create", parentId: null, value: "", error: null });
  }, [props.createSignal]);

  const validateName = (raw: string, parentId: string | null, selfId: string | null): string | null => {
    const name = raw.trim();
    if (name === "") return t("sidebar.semanticNameRequired");
    if (name.length > MAX_FOLDER_CHARS) return t("sidebar.semanticNameTooLong");
    const key = name.toLowerCase();
    for (const folder of organize.folders) {
      if (folder.id === selfId) continue;
      if (folder.parentId === parentId && folder.name.trim().toLowerCase() === key) {
        return t("sidebar.semanticDuplicate");
      }
    }
    return null;
  };

  const startCreate = (parentId: string | null) => {
    if (parentId !== null) props.onToggleCollapse(parentId, true);
    setDraft({ mode: "create", parentId, value: "", error: null });
  };

  const startRename = (folder: SemanticFolderView) => {
    const parentId = organize.folders.find((candidate) => candidate.id === folder.id)?.parentId ?? null;
    setDraft({ mode: "rename", id: folder.id, parentId, value: folder.name, error: null });
  };

  const submitDraft = (raw: string) => {
    if (draft === null) return;
    const name = raw.trim();
    if (draft.mode === "create") {
      // 新建时空值直接取消（不调 IPC）。
      if (name === "") {
        setDraft(null);
        return;
      }
      const error = validateName(name, draft.parentId, null);
      if (error !== null) {
        setDraft({ ...draft, value: raw, error });
        return;
      }
      const parentId = draft.parentId;
      window.studio.createSemanticFolder(name, parentId).then(
        (snapshot) => {
          applySidebarOrganize(snapshot);
          if (parentId !== null) props.onToggleCollapse(parentId, true);
          setDraft(null);
        },
        (failure: unknown) => reportError(t, failure),
      );
      return;
    }
    const error = validateName(name, draft.parentId, draft.id);
    if (error !== null) {
      setDraft({ ...draft, value: raw, error });
      return;
    }
    if (organize.folders.some((folder) => folder.id === draft.id && folder.name === name)) {
      setDraft(null);
      return;
    }
    const id = draft.id;
    window.studio.renameSemanticFolder(id, name).then(
      (snapshot) => {
        applySidebarOrganize(snapshot);
        setDraft(null);
      },
      (failure: unknown) => reportError(t, failure),
    );
  };

  const deleteFolder = (target: { id: string; name: string }) => {
    setPendingDelete(null);
    window.studio.deleteSemanticFolder(target.id).then(
      (snapshot) => {
        applySidebarOrganize(snapshot);
        setDraft((current) => {
          if (current === null) return null;
          if (current.mode === "rename" && current.id === target.id) return null;
          if (current.mode === "create" && current.parentId === target.id) return null;
          return current;
        });
      },
      (failure: unknown) => reportError(t, failure),
    );
  };

  const renderItems = (items: readonly SidebarItem[], limitKey: string, reorderGroup: string) => {
    const limit = props.searching ? Infinity : (props.limits[limitKey] ?? initialPerFolder);
    const { shown, remaining, forks } = visibleItems(items, limit, props.selectedTaskId, props.collapsedForks);
    const moreId = moreNavId(limitKey);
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
            selectionMode={selectionMode}
            checked={checkedKeys.has(item.key)}
            tags={tagsOfItem(item)}
            reorderGroup={props.reorderable ? reorderGroup : null}
            rows={rows}
          />
        ))}
        {remaining > 0 && (
          <button
            type="button"
            className="sb-show-more"
            data-nav={moreId}
            data-testid="sidebar-history-more"
            tabIndex={props.tabStopId === moreId ? 0 : -1}
            onFocus={() => rows.onFocusItem(moreId)}
            onClick={() => props.onShowMore(limitKey)}
          >
            {t("sidebar.showMore", { n: Math.min(remaining, showMoreStep) })}
          </button>
        )}
      </>
    );
  };

  const renderDraftRow = (current: Extract<Draft, { mode: "create" }>, className: string) => (
    <div className={className}>
      <div className="sb-sem-draft-head">
        <span className="sb-sem-folder-icon" aria-hidden="true">
          <Folder size={14} />
        </span>
        <FolderNameDraft
          value={current.value}
          placeholder={t("sidebar.semanticFolderName")}
          ariaLabel={t("sidebar.semanticFolderName")}
          invalid={current.error !== null}
          onChange={(value) => {
            if (draft !== null && draft.mode === "create") setDraft({ ...draft, value, error: null });
          }}
          onSubmit={submitDraft}
          onCancel={() => setDraft(null)}
        />
      </div>
      {current.error !== null && (
        <p className="sb-folder-error" role="alert">
          {current.error}
        </p>
      )}
    </div>
  );

  const renderFolder = (view: SemanticFolderView): ReactNode => {
    const open = props.searching || !props.collapsed.has(view.id);
    const navId = semanticFolderNavId(view.id);
    const limitKey = semanticFolderKey(view.id);
    const count = countView(view);
    const renaming = draft?.mode === "rename" && draft.id === view.id ? draft : null;
    const createHere = draft?.mode === "create" && draft.parentId === view.id ? draft : null;

    const toggle = (
      <button
        type="button"
        className="sb-group-toggle sb-sem-toggle"
        data-nav={navId}
        data-collapsed={!open}
        tabIndex={props.tabStopId === navId ? 0 : -1}
        aria-expanded={open}
        aria-label={t("sidebar.toggleProject", { project: view.name })}
        title={view.name}
        onFocus={() => rows.onFocusItem(navId)}
        onClick={() => props.onToggleCollapse(view.id, !open)}
        onKeyDown={(event) => {
          if (event.key === "ArrowLeft" && open) {
            event.preventDefault();
            props.onToggleCollapse(view.id, false);
          } else if (event.key === "ArrowRight" && !open) {
            event.preventDefault();
            props.onToggleCollapse(view.id, true);
          }
        }}
      >
        <span className="sb-sem-folder-icon" aria-hidden="true">
          <Folder size={14} />
        </span>
        <span className="sb-group-name">{view.name}</span>
        <span className="sb-chevron">
          <ChevronIcon />
        </span>
        <span className="sb-group-count" data-shown data-testid="semantic-folder-count">
          {count}
        </span>
      </button>
    );

    return (
      <section
        key={view.id}
        className="sb-sem-folder"
        aria-label={view.depth === 0 ? view.name : undefined}
        data-depth={view.depth > 0 || undefined}
        data-testid="sidebar-semantic-folder"
        data-folder-id={view.id}
        data-sem-drop-group={semanticOrderGroup(view.id)}
      >
        {renaming !== null ? (
          <div className="sb-sem-rename-row">
            <div className="sb-group-head sb-sem-head">
              <span className="sb-sem-folder-icon" aria-hidden="true">
                <Folder size={14} />
              </span>
              <FolderNameDraft
                value={renaming.value}
                placeholder={t("sidebar.semanticFolderName")}
                ariaLabel={t("sidebar.semanticFolderName")}
                invalid={renaming.error !== null}
                onChange={(value) => setDraft({ ...renaming, value, error: null })}
                onSubmit={submitDraft}
                onCancel={() => setDraft(null)}
              />
            </div>
            {renaming.error !== null && (
              <p className="sb-folder-error" role="alert">
                {renaming.error}
              </p>
            )}
          </div>
        ) : (
          <div
            className="sb-group-head sb-sem-head"
            data-no-new={view.depth >= MAX_FOLDER_DEPTH || undefined}
            onContextMenu={(event) => {
              event.preventDefault();
              setMenu({
                anchor: {
                  x: event.clientX,
                  y: event.clientY,
                  returnFocus:
                    (event.currentTarget.querySelector<HTMLElement>(".sb-group-toggle") as HTMLElement | null) ??
                    event.currentTarget,
                },
                folder: view,
              });
            }}
          >
            {toggle}
            {view.depth < MAX_FOLDER_DEPTH && (
              <IconButton
                className="sb-group-action sb-group-new"
                tabIndex={-1}
                label={t("sidebar.semanticNewSubfolder")}
                onClick={() => startCreate(view.id)}
              >
                <Plus />
              </IconButton>
            )}
            <IconButton
              className="sb-group-action sb-group-more"
              data-shown={true}
              tabIndex={-1}
              label={t("sidebar.semanticMenu")}
              aria-haspopup="menu"
              onClick={(event) => setMenu({ anchor: anchorBelow(event.currentTarget), folder: view })}
            >
              <Dots />
            </IconButton>
          </div>
        )}
        <Reveal open={open}>
          <div className="sb-group-body">
            {createHere !== null && renderDraftRow(createHere, "sb-sem-draft-row")}
            {view.folders.map((child) => renderFolder(child))}
            {view.folders.length === 0 && view.items.length === 0 && createHere === null && (
              <p className="sb-group-empty">{t("sidebar.semanticEmpty")}</p>
            )}
            {renderItems(view.items, limitKey, semanticOrderGroup(view.id))}
          </div>
        </Reveal>
      </section>
    );
  };

  const rootDraft = draft?.mode === "create" && draft.parentId === null ? draft : null;
  const unclassifiedOpen = props.searching || !props.collapsed.has(semanticUnclassifiedKey);
  const unclassifiedNav = semanticUnclassifiedNavId();

  return (
    <>
      {rootDraft !== null && renderDraftRow(rootDraft, "sb-sem-draft-row sb-sem-draft-root")}
      {tree.folders.map((view) => renderFolder(view))}
      {(!props.searching || tree.unclassified.length > 0) && (
        <section
          className="sb-sem-folder sb-sem-unclassified"
          data-testid="sidebar-semantic-unclassified"
          data-sem-drop-group={semanticUnclassifiedOrderGroup}
          aria-label={t("sidebar.semanticUncategorized")}
        >
          <div className="sb-group-head sb-sem-head" data-no-new="">
            <button
              type="button"
              className="sb-group-toggle sb-sem-toggle"
              data-nav={unclassifiedNav}
              data-collapsed={!unclassifiedOpen}
              tabIndex={props.tabStopId === unclassifiedNav ? 0 : -1}
              aria-expanded={unclassifiedOpen}
              aria-label={t("sidebar.toggleProject", { project: t("sidebar.semanticUncategorized") })}
              onFocus={() => rows.onFocusItem(unclassifiedNav)}
              onClick={() => props.onToggleCollapse(semanticUnclassifiedKey, !unclassifiedOpen)}
              onKeyDown={(event) => {
                if (event.key === "ArrowLeft" && unclassifiedOpen) {
                  event.preventDefault();
                  props.onToggleCollapse(semanticUnclassifiedKey, false);
                } else if (event.key === "ArrowRight" && !unclassifiedOpen) {
                  event.preventDefault();
                  props.onToggleCollapse(semanticUnclassifiedKey, true);
                }
              }}
            >
              <span className="sb-sem-folder-icon" aria-hidden="true">
                <Folder size={14} />
              </span>
              <span className="sb-group-name">{t("sidebar.semanticUncategorized")}</span>
              <span className="sb-chevron">
                <ChevronIcon />
              </span>
              <span className="sb-group-count" data-shown data-testid="semantic-folder-count">
                {tree.unclassified.length}
              </span>
            </button>
          </div>
          <Reveal open={unclassifiedOpen}>
            <div className="sb-group-body">
              {tree.unclassified.length === 0 && (
                <p className="sb-group-empty">{t("sidebar.semanticEmpty")}</p>
              )}
              {renderItems(tree.unclassified, semanticUnclassifiedKey, semanticUnclassifiedOrderGroup)}
            </div>
          </Reveal>
        </section>
      )}
      {menu !== null && (
        <Menu
          anchor={menu.anchor}
          label={t("sidebar.semanticMenu")}
          testId="sidebar-semantic-menu"
          onClose={() => setMenu(null)}
          items={[
            {
              id: "newSubfolder",
              label: t("sidebar.semanticNewSubfolder"),
              icon: <Plus />,
              testId: "semantic-menu-new",
              disabled: menu.folder.depth >= MAX_FOLDER_DEPTH,
              disabledReason:
                menu.folder.depth >= MAX_FOLDER_DEPTH ? t("sidebar.semanticMaxDepth") : undefined,
              onSelect: () => startCreate(menu.folder.id),
            },
            {
              id: "rename",
              label: t("sidebar.semanticRename"),
              icon: <Pencil />,
              testId: "semantic-menu-rename",
              onSelect: () => startRename(menu.folder),
            },
            { kind: "separator", id: "sep-delete" },
            {
              id: "delete",
              label: t("sidebar.semanticDelete"),
              icon: <Trash />,
              tone: "danger",
              testId: "semantic-menu-delete",
              onSelect: () => setPendingDelete({ id: menu.folder.id, name: menu.folder.name }),
            },
          ]}
        />
      )}
      {pendingDelete !== null && (
        <ConfirmDialog
          key={pendingDelete.id}
          danger
          testId="semantic-delete-dialog"
          title={t("sidebar.semanticDeleteTitle", { name: pendingDelete.name })}
          body={t("sidebar.semanticDeleteBody")}
          confirmLabel={t("task.deleteConfirm")}
          onCancel={() => setPendingDelete(null)}
          onConfirm={() => deleteFolder(pendingDelete)}
        />
      )}
    </>
  );
}
