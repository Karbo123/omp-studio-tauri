// 子代理记录里的过程（agents 面板 / workflow 会话页签）：和 main session 共用同一套 TSP 过程样式
// （tsp.css 的工具卡 .tsp-tool、思考段 .tsp-section、FoldRail、Clamp、工具组组头 ToolRunHead）。
// 数据来自原始 omp 消息（AgentMessage / workflow history），不是 TSP 节点：这里把 args / result 解析成与主会话
// 相同外观的卡片。Read / Glob = 文件胶囊，Grep = 按文件分组的命中，Bash = 命令 + ANSI 输出 + 底部状态，
// Diff / 行号输出 / 纯文本 = 主会话的 diff / code / ansi 样式；连续工具调用按设置合成一组。
import {
  Fragment,
  memo,
  useMemo,
  useState,
  type CSSProperties,
  type KeyboardEvent,
  type ReactNode,
} from "react";
import type { TFunction } from "../../../../shared/i18n/index.ts";
import type { TaskId } from "../../../../shared/ipc.ts";
import type { RunTool, ToolRun } from "../../../../shared/tsp/tool-runs.ts";
import { useSettings } from "../../store/index.ts";
import { useT } from "../../i18n/use-t.ts";
import { CopyGlyph, useCopy } from "../../ui/CopyGlyph.tsx";
import { CHECK_GLYPH } from "../../ui/morph-glyphs.ts";
import { RunGlyph } from "../../ui/RunGlyph.tsx";
import { FileLink } from "../file-preview/index.ts";
import { Markdown } from "../../markdown/index.ts";
import { parseAnsi, type AnsiRun } from "../tsp/ansi.ts";
import { Clamp } from "../tsp/Clamp.tsx";
import { FoldRail } from "../tsp/FoldRail.tsx";
import { formatElapsed } from "../tsp/fmt.ts";
import { toolIconName } from "../tsp/icon-names.ts";
import { TspIcon } from "../tsp/icons.tsx";
import { labels } from "../tsp/labels.ts";
import { ToolRunHead } from "../tsp/ToolRun.tsx";
import { FileChip } from "./FileChip.tsx";
import type { Step, ToolStep } from "./model.ts";
import { summarizeTodos } from "./todo-model.ts";
import { asRecord, resultDetails, toolTarget, toolVerb } from "./tool-info.ts";
import {
  askViews,
  bashStatus,
  bodyLineCount,
  buildBody,
  buildInfo,
  filePaths,
  globPaths,
  headerTarget,
  toolDisplayName,
  todoPhases,
  type DiffRow,
  type GrepFile,
  type ToolBody,
  type ToolInfo,
} from "./tool-view.ts";
import { AskAnswers, TodoView, askTarget } from "./ToolViews.tsx";
import "./conversation.css";

const PREVIEW_LINES = 12;
const GREP_LINES = 8;
const BASH_TAIL_LINES = 10;
const MANY = 200;
const KEEP = 100;

interface RunChildInfo {
  first: boolean;
  last: boolean;
  group: string;
  collapse(): void;
}

function onActivate(run: () => void) {
  return (event: KeyboardEvent): void => {
    if (event.key !== "Enter" && event.key !== " ") return;
    event.preventDefault();
    run();
  };
}

function toolLabel(step: ToolStep, t: TFunction): string {
  if (step.intent) return step.intent;
  const target = toolTarget(step.args) ?? "";
  switch (toolVerb(step.name)) {
    case "read":
      return t("tool.verb.read", { target });
    case "edit":
      return t("tool.verb.edit", { target });
    case "write":
      return t("tool.verb.write", { target });
    case "bash":
      return t("tool.verb.bash", { target });
    case "search":
      return t("tool.verb.search", { target });
    default:
      return t("tool.verb.other", { tool: step.name });
  }
}

function toolDuration(step: ToolStep): number | null {
  const details = asRecord(resultDetails(step.result));
  if (!details) return null;
  for (const key of ["wallTimeMs", "wallMs", "durationMs", "elapsedMs"]) {
    const value = details[key];
    if (typeof value === "number" && Number.isFinite(value) && value >= 0) return value;
  }
  return null;
}

function InfoSegment({ info }: { info: ToolInfo }) {
  const t = useT();
  switch (info.kind) {
    case "search":
      return (
        <>
          {t("tool.info.matches", { count: info.matches })} · {t("tool.info.files", { count: info.files })}
        </>
      );
    case "diff":
      return (
        <>
          <span className="add">+{info.added}</span> <span className="del">−{info.removed}</span>
        </>
      );
    case "task":
      return (
        <>
          {info.agents !== null && t("tool.info.agents", { count: info.agents })}
          {info.background && <span className="tsp-badge">{t("tool.info.background")}</span>}
        </>
      );
  }
}

function ansiStyle(run: AnsiRun): CSSProperties | undefined {
  let fg = run.fg;
  let bg = run.bg;
  if (run.inverse) [fg, bg] = [bg ?? "var(--bg-app)", fg ?? "var(--text)"];
  if (!fg && !bg) return undefined;
  return { color: fg, backgroundColor: bg };
}

function AnsiOutput({ lines }: { lines: readonly AnsiRun[][] }) {
  return (
    <div className="tsp-ansi">
      {lines.length === 0 ? (
        <div className="tsp-ansi-line">{"\u200b"}</div>
      ) : (
        lines.map((runs, index) => (
          <div key={index} className="tsp-ansi-line">
            {runs.length === 0
              ? "\u200b"
              : runs.map((run, runIndex) => {
                  const className = [
                    run.bold && "b",
                    run.dim && "d",
                    run.italic && "i",
                    run.underline && "u",
                    run.strike && "s",
                  ]
                    .filter((c): c is string => typeof c === "string")
                    .join(" ");
                  return (
                    <span key={runIndex} className={className || undefined} style={ansiStyle(run)}>
                      {run.text}
                    </span>
                  );
                })}
          </div>
        ))
      )}
    </div>
  );
}

/** 行号列宽：按最大行号的位数，卡片内所有行对齐（主会话 .tsp-gut 用 --tsp-gw）。 */
function gutter(width: number): CSSProperties {
  return { "--tsp-gw": `${Math.max(2, String(width).length)}ch` } as CSSProperties;
}

function DiffLines({ rows, t }: { rows: readonly DiffRow[]; t: TFunction }) {
  const max = rows.reduce(
    (value, row) => (row.kind === "gap" ? value : Math.max(value, row.oldNo ?? 0, row.newNo ?? 0)),
    0,
  );
  return (
    <div className="tsp-diff" style={{ "--tsp-dgw": `${Math.max(3, String(max).length)}ch` } as CSSProperties}>
      <div className="tsp-diff-body">
        {rows.map((row, index) =>
          row.kind === "gap" ? (
            <div key={index} className="tsp-dsep">
              ⋯ {t("tool.output.unchanged", { count: row.count })}
            </div>
          ) : (
            <div key={index} className="tsp-dl" data-kind={row.kind}>
              <span className="tsp-dg">{row.oldNo ?? ""}</span>
              <span className="tsp-dg">{row.newNo ?? ""}</span>
              <span className="tsp-dm">{row.kind === "add" ? "+" : row.kind === "del" ? "-" : ""}</span>
              <span className="tsp-dt">{row.text}</span>
            </div>
          ),
        )}
      </div>
    </div>
  );
}

/** 行号输出 / 主会话 .tsp-code 的折叠代码块样式（卡片里自动去底和圆角）。 */
function NumberedLines({ rows }: { rows: readonly { no: number; text: string }[] }) {
  const max = rows.reduce((value, row) => Math.max(value, row.no), 0);
  return (
    <div className="tsp-code wrap" style={gutter(max)}>
      <div className="tsp-code-body">
        <div className="tsp-code-lines">
          {rows.map((row, index) => (
            <div key={index} className="tsp-ln">
              <span className="tsp-gut">{row.no}</span>
              <span className="tsp-lt">{row.text}</span>
            </div>
          ))}
        </div>
      </div>
    </div>
  );
}

function PlainLines({ lines }: { lines: readonly string[] }) {
  return (
    <div className="tsp-code wrap">
      <div className="tsp-code-body">
        <div className="tsp-code-lines">
          {lines.map((line, index) => (
            <div key={index} className="tsp-ln">
              <span className="tsp-lt">{line}</span>
            </div>
          ))}
        </div>
      </div>
    </div>
  );
}

/** Grep：每个文件一个小胶囊（带命中数）+ 下面带行号的命中行（和 main 的代码块同一套 .tsp-code 样式）。 */
function GrepFiles({ files, taskId }: { files: readonly GrepFile[]; taskId: TaskId }) {
  return (
    <>
      {files.map((file, index) => {
        const max = file.rows.reduce((value, row) => Math.max(value, row.no), 0);
        return (
          <Fragment key={`${file.path}:${index}`}>
            <div className="file-chips">
              <FileChip taskId={taskId} path={file.path}>
                <span className="file-chip-count">{file.matches}</span>
              </FileChip>
            </div>
            <div className="tsp-code wrap" style={gutter(max)}>
              <div className="tsp-code-body">
                <div className="tsp-code-lines">
                  {file.rows.map((row) => (
                    <div key={row.no} className="tsp-ln" data-mark={row.match ? "info" : undefined}>
                      <span className="tsp-gut">{row.no}</span>
                      <span className="tsp-lt">{row.text}</span>
                    </div>
                  ))}
                </div>
              </div>
            </div>
          </Fragment>
        );
      })}
    </>
  );
}

/** 通用正文：diff / 行号输出 / 纯文本（bash 和 grep 有自己的块，不走这里）。 */
function BodyView({ body, t }: { body: ToolBody; t: TFunction }) {
  switch (body.kind) {
    case "diff":
      return <DiffLines rows={body.rows} t={t} />;
    case "numbered":
      return <NumberedLines rows={body.rows} />;
    case "plain":
    case "bash":
      return <PlainLines lines={body.lines} />;
    case "grep":
      return null;
  }
}

/** 复制到剪贴板的纯文本：bash = 命令 + 输出；diff 带 +/− 号；其余按行。 */
function bodyText(body: ToolBody): string {
  switch (body.kind) {
    case "bash":
      return [...(body.command !== null ? [`$ ${body.command}`] : []), ...body.lines].join("\n");
    case "diff":
      return body.rows
        .flatMap((row) =>
          row.kind === "gap" ? [] : [`${row.kind === "add" ? "+" : row.kind === "del" ? "-" : " "}${row.text}`],
        )
        .join("\n");
    case "grep":
      return body.files.flatMap((file) => file.rows.map((row) => `${file.path}:${row.no}: ${row.text}`)).join("\n");
    case "numbered":
      return body.rows.map((row) => `${row.no}: ${row.text}`).join("\n");
    case "plain":
      return body.lines.join("\n");
  }
}

function CopyButton({ text }: { text: string }) {
  const t = useT();
  const { copied, copy } = useCopy();
  return (
    <button
      type="button"
      className="tsp-tool-act"
      title={copied ? t("common.copied") : t("common.copy")}
      aria-label={t("common.copy")}
      onClick={(event) => {
        event.stopPropagation();
        copy(text);
      }}
    >
      <CopyGlyph copied={copied} size={12} />
    </button>
  );
}

/** Bash 卡片：命令用主会话 .tsp-shell，输出走 ANSI 配色，底部状态脚和运行状态同 main。 */
function BashToolBody({
  command,
  lines,
  exitCode,
  elapsedMs,
  status,
  collapsed,
  taskId: _taskId,
  onExpand,
  t,
}: {
  command: string | null;
  lines: readonly string[];
  exitCode: number | null;
  elapsedMs: number | null;
  status: ToolStep["status"];
  collapsed: boolean;
  taskId: TaskId;
  onExpand(): void;
  t: TFunction;
}) {
  const output = useMemo(() => lines.join("\n"), [lines]);
  const ansiLines = useMemo(() => parseAnsi(output), [output]);
  const failed = status === "error" || (exitCode !== null && exitCode !== 0);
  const running = status === "running";
  const stateLabel = running
    ? t("tool.bash.running")
    : failed
      ? exitCode !== null
        ? t("tool.bash.exit", { code: exitCode })
        : t("tool.failed")
      : t("tool.bash.done");
  const commandLines = command?.replace(/\r\n?/g, "\n").split("\n") ?? [];
  return (
    <div className="tsp-col">
        {commandLines.length > 0 && (
          <div className="tsp-shell">
            <div className="tsp-shell-body">
              {commandLines.map((line, index) => (
                <div key={index} className="tsp-sh-ln">
                  <span className="tsp-sh-gut" data-mark={index === 0 ? "selected" : undefined} aria-hidden="true">
                    {index === 0 ? "›" : " "}
                  </span>
                  <span className="tsp-sh-text">
                    <span className="tsp-sh-seg">{line}</span>
                  </span>
                </div>
              ))}
            </div>
          </div>
        )}
        {ansiLines.length > 0 && (
          <Clamp
            lines={collapsed ? BASH_TAIL_LINES : null}
            tail
            lineCount={ansiLines.length}
            onExpand={collapsed ? onExpand : undefined}
          >
            {(shown) => (
              <AnsiOutput
                lines={shown === null ? ansiLines : ansiLines.slice(Math.max(0, ansiLines.length - shown))}
              />
            )}
          </Clamp>
        )}
        {lines.length === 0 && !running && (
          <div className="tsp-ansi">
            <div className="tsp-ansi-line">
              <span className="tsp-text-time">{t("tool.output.empty")}</span>
            </div>
          </div>
        )}
        <div className="tsp-row tsp-gap-sm" data-role="omp.run.foot">
          <span
            className="tsp-text"
            data-role="omp.run.state"
            data-tone={failed ? "error" : running ? "pending" : "success"}
          >
            {stateLabel}
          </span>
          {elapsedMs !== null && <span className="tsp-tool-time">{formatElapsed(elapsedMs)}</span>}
        </div>
    </div>
  );
}

const ToolRow = memo(function ToolRow({
  step,
  taskId,
  runChild,
  headsOnly,
}: {
  step: ToolStep;
  taskId: TaskId;
  runChild?: RunChildInfo;
  headsOnly: boolean;
}) {
  const t = useT();
  const failed = step.status === "error";
  const running = step.status === "running";
  const verb = toolVerb(step.name);
  const body = useMemo(
    () => buildBody(step.name, step.args, step.result, step.output),
    [step.name, step.args, step.result, step.output],
  );
  const paths = useMemo(() => filePaths(step.name, step.args), [step.name, step.args]);
  const found = useMemo(() => globPaths(step.name, step.output), [step.name, step.output]);
  const todos = step.name.includes("todo") ? todoPhases(step.result) : null;
  const asks = step.name === "ask" ? askViews(step.args, step.result) : [];
  const info = buildInfo(step.name, step.args, body);
  const total = bodyLineCount(body);
  const target = headerTarget(step.name, step.args);

  const bash = body.kind === "bash" && verb === "bash";
  const fileList = verb === "read" || step.name === "glob" || step.name === "find";
  const chipPaths = found.length > 0 ? found : verb === "read" || paths.length > 1 ? paths : [];
  const single = found.length === 0 && verb !== "read" && paths.length === 1 ? (paths[0] ?? null) : null;
  const range = (() => {
    const first = paths[0];
    return first !== undefined && target !== null && target.startsWith(first) ? target.slice(first.length) : "";
  })();

  let arg: ReactNode = null;
  if (todos !== null) {
    const { done, total: all } = summarizeTodos(todos);
    arg = `${done}/${all}`;
  } else if (asks.length > 0) {
    arg = askTarget(t, asks);
  } else if (single !== null) {
    arg = (
      <>
        <FileLink taskId={taskId} path={single} />
        {range !== "" && <span className="tsp-tool-note">{range}</span>}
      </>
    );
  } else if (verb === "read" && paths.length > 0) {
    if (paths.length === 1) {
      arg = (
        <>
          <FileLink taskId={taskId} path={paths[0]!} />
          {range !== "" && <span className="tsp-tool-note">{range}</span>}
        </>
      );
    } else {
      arg = t("tool.info.readFiles", { count: paths.length });
    }
  } else if (paths.length > 1) {
    arg = t("tool.info.readFiles", { count: paths.length });
  } else if (info?.kind === "task") {
    arg = <InfoSegment info={info} />;
  } else if (bash) {
    arg = body.kind === "bash" ? (body.command?.split("\n")[0] ?? null) : target;
  } else if (step.name !== "wait") {
    arg = target;
  }

  const meta: ReactNode =
    found.length > 0 ? (
      t("tool.info.files", { count: found.length })
    ) : info !== null && info.kind === "task" ? null : info !== null ? (
      <InfoSegment info={info} />
    ) : null;

  const successBody = todos !== null || asks.length > 0 || bash || total > 0 || chipPaths.length > 0;
  const collapsible = successBody && !fileList && todos === null && asks.length === 0;
  const [collapsed, setCollapsed] = useState(collapsible);
  const toggle = () => {
    if (collapsible) setCollapsed((value) => !value);
  };
  const expand = () => setCollapsed(false);

  const status = bashStatus(step.result);
  const elapsed = bash ? status.wallMs : toolDuration(step);
  const exit = status.exitCode;
  const bashFailed = failed || (exit !== null && exit !== 0);

  let content: ReactNode = null;
  if (todos !== null) {
    content = <TodoView phases={todos} />;
  } else if (asks.length > 0) {
    content = <AskAnswers step={step} />;
  } else if (bash) {
    content = (
      <BashToolBody
        command={body.kind === "bash" ? body.command : null}
        lines={body.kind === "bash" ? body.lines : []}
        exitCode={exit}
        elapsedMs={status.wallMs}
        status={step.status}
        collapsed={collapsed}
        taskId={taskId}
        onExpand={expand}
        t={t}
      />
    );
  } else {
    // Glob / find 的文件已经画成胶囊，不再把同样的路径列表当纯文本重复一遍（和 main 的 Glob 卡一样）。
    const showBody = total > 0 && (verb !== "read" || failed) && !(found.length > 0 && !failed);
    content = (
      <>
        {chipPaths.length > 0 && (
          <div className="file-chips">
            {chipPaths.map((path) => (
              <FileChip key={path} taskId={taskId} path={path} />
            ))}
          </div>
        )}
        {showBody &&
          (body.kind === "grep" ? (
            <div className="step-grep-main">
              <GrepFiles files={body.files} taskId={taskId} />
            </div>
          ) : (
            <BodyView body={body} t={t} />
          ))}
      </>
    );
  }

  const bodyNode = (
    <div className="tsp-tool-body">
      {collapsible && !collapsed && (
        <FoldRail label={labels.collapse} onCollapse={() => setCollapsed(true)} />
      )}
      {content}
    </div>
  );

  // 和 main session 的 toolHeadsOnly 一致：可折叠卡收起时不画预览正文，只留头部；
  // 点头部展开后照常显示完整正文。Read / Glob 等 inline 卡不可折叠，和 main 一样仍显示文件胶囊。
  const headsOnlyCollapsed = headsOnly && collapsible && collapsed;
  const renderedBody = headsOnlyCollapsed
    ? null
    : collapsible && collapsed && !bash ? (
        <Clamp
          className="tsp-tool-clamp"
          lines={body.kind === "grep" ? GREP_LINES : PREVIEW_LINES}
          onExpand={expand}
        >
          {bodyNode}
        </Clamp>
      ) : content !== null ? (
        bodyNode
      ) : null;

  const classes = [
    fileList && todos === null && asks.length === 0 ? "inline" : "card",
    collapsible && "collapsible",
    collapsible && collapsed && "collapsed",
    collapsible && collapsed && headsOnly && "nopreview",
    step.status === "running" && "st-running",
    failed && "st-error",
    step.status === "done" && "st-done",
    runChild !== undefined && "tsp-run-child",
  ]
    .filter((c): c is string => typeof c === "string")
    .join(" ");

  const argClass = [
    "tsp-tool-target",
    info?.kind === "task" || todos !== null || asks.length > 0 ? "text" : "",
    bash ? "command" : "",
  ]
    .filter(Boolean)
    .join(" ");

  return (
    <div
      className={`tsp-tool ${classes}`}
      data-anchor=""
      data-status={step.status}
      data-tool={step.name}
      data-name={step.name}
      data-run-first={runChild?.first ? "" : undefined}
      data-run-last={runChild?.last ? "" : undefined}
    >
      <i className="tsp-tool-bar" />
      {runChild !== undefined && (
        <FoldRail
          className="tsp-run-rail"
          group={runChild.group}
          label={labels.collapse}
          onCollapse={runChild.collapse}
        />
      )}
      <div
        className="tsp-tool-head"
        role={collapsible ? "button" : undefined}
        tabIndex={collapsible ? 0 : undefined}
        aria-expanded={collapsible ? !collapsed : undefined}
        title={toolLabel(step, t)}
        onClick={collapsible ? toggle : undefined}
        onKeyDown={collapsible ? onActivate(toggle) : undefined}
      >
        <span className="tsp-tool-ic">
          <TspIcon name={toolIconName(step.name)} />
        </span>
        <span className="tsp-tool-line">
          <span className="tsp-tool-title">{toolDisplayName(step.name)}</span>
          {arg !== null && arg !== "" && <span className={argClass}>{arg}</span>}
          {meta !== null && meta !== "" && <span className="tsp-tool-meta">{meta}</span>}
          <span className="tsp-tool-sp" />
          {failed && <span className="tsp-tool-note">{t("tool.failed")}</span>}
        </span>
        {elapsed !== null && (
          <span className={elapsed < 1000 && !running ? "tsp-tool-time fast" : "tsp-tool-time"}>
            {formatElapsed(elapsed)}
          </span>
        )}
        <span className="tsp-tool-st">
          {running ? (
            <RunGlyph running result={CHECK_GLYPH} size={14} />
          ) : failed || bashFailed ? (
            <TspIcon name="x-circle" />
          ) : (
            <span className="tsp-check">
              <TspIcon name="check" />
            </span>
          )}
        </span>
        <span className="tsp-tool-acts">
          {total > 0 && <CopyButton text={bodyText(body)} />}
        </span>
      </div>
      {renderedBody}
    </div>
  );
});

/** 思考：和 main session 的 omp.thinking 段同一套 .tsp-section 样式（sparkle 图标、斜体 Thinking、左侧折叠轨）。 */
function ThinkingRow({
  text,
  taskId,
  runChild,
}: {
  text: string;
  taskId: TaskId;
  runChild?: RunChildInfo;
}) {
  const t = useT();
  const [open, setOpen] = useState(false);
  const toggle = () => setOpen((value) => !value);
  return (
    <div
      className={`tsp-section collapsible${runChild !== undefined ? " tsp-col tsp-run-col" : ""}`}
      data-anchor=""
      data-kind="thinking"
      data-role="omp.thinking"
      data-run-first={runChild?.first ? "" : undefined}
      data-run-last={runChild?.last ? "" : undefined}
      data-testid="transcript-thinking"
    >
      {runChild !== undefined && (
        <FoldRail
          className="tsp-run-rail"
          group={runChild.group}
          label={labels.collapse}
          onCollapse={runChild.collapse}
        />
      )}
      <div
        className="tsp-section-head"
        role="button"
        tabIndex={0}
        aria-expanded={open}
        onClick={toggle}
        onKeyDown={onActivate(toggle)}
      >
        <span className="tsp-section-ic" aria-hidden="true">
          <TspIcon name="thinking" />
        </span>
        <div className="tsp-head">
          <span>{t("process.thoughtShort")}</span>
        </div>
      </div>
      {open && (
        <div className="tsp-section-body">
          <FoldRail label={labels.collapse} onCollapse={() => setOpen(false)} />
          <div className="tsp-md">
            <Markdown source={text.trim()} streaming={false} pathTaskId={taskId} />
          </div>
        </div>
      )}
    </div>
  );
}

/** 叙述：全文 Markdown（omp 的助手文字从不折叠）。 */
function NarrationRow({ text, taskId }: { text: string; taskId: TaskId }) {
  return (
    <div className="step-text step-say" data-anchor="" data-kind="narration">
      <div className="tsp-md">
        <Markdown source={text} streaming={false} pathTaskId={taskId} />
      </div>
    </div>
  );
}

type ProcessEntry =
  | { kind: "step"; step: Step }
  | { kind: "run"; key: string; members: (ToolStep | { kind: "thinking"; key: string; text: string })[]; tools: ToolStep[] };

function buildEntries(steps: readonly Step[], grouping: boolean): ProcessEntry[] {
  const out: ProcessEntry[] = [];
  let pending: (ToolStep | { kind: "thinking"; key: string; text: string })[] = [];
  const flush = () => {
    const tools = pending.filter((item): item is ToolStep => item.kind === "tool");
    if (grouping && tools.length >= 2) {
      out.push({ kind: "run", key: `run:${pending[0]?.key ?? ""}`, members: pending, tools });
    } else {
      for (const step of pending) out.push({ kind: "step", step });
    }
    pending = [];
  };
  for (const step of steps) {
    // main session 里 wait / ask 卡会打断工具组，自己也不进组（shared/tsp/tool-runs.ts STANDALONE_TOOLS）。
    const standalone = step.kind === "tool" && (step.name === "wait" || step.name === "ask");
    if (step.kind === "narration" || standalone) {
      flush();
      out.push({ kind: "step", step });
    } else {
      pending.push(step);
    }
  }
  flush();
  return out;
}

function runTool(step: ToolStep): RunTool {
  const target = headerTarget(step.name, step.args) ?? toolTarget(step.args) ?? "";
  return {
    id: step.key,
    key: step.key,
    status: step.status,
    name: step.name,
    title: toolDisplayName(step.name),
    target,
    took: toolDuration(step) ?? (toolVerb(step.name) === "bash" ? bashStatus(step.result).wallMs : null),
  };
}

function ToolRunGroup({
  entry,
  taskId,
  headsOnly,
}: {
  entry: Extract<ProcessEntry, { kind: "run" }>;
  taskId: TaskId;
  headsOnly: boolean;
}) {
  const live = entry.tools.some((tool) => tool.status === "running");
  const [manual, setManual] = useState<boolean | null>(null);
  const open = manual ?? live;
  const run: ToolRun = useMemo(
    () => ({
      members: entry.members.map((member) => member.key),
      tools: entry.tools.map(runTool),
      last: false,
    }),
    [entry],
  );
  const collapse = () => setManual(false);
  return (
    <>
      <ToolRunHead run={run} open={open} onToggle={() => setManual(!open)} />
      {open &&
        entry.members.map((member, index) => {
          const runChild: RunChildInfo = {
            first: index === 0,
            last: index === entry.members.length - 1,
            group: entry.key,
            collapse,
          };
          return member.kind === "tool" ? (
            <ToolRow key={member.key} step={member} taskId={taskId} runChild={runChild} headsOnly={headsOnly} />
          ) : (
            <ThinkingRow key={member.key} text={member.text} taskId={taskId} runChild={runChild} />
          );
        })}
    </>
  );
}

export function ProcessDetails({
  steps,
  taskId,
  header,
}: {
  steps: readonly Step[];
  taskId: TaskId;
  header?: ReactNode;
}) {
  const t = useT();
  const settings = useSettings();
  const grouping = settings?.groupToolCalls ?? true;
  const headsOnly = settings?.toolHeadsOnly ?? false;
  const trimmed = steps.length > MANY ? steps.slice(-KEEP) : steps;
  const entries = useMemo(() => buildEntries(trimmed, grouping), [trimmed, grouping]);
  return (
    <div className="details">
      {header}
      {steps.length > trimmed.length && (
        <p className="details-earlier">{t("process.earlier", { n: steps.length - trimmed.length })}</p>
      )}
      {entries.map((entry) =>
        entry.kind === "run" ? (
          <ToolRunGroup key={entry.key} entry={entry} taskId={taskId} headsOnly={headsOnly} />
        ) : entry.step.kind === "tool" ? (
          <ToolRow key={entry.step.key} step={entry.step} taskId={taskId} headsOnly={headsOnly} />
        ) : entry.step.text.trim() === "" ? null : entry.step.kind === "thinking" ? (
          <ThinkingRow key={entry.step.key} text={entry.step.text} taskId={taskId} />
        ) : (
          <NarrationRow key={entry.step.key} text={entry.step.text} taskId={taskId} />
        ),
      )}
    </div>
  );
}
