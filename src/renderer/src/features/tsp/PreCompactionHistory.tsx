// 压缩前的历史：设置里开着"显示压缩前历史"、并且当前文档里真的出现过压缩点时，在对话列最前面补出被压缩掉的
// 用户消息、AI 回复、压缩分隔点和分支摘要。节点一律用 `studio.history.*` 角色（绝不用 `omp.user`）：
// 会话树、对话线、回溯索引都按 `omp.user` 数轮次，历史区不能混进去。
import { useCallback, useMemo, useRef, useState } from "react";
import type { PreCompactionNode, TaskId } from "../../../../shared/ipc.ts";
import { findNode, liveSurfaces, nodeRole, type TspDocument } from "../../../../shared/tsp/document.ts";
import { replaceImagePlaceholders } from "../../../../shared/tsp/image-placeholders.ts";
import type { NodeDeps } from "../../../../shared/tsp/node-watch.ts";
import {
  sameUserMessages,
  USER_MESSAGE_NODES,
  userMessages,
  type UserMessage,
} from "../../../../shared/tsp/user-messages.ts";
import { Markdown } from "../../markdown/Markdown.tsx";
import { useT } from "../../i18n/use-t.ts";
import { useSettings } from "../../store/settings-store.ts";
import { useTaskValue } from "../../store/index.ts";
import { reportErrorNow } from "../../ui/errors.ts";
import { appendToDraft } from "../composer/draft-store.ts";
import { focusDraftEnd } from "../composer/insert-into-draft.ts";
import { restoredDraftFromSessionText } from "../composer/session-draft.ts";
import { forkFromNode } from "../conversation/fork-actions.ts";
import { formatCount } from "../composer/usage-format.ts";
import { Clamp, USER_BUBBLE_LINES } from "./Clamp.tsx";
import { copyText, loadImageHref, openHref } from "./actions.ts";
import { TspIcon } from "./icons.tsx";
import { useTspDerived } from "./tsp-store.ts";
import { usePreCompactionNodes } from "./pre-compaction-store.ts";
import "./pre-compaction.css";

const COMPACTION_ROLE = "omp.compaction";
/** `hasCompaction` 只读压缩点节点：流式文字不触发重算。 */
const COMPACTION_NODES: NodeDeps = { roles: [COMPACTION_ROLE] };
/** 文档里没有 TSP 用户消息时的稳定空数组（避免 useMemo 每次重新算）。 */
const NO_USERS: readonly UserMessage[] = [];

/** 文档里有没有压缩点：没有就不读会话文件（未压缩的会话零开销）。 */
function hasCompaction(doc: TspDocument): boolean {
  for (const surface of liveSurfaces(doc)) {
    if (findNode(surface, (node) => nodeRole(node) === COMPACTION_ROLE) !== null) return true;
  }
  return false;
}

const sameBoolean = (a: boolean, b: boolean): boolean => a === b;

/** 历史消息下方的操作按钮：主对话里的复制 / 编辑 / 分叉同样常显，键盘可操作。 */
function HistoryAction({
  icon,
  label,
  testId,
  disabled = false,
  onClick,
}: {
  icon: string;
  label: string;
  testId: string;
  disabled?: boolean;
  onClick: () => void;
}) {
  const run = () => {
    if (!disabled) onClick();
  };
  return (
    <span
      className="tsp-icon tsp-act tsp-history-action"
      data-role="studio.history.tool"
      data-testid={testId}
      role="button"
      tabIndex={0}
      aria-disabled={disabled ? true : undefined}
      title={label}
      aria-label={label}
      onClick={run}
      onKeyDown={(event) => {
        if (event.key !== "Enter" && event.key !== " ") return;
        event.preventDefault();
        run();
      }}
    >
      <TspIcon name={icon} />
    </span>
  );
}

/** 压缩点 / 分支摘要：一条中间带文字的细线；有摘要时默认收起，点标签展开。 */
function DividerHistoryNode({ node }: { node: PreCompactionNode }) {
  const t = useT();
  const [summaryOpen, setSummaryOpen] = useState(false);
  const id = `history:${node.entryId}`;
  const summary = node.text.trim();
  const label =
    node.kind === "compaction"
      ? node.tokensBefore === undefined
        ? t("tsp.preCompactionPointBare")
        : t("tsp.preCompactionPoint", { tokens: formatCount(node.tokensBefore) })
      : t("tsp.preCompactionBranchSummary");
  return (
    <>
      <div
        className="tsp-history-divider"
        data-role={node.kind === "compaction" ? "studio.history.compaction" : "studio.history.branchSummary"}
        data-id={id}
        data-anchor=""
        data-testid={node.kind === "compaction" ? "tsp-history-compaction" : "tsp-history-branch-summary"}
      >
        {summary === "" ? (
          <span className="tsp-history-divider-text">{label}</span>
        ) : (
          // 轻量折叠：摘要默认收起，点标签才展开（历史区不抢正文的视觉重量）。
          <button
            type="button"
            className="tsp-history-divider-text"
            aria-expanded={summaryOpen}
            onClick={() => setSummaryOpen((open) => !open)}
          >
            {label}
          </button>
        )}
      </div>
      {summaryOpen && summary !== "" && <pre className="tsp-history-summary">{summary}</pre>}
    </>
  );
}

/** 压缩前的用户消息：和主聊天气泡一样的正文、链接与右下角操作（复制 / 编辑 / 分叉）。 */
function UserHistoryNode({ taskId, node }: { taskId: TaskId; node: PreCompactionNode }) {
  const t = useT();
  const idle = useTaskValue(taskId, (task) => task?.status === "idle");
  const [forking, setForking] = useState(false);
  const id = `history:${node.entryId}`;
  const openFile = useCallback((href: string) => openHref(href, { taskId }), [taskId]);
  const loadImage = useCallback((href: string) => loadImageHref(href, { taskId }), [taskId]);
  const copy = () => {
    const text = replaceImagePlaceholders(node.text, (placeholder) => `#${placeholder.id}`).trim();
    if (text !== "") copyText(text);
  };
  const edit = () => {
    void restoredDraftFromSessionText(taskId, node.text).then(
      (restored) => {
        appendToDraft(taskId, [restored]);
        focusDraftEnd(taskId);
      },
      (error: unknown) => reportErrorNow(error),
    );
  };
  const canFork = idle && !forking;
  const fork = () => {
    if (!canFork) return;
    setForking(true);
    forkFromNode(taskId, node.entryId, "user", false)
      .catch((error: unknown) => reportErrorNow(error))
      .finally(() => setForking(false));
  };
  return (
    <div
      className="tsp-card nohead"
      data-role="studio.history.user"
      data-id={id}
      data-anchor=""
      data-testid="tsp-history-user"
    >
      <div className="tsp-card-body">
        {/* 超长输入和主聊天一样折到 12 行，历史区不抢正文高度。 */}
        <Clamp lines={USER_BUBBLE_LINES} className="tsp-user-clamp">
          <div className="tsp-md">
            <Markdown
              source={node.text}
              streaming={false}
              openFile={openFile}
              loadImage={loadImage}
              pathTaskId={taskId}
            />
          </div>
        </Clamp>
      </div>
      <div
        className="tsp-row"
        data-role="studio.history.user.tools"
        data-testid="tsp-history-user-tools"
      >
        <HistoryAction icon="copy" label={t("tsp.copyMessage")} testId="tsp-history-user-copy" onClick={copy} />
        <HistoryAction icon="pen" label={t("tsp.editMessage")} testId="tsp-history-user-edit" onClick={edit} />
        <HistoryAction
          icon="branch"
          label={t("tsp.forkHere")}
          testId="tsp-history-user-fork"
          disabled={!canFork}
          onClick={fork}
        />
      </div>
    </div>
  );
}

/** 压缩前的 AI 回复：同一套 Markdown（含文件链接 / 本地图片）和左下角操作（复制 Markdown / 复制纯文本 / 分叉）。 */
function AssistantHistoryNode({ taskId, node }: { taskId: TaskId; node: PreCompactionNode }) {
  const t = useT();
  const idle = useTaskValue(taskId, (task) => task?.status === "idle");
  const [forking, setForking] = useState(false);
  const answerRef = useRef<HTMLDivElement>(null);
  const id = `history:${node.entryId}`;
  const openFile = useCallback((href: string) => openHref(href, { taskId }), [taskId]);
  const loadImage = useCallback((href: string) => loadImageHref(href, { taskId }), [taskId]);
  const copyMarkdown = () => {
    if (node.text !== "") copyText(node.text);
  };
  const copyPlain = () => {
    const element = answerRef.current;
    if (element === null) return;
    // 和主对话的"复制纯文本"同口径：画成图的代码块 / 代码块头在这些属性下换回源码或不进 innerText。
    element.dataset["copying"] = "";
    let text: string;
    try {
      text = element.innerText.trim();
    } finally {
      delete element.dataset["copying"];
    }
    if (text !== "") copyText(text);
  };
  const canFork = idle && !forking;
  const fork = () => {
    if (!canFork) return;
    setForking(true);
    forkFromNode(taskId, node.entryId, "assistant", true)
      .catch((error: unknown) => reportErrorNow(error))
      .finally(() => setForking(false));
  };
  return (
    <div
      className="tsp-md tsp-history-answer"
      data-role="studio.history.assistant"
      data-id={id}
      data-anchor=""
      data-testid="tsp-history-assistant"
    >
      <div ref={answerRef} className="tsp-history-answer-body">
        <Markdown
          source={node.text}
          streaming={false}
          openFile={openFile}
          loadImage={loadImage}
          pathTaskId={taskId}
        />
      </div>
      <div
        className="tsp-row"
        data-role="studio.history.assistant.tools"
        data-testid="tsp-history-assistant-tools"
      >
        <HistoryAction
          icon="copy"
          label={t("tsp.copyMarkdown")}
          testId="tsp-history-assistant-copy-markdown"
          onClick={copyMarkdown}
        />
        <HistoryAction
          icon="doc"
          label={t("tsp.copyPlainText")}
          testId="tsp-history-assistant-copy-plain"
          onClick={copyPlain}
        />
        <HistoryAction
          icon="branch"
          label={t("tsp.forkAfterAnswer")}
          testId="tsp-history-assistant-fork"
          disabled={!canFork}
          onClick={fork}
        />
      </div>
    </div>
  );
}

/** 一条历史节点：用户消息复刻主聊天气泡，AI 回复走同一套 Markdown，压缩点 / 分支摘要是一条轻量分隔。 */
function HistoryNode({ taskId, node }: { taskId: TaskId; node: PreCompactionNode }) {
  if (node.kind === "compaction" || node.kind === "branch_summary") {
    return <DividerHistoryNode node={node} />;
  }
  if (node.kind === "user") return <UserHistoryNode taskId={taskId} node={node} />;
  return <AssistantHistoryNode taskId={taskId} node={node} />;
}

export function PreCompactionHistory({ taskId, refreshKey }: { taskId: TaskId; refreshKey: string }) {
  const t = useT();
  const settings = useSettings();
  const enabled = settings?.showPreCompactionHistory ?? true;
  const compacted = useTspDerived(taskId, hasCompaction, sameBoolean, COMPACTION_NODES) ?? false;
  const nodes = usePreCompactionNodes(taskId, enabled && compacted, refreshKey);
  // 压缩点之后保留的那段用户消息（firstKeptEntryId 起）在主对话里本来就有卡片：
  // 历史区只补"被压掉"的部分，同文本的用户消息去重，避免同一句话出现两次。
  const liveUsers = useTspDerived(taskId, userMessages, sameUserMessages, USER_MESSAGE_NODES) ?? NO_USERS;
  const visible = useMemo(() => {
    if (liveUsers.length === 0) return nodes;
    const live = new Set(liveUsers.map((message) => message.text.trim()));
    return nodes.filter((node) => node.kind !== "user" || !live.has(node.text.trim()));
  }, [liveUsers, nodes]);
  if (!enabled || !compacted || visible.length === 0) return null;
  return (
    <>
      <p className="tsp-history-banner" data-role="studio.history.banner" data-testid="tsp-history-banner">
        {t("tsp.preCompactionBanner")}
      </p>
      {visible.map((node) => (
        <HistoryNode key={node.entryId} taskId={taskId} node={node} />
      ))}
    </>
  );
}
