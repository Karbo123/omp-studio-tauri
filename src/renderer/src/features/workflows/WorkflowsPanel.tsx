// Dynamic workflow panel, right sidebar. Two tabs mirror the subagent panel:
// Graph is the declared agent logic graph (or the phase fallback); Sessions is
// an independent subagent picker above one full-height transcript, so agent
// count never eats the list.
import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent,
  type PointerEvent,
} from "react";
import type { TaskId } from "../../../../shared/ipc.ts";
import type {
  WorkflowAgentView,
  WorkflowRunView,
  WorkflowTriggerMode,
  WorkflowTriggerSettings,
} from "../../../../shared/workflows.ts";
import { useT } from "../../i18n/use-t.ts";
import { Bolt, Branch, Close, Play, Sliders, Tag, Target, TextLines, Users, WorkflowIcon } from "../../icons.tsx";
import { ModelIcon } from "../sidebar/icons.tsx";
import { useTaskValue } from "../../store/tasks-store.ts";
import {
  Button,
  IconButton,
  NumberField,
  Segmented,
  Switch,
  Tabs,
  TextField,
  tabPanelProps,
} from "../../ui/controls.tsx";
import { reportErrorNow } from "../../ui/errors.ts";
import type { ExitProps } from "../../ui/presence.ts";
import { Popover } from "../../ui/Popover.tsx";
import { Select } from "../../ui/Select.tsx";
import { formatCount, formatMoney } from "../composer/usage-format.ts";
import { Transcript } from "../conversation/Transcript.tsx";
import { pushToast } from "../dialogs/toast-store.ts";
import { setPreviewWidth, usePreviewWidth } from "../file-preview/preview-store.ts";
import { formatElapsed } from "../tsp/fmt.ts";
import { useAge } from "../tsp/use-clock.ts";
import {
  agentDotStatus,
  agentStatusKey,
  buildWorkflowTurns,
  runActive,
  runCounts,
  runDotStatus,
  runStatusKey,
  workflowThinkingKey,
} from "./workflows-model.ts";
import { closeWorkflowsPanel, selectWorkflowRun, useWorkflowWebConsole } from "./workflows-store.ts";
import type { WorkflowGraphDirection } from "../../../../shared/workflow-graph-layout.ts";
import { WorkflowGraph } from "./WorkflowGraph.tsx";
import { WorkflowLogicGraph } from "./WorkflowLogicGraph.tsx";
import "../file-preview/file-preview.css";
import "../agents/agents.css";
import "./workflows.css";

const minWidth = 280;
const maxShare = 0.7;
const keyboardStep = 16;
const EMPTY_RUNS: readonly WorkflowRunView[] = [];

type WorkflowsTab = "graph" | "sessions";

export function WorkflowsPanel({
  taskId,
  selected,
  exitProps,
}: {
  taskId: TaskId;
  selected: string | null;
  exitProps: ExitProps;
}) {
  const t = useT();
  const root = useRef<HTMLElement>(null);
  const drag = useRef<{ startX: number; startWidth: number } | null>(null);
  const width = usePreviewWidth();
  const runs = useTaskValue(taskId, (task) => task?.workflows ?? EMPTY_RUNS);
  const current = useMemo(() => {
    const selectedRun = runs.find((run) => run.runId === selected);
    if (selectedRun) return selectedRun;
    return (
      runs.find((run) => run.owned && runActive(run)) ??
      runs.find((run) => run.owned) ??
      runs[0] ??
      null
    );
  }, [runs, selected]);
  const webConsole = useWorkflowWebConsole(taskId, current?.updatedAt ?? null);
  const [tab, setTab] = useState<WorkflowsTab>("graph");
  const [directionOverride, setDirectionOverride] = useState<WorkflowGraphDirection | null>(null);
  const [autoDirection, setAutoDirection] = useState<WorkflowGraphDirection>("vertical");
  const direction = directionOverride ?? autoDirection;
  const tabBase = `workflows-${taskId}`;

  // 触发设置：第一次打开浮层时读一次，之后改动即时保存（文本输入防抖）。
  // 挂在面板上而不是浮层里：浮层卸载 / 重开不丢已经读到的值。
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [triggerSettings, setTriggerSettings] = useState<WorkflowTriggerSettings | null>(null);
  const [triggerLoadFailed, setTriggerLoadFailed] = useState(false);
  const [saveState, setSaveState] = useState<"idle" | "saving" | "saved">("idle");
  const savedTimer = useRef(0);
  const pendingPatch = useRef<Partial<WorkflowTriggerSettings> | null>(null);
  const saveTimer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);

  // 切任务：关掉浮层、丢掉上一个任务的设置，避免把 A 的触发词显示到 B 上。
  useEffect(() => {
    setSettingsOpen(false);
    setTriggerSettings(null);
    setTriggerLoadFailed(false);
  }, [taskId]);

  // 换任务或换 run 时回到自动选向；手动点过切换按钮后保持用户选的方向。
  useEffect(() => {
    setDirectionOverride(null);
    setAutoDirection("vertical");
  }, [taskId, current?.runId]);

  useEffect(() => {
    if (!settingsOpen || triggerSettings !== null) return;
    let cancelled = false;
    setTriggerLoadFailed(false);
    window.studio.getWorkflowSettings(taskId).then(
      (next) => {
        if (!cancelled) setTriggerSettings(next);
      },
      () => {
        if (!cancelled) setTriggerLoadFailed(true);
      },
    );
    return () => {
      cancelled = true;
    };
  }, [settingsOpen, triggerSettings, taskId]);

  const flushSettings = useCallback(() => {
    clearTimeout(saveTimer.current);
    saveTimer.current = undefined;
    const patch = pendingPatch.current;
    if (patch === null) return;
    pendingPatch.current = null;
    setSaveState("saving");
    window.studio.saveWorkflowSettings(taskId, patch).then(
      (next) => {
        // 保存期间又改了：等下一轮保存的结果，别把刚输入的值盖回去。
        if (pendingPatch.current === null) setTriggerSettings(next);
        // 轻量反馈：自动保存没有按钮可点，给一行"已保存"，1.6 秒后自己淡掉。
        setSaveState("saved");
        clearTimeout(savedTimer.current);
        savedTimer.current = window.setTimeout(() => setSaveState("idle"), 1600);
      },
      () => {
        setSaveState("idle");
        pushToast({ level: "error", message: t("workflows.triggerSaveFailed") });
        void window.studio.getWorkflowSettings(taskId).then(setTriggerSettings, () => {});
      },
    );
  }, [taskId, t]);

  const changeTriggerSettings = useCallback(
    (patch: Partial<WorkflowTriggerSettings>, debounce = false) => {
      setTriggerSettings((value) => (value === null ? value : { ...value, ...patch }));
      pendingPatch.current = { ...pendingPatch.current, ...patch };
      clearTimeout(saveTimer.current);
      if (debounce) saveTimer.current = setTimeout(flushSettings, 400);
      else flushSettings();
    },
    [flushSettings],
  );

  // 面板卸载 / 切任务时把还在防抖里的改动写掉，不丢设置。
  useEffect(() => {
    return () => {
      clearTimeout(saveTimer.current);
      clearTimeout(savedTimer.current);
      const patch = pendingPatch.current;
      if (patch !== null) void window.studio.saveWorkflowSettings(taskId, patch).catch(() => {});
    };
  }, [taskId]);

  const closeTriggerSettings = useCallback(() => {
    flushSettings();
    setSettingsOpen(false);
  }, [flushSettings]);

  useLayoutEffect(() => {
    root.current?.focus({ preventScroll: true });
  }, []);

  const onKeyDown = (event: KeyboardEvent<HTMLElement>) => {
    if (event.key !== "Escape") return;
    event.preventDefault();
    event.stopPropagation();
    closeWorkflowsPanel();
  };

  const clampWidth = (value: number) => {
    const parent = root.current?.parentElement;
    const max = parent ? parent.clientWidth * maxShare : value;
    return Math.max(minWidth, Math.min(max, value));
  };
  const onPointerDown = (event: PointerEvent<HTMLDivElement>) => {
    event.currentTarget.setPointerCapture(event.pointerId);
    drag.current = { startX: event.clientX, startWidth: root.current?.offsetWidth ?? minWidth };
  };
  const onPointerMove = (event: PointerEvent<HTMLDivElement>) => {
    if (drag.current) setPreviewWidth(clampWidth(drag.current.startWidth + drag.current.startX - event.clientX));
  };
  const onResizerKey = (event: KeyboardEvent<HTMLDivElement>) => {
    if (event.key !== "ArrowLeft" && event.key !== "ArrowRight") return;
    event.preventDefault();
    const now = root.current?.offsetWidth ?? minWidth;
    setPreviewWidth(clampWidth(now + (event.key === "ArrowLeft" ? keyboardStep : -keyboardStep)));
  };

  return (
    <section
      ref={root}
      className="file-preview workflows-panel"
      data-testid="workflows-panel"
      aria-label={t("workflows.panelLabel")}
      tabIndex={-1}
      style={width === null ? undefined : { flexBasis: width }}
      onKeyDown={onKeyDown}
      {...exitProps}
    >
      <div
        className="file-preview-resizer"
        role="separator"
        aria-orientation="vertical"
        aria-label={t("workflows.resize")}
        tabIndex={0}
        onPointerDown={onPointerDown}
        onPointerMove={onPointerMove}
        onPointerUp={() => {
          drag.current = null;
        }}
        onKeyDown={onResizerKey}
      />
      <header className="file-preview-head">
        <Tabs<WorkflowsTab>
          label={t("workflows.tabsLabel")}
          idBase={tabBase}
          testId="workflows-tabs"
          value={tab}
          tabs={[
            { id: "graph", label: t("workflows.tabGraph") },
            {
              id: "sessions",
              label: t("workflows.tabSessions"),
              count: current !== null && current.agents.length > 0 ? current.agents.length : undefined,
            },
          ]}
          onChange={setTab}
        />
        <span className="file-preview-spacer" />
        {tab === "graph" && current !== null && (
          <IconButton
            label={t(direction === "vertical" ? "workflows.graphHorizontal" : "workflows.graphVertical")}
            pressed={direction === "horizontal"}
            testId="workflows-graph-direction"
            onClick={() => setDirectionOverride(direction === "vertical" ? "horizontal" : "vertical")}
          >
            {direction === "horizontal" ? <WorkflowIcon size={14} /> : <Branch size={14} />}
          </IconButton>
        )}
        <span className="ui-popover-anchor workflows-trigger-anchor">
          <IconButton
            label={t("workflows.triggerSettings")}
            pressed={settingsOpen}
            expanded={settingsOpen}
            testId="workflows-trigger-settings"
            onClick={() => (settingsOpen ? closeTriggerSettings() : setSettingsOpen(true))}
          >
            <Sliders size={14} />
          </IconButton>
          <Popover
            open={settingsOpen}
            onClose={closeTriggerSettings}
            label={t("workflows.triggerSettings")}
            width={340}
            align="end"
            className="workflows-trigger-popover"
          >
            <div className="workflows-trigger-head">
              <strong>{t("workflows.triggerSettings")}</strong>
              <span className="workflows-save-state" data-state={saveState} aria-live="polite">
                {saveState === "saving"
                  ? t("workflows.triggerSaving")
                  : saveState === "saved"
                    ? t("workflows.triggerSaved")
                    : ""}
              </span>
            </div>
            {triggerSettings === null ? (
              <p className="agents-muted">
                {triggerLoadFailed ? t("workflows.triggerLoadFailed") : t("workflows.triggerLoading")}
              </p>
            ) : (
              <TriggerSettingsForm settings={triggerSettings} onChange={changeTriggerSettings} />
            )}
          </Popover>
        </span>
        <IconButton label={t("workflows.close")} testId="workflows-close" onClick={() => closeWorkflowsPanel()}>
          <Close size={14} />
        </IconButton>
      </header>

      {runs.length > 0 && current !== null ? (
        <WorkflowDetail
          key={current.runId}
          taskId={taskId}
          runs={runs}
          run={current}
          tab={tab}
          tabBase={tabBase}
          directionOverride={directionOverride}
          onAutoDirection={setAutoDirection}
          webConsole={webConsole}
          onOpenSessions={() => setTab("sessions")}
        />
      ) : (
        <div className="workflows-empty-pane" {...tabPanelProps(tabBase, tab)}>
          <p className="agents-empty" data-testid="workflows-empty">
            {t("workflows.empty")}
          </p>
        </div>
      )}
    </section>
  );
}

function WorkflowDetail({
  taskId,
  runs,
  run,
  tab,
  tabBase,
  directionOverride,
  onAutoDirection,
  webConsole,
  onOpenSessions,
}: {
  taskId: TaskId;
  runs: readonly WorkflowRunView[];
  run: WorkflowRunView;
  tab: WorkflowsTab;
  tabBase: string;
  directionOverride: WorkflowGraphDirection | null;
  onAutoDirection(direction: WorkflowGraphDirection): void;
  webConsole: string | null;
  onOpenSessions(): void;
}) {
  const t = useT();
  const [selectedAgent, setSelectedAgent] = useState<number | null>(
    () => run.agents.find((agent) => agent.status === "running")?.id ?? run.agents[0]?.id ?? null,
  );
  const [resuming, setResuming] = useState(false);
  const resumable = run.owned && (run.status === "paused" || run.status === "failed");
  useEffect(() => {
    if (!resumable) setResuming(false);
  }, [resumable]);
  const resumeRun = () => {
    if (resuming) return;
    setResuming(true);
    void window.studio.resumeWorkflow(taskId, run.runId).then(
      () => setResuming(false),
      (error: unknown) => {
        setResuming(false);
        reportErrorNow(error);
      },
    );
  };
  const selected =
    run.agents.find((agent) => agent.id === selectedAgent) ??
    run.agents.find((agent) => agent.status === "running") ??
    run.agents[0] ??
    null;
  const counts = runCounts(run);
  const elapsed = useAge(run.durationMs ?? undefined, runActive(run), "seconds", Date.parse(run.startedAt));
  const multipleRuns = runs.length > 1;
  const options = runs.map((item) => {
    const itemCounts = runCounts(item);
    return {
      value: item.runId,
      label: item.name,
      display: item.name,
      icon: <WorkflowIcon />,
      note: `${t(runStatusKey(item.status))} · ${itemCounts.done}/${itemCounts.total}`,
    };
  });
  const agentOptions = run.agents.map((agent) => ({
    value: String(agent.id),
    label: agent.label,
    display: `#${agent.id} ${agent.label}`,
    icon: <Users />,
    note: [
      t(agentStatusKey(agent.status)),
      agent.phase ?? t("workflows.noPhaseAgent"),
      agent.tokens === null ? null : `${formatCount(agent.tokens)} tok`,
    ]
      .filter((part): part is string => part !== null)
      .join(" · "),
  }));

  const openAgent = (id: number) => {
    setSelectedAgent(id);
    onOpenSessions();
  };

  return (
    <>
      <div className="workflows-runbar">
        {multipleRuns ? (
          <Select
            value={run.runId}
            options={options}
            onChange={selectWorkflowRun}
            size="sm"
            width="100%"
            label={t("workflows.listLabel")}
            testId="workflows-run-select"
          />
        ) : (
          <span className="workflows-run-name" title={run.name}>
            {run.name}
          </span>
        )}
        <span className="workflows-run-state" data-status={run.status}>
          <span className="agents-dot" data-status={runDotStatus(run.status)} aria-hidden="true" />
          {t(runStatusKey(run.status))}
        </span>
        {!run.owned && (
          <span className="workflows-inherited" title={t("workflows.inheritedTitle")}>
            {t("workflows.inherited")}
          </span>
        )}
        <span className="workflows-run-time">{formatElapsed(elapsed, "seconds")}</span>
        {resumable && (
          <Button
            className="workflows-resume"
            size="sm"
            variant="secondary"
            icon={<Play size={13} />}
            loading={resuming}
            title={t("workflows.resumeTitle")}
            testId="workflows-resume"
            onClick={resumeRun}
          >
            {resuming ? t("workflows.resuming") : t("workflows.resume")}
          </Button>
        )}
      </div>

      <div className="workflows-stats" data-testid="workflows-stats">
        <div className="workflows-stats-values">
          <WorkflowStat label={t("workflows.agents")} value={`${counts.done}/${counts.total}`} />
          <WorkflowStat label={t("workflows.tokens")} value={formatCount(run.tokens)} />
          <WorkflowStat label={t("workflows.cost")} value={formatMoney(run.cost)} />
          <WorkflowStat label={t("workflows.time")} value={formatElapsed(elapsed, "seconds")} />
        </div>
        {webConsole !== null && (
          <Button
            className="workflows-web-console"
            icon={<WorkflowIcon size={14} />}
            testId="workflows-web-console"
            onClick={() => void window.studio.openExternal(webConsole).catch(reportErrorNow)}
          >
            {t("workflows.webConsole")}
          </Button>
        )}
      </div>

      {tab === "graph" ? (
        <div className="workflows-pane workflows-pane-graph" {...tabPanelProps(tabBase, "graph")}>
          {run.graph !== null ? (
            <WorkflowLogicGraph
              run={run}
              graph={run.graph}
              directionOverride={directionOverride}
              onAutoDirection={onAutoDirection}
              selectedAgent={selected?.id ?? null}
              onSelectAgent={openAgent}
            />
          ) : (
            <>
              <p className="workflows-graph-hint">{t("workflows.graphFallback")}</p>
              <WorkflowGraph
                run={run}
                noPhase={t("workflows.noPhaseAgent")}
                emptyLabel={t("workflows.graphEmpty")}
                directionOverride={directionOverride}
                onAutoDirection={onAutoDirection}
                selectedAgent={selected?.id ?? null}
                onSelectAgent={openAgent}
              />
            </>
          )}
        </div>
      ) : (
        <div className="workflows-pane workflows-pane-sessions" {...tabPanelProps(tabBase, "sessions")}>
          <div className="workflows-agent-picker">
            {selected !== null ? (
              <Select<string>
                value={String(selected.id)}
                options={agentOptions}
                onChange={(value) => setSelectedAgent(Number(value))}
                size="sm"
                width="100%"
                label={t("workflows.selectSubagent")}
                search={t("workflows.filterSubagents")}
                testId="workflows-agent-select"
              />
            ) : (
              <p className="agents-muted">{t("workflows.noAgents")}</p>
            )}
          </div>
          {selected !== null && (
            <div className="workflows-session-pane ui-scroll-fade" data-testid="workflows-session">
              <WorkflowAgentSession key={`${run.runId}:${selected.id}`} taskId={taskId} agent={selected} />
            </div>
          )}
        </div>
      )}
    </>
  );
}

function WorkflowStat({ label, value }: { label: string; value: string }) {
  return (
    <div className="workflows-stat">
      <span className="workflows-stat-label">{label}</span>
      <span className="workflows-stat-value" title={value}>
        {value}
      </span>
    </div>
  );
}

function WorkflowAgentSession({ taskId, agent }: { taskId: TaskId; agent: WorkflowAgentView }) {
  const t = useT();
  const lastHistoryAt = agent.history.at(-1)?.timestamp;
  const lastHistoryText = agent.history.at(-1)?.text;
  // 只在这个子代理自己变了时重建 turns：父面板因别的 agent / 计时器重渲染时不重算整段 transcript。
  const turns = useMemo(
    () => buildWorkflowTurns(agent),
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [
      agent.id,
      agent.status,
      agent.prompt,
      agent.history.length,
      lastHistoryAt,
      lastHistoryText,
      agent.resultPreview,
      agent.error,
    ],
  );
  // 没有 prompt、没有历史、也没有结果：只显示一行等待 / 空状态；其余情况 Transcript 已经画出全部内容。
  const empty = agent.prompt === "" && agent.history.length === 0 && agent.resultPreview === null;

  return (
    <div className="workflows-session-detail" data-agent-id={agent.id} data-status={agent.status}>
      <div className="workflows-session-head">
        <span className="agents-dot" data-status={agentDotStatus(agent.status)} aria-hidden="true" />
        <span className="workflows-session-name" title={agent.label}>
          #{agent.id} {agent.label}
        </span>
        {agent.phase !== null && <span className="agents-chip">{agent.phase}</span>}
        <span className="workflows-session-status">{t(agentStatusKey(agent.status))}</span>
      </div>
      <div className="workflows-session-meta">
        {agent.model !== null && <span className="workflows-session-model">{agent.model}</span>}
        {agent.thinkingLevel !== undefined && agent.thinkingLevel !== null && (
          <span className="workflows-session-thinking">
            {t("model.thinking")}:{" "}
            {workflowThinkingKey(agent.thinkingLevel) !== null
              ? t(workflowThinkingKey(agent.thinkingLevel)!)
              : agent.thinkingLevel}
          </span>
        )}
        {agent.tokens !== null && <span>{formatCount(agent.tokens)} tok</span>}
      </div>

      <div className="workflows-session-body">
        {agent.error !== null && <p className="workflows-agent-error">{agent.error}</p>}
        {turns.length > 0 && <Transcript taskId={taskId} turns={turns} live={agent.status === "running"} />}
        {empty && (
          <p className="agents-muted">
            {agent.status === "running" || agent.status === "queued"
              ? t("workflows.waitingOutput")
              : t("workflows.noHistory")}
          </p>
        )}
      </div>
    </div>
  );
}

/** 触发设置浮层：开关 / 模式 / 触发词 / 语义与启发式参数，改动即时保存（文本输入 400ms 防抖）。 */
function TriggerSettingsForm({
  settings,
  onChange,
}: {
  settings: WorkflowTriggerSettings;
  onChange(patch: Partial<WorkflowTriggerSettings>, debounce?: boolean): void;
}) {
  const t = useT();
  const [newWord, setNewWord] = useState("");
  // 数字框按字符串编辑：输入中途的 "0." 不被夹紧成 0.1，失焦时再对齐到已保存的值。
  const [thresholdText, setThresholdText] = useState(settings.semanticThreshold.toFixed(2));
  const [minCharsText, setMinCharsText] = useState(String(settings.heuristicMinChars));

  const modes: readonly { value: WorkflowTriggerMode; label: string }[] = [
    { value: "keyword", label: t("workflows.triggerModeKeyword") },
    { value: "heuristic", label: t("workflows.triggerModeHeuristic") },
    { value: "semantic", label: t("workflows.triggerModeSemantic") },
    { value: "hybrid", label: t("workflows.triggerModeHybrid") },
  ];

  const addWord = () => {
    const word = newWord.trim();
    if (word === "" || word.startsWith("/") || /\s/.test(word)) return;
    if (settings.words.some((item) => item.toLowerCase() === word.toLowerCase())) {
      setNewWord("");
      return;
    }
    if (settings.words.length >= 32) return;
    onChange({ words: [...settings.words, word] });
    setNewWord("");
  };

  const onWordKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    if (event.key !== "Enter" || event.nativeEvent.isComposing) return;
    event.preventDefault();
    addWord();
  };

  return (
    <div className="workflows-trigger-form" data-testid="workflows-trigger-form">
      <div className="workflows-trigger-row">
        <span className="workflows-trigger-label">
          <span className="workflows-trigger-icon" aria-hidden="true">
            <Bolt />
          </span>
          {t("workflows.triggerEnabled")}
        </span>
        <Switch
          checked={settings.enabled}
          onChange={(enabled) => onChange({ enabled })}
          label={t("workflows.triggerEnabled")}
          testId="workflows-trigger-enabled"
        />
      </div>

      <div className="workflows-trigger-field">
        <span className="workflows-trigger-label">
          <span className="workflows-trigger-icon" aria-hidden="true">
            <Sliders />
          </span>
          {t("workflows.triggerMode")}
        </span>
        <Segmented<WorkflowTriggerMode>
          value={settings.mode}
          options={modes}
          onChange={(mode) => onChange({ mode })}
          size="sm"
          label={t("workflows.triggerMode")}
          testId="workflows-trigger-mode"
        />
      </div>

      <div className="workflows-trigger-field">
        <span className="workflows-trigger-label">
          <span className="workflows-trigger-icon" aria-hidden="true">
            <Tag />
          </span>
          {t("workflows.triggerWords")}
        </span>
        <div className="workflows-trigger-words">
          {settings.words.map((word) => (
            <span key={word} className="workflows-trigger-word">
              <span className="workflows-trigger-word-text">{word}</span>
              <IconButton
                label={t("workflows.triggerWordRemove", { word })}
                size="sm"
                disabled={settings.words.length <= 1}
                onClick={() => onChange({ words: settings.words.filter((item) => item !== word) })}
              >
                <Close size={10} />
              </IconButton>
            </span>
          ))}
        </div>
        <div className="workflows-trigger-word-add">
          <TextField
            value={newWord}
            onChange={setNewWord}
            onKeyDown={onWordKeyDown}
            size="sm"
            width="100%"
            placeholder={t("workflows.triggerWordPlaceholder")}
            aria-label={t("workflows.triggerWordPlaceholder")}
            testId="workflows-trigger-word-input"
          />
          <Button
            size="sm"
            variant="quiet"
            disabled={newWord.trim() === ""}
            onClick={addWord}
            testId="workflows-trigger-word-add"
          >
            {t("workflows.triggerWordAdd")}
          </Button>
        </div>
      </div>

      {(settings.mode === "semantic" || settings.mode === "hybrid") && (
        <>
          <div className="workflows-trigger-field">
            <span className="workflows-trigger-label">
              <span className="workflows-trigger-icon" aria-hidden="true">
                <ModelIcon />
              </span>
              {t("workflows.triggerSemanticModel")}
            </span>
            <TextField
              value={settings.semanticModel ?? ""}
              onChange={(value) => onChange({ semanticModel: value.trim() === "" ? null : value }, true)}
              size="sm"
              width="100%"
              mono
              placeholder={t("workflows.triggerSemanticModelPlaceholder")}
              aria-label={t("workflows.triggerSemanticModel")}
              testId="workflows-trigger-model"
            />
          </div>
          <div className="workflows-trigger-field">
            <span className="workflows-trigger-label">
              <span className="workflows-trigger-icon" aria-hidden="true">
                <Target />
              </span>
              {t("workflows.triggerThreshold")}
            </span>
            <NumberField
              value={thresholdText}
              onChange={(value) => {
                setThresholdText(value);
                const parsed = Number.parseFloat(value);
                if (Number.isFinite(parsed))
                  onChange({ semanticThreshold: Math.min(0.95, Math.max(0.1, parsed)) }, true);
              }}
              onBlur={() => setThresholdText(settings.semanticThreshold.toFixed(2))}
              size="sm"
              width="100%"
              min={0.1}
              max={0.95}
              step={0.05}
              aria-label={t("workflows.triggerThreshold")}
              testId="workflows-trigger-threshold"
            />
          </div>
        </>
      )}

      {(settings.mode === "heuristic" || settings.mode === "hybrid") && (
        <div className="workflows-trigger-field">
          <span className="workflows-trigger-label">
            <span className="workflows-trigger-icon" aria-hidden="true">
              <TextLines />
            </span>
            {t("workflows.triggerHeuristicMinChars")}
          </span>
          <NumberField
            value={minCharsText}
            onChange={(value) => {
              setMinCharsText(value);
              const parsed = Number.parseInt(value, 10);
              if (Number.isFinite(parsed)) onChange({ heuristicMinChars: Math.min(2000, Math.max(1, parsed)) }, true);
            }}
            onBlur={() => setMinCharsText(String(settings.heuristicMinChars))}
            size="sm"
            width="100%"
            min={1}
            max={2000}
            step={1}
            aria-label={t("workflows.triggerHeuristicMinChars")}
            testId="workflows-trigger-min-chars"
          />
        </div>
      )}
    </div>
  );
}
