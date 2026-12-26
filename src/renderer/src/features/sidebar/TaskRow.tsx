// 任务行（spec §4.2）：[状态点][分叉箭头格][分叉图标][标题][尾部]。选中用 --bg-raised 底 + 细描边，不改字重。
// memo：props 是任务对象（没变的任务在 store 里是同一个对象）、几个布尔值、数字和稳定的 rows；尾部的相对时间各行自己从时钟里取，
// 时钟一跳只有文字变了的行重画。
import { memo, useRef, type CSSProperties } from "react";
import type { TFunction } from "../../../../shared/i18n/index.ts";
import { limits, type Locale, type SessionSummary, type TaskState } from "../../../../shared/ipc.ts";
import { Branch, Dots, Pin } from "../../icons.tsx";
import { IconButton } from "../../ui/controls.tsx";
import { anchorBelow, type MenuAnchor } from "../../ui/Menu.tsx";
import { WipeText } from "../../ui/WipeText.tsx";
import { StatusDot } from "./StatusDot.tsx";
import { TaskColorBar } from "../tabs/TaskColorBar.tsx";
import { taskTail } from "../../../../shared/ui/task-time.ts";
import { dotKind, taskTitle } from "../../../../shared/ui/sidebar-model.ts";
import { useCoarseClock } from "./task-time.ts";
import { TagChips } from "./TagChips.tsx";
import { ChevronIcon } from "./icons.tsx";

/** 分叉缩进：行上带 data-depth 和 --sb-depth，sidebar.css 按层数加左外边距并画竖向引导线；顶层什么都不加。 */
export function depthProps(depth: number): { "data-depth"?: number; style?: CSSProperties } {
  return depth === 0 ? {} : { "data-depth": depth, style: { "--sb-depth": depth } as CSSProperties };
}

/** 一行下面的分叉（spec §4.2）：total 全部后代行数，hidden 收起后没画的行数，collapsed 这一行是不是收起着。total 为 0 = 没有分叉。 */
export interface RowForks {
  total: number;
  hidden: number;
  collapsed: boolean;
}

/** 标题前面的两个小格：有分叉时给箭头留的空位（箭头是行里的兄弟按钮，按钮里不能套按钮），自己是分叉时的分叉图标。 */
export function ForkMarks({ depth, forks }: { depth: number; forks: RowForks }) {
  return (
    <>
      {forks.total > 0 && <span className="sb-fork-slot" aria-hidden="true" />}
      {depth > 0 && (
        <span className="sb-row-fork" aria-hidden="true">
          <Branch size={12} />
        </span>
      )}
    </>
  );
}

/** 有箭头可点：有分叉，且不是"收起着但下面的行全都要露出来（选中、在跑、等你确认），一行也没藏"——那时点了看不出变化。 */
function hasForkToggle(forks: RowForks): boolean {
  return forks.total > 0 && !(forks.collapsed && forks.hidden === 0);
}

/** 行主按钮上的 ←/→：收起 / 展开这一行下面的分叉（同文件夹头）。处理了返回 true。 */
export function forkArrowKey(key: string, navId: string, forks: RowForks, rows: RowHandlers): boolean {
  if (!hasForkToggle(forks)) return false;
  if ((key === "ArrowLeft" && !forks.collapsed) || (key === "ArrowRight" && forks.collapsed)) {
    rows.onToggleForks(navId);
    return true;
  }
  return false;
}

/**
 * 收起 / 展开分叉的箭头：盖在 .sb-fork-slot 那一格上。文字只在 aria-label / 悬停提示里：展开着是"收起 N 个分叉"，收起着是"展开 N 个分叉"（N = 藏起来的行数）。
 * 行是列表的停靠点时它也能 Tab 到（Enter / Space 翻转）；不带 data-nav，↑↓ 跳过它。
 */
export function ForkToggle({
  navId,
  forks,
  tabStop,
  rows,
}: {
  navId: string;
  forks: RowForks;
  tabStop: boolean;
  rows: RowHandlers;
}) {
  if (!hasForkToggle(forks)) return null;
  const label = forks.collapsed
    ? rows.t("sidebar.expandForks", { count: forks.hidden })
    : rows.t("sidebar.collapseForks", { count: forks.total });
  return (
    <button
      type="button"
      className="sb-fork-toggle"
      data-testid="sidebar-fork-toggle"
      data-collapsed={forks.collapsed}
      aria-expanded={!forks.collapsed}
      aria-label={label}
      title={label}
      tabIndex={tabStop ? 0 : -1}
      onClick={() => rows.onToggleForks(navId)}
    >
      <ChevronIcon />
    </button>
  );
}

/** 行被点击 / 键盘激活时的修饰键状态：Ctrl 切换、Shift 范围，viaKeyboard = Enter/Space（detail 0）。 */
export interface SelectModifiers {
  viaKeyboard: boolean;
  /** Ctrl / ⌘：切换该行并设锚点（选择模式）；普通模式只选该行进入选择模式。 */
  toggle: boolean;
  /** Shift：从锚点做可见行区间选择。 */
  range: boolean;
}

/** 任务行和会话行共用的回调与格式化上下文；整个侧栏一份，只在语言变了时换新（行的 memo 靠它稳定）。 */
export interface RowHandlers {
  t: TFunction;
  locale: Locale;
  onSelectTask(task: TaskState, modifiers: SelectModifiers): void;
  onSelectSession(session: SessionSummary, modifiers: SelectModifiers): void;
  onFocusItem(navId: string): void;
  /** 收起 / 展开这一行（key）下面的分叉。 */
  onToggleForks(key: string): void;
  /** 行菜单：右键时锚点是指针位置，⋯ 时贴在按钮下面（anchorBelow）。选择模式下由侧栏换成批量菜单。 */
  onOpenMenu(task: TaskState, anchor: MenuAnchor): void;
  /** 历史会话行的 ⋯ / 右键菜单：恢复成任务后展开与任务行相同的完整菜单（选择模式下是批量菜单）。 */
  onOpenSessionMenu(session: SessionSummary, anchor: MenuAnchor): void;
  onStartRename(task: TaskState): void;
  onCommitRename(task: TaskState, title: string | null): void;
  onArchive(task: TaskState): void;
}

interface TaskRowProps {
  task: TaskState;
  selected: boolean;
  /** roving tabindex：整个列表只有一个停靠点。 */
  tabStop: boolean;
  renaming: boolean;
  /** 分叉缩进层数（SidebarItem.depth）。 */
  depth: number;
  /** 会话置顶了（SidebarItem.pinned）。 */
  pinned: boolean;
  forks: RowForks;
  /** 多选模式：行最左侧出现选择圆圈，隐藏 ⋯ 和分叉箭头，点击只切换选中。 */
  selectionMode: boolean;
  /** 选择模式下这一行是否选中。 */
  checked: boolean;
  /** 会话的标签显示名（有标签时在标题下面显示彩色标签胶囊）。 */
  tags?: readonly string[] | undefined;
  /** 当前分组的 reorder key；null / undefined = 这一行不能拖拽排序。 */
  reorderGroup?: string | null | undefined;
  /** 分叉父行的 key（拖拽只允许同一父行下的兄弟互换）。 */
  reorderParent?: string | null | undefined;
  rows: RowHandlers;
}

/** 置顶的行：标题后面一个图钉，文字只在悬停提示 / 读屏里。任务行和会话行共用。 */
export function PinMark({ t }: { t: TFunction }) {
  return (
    <span
      className="sb-row-pin"
      data-testid="sidebar-row-pinned"
      title={t("task.pinned")}
      aria-label={t("task.pinned")}
    >
      <Pin size={12} />
    </span>
  );
}

const taskNavId = (task: TaskState) => `task:${task.id}`;

function RenameInput({
  task,
  title,
  t,
  onDone,
}: {
  task: TaskState;
  title: string;
  t: TFunction;
  onDone(value: string | null): void;
}) {
  const settled = useRef(false);
  const finish = (value: string | null) => {
    if (settled.current) return;
    settled.current = true;
    onDone(value);
  };
  return (
    <div className="sb-row" data-flip-key={task.id} data-selected={false} data-testid="task-row">
      <TaskColorBar id={task.id} />
      <span className="sb-row-main sb-row-editing">
        <StatusDot task={task} t={t} />
        <input
          className="sb-rename"
          aria-label={t("task.renameLabel")}
          defaultValue={title}
          maxLength={limits.titleMaxChars}
          spellCheck={false}
          autoFocus
          onFocus={(event) => event.currentTarget.select()}
          onKeyDown={(event) => {
            if (event.key === "Enter" && !event.nativeEvent.isComposing) finish(event.currentTarget.value);
            else if (event.key === "Escape") {
              event.preventDefault();
              event.stopPropagation();
              finish(null);
            }
          }}
          onBlur={(event) => finish(event.currentTarget.value)}
        />
      </span>
    </div>
  );
}

export const TaskRow = memo(function TaskRow({
  task,
  selected,
  tabStop,
  renaming,
  depth,
  pinned,
  forks,
  selectionMode,
  checked,
  tags,
  reorderGroup,
  reorderParent,
  rows,
}: TaskRowProps) {
  const { t } = rows;
  const cleanTitle = taskTitle(task);
  const title = cleanTitle === "" ? t("task.untitled") : cleanTitle;
  const tail = useCoarseClock((now) => taskTail(t, rows.locale, task, now));
  const hasTags = tags !== undefined && tags.length > 0;

  if (renaming)
    return <RenameInput task={task} title={title} t={t} onDone={(value) => rows.onCommitRename(task, value)} />;

  const selectionCircle = selectionMode ? (
    <span className="sb-row-circle" data-checked={checked || undefined} aria-hidden="true" />
  ) : null;
  const titleNode = <WipeText className="sb-row-title" title={title} text={title} />;
  const branchMark =
    task.worktreeBranch !== null ? (
      <span
        className="sb-row-branch"
        data-testid="task-row-worktree"
        title={t("git.row.worktree", { branch: task.worktreeBranch })}
        aria-label={t("git.row.worktree", { branch: task.worktreeBranch })}
      >
        <Branch size={12} />
      </span>
    ) : null;

  return (
    <div
      className="sb-row"
      data-flip-key={task.id}
      data-menu=""
      data-selected={selected}
      data-selecting={selectionMode || undefined}
      data-checked={checked || undefined}
      data-status={task.status}
      data-unread={dotKind(task) === "unread" || undefined}
      data-has-tags={hasTags || undefined}
      data-reorder-group={reorderGroup ?? undefined}
      data-reorder-key={reorderGroup ? taskNavId(task) : undefined}
      data-reorder-parent={reorderGroup ? (reorderParent ?? "") : undefined}
      draggable={false}
      {...depthProps(depth)}
      data-testid="task-row"
      onContextMenu={(event) => {
        event.preventDefault();
        rows.onOpenMenu(task, {
          x: event.clientX,
          y: event.clientY,
          returnFocus: event.currentTarget.querySelector<HTMLElement>(".sb-row-main") ?? event.currentTarget,
        });
      }}
    >
      <TaskColorBar id={task.id} />
      <button
        type="button"
        className="sb-row-main"
        data-nav={taskNavId(task)}
        tabIndex={tabStop ? 0 : -1}
        aria-current={selected ? "true" : undefined}
        aria-pressed={selectionMode ? checked : undefined}
        onFocus={() => rows.onFocusItem(taskNavId(task))}
        onClick={(event) =>
          rows.onSelectTask(task, {
            viaKeyboard: event.detail === 0,
            toggle: event.ctrlKey || event.metaKey,
            range: event.shiftKey,
          })
        }
        onKeyDown={(event) => {
          // 多选模式下 F2 / Delete / 分叉箭头禁用；Delete 由列表容器统一打开批量删除确认。
          if (selectionMode) return;
          if (event.key === "F2") {
            event.preventDefault();
            rows.onStartRename(task);
          } else if (event.key === "Delete") {
            event.preventDefault();
            rows.onArchive(task);
          } else if (forkArrowKey(event.key, taskNavId(task), forks, rows)) event.preventDefault();
        }}
      >
        {hasTags ? (
          <>
            <span className="sb-row-line">
              {selectionCircle}
              <StatusDot task={task} t={t} />
              <ForkMarks depth={depth} forks={forks} />
              {titleNode}
              {pinned && <PinMark t={t} />}
              {branchMark}
              {/* 没有时间也占着位置：⋯ 盖在这一格上，标题不跑到按钮底下 */}
              <span className="sb-row-tail">{tail}</span>
            </span>
            <TagChips tags={tags} t={t} />
          </>
        ) : (
          <>
            {selectionCircle}
            <StatusDot task={task} t={t} />
            <ForkMarks depth={depth} forks={forks} />
            {titleNode}
            {pinned && <PinMark t={t} />}
            {branchMark}
            <span className="sb-row-tail">{tail}</span>
          </>
        )}
      </button>
      {!selectionMode && <ForkToggle navId={taskNavId(task)} forks={forks} tabStop={tabStop} rows={rows} />}
      {!selectionMode && (
        <IconButton
          className="sb-row-more"
          label={t("task.more")}
          tabIndex={-1}
          aria-haspopup="menu"
          onClick={(event) => rows.onOpenMenu(task, anchorBelow(event.currentTarget))}
        >
          <Dots />
        </IconButton>
      )}
    </div>
  );
});
