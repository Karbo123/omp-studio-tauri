// 会话树面板：列出这个任务会话里的用户消息、压缩点（context 压缩过的分隔）和分支摘要（回溯时 omp 给被放弃的分支写的），
// 分叉处缩进，当前分支上的高亮；节点上显示 omp `/tree` 里打的标签；顶部搜索框按消息文字 / 标签过滤。
// 选中一条用户消息就回到它之前（omp 的 /tree），回溯前提示"下面 N 轮会离开当前对话"；每行还有"从这里分叉"（omp --fork）和"添加标签"
// （omp /tree 里的 Shift+L，主进程驱动，docs/architecture/session-tree.md）。
// 行默认点击复制消息文字；悬停时右侧的跳转按钮才是回到这条消息。
// 键盘：↑↓ / Home / End 移动，Enter 回到这条消息，Shift+Enter 分叉，Shift+L 打标签，Esc 清搜索 / 关闭；焦点在列表上，关闭后还给打开前的元素。
import { useEffect, useId, useMemo, useRef, useState, type CSSProperties, type KeyboardEvent } from "react";
import type { SessionTreeNode, TaskId } from "../../../../shared/ipc.ts";
import { discardedTurns, filterTreeNodes } from "../../../../shared/session-tree-view.ts";
import { useTaskIdle } from "../../store/tasks-store.ts";
import { Branch, CopyIcon, Dots, Eye, Rewind, Search, Tag } from "../../icons.tsx";
import { useT } from "../../i18n/use-t.ts";
import { Badge, Checkbox, IconButton, TextField } from "../../ui/controls.tsx";
import { Dialog } from "../../ui/Dialog.tsx";
import { reportError } from "../../ui/errors.ts";
import { Menu, anchorBelowEnd, type MenuAnchor, type MenuEntry } from "../../ui/Menu.tsx";
import { branchToNodeAt, forkFromNode } from "./fork-actions.ts";
import { closeSessionTree, takeSessionTreeFocus, useSessionTreeOpen } from "./session-tree-store.ts";
import { focusIndexFromEnd } from "./tree-focus.ts";
import { requestMessageFocus } from "./focus-message.ts";
import { copyText } from "../session-info/session-info-actions.ts";
import "./session-tree.css";

interface LabelEdit {
  entryId: string;
  value: string;
  saving: boolean;
}

function TreeDialog({ taskId, open, onExited }: { taskId: TaskId; open: boolean; onExited(): void }) {
  const t = useT();
  const listId = useId();
  const [nodes, setNodes] = useState<SessionTreeNode[] | null>(null);
  const [active, setActive] = useState(0);
  const [query, setQuery] = useState("");
  const [labelEdit, setLabelEdit] = useState<LabelEdit | null>(null);
  const [forking, setForking] = useState(false);
  const [summarize, setSummarize] = useState(false);
  const [summarizing, setSummarizing] = useState(false);
  // 菜单的锚点在打开时定格：每次渲染新建锚点对象会让 Menu 以为换了位置而重新打开它（菜单项上的悬停会重渲染面板）。
  const [menu, setMenu] = useState<{ entryId: string; anchor: MenuAnchor } | null>(null);
  const idle = useTaskIdle(taskId);
  const activeRef = useRef<HTMLDivElement>(null);
  const listRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    let cancelled = false;
    window.studio.getSessionTree(taskId).then(
      ({ nodes: loaded }) => {
        if (cancelled) return;
        setNodes(loaded);
        const focus = takeSessionTreeFocus();
        const focused = focus === null ? null : focusIndexFromEnd(loaded, focus);
        const current = loaded.findIndex((node) => node.current);
        setActive(focused ?? (current >= 0 ? current : Math.max(0, loaded.length - 1)));
      },
      (error: unknown) => {
        if (cancelled) return;
        setNodes([]);
        reportError(t, error, (message) => t("tree.loadFailed", { message }));
      },
    );
    return () => {
      cancelled = true;
    };
  }, [taskId, t]);

  const visible = useMemo(() => filterTreeNodes(nodes ?? [], query), [nodes, query]);
  const turnOf = useMemo(() => {
    const map = new Map<string, number>();
    let turn = 0;
    for (const node of nodes ?? []) {
      if (node.kind === "user") turn += 1;
      if (turn > 0 && (node.kind === "user" || node.kind === "assistant")) map.set(node.entryId, turn);
    }
    return map;
  }, [nodes]);
  const count = visible.length;
  const target = visible[active];
  // 回溯会让当前对话里几轮离开（只对用户消息有意义）；0 轮时不提示。
  const discard = useMemo(
    () => (target?.kind === "user" && nodes !== null ? discardedTurns(nodes, target.entryId) : 0),
    [nodes, target],
  );

  useEffect(() => {
    activeRef.current?.scrollIntoView({ block: "nearest" });
  }, [active, visible]);

  const busy = forking || summarizing;

  const actionable = (node: SessionTreeNode): node is SessionTreeNode & { kind: "user" | "assistant" } =>
    node.kind === "user" || node.kind === "assistant";

  const copyNode = (node: SessionTreeNode) =>
    copyText(
      t,
      node.kind === "compaction"
        ? t("tree.compaction")
        : node.fullText !== undefined && node.fullText !== ""
          ? node.fullText
          : node.text === ""
            ? t("tree.imageOnly")
            : node.text,
    );

  /** 纯视图定位：不回溯、不写会话文件，只把主聊天滚到这条消息并闪一下。 */
  const jump = (node: SessionTreeNode) => {
    const text = node.fullText ?? node.text;
    if (text.trim() === "") return;
    closeSessionTree();
    // AI Output 可能由多段正常文本合并而成；用第一段定位到对应的回答卡片。
    requestMessageFocus(taskId, node.kind === "assistant" ? (text.split("\n\n")[0] ?? text) : text);
  };

  const pick = (node: SessionTreeNode, include = true) => {
    if (busy || !actionable(node)) return;
    if (summarize) {
      // omp 要调一次模型给被放弃的分支写摘要，等它写完再关面板（期间标题提示，行都不可点）。
      setSummarizing(true);
      branchToNodeAt(taskId, node.entryId, include, true).then(closeSessionTree, (error: unknown) => {
        setSummarizing(false);
        reportError(t, error, (message) => t("tree.branchFailed", { message }));
      });
      return;
    }
    closeSessionTree();
    branchToNodeAt(taskId, node.entryId, include).catch((error: unknown) =>
      reportError(t, error, (message) => t("tree.branchFailed", { message })),
    );
  };

  const fork = (node: SessionTreeNode, include: boolean) => {
    if (busy || !idle || !actionable(node)) return;
    setForking(true);
    forkFromNode(taskId, node.entryId, node.kind, include).then(closeSessionTree, (error: unknown) => {
      setForking(false);
      reportError(t, error, (message) => t("tree.forkFailed", { message }));
    });
  };

  /** 打标签在列表里就地编辑。 */
  const startLabel = (node: SessionTreeNode) => {
    if (busy || !idle) return;
    setLabelEdit({ entryId: node.entryId, value: node.label ?? "", saving: false });
  };

  const stopLabel = () => {
    setLabelEdit(null);
    listRef.current?.focus();
  };

  const saveLabel = () => {
    if (labelEdit === null || labelEdit.saving) return;
    const { entryId, value } = labelEdit;
    const label = value.trim();
    setLabelEdit({ ...labelEdit, saving: true });
    window.studio
      .labelTreeEntry(taskId, entryId, label === "" ? null : label)
      .then(() => window.studio.getSessionTree(taskId))
      .then(
        ({ nodes: loaded }) => {
          setNodes(loaded);
          stopLabel();
        },
        (error: unknown) => {
          setLabelEdit((current) => (current === null ? null : { ...current, saving: false }));
          reportError(t, error, (message) => t("tree.labelFailed", { message }));
        },
      );
  };

  const onKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    const element = event.target;
    // 标签输入框自己处理按键（Enter 保存、Esc 取消）。
    if (labelEdit !== null && element instanceof HTMLInputElement && element.dataset["role"] === "label") return;
    const inSearch = element instanceof HTMLInputElement;
    switch (event.key) {
      case "ArrowDown":
        event.preventDefault();
        setActive((index) => Math.min(count - 1, index + 1));
        return;
      case "ArrowUp":
        event.preventDefault();
        setActive((index) => Math.max(0, index - 1));
        return;
      case "Home":
        if (inSearch) return;
        event.preventDefault();
        setActive(0);
        return;
      case "End":
        if (inSearch) return;
        event.preventDefault();
        setActive(Math.max(0, count - 1));
        return;
      case "Enter": {
        if (event.nativeEvent.isComposing) return;
        event.preventDefault();
        if (target === undefined) return;
        // Shift+Enter 分叉：AI 节点默认连这条回答一起要，User 节点只能回到它之前。
        // Enter 回溯同一口径：User 节点回到它之前并把原文放回输入框，AI 节点停在回答之后。
        if (event.shiftKey) fork(target, target.kind === "assistant");
        else pick(target, target.kind === "assistant");
        return;
      }
      case "L":
        if (inSearch || !event.shiftKey || !target) return;
        event.preventDefault();
        startLabel(target);
        return;
      case "Escape":
        // 搜索框里有字时 Esc 先清字，不关面板。
        if (!inSearch || query === "") return;
        event.preventDefault();
        event.stopPropagation();
        setQuery("");
        setActive(0);
        return;
    }
  };

  /** 行尾 ⋯ / 右键共用的操作菜单：回溯、分叉、标签、复制完整消息。 */
  const menuItems = (node: SessionTreeNode): MenuEntry[] => {
    const actionableNode = actionable(node);
    // User 节点只有"回到这条消息之前"一种分叉：omp 的 /tree 没有 leaf=user 入口，
    // "含此条消息"会落到下一条助手消息上，把 AI 回答带进新会话。
    const forkItems: MenuEntry[] = !actionableNode
      ? []
      : node.kind === "user"
        ? [
            {
              id: "fork",
              label: t("tree.forkUser"),
              note: t("tree.forkUserTip"),
              icon: <Branch size={14} />,
              testId: "session-tree-fork",
              disabledReason: idle ? undefined : t("tree.forkBusy"),
              onSelect: () => fork(node, false),
            },
          ]
        : [
            {
              id: "fork",
              label: t("tree.menuForkInclude"),
              note: t("tree.forkIncludeTip"),
              icon: <Branch size={14} />,
              testId: "session-tree-fork-include",
              disabledReason: idle ? undefined : t("tree.forkBusy"),
              onSelect: () => fork(node, true),
            },
            {
              id: "fork-exclude",
              label: t("tree.menuForkExclude"),
              note: t("tree.forkExcludeTip"),
              icon: <Branch size={14} />,
              testId: "session-tree-fork-exclude",
              disabledReason: idle ? undefined : t("tree.forkBusy"),
              onSelect: () => fork(node, false),
            },
          ];
    const rewindItems: MenuEntry[] = !actionableNode
      ? [
          {
            id: "rewind",
            label: t("tree.rewindUser"),
            note: t("tree.rewindUserOnly"),
            icon: <Rewind size={14} />,
            testId: "session-tree-rewind",
            disabledReason: t("tree.rewindUserOnly"),
            onSelect: () => undefined,
          },
        ]
      : node.kind === "user"
        ? [
            // User 节点只有“回到此消息之前”：含此条消息会落到下一条助手消息上，把 AI 回答带回来。
            {
              id: "rewind",
              label: t("tree.rewindUser"),
              note: t("tree.rewindUserTip"),
              icon: <Rewind size={14} />,
              testId: "session-tree-rewind",
              disabledReason: busy ? t("tree.rewindBusy") : undefined,
              onSelect: () => pick(node, false),
            },
          ]
        : [
            {
              id: "rewind",
              label: t("tree.menuRewindInclude"),
              note: t("tree.rewindIncludeTip"),
              icon: <Rewind size={14} />,
              testId: "session-tree-rewind-include",
              disabledReason: busy ? t("tree.rewindBusy") : undefined,
              onSelect: () => pick(node, true),
            },
          ];
    return [
      ...rewindItems,
      {
        id: "jump",
        label: t("tree.jumpToMessage"),
        note: t("tree.menuJumpNote"),
        icon: <Eye size={14} />,
        testId: "session-tree-jump",
        disabledReason: actionableNode ? undefined : t("tree.rewindUserOnly"),
        onSelect: () => jump(node),
      },
      { kind: "separator", id: "sep-rewind" },
      ...forkItems,
      ...(forkItems.length > 0 ? [{ kind: "separator" as const, id: "sep-fork" }] : []),
      {
        id: "label",
        label: node.label === undefined ? t("tree.addLabel") : t("tree.editLabel"),
        icon: <Tag size={14} />,
        testId: "session-tree-label-edit",
        disabledReason: idle ? undefined : t("tree.labelBusy"),
        onSelect: () => startLabel(node),
      },
      {
        id: "copy",
        label: t("tree.menuCopyMessage"),
        note: t("tree.menuCopyMessageNote"),
        icon: <CopyIcon size={14} />,
        testId: "session-tree-copy-message",
        onSelect: () => copyNode(node),
      },
    ];
  };

  const menuNode = menu === null ? undefined : nodes?.find((node) => node.entryId === menu.entryId);

  return (
    <Dialog
      open={open}
      onClose={closeSessionTree}
      size="md"
      title={forking ? t("tree.forking") : summarizing ? t("tree.summarizing") : t("tree.title")}
      testId="session-tree"
      className="tree-dialog"
      lockHeight
      onExited={onExited}
      footStart={
        nodes !== null && nodes.length > 0 ? (
          <span title={t("tree.summarizeHint")}>
            <Checkbox checked={summarize} disabled={busy} testId="session-tree-summarize" onChange={setSummarize}>
              {t("tree.summarize")}
            </Checkbox>
          </span>
        ) : undefined
      }
    >
      {nodes === null ? (
        <p className="tree-note">{t("tree.loading")}</p>
      ) : nodes.length === 0 ? (
        <p className="tree-note">{t("tree.empty")}</p>
      ) : (
        <div className="tree-body" onKeyDown={onKeyDown}>
          <div className="tree-search-row">
            <TextField
              width="auto"
              className="tree-search"
              testId="session-tree-search"
              value={query}
              placeholder={t("tree.searchPlaceholder")}
              aria-label={t("tree.searchLabel")}
              leading={<Search size={14} />}
              onChange={(next) => {
                setQuery(next);
                setActive(0);
              }}
            />
          </div>
          {visible.length === 0 ? (
            <p className="tree-note" data-testid="session-tree-nomatch">
              {t("tree.noMatch")}
            </p>
          ) : (
            <div
              ref={listRef}
              className="tree-list ui-scroll-fade"
              role="listbox"
              tabIndex={-1}
              data-autofocus=""
              aria-label={t("tree.title")}
              aria-activedescendant={`${listId}-${active}`}
              aria-busy={busy}
            >
              {visible.map((node, index) => {
                const editing = labelEdit?.entryId === node.entryId ? labelEdit : null;
                const turn = turnOf.get(node.entryId);
                const nextTurn = index + 1 < visible.length ? turnOf.get(visible[index + 1]!.entryId) : undefined;
                const turnStart = turn !== undefined && node.kind === "user";
                const turnEnd = turn !== undefined && nextTurn !== turn;
                return (
                  <div
                    key={node.entryId}
                    id={`${listId}-${index}`}
                    ref={index === active ? activeRef : undefined}
                    className="tree-row"
                    role="option"
                    aria-selected={index === active}
                    data-active={index === active}
                    data-branch={node.onCurrentBranch}
                    data-current={node.current}
                    data-kind={node.kind}
                    data-turn={turn}
                    data-turn-start={turnStart || undefined}
                    data-turn-end={turnEnd || undefined}
                    data-testid="session-tree-node"
                    title={editing === null ? t("tree.copyMessage") : undefined}
                    style={{ "--indent": node.indent } as CSSProperties}
                    onMouseMove={() => setActive(index)}
                    onClick={() => copyNode(node)}
                    onContextMenu={(event) => {
                      event.preventDefault();
                      setMenu({
                        entryId: node.entryId,
                        anchor: { x: event.clientX, y: event.clientY, returnFocus: listRef.current },
                      });
                    }}
                  >
                    {turn !== undefined && (
                      <span className="tree-turn-rail" aria-hidden="true" data-testid="session-tree-turn-rail" />
                    )}
                    {turn !== undefined && node.kind === "user" && (
                      <span className="tree-turn-label" data-testid="session-tree-turn">
                        {t("tree.turnLabel", { turn })}
                      </span>
                    )}
                    {node.indent > 0 && (
                      <span className="tree-guides" aria-hidden="true">
                        {Array.from({ length: node.indent }, (_, level) => (
                          <span key={level} className="tree-guide" />
                        ))}
                      </span>
                    )}
                    {actionable(node) && (
                      <span
                        className="tree-role"
                        data-role={node.kind}
                        data-testid={`session-tree-role-${node.kind}`}
                        aria-hidden="true"
                      >
                        {node.kind === "user" ? t("tree.roleYou") : t("tree.roleAi")}
                      </span>
                    )}
                    {node.kind === "compaction" && (
                      <span className="tree-text" data-testid="session-tree-compaction">
                        {t("tree.compaction")}
                        {node.tokensBefore !== undefined &&
                          ` · ${t("tree.compactionTokens", { tokens: node.tokensBefore.toLocaleString("en-US") })}`}
                      </span>
                    )}
                    {node.kind === "branch_summary" && (
                      <Badge testId="session-tree-summary-badge">{t("tree.branchSummary")}</Badge>
                    )}
                    {editing !== null ? (
                      <span className="tree-label-edit" onClick={(event) => event.stopPropagation()}>
                        <TextField
                          size="sm"
                          width="100%"
                          testId="session-tree-label-input"
                          data-role="label"
                          autoFocus
                          value={editing.value}
                          disabled={editing.saving}
                          placeholder={t("tree.labelPlaceholder")}
                          aria-label={t("tree.labelInputLabel")}
                          maxLength={200}
                          onChange={(value) => setLabelEdit({ ...editing, value })}
                          onKeyDown={(event) => {
                            if (event.nativeEvent.isComposing) return;
                            if (event.key === "Enter") {
                              event.preventDefault();
                              event.stopPropagation();
                              saveLabel();
                            } else if (event.key === "Escape") {
                              event.preventDefault();
                              event.stopPropagation();
                              stopLabel();
                            }
                          }}
                        />
                      </span>
                    ) : (
                      <>
                        {node.label !== undefined && (
                          <Badge tone="warning" testId="session-tree-label">
                            <span className="tree-label-text">{node.label}</span>
                          </Badge>
                        )}
                        {node.kind !== "compaction" && (
                          <span className="tree-text">
                            {node.text === "" && node.kind === "user" ? t("tree.imageOnly") : node.text}
                          </span>
                        )}
                      </>
                    )}
                    {node.current && <Badge tone="accent">{t("tree.current")}</Badge>}
                    {editing === null && (
                      <IconButton
                        className="tree-act tree-more"
                        label={t("tree.menuMore")}
                        tip={t("tree.menuMore")}
                        tabIndex={-1}
                        testId="session-tree-more"
                        aria-haspopup="menu"
                        expanded={menu?.entryId === node.entryId}
                        onClick={(event) => {
                          event.stopPropagation();
                          setMenu({ entryId: node.entryId, anchor: anchorBelowEnd(event.currentTarget) });
                        }}
                      >
                        <Dots size={14} />
                      </IconButton>
                    )}
                  </div>
                );
              })}
            </div>
          )}
          {/* 提示行始终占一行：悬停 / 方向键换节点时它出现、消失，外框高度不变 */}
          <p
            className="tree-hint"
            role={discard > 0 ? "status" : undefined}
            aria-hidden={discard > 0 ? undefined : true}
            data-testid={discard > 0 ? "session-tree-discard" : undefined}
            data-count={discard > 0 ? discard : undefined}
          >
            {discard > 0 ? t("tree.discard", { count: discard }) : "\u00a0"}
          </p>
        </div>
      )}
      {menu !== null && menuNode !== undefined && (
        <Menu
          anchor={menu.anchor}
          label={t("tree.menuLabel")}
          testId="session-tree-menu"
          items={menuItems(menuNode)}
          onClose={() => setMenu(null)}
        />
      )}
    </Dialog>
  );
}

export function SessionTreePanel({ taskId }: { taskId: TaskId }) {
  const open = useSessionTreeOpen(taskId);
  // Dialog 自己放退出动画：打开时挂上，动画放完（onExited）才卸载，面板里的状态随之重置。
  const [shown, setShown] = useState(open);
  if (open && !shown) setShown(true);
  return shown ? <TreeDialog taskId={taskId} open={open} onExited={() => setShown(false)} /> : null;
}
