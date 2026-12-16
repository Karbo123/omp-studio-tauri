// Chat Graph 的轮次卡片：头部元信息、用户消息正文、分叉 / 回溯 / 标签 / 复制操作。
// 卡片只在曲线被选中且鼠标靠近刻度、或刻度被点击锁定时出现；锁定后鼠标可以自由移进卡片操作。
import { useRef, useState } from "react";
import type { TaskId } from "../../../../shared/ipc.ts";
import type { ProjectChatGraphLayoutNode } from "../../../../shared/project-chat-graph-layout.ts";
import { useTaskIdle, useTaskRunning } from "../../store/tasks-store.ts";
import { Branch, ChevronDown, ChevronUp, Close, CopyIcon, Dots, Rewind, Tag } from "../../icons.tsx";
import { useT } from "../../i18n/use-t.ts";
import { Badge, Button, IconButton, TextField } from "../../ui/controls.tsx";
import { Menu, type MenuAnchor, type MenuEntry } from "../../ui/Menu.tsx";
import { SplitAction } from "../../ui/SplitAction.tsx";
import { copyText } from "../session-info/session-info-actions.ts";

/** 标签长度上限：和会话树一致，避免一个标签把卡片撑爆。 */
const labelMaxLength = 200;

function stamp(value: number | null): string {
  if (value === null) return "";
  const date = new Date(value);
  return `${date.toLocaleDateString()} ${date.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" })}`;
}

export function ChatGraphCard({
  node,
  sessionTitle,
  selected,
  busy,
  busyLabel,
  collapsed,
  onClose,
  onFork,
  onOpen,
  onBranch,
  onLabel,
  onToggleCollapse,
}: {
  node: ProjectChatGraphLayoutNode;
  sessionTitle: string;
  selected: boolean;
  busy: boolean;
  /** 正在进行的操作（"正在分叉…" / "正在摘要…"）；空闲时为 null。 */
  busyLabel: string | null;
  collapsed: boolean;
  onClose(): void;
  onFork(node: ProjectChatGraphLayoutNode, include: boolean): void;
  onOpen(node: ProjectChatGraphLayoutNode): void;
  onBranch(node: ProjectChatGraphLayoutNode, include: boolean, summarize: boolean): void;
  onLabel(node: ProjectChatGraphLayoutNode, label: string | null): Promise<void>;
  onToggleCollapse(nodeKey: string): void;
}) {
  const t = useT();
  const taskKey = node.taskId ?? ("__chat_graph_none__" as TaskId);
  const idle = useTaskIdle(taskKey);
  const running = useTaskRunning(taskKey);
  const [menu, setMenu] = useState<MenuAnchor | null>(null);
  const [editing, setEditing] = useState(false);
  const [value, setValue] = useState(node.label ?? "");
  const [saving, setSaving] = useState(false);
  const moreRef = useRef<HTMLButtonElement>(null);
  const labelBusy = node.taskId === null || !idle || busy || saving;
  // 标签不能改的真实原因：历史会话、任务在跑、还是正在保存。三种提示不能混成一句。
  const labelBusyReason =
    node.taskId === null
      ? t("tree.chatGraphHistoryOnly")
      : !idle
        ? t("tree.chatGraphBusy")
        : busy
          ? t("tree.chatGraphBusy")
          : saving
            ? t("tree.labelSaving")
            : undefined;
  const forkBusy = busy || running;
  const rewindBusy = busy;
  const openBusy = busy;

  const startLabel = () => {
    if (labelBusy) return;
    setValue(node.label ?? "");
    setEditing(true);
  };
  const saveLabel = () => {
    if (labelBusy) return;
    setSaving(true);
    onLabel(node, value.trim() === "" ? null : value.trim())
      .then(
        () => setEditing(false),
        () => undefined,
      )
      .finally(() => setSaving(false));
  };
  const openMenu = () => {
    const rect = moreRef.current?.getBoundingClientRect();
    if (rect === undefined) return;
    setMenu({ x: rect.right, y: rect.bottom, returnFocus: moreRef.current });
  };
  const branchDisabled =
    node.taskId === null
      ? t("tree.chatGraphHistoryOnly")
      : !idle
        ? t("tree.chatGraphBusy")
        : busy
          ? t("tree.chatGraphBusy")
          : undefined;
  const menuItems: MenuEntry[] = [
    ...(node.kind === "summary"
      ? []
      : node.kind === "user"
        ? // User 节点只有“回到此前”一种摘要回溯：含此条消息会落到下一条助手消息上，把 AI 回答带回来。
          [
            {
              id: "branch-summary-exclude",
              label: t("tree.chatGraphBranchSummaryExclude"),
              icon: <Branch size={14} />,
              disabledReason: branchDisabled,
              onSelect: () => onBranch(node, false, true),
            },
          ]
        : [
            {
              id: "branch-summary",
              label: t("tree.chatGraphBranchSummary"),
              icon: <Branch size={14} />,
              disabledReason: branchDisabled,
              onSelect: () => onBranch(node, true, true),
            },
          ]),
    ...(node.branches > 1
      ? [
          {
            id: "collapse",
            label: collapsed
              ? t("tree.chatGraphExpandChildren", { count: node.hidden })
              : t("tree.chatGraphCollapseChildrenPlain"),
            icon: collapsed ? <ChevronDown size={14} /> : <ChevronUp size={14} />,
            onSelect: () => onToggleCollapse(node.nodeKey),
          },
        ]
      : []),
    { kind: "separator" as const, id: "sep" },
    {
      id: "copy-text",
      label: node.kind === "summary" ? t("tree.chatGraphCopySummary") : t("tree.chatGraphCopyText"),
      icon: <CopyIcon size={14} />,
      // 图片消息没有文字：复制不了，按会话树的规则给出同一句说明。
      onSelect: () =>
        copyText(t, (node.fullText ?? node.text).trim() === "" ? t("tree.imageOnly") : (node.fullText ?? node.text)),
    },
    {
      id: "copy-id",
      label: t("tree.copyEntry"),
      icon: <CopyIcon size={14} />,
      onSelect: () => copyText(t, node.entryId),
    },
  ];

  return (
    <div
      className="chat-graph-card"
      data-testid="chat-graph-card"
      data-node-key={node.nodeKey}
      data-node-kind={node.kind}
      onPointerDown={(event) => event.stopPropagation()}
    >
      <div className="chat-graph-card-head">
        <div className="chat-graph-card-title">
          <span className="chat-graph-card-session">{sessionTitle}</span>
          <Badge tone="accent" testId="chat-graph-card-role">
            {node.kind === "user"
              ? t("tree.roleYou")
              : node.kind === "assistant"
                ? t("tree.roleAi")
                : t("tree.roleSummary")}
          </Badge>
          {node.kind === "summary" && (
            <Badge testId="chat-graph-card-summary-source">
              {node.compactionMethod ??
                (node.summarySource === "branch_summary"
                  ? t("tree.chatGraphSummaryMethodBranch")
                  : t("tree.chatGraphSummaryMethodCompaction"))}
            </Badge>
          )}
          {node.current && <Badge testId="chat-graph-card-current">{t("tree.current")}</Badge>}
          {node.kind === "user" && (
            <span className="chat-graph-card-turn">{t("tree.turnLabel", { turn: node.turn })}</span>
          )}
          {node.timestamp !== null && <span className="chat-graph-card-time">{stamp(node.timestamp)}</span>}
          {node.kind === "summary" && node.tokensBefore !== undefined && (
            <span className="chat-graph-card-time" data-testid="chat-graph-card-summary-tokens">
              {node.tokensAfter !== undefined
                ? t("tree.chatGraphSummaryTokens", {
                    before: Math.round(node.tokensBefore),
                    after: Math.round(node.tokensAfter),
                  })
                : t("tree.compactionTokens", { tokens: Math.round(node.tokensBefore) })}
            </span>
          )}
        </div>
        <div className="chat-graph-card-meta">
          {busyLabel !== null && (
            <span className="chat-graph-card-busy" data-testid="chat-graph-card-busy">
              {busyLabel}
            </span>
          )}
          {node.label !== null && <Badge tone="accent">{node.label}</Badge>}
          {node.status !== null && (
            <span className="chat-graph-card-status" data-status={node.status} title={node.status} />
          )}
          {selected && (
            <IconButton size="sm" label={t("common.close")} testId="chat-graph-card-close" onClick={onClose}>
              <Close size={14} />
            </IconButton>
          )}
        </div>
      </div>
      {editing ? (
        <div className="chat-graph-card-label-edit">
          <TextField
            size="sm"
            width="100%"
            value={value}
            autoFocus
            maxLength={labelMaxLength}
            placeholder={t("tree.labelPlaceholder")}
            aria-label={t("tree.labelInputLabel")}
            onChange={setValue}
            onKeyDown={(event) => {
              // 输入法还在组词时回车是在选候选词，不能当提交。
              if (event.nativeEvent.isComposing) return;
              if (event.key === "Enter") {
                event.preventDefault();
                saveLabel();
              } else if (event.key === "Escape") {
                event.preventDefault();
                event.stopPropagation();
                setEditing(false);
              }
            }}
          />
          <Button size="sm" variant="primary" loading={saving} onClick={saveLabel}>
            {t("tree.labelSave")}
          </Button>
          <Button size="sm" variant="quiet" onClick={() => setEditing(false)}>
            {t("common.cancel")}
          </Button>
        </div>
      ) : (
        <div className="chat-graph-card-body" data-testid="chat-graph-card-text">
          {(node.fullText ?? node.text).trim() === "" ? t("tree.imageOnly") : (node.fullText ?? node.text)}
        </div>
      )}
      <div className="chat-graph-card-actions">
        {node.kind === "summary" ? (
          <Button
            size="sm"
            variant="quiet"
            icon={<CopyIcon size={14} />}
            testId="chat-graph-copy-summary"
            disabled={openBusy}
            onClick={() =>
              copyText(t, (node.fullText ?? node.text).trim() === "" ? t("tree.imageOnly") : (node.fullText ?? node.text))
            }
          >
            {t("tree.chatGraphCopySummary")}
          </Button>
        ) : node.kind === "user" ? (
          // User 节点只有“回到此消息之前”一种回溯：omp 的 /tree 没有 leaf=user 入口，
          // “包含此条消息”会落到下一条助手消息上，把 AI 回答带回来；要保留回答请点相邻的 AI 节点。
          <Button
            size="sm"
            icon={<Rewind size={14} />}
            testId="chat-graph-rewind"
            disabled={rewindBusy || node.taskId === null}
            title={t("tree.rewindUserTip")}
            onClick={() => onBranch(node, false, false)}
          >
            {t("tree.rewindUser")}
          </Button>
        ) : (
          // AI Output 只有「含此回答」一种回溯：不含回答要操作上一层的用户消息。
          <Button
            size="sm"
            icon={<Rewind size={14} />}
            testId="chat-graph-rewind"
            disabled={rewindBusy || node.taskId === null}
            title={t("tree.rewindIncludeTip")}
            onClick={() => onBranch(node, true, false)}
          >
            {t("tree.rewindInclude")}
          </Button>
        )}
        {node.kind === "summary" ? null : node.kind === "user" ? (
          // User 节点只有一种分叉：回到这条消息之前。omp 的 /tree 没有 leaf=user 的入口，
          // "包含此条消息"会落到下一条助手消息上，把 AI 回答带进新会话。
          <Button
            size="sm"
            variant="primary"
            icon={<Branch size={14} />}
            testId="chat-graph-fork-before"
            disabled={forkBusy}
            title={t("tree.forkUserTip")}
            onClick={() => onFork(node, false)}
          >
            {t("tree.forkUser")}
          </Button>
        ) : (
          <SplitAction
            variant="primary"
            icon={<Branch size={14} />}
            excludeIcon={<Branch size={14} />}
            label={t("tree.forkInclude")}
            tip={t("tree.forkIncludeTip")}
            excludeLabel={t("tree.forkExclude")}
            excludeTip={t("tree.forkExcludeTip")}
            menuLabel={t("tree.forkMenuLabel")}
            testId="chat-graph-fork-after"
            disabled={forkBusy}
            onSelect={(include) => onFork(node, include)}
          />
        )}
        {/* 历史会话要先打开成任务；摘要节点只打开会话，不定位到正文。 */}
        <Button
          size="sm"
          variant="quiet"
          testId={
            node.kind === "summary" || node.taskId === null ? "chat-graph-open" : "chat-graph-jump"
          }
          disabled={openBusy}
          title={node.kind === "summary" ? undefined : t("tree.menuJumpNote")}
          onClick={() => onOpen(node)}
        >
          {node.kind === "summary"
            ? t("tree.chatGraphOpen")
            : node.taskId === null
              ? t("tree.chatGraphOpen")
              : t("tree.jumpToMessage")}
        </Button>
        <span className="chat-graph-card-grow" />
        <IconButton
          size="sm"
          label={node.label === null ? t("tree.addLabel") : t("tree.editLabel")}
          testId="chat-graph-label"
          disabled={labelBusy}
          tip={labelBusyReason}
          onClick={startLabel}
        >
          <Tag size={14} />
        </IconButton>
        <IconButton
          ref={moreRef}
          size="sm"
          label={t("tree.chatGraphMore")}
          testId="chat-graph-more"
          aria-haspopup="menu"
          expanded={menu !== null}
          onClick={openMenu}
        >
          <Dots size={14} />
        </IconButton>
      </div>
      {menu !== null && (
        <Menu
          anchor={menu}
          label={t("tree.chatGraphMenuLabel")}
          testId="chat-graph-card-menu"
          items={menuItems}
          onClose={() => setMenu(null)}
        />
      )}
    </div>
  );
}
