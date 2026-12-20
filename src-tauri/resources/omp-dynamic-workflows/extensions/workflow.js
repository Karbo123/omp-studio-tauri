import { claimWorkflowRuntime, handoffWorkflowRuntime, pauseStrandedWorkflowRuntime, WORKFLOW_EXTENSION_VERSION, } from "../src/extension-reload.js";
import { installHostRuntime } from "../src/omp-host.js";
import { scheduleInterruptedResumes } from "../src/interrupted-resume.js";
// Imported per module rather than through src/index.js: the barrel re-exports
// the navigator and other on-demand UI, which would drag them back into omp's
// blocking extension-load path.
import { registerBuiltinWorkflows } from "../src/builtin-commands.js";
import { createEffortState, registerEffortCommand } from "../src/effort-command.js";
import { registerAllSavedWorkflows } from "../src/saved-commands.js";
import { installResultDelivery, installTaskPanel } from "../src/task-panel.js";
import { UsageLimitScheduler } from "../src/usage-limit-scheduler.js";
import { createWebTools } from "../src/web-tools.js";
import { registerWorkflowCommands } from "../src/workflow-commands.js";
import { createWorkflowControlTool } from "../src/workflow-control-tool.js";
import { installWorkflowKeywordArming } from "../src/workflow-editor.js";
import { WorkflowManager } from "../src/workflow-manager.js";
import { createWorkflowStorage } from "../src/workflow-saved.js";
import { loadWorkflowSettings, resolveWebConsoleConfig, saveWorkflowSettingsForCwd, } from "../src/workflow-settings.js";
import { createWorkflowTool } from "../src/workflow-tool.js";
import { registerWorkflowModelsCommand } from "../src/workflows-models-command.js";
export default function extension(pi) {
    // MUST run before anything else touches the host: every runtime value from
    // @oh-my-pi/pi-coding-agent is read off this injected namespace instead of
    // being statically imported, which keeps ~1.4s of module evaluation off
    // omp's blocking startup path. See src/omp-host.ts.
    installHostRuntime(pi);
    // Single manager shared by the workflow tool and /workflows command. Pi loads
    // a fresh extension factory for /reload, so explicitly claim the old live
    // manager when session_shutdown staged one; otherwise in-flight promises,
    // controls, event delivery, and live UI updates would stay on an unreachable
    // manager even though their persisted snapshots remained visible on disk.
    const cwd = process.cwd();
    const storage = createWorkflowStorage(cwd);
    const settings = loadWorkflowSettings({ cwd });
    const managerOptions = {
        loadSavedWorkflow: (name) => storage.load(name)?.script,
        // Named toolsets survive on the persisted run (the tag, not the functions),
        // so a resumed run re-resolves the tools it started with — e.g. a paused
        // /deep-research keeps web access instead of degrading to coding tools.
        toolsets: {
            "web-research": () => createWebTools(),
        },
        // On top of the always-on workflow/workflow_control denial in subagents
        // (#107), let users block additional recursive-orchestration tools.
        excludeSubagentTools: settings.excludeSubagentTools,
        defaultAgentTimeoutMs: settings.defaultAgentTimeoutMs ?? null,
        defaultTokenBudget: settings.defaultTokenBudget ?? null,
        concurrency: settings.defaultConcurrency,
        defaultAgentRetries: settings.defaultAgentRetries,
        persistAgentSessions: settings.persistAgentSessions,
    };
    const runtimeClaim = claimWorkflowRuntime(cwd);
    const previousRuntime = runtimeClaim.compatible;
    const pausedForVersionChange = runtimeClaim.versionMismatch
        ? pauseStrandedWorkflowRuntime(runtimeClaim.versionMismatch)
        : 0;
    const manager = previousRuntime?.manager ?? new WorkflowManager({ cwd, ...managerOptions });
    if (previousRuntime)
        manager.reconfigureAfterReload(managerOptions);
    // /effort is independent of the manager implementation and can safely
    // survive an extension-version fallback to a fresh manager.
    const effort = (previousRuntime ?? runtimeClaim.versionMismatch)?.effort ?? createEffortState();
    const runtime = {
        cwd,
        extensionVersion: WORKFLOW_EXTENSION_VERSION,
        manager,
        effort,
    };
    // Refresh the delivery holder immediately after claiming the manager. On a
    // reload handoff its listener survives, but Pi invalidates the old ExtensionAPI
    // before loading this generation.
    installResultDelivery(pi, manager, {
        loadSettings: () => loadWorkflowSettings({ cwd }),
        // A run launched from the browser is recorded in the transcript but never
        // starts a turn: clicking Run in a web UI must not wake the TUI's assistant.
        isSilentOrigin: (runId) => webServer?.ownsRun(runId) ?? false,
    });
    const workflowTool = createWorkflowTool({ cwd, manager, storage });
    const workflowControlTool = createWorkflowControlTool({ manager });
    pi.registerTool(workflowTool);
    pi.registerTool(workflowControlTool);
    // Auto-resume runs that paused on a provider usage limit once the quota is
    // likely refilled. Standalone: only consumes the manager's public surface, so
    // it stays decoupled from manager/persistence internals. Its constructor also
    // re-arms any run that was already paused-on-usage_limit before this process
    // started (cold start), so restarting pi doesn't strand a paused run.
    const usageLimitScheduler = new UsageLimitScheduler(manager);
    let stopInterruptedResumes;
    /** Web console handle; started a macrotask after session_start when enabled. */
    let webServer;
    pi.on("session_shutdown", () => {
        usageLimitScheduler.dispose();
        stopInterruptedResumes?.();
        stopInterruptedResumes = undefined;
        webServer?.stop();
        webServer = undefined;
        // OMP's shutdown event intentionally has no Pi-style reason field. Keep
        // the runtime available for an in-process /reload handoff; process exit
        // naturally releases this process-local holder.
        handoffWorkflowRuntime(runtime);
    });
    // Standing /effort opt-in (off|high|ultra): auto-arms a workflow for substantive
    // messages, like CC's ultracode. Shared with the editor's input hook below and
    // with the explicit /workflows run <prompt> manual trigger. It is part of the
    // reload handoff so /reload does not silently turn the selected effort off.
    registerWorkflowCommands(pi, manager, {
        storage,
        cwd,
        effort,
        // `/workflows web` reprints the tokenised URL; the session-start notify
        // scrolls away and the token is not recoverable from anywhere else.
        getWebConsoleUrl: () => webServer?.url,
    });
    registerWorkflowModelsCommand(pi);
    registerBuiltinWorkflows(pi, { cwd, manager, storage });
    registerAllSavedWorkflows(pi, cwd, storage, manager);
    registerEffortCommand(pi, effort);
    // "Workflows mode": type `workflow(s)` to arm a forced workflow at submit
    // time. Installed once (guarded below) inside session_start alongside the
    // other per-session installers.
    let armingInstalled = false;
    pi.on("session_start", (_event, ctx) => {
        if (pausedForVersionChange > 0) {
            ctx.ui.notify(`Workflow extension updated during /reload; paused ${pausedForVersionChange} active workflow(s) for safe resume.`, "warning");
        }
        // Tell the manager the session's main model so "explore" agents auto-tier
        // down to a lighter same-family sibling (e.g. Claude → Haiku).
        manager.setMainModel(ctx.model ? `${ctx.model.provider}/${ctx.model.id}` : undefined);
        // Share the host session's model registry so tier/phase routing resolves
        // extension-registered providers (e.g. ollama-cloud) consistently. Set it
        // before activating the tool: the tool's promptGuidelines read the
        // manager's registry lazily, so tool-registry refreshes from here on
        // advertise the shared registry's models.
        manager.setModelRegistry(ctx.modelRegistry);
        const active = pi.getActiveTools();
        const workflowTools = [workflowTool.name, workflowControlTool.name];
        const missing = workflowTools.filter((name) => !active.includes(name));
        if (missing.length)
            pi.setActiveTools([...active, ...missing]);
        // Scope the /workflows history to this session: runs persist on disk across
        // sessions, but the navigator/task panel show only the current session's runs.
        // Switching back to a previous session re-shows that session's runs.
        try {
            manager.setSessionId(ctx.sessionManager?.getSessionId());
        }
        catch {
            // sessionManager may be unavailable in some contexts — fall back to global history.
        }
        // Re-arm usage-limit timers only for runs the newly bound session owns.
        usageLimitScheduler.sessionChanged();
        // Runs left "running" by a dead process were flipped to paused with
        // pauseReason "interrupted" by recoverStaleRuns(); auto-resume this
        // session's runs once the session is ready so completed agents replay
        // from the journal and only the remainder runs live.
        stopInterruptedResumes?.();
        stopInterruptedResumes = scheduleInterruptedResumes(manager);
        // Live "workflows running" panel below the input (focus + enter to open).
        // Pass a live settings loader so /workflows-progress (compact|detailed) takes
        // effect without a restart.
        installTaskPanel(pi, manager, ctx.ui, { storage, cwd, loadSettings: () => loadWorkflowSettings({ cwd }) });
        if (!armingInstalled) {
            installWorkflowKeywordArming(pi, effort, {
                settingsStore: {
                    load: () => loadWorkflowSettings({ cwd }),
                    save: (nextSettings) => saveWorkflowSettingsForCwd(nextSettings, cwd),
                },
            });
            armingInstalled = true;
        }
        startWebConsole(ctx);
    });
    /**
     * Local web console, on unless `web.enabled: false`.
     *
     * Cost discipline (measured on this machine): the module graph adds ~3ms and
     * the loopback bind ~0.5ms, against ~2.9s of omp launch — A/B on `omp -p ""`
     * shows no difference outside run-to-run noise. Two rules keep it that way:
     *
     *  1. Dynamic `import()`, never awaited, and deferred a macrotask past
     *     session_start so nothing sits in front of the TUI's first paint.
     *  2. Nothing eager inside the server — the React asset root is stat'd on the
     *     first browser request, not at bind time.
     *
     * tests/web-startup-budget.test.ts pins the module graph so a future import
     * can't quietly drag the ~1.4s `@oh-my-pi/pi-coding-agent` evaluation back in.
     */
    function startWebConsole(ctx) {
        if (webServer)
            return;
        const { enabled, port, announce, open } = resolveWebConsoleConfig(loadWorkflowSettings({ cwd }));
        if (!enabled)
            return;
        setTimeout(() => {
            if (webServer)
                return;
            void import("../src/web-server.js")
                .then(async ({ startWorkflowWebServer }) => {
                const server = startWorkflowWebServer({
                    manager,
                    storage,
                    cwd,
                    port,
                    token: process.env.OMP_WORKFLOW_WEB_TOKEN,
                    sessionId: ctx.sessionManager?.getSessionId(),
                });
                webServer = server;
                // Name the command in the same breath as the URL: the notice scrolls
                // away, and the URL's token is not recoverable from anywhere else.
                if (announce)
                    ctx.ui.notify(`Workflow web console: ${server.url}  (/workflows web to open)`, "info");
                if (!open)
                    return;
                const { openInBrowser } = await import("../src/web-open.js");
                const opened = await openInBrowser(server.url);
                if (!opened.ok)
                    ctx.ui.notify(`Could not open a browser (${opened.reason}) — use /workflows web.`, "warning");
            })
                .catch((error) => {
                ctx.ui.notify(`Workflow web console failed to start: ${String(error)}`, "error");
            });
        }, 0).unref?.();
    }
}
