// 主聊天风格的对话流：用户气泡 + 过程步骤 + Markdown 结论。agents 面板的对话记录和
// workflow 面板的会话页签共用这一份渲染，不再各画各的 ad-hoc 列表。
// 自己不拥有滚动容器：贴到最近的 overflow 滚动祖先（agents 的详情区 / workflow 的会话区），
// 运行中的记录用 useStickToBottom 自动跟到底，用户上滚就松手。
import { useId, useLayoutEffect, useMemo, useRef, useState, type RefObject } from "react";
import type { TaskId } from "../../../../shared/ipc.ts";
import { Markdown } from "../../markdown/index.ts";
import type { Turn, TurnUser } from "./model.ts";
import { Clamp, USER_BUBBLE_LINES } from "../tsp/Clamp.tsx";
import { ProcessDetails } from "./ProcessDetails.tsx";
import { useStickToBottom } from "./use-stick-to-bottom.ts";
import "../tsp/tsp.css";
import "./conversation.css";

export interface TranscriptProps {
  taskId: TaskId;
  turns: readonly Turn[];
  /** 子代理还在跑：跟到底；结束后保留用户自己的阅读位置。 */
  live: boolean;
}

/** 最近的纵向滚动祖先；Transcript 只借用它，不再套一层滚动条。 */
function nearestScroller(from: HTMLElement | null): HTMLElement | null {
  for (let node = from?.parentElement ?? null; node !== null; node = node.parentElement) {
    const { overflowY } = getComputedStyle(node);
    if (overflowY === "auto" || overflowY === "scroll") return node;
  }
  return null;
}

function StickyFollower({
  taskId,
  scroller,
  content,
}: {
  taskId: TaskId;
  scroller: HTMLElement;
  content: RefObject<HTMLDivElement | null>;
}) {
  const scrollerRef = useMemo<RefObject<HTMLElement | null>>(() => ({ current: scroller }), [scroller]);
  useStickToBottom(taskId, scrollerRef, content);
  return null;
}

function UserTurn({ taskId, user }: { taskId: TaskId; user: TurnUser }) {
  return (
    <div className="tsp-card nohead" data-role="omp.user" data-testid="transcript-user">
      <div className="tsp-card-body">
        {/* 超长输入和主聊天一样折到 12 行（Clamp 自己带"N more lines"按钮）。 */}
        <Clamp lines={USER_BUBBLE_LINES} className="tsp-user-clamp">
          {user.kind === "bash" ? (
            <div className="transcript-bash">
              <div className="transcript-bash-cmd">{user.text}</div>
              {user.output !== undefined && user.output !== "" && (
                <pre className="transcript-bash-out">{user.output}</pre>
              )}
            </div>
          ) : (
            <div className="tsp-md">
              <Markdown source={user.text} streaming={false} pathTaskId={taskId} />
            </div>
          )}
        </Clamp>
      </div>
    </div>
  );
}

export function Transcript({ taskId, turns, live }: TranscriptProps) {
  const content = useRef<HTMLDivElement>(null);
  const [scroller, setScroller] = useState<HTMLElement | null>(null);
  // useStickToBottom 按 id 记滚动位置；面板借用主聊天的 hook，但用独立 id，
  // 不覆盖主聊天 / 另一个面板同一任务的阅读位置。
  const instance = useId();
  const scrollId = `${taskId}:transcript:${instance}` as TaskId;

  useLayoutEffect(() => {
    setScroller(nearestScroller(content.current));
  }, []);

  return (
    <div className="tsp-view transcript" ref={content} data-testid="transcript">
      {live && scroller !== null && <StickyFollower taskId={scrollId} scroller={scroller} content={content} />}
      {turns.map((turn) => (
        <div key={turn.key} className="transcript-turn" data-anchor data-testid="transcript-turn">
          {turn.user !== null && <UserTurn taskId={taskId} user={turn.user} />}
          {turn.steps.length > 0 && (
            <div className="transcript-process">
              <ProcessDetails steps={turn.steps} taskId={taskId} />
            </div>
          )}
          {turn.answer !== null && turn.answer.trim() !== "" && (
            <div className="transcript-answer">
              <div className="tsp-md">
                <Markdown source={turn.answer} streaming={false} pathTaskId={taskId} />
              </div>
            </div>
          )}
        </div>
      ))}
    </div>
  );
}
