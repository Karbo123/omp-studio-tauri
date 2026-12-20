import { AsyncLocalStorage } from "node:async_hooks";
import { createHash } from "node:crypto";
import vm from "node:vm";
import { parse } from "acorn";
import { WorkflowAgent } from "./agent.js";
import { agentDefinitionKey, loadAgentRegistry, resolveAgentType, } from "./agent-registry.js";
import { DEFAULT_AGENT_TIMEOUT_MS, MAX_AGENT_RETRIES, MAX_AGENTS_PER_RUN, MAX_CONCURRENCY } from "./config.js";
import { warmFrontmatter } from "./omp-lazy.js";
import { WorkflowError, WorkflowErrorCode, wrapError } from "./errors.js";
import { createWorkflowLogger } from "./logger.js";
import { CONFIGURED_THINKING_LEVELS, isConfiguredThinkingLevel, splitModelSpecThinking } from "./model-spec.js";
import { parseModelRoutingFromMeta, resolveModelForPhase } from "./model-routing.js";
import { createAgentStoreTools, SharedStore } from "./shared-store.js";
import { WORKFLOW_CAPABILITY_CONTRACT } from "./workflow-capability-contract.js";
import { createWorktree, removeWorktree } from "./worktree.js";
/**
 * Batch-scoped cancellation for a single parallel()/pipeline() fan-out. When a
 * fan-out's agent() calls reserve past maxAgents, the breaching call throws and
 * the whole fan-out rejects — but agents already reserved and queued behind the
 * limiter would otherwise keep draining and spending. parallel()/pipeline()
 * establish a fresh store per call via fanoutScope.run(); agent() captures the
 * nearest enclosing store synchronously (before suspending on the limiter) so a
 * still-queued agent can bail once ITS OWN fan-out breaches, without touching
 * sibling fan-outs running concurrently or an enclosing fan-out when this one is
 * nested inside it (each nesting level gets its own store via ALS scoping).
 *
 * Scope note: cancellation is bounded PER breaching fan-out, not run-global — a
 * deliberate tradeoff. Deep-sixing the earlier run-global flag was required
 * because it wrongly cancelled an innocent, independently-caught sibling batch.
 * The consequence: if one fan-out breaches while an unrelated in-cap sibling or
 * a nested inner fan-out is mid-flight, that other batch is NOT cancelled and
 * finishes its already-reserved agents (still capped at maxAgents total). Only
 * the breaching fan-out's own queue is short-circuited.
 */
const fanoutScope = new AsyncLocalStorage();
// Parse-time author hint (fast feedback). The real enforcement is DETERMINISM_PRELUDE.
const DETERMINISM_BLOCKLIST = /\bDate\s*\.\s*now\b|\bMath\s*\.\s*random\b|\bnew\s+Date\s*\(\s*\)/;
/**
 * Runtime determinism hardening, run inside the vm realm BEFORE the user script.
 * It neuters the nondeterministic builtins that would break resume (they'd make a
 * re-run produce different values than the cached journal):
 *   - Math.random()        -> throws
 *   - Date.now()           -> throws
 *   - Date() / new Date()  -> throws (no-arg); new Date(arg) still works
 * Using the vm realm's own Math/Date/Reflect (not host objects) means this adds
 * no host-`Function` escape. Note: vm is not a security sandbox — an injected
 * bridge function's `.constructor` is still the host Function, so a determined
 * script could bypass this. The guard is best-effort against ACCIDENTAL
 * nondeterminism from trusted (user / guided-LLM) scripts, not a security wall.
 */
const DETERMINISM_PRELUDE = [
    '"use strict";',
    'Math.random = () => { throw new Error("Math.random() is unavailable in a workflow (it breaks resume); pass randomness via args or vary by index"); };',
    "{",
    "  const RealDate = Date;",
    '  const fail = (w) => { throw new Error(w + " is unavailable in a workflow (it breaks resume); pass a timestamp via args"); };',
    "  const SafeDate = function (...a) {",
    '    if (!new.target) fail("Date()");',
    '    if (a.length === 0) fail("new Date()");',
    "    return Reflect.construct(RealDate, a, SafeDate);",
    "  };",
    "  SafeDate.UTC = RealDate.UTC;",
    "  SafeDate.parse = RealDate.parse;",
    '  SafeDate.now = () => fail("Date.now()");',
    "  SafeDate.prototype = RealDate.prototype;",
    "  globalThis.Date = SafeDate;",
    "}",
].join("\n");
export async function runWorkflow(script, options = {}) {
    const started = Date.now();
    const { meta, body, graphRefs } = parseWorkflowScript(script);
    const graphNodeIds = new Set(meta.graph.nodes.map((node) => node.id));
    const graphNodes = new Map(meta.graph.nodes.map((node) => [node.id, node]));
    const executedGraphIds = new Set();
    // Per-phase model routing from meta.phases[].model, with meta.model as the default.
    const routingConfig = parseModelRoutingFromMeta(meta.phases, meta.model);
    const maxAgents = options.maxAgents ?? MAX_AGENTS_PER_RUN;
    const agentTimeoutMs = options.agentTimeoutMs !== undefined ? options.agentTimeoutMs : DEFAULT_AGENT_TIMEOUT_MS;
    const runId = options.runId ?? `run-${started.toString(36)}`;
    const baseCwd = options.cwd ?? process.cwd();
    // Snapshot the agentType registry ONCE per run so two agent() calls can't
    // observe a mid-run edit (determinism); a later resume re-reads it.
    if (!options.agentRegistry)
        await warmFrontmatter();
    const agentRegistry = options.agentRegistry ?? loadAgentRegistry(baseCwd);
    // Initialize logger
    const logger = createWorkflowLogger({
        runId,
        cwd: options.cwd ?? process.cwd(),
        persist: options.persistLogs ?? true,
        onLog: options.onLog,
    });
    const state = {
        logs: [],
        // When the script declares meta.phases, default the current phase to the
        // first one so agents created before any explicit phase() call still group
        // under a declared phase instead of an orphan "(no phase)" bucket. An
        // explicit phase() (or agent({ phase })) overrides this.
        phases: meta.phases?.[0]?.title ? [meta.phases[0].title] : [],
        currentPhase: meta.phases?.[0]?.title,
        phaseBudgets: new Map(),
        callSeq: 0,
        firstMiss: Number.POSITIVE_INFINITY,
    };
    const agentRunner = options.agent ?? new WorkflowAgent(options);
    const concurrency = normalizeConcurrency(options.concurrency ?? Math.max(1, (globalThis.navigator?.hardwareConcurrency ?? 8) - 2));
    // Global caps + budget are shared with any nested workflow() so they hold across nesting.
    // options.initialTokenUsage (resume() only) seeds spent/tokenUsage so the
    // tokenBudget ceiling holds cumulatively across a pause/resume cycle instead
    // of resetting to zero (see WorkflowRunOptions.initialTokenUsage). Deliberately
    // NOT applied when options.sharedRuntime is supplied — that branch inherits a
    // parent workflow()'s already-live counters, which must not be re-seeded.
    //
    // agentCount is NOT seeded here, unlike spent/tokenUsage — and doesn't need
    // to be: resume() always replays the whole script from callIndex 0, and
    // agent()'s `shared.agentCount++` fires unconditionally for every call
    // (cache-hit replay or live) before the replay-vs-live branch runs. That
    // replay alone reconstructs the correct cumulative count in this fresh
    // SharedRuntime by the time any new live agent executes, so maxAgents stays
    // a genuine cumulative cap across resume with no extra seeding. Token spend
    // needs seeding precisely because its cache-hit branch deliberately does NOT
    // re-run recordTokens() (to avoid double-counting already-spent tokens) —
    // there is no replay-based reconstruction for it the way there is for count.
    const shared = options.sharedRuntime ?? {
        limiter: createLimiter(concurrency),
        agentCount: 0,
        spent: options.initialTokenUsage?.total ?? 0,
        tokenUsage: options.initialTokenUsage
            ? { ...options.initialTokenUsage }
            : { input: 0, output: 0, total: 0, cost: 0, cacheRead: 0, cacheWrite: 0 },
        depth: 0,
        nestedCallSeq: 0,
        runFatalController: new AbortController(),
        inFlight: new Set(),
        graphMismatch: null,
    };
    const limiter = shared.limiter;
    // This frame created `shared` fresh (rather than inheriting a parent
    // workflow()'s) — i.e. it's the true top-level run, the only frame allowed
    // to declare the run's fate sealed (see SharedRuntime.runFatalController) or
    // drain/dispose the SharedStore. A nested workflow() call always passes both
    // sharedRuntime and sharedStore together (see workflowFn below), so this is
    // equivalent to `!options.sharedStore` — used at both choke points below.
    const isTopLevelRun = !options.sharedRuntime;
    /**
     * `meta.graph` describes THIS frame's agents only. A nested workflow() frame
     * has its own graph, but its events are reported through the same callbacks
     * (and land in the same run snapshot) as the parent's. Emitting a child's raw
     * node id would let it bind to a same-named ancestor node — and a child agent
     * with no declared graph could still be claimed by Studio's unambiguous-label
     * fallback. Prefix every nested reference with this frame's own run id: it
     * cannot match an ancestor node, and a non-null value opts the child out of
     * the label fallback. A graphless nested agent gets the frame prefix alone so
     * it is never label-matched to an ancestor either.
     */
    const scopedGraphId = (graphId) => {
        if (isTopLevelRun)
            return graphId;
        return `${runId}/${graphId ?? ""}`;
    };
    // One store instance per run; nested workflow() calls inherit the parent's store
    // so all agents across nesting levels share the same key-value space.
    const store = options.sharedStore ?? new SharedStore();
    const log = (message) => {
        const text = String(message);
        state.logs.push(text);
        logger.log(text);
    };
    const phase = (title, phaseOptions) => {
        state.currentPhase = title;
        if (!state.phases.includes(title))
            state.phases.push(title);
        // Carve a soft sub-budget from the run total for work done under this phase.
        // Re-declaring re-bases from the current spent (idempotent across resume: the
        // script re-runs phase() and the ceiling is recomputed from live spent).
        if (typeof phaseOptions?.budget === "number" && phaseOptions.budget > 0) {
            state.phaseBudgets.set(title, { budget: phaseOptions.budget, startSpent: shared.spent, warned: false });
        }
        options.onPhase?.(title);
        options.onRuntimeEvent?.({
            type: "phase",
            title,
            budget: typeof phaseOptions?.budget === "number" && phaseOptions.budget > 0 ? phaseOptions.budget : null,
        });
    };
    const budget = Object.freeze({
        total: options.tokenBudget ?? null,
        spent: () => shared.spent,
        remaining: () => (options.tokenBudget == null ? Infinity : Math.max(0, options.tokenBudget - shared.spent)),
    });
    const agentLimitError = () => new WorkflowError(`Agent limit exceeded (${maxAgents}). Use maxAgents option to increase the limit.`, WorkflowErrorCode.AGENT_LIMIT_EXCEEDED, { recoverable: false });
    // True on an intentional external abort (pause/stop/Esc, via options.signal)
    // OR once this run's fate has been sealed (shared.runFatalController — see
    // its doc comment). Every abort check in this file goes through this so the
    // two sources compose identically everywhere instead of only some call
    // sites remembering to check the second one.
    const isAborted = () => Boolean(options.signal?.aborted || shared.runFatalController.signal.aborted);
    const throwIfAborted = () => {
        if (isAborted()) {
            throw new WorkflowError("workflow aborted", WorkflowErrorCode.WORKFLOW_ABORTED, { recoverable: true });
        }
    };
    const failGraph = (message) => {
        const error = graphValidationError(message);
        if (!shared.graphMismatch)
            shared.graphMismatch = error;
        throw error;
    };
    const agent = (prompt, agentOptions = {}) => {
        // Track every call (awaited or not) so the top-level run can drain
        // outstanding calls before completing (see SharedRuntime.inFlight and the
        // drain in the finally below) — this is what stops a forgotten `await`
        // from letting an agent mutate state after the run is torn down.
        const call = agentImpl(prompt, agentOptions);
        shared.inFlight.add(call);
        // Attaching a handler here (independent of whatever the script itself does
        // with the returned promise) also means an un-awaited call's eventual
        // rejection never becomes a process-crashing unhandled rejection.
        call.catch(() => { }).finally(() => shared.inFlight.delete(call));
        return call;
    };
    const agentImpl = async (prompt, agentOptions = {}) => {
        throwIfAborted();
        if (shared.graphMismatch)
            throw shared.graphMismatch;
        if (agentOptions === null || typeof agentOptions !== "object") {
            failGraph('agent() options must be an object with graph: "<node-id>" naming a node declared in meta.graph.');
        }
        const rawGraphId = agentOptions.graph;
        if (typeof rawGraphId !== "string" || rawGraphId.trim() === "") {
            failGraph(`agent "${agentOptions.label?.trim() || "unnamed"}" is missing graph: "<node-id>"; every agent() call must reference a node declared in meta.graph (declared nodes: ${[...graphNodeIds].join(", ")}).`);
        }
        const graphId = rawGraphId.trim();
        if (!graphNodeIds.has(graphId)) {
            failGraph(`agent "${agentOptions.label?.trim() || graphId}" references graph node "${graphId}" which is not declared in meta.graph (declared nodes: ${[...graphNodeIds].join(", ")}).`);
        }
        executedGraphIds.add(graphId);
        const graphNode = graphNodes.get(graphId);
        const declaredModel = typeof graphNode?.model === "string" && graphNode.model.trim() !== ""
            ? graphNode.model.trim()
            : undefined;
        const declaredThinking = typeof graphNode?.thinkingLevel === "string" && graphNode.thinkingLevel.trim() !== ""
            ? graphNode.thinkingLevel.trim()
            : undefined;
        let callThinking;
        if (agentOptions.thinkingLevel !== undefined) {
            if (typeof agentOptions.thinkingLevel !== "string" || !isConfiguredThinkingLevel(agentOptions.thinkingLevel.trim())) {
                failGraph(`agent "${agentOptions.label?.trim() || graphId}" thinkingLevel must be one of ${CONFIGURED_THINKING_LEVELS.join(", ")} (got ${JSON.stringify(agentOptions.thinkingLevel)}).`);
            }
            callThinking = agentOptions.thinkingLevel.trim();
        }
        if (callThinking !== undefined && declaredThinking !== undefined && callThinking !== declaredThinking) {
            failGraph(`agent "${agentOptions.label?.trim() || graphId}" thinkingLevel "${callThinking}" conflicts with meta.graph node "${graphId}" thinkingLevel "${declaredThinking}".`);
        }
        const thinkingSpec = callThinking ?? declaredThinking;
        // Capture the enclosing parallel()/pipeline() fan-out's cancellation batch
        // (if any) synchronously, while the ALS context of the caller is still
        // active — i.e. before suspending on the limiter below. The limiter body
        // closes over this so a still-queued agent can bail once its OWN fan-out
        // breaches the cap, without affecting sibling or outer fan-outs.
        const batch = fanoutScope.getStore();
        // Check agent limit. A fan-out that overshoots the cap has already reserved
        // and queued up to `maxAgents` agents; the breaching call throws here, and
        // parallel()/pipeline() mark their own batch cancelled so the already-queued
        // agents short-circuit before their real API call (see the limiter body).
        if (shared.agentCount >= maxAgents) {
            throw agentLimitError();
        }
        if (budget.total !== null && budget.remaining() <= 0) {
            throw new WorkflowError("workflow token budget exhausted", WorkflowErrorCode.TOKEN_BUDGET_EXHAUSTED, {
                recoverable: false,
            });
        }
        const assignedPhase = agentOptions.phase ?? state.currentPhase;
        // Presentation-facing id: raw for this (top-level) frame's own graph,
        // frame-scoped for a nested frame's agents — see scopedGraphId().
        const eventGraphId = scopedGraphId(graphId);
        // Per-phase soft sub-budget gate: a noisy phase can exhaust its own ceiling
        // without touching the run's overall budget. Soft (spent accrues post-agent),
        // warns once at ~80%, throws at 100%. Scripts can try/catch around a phase's
        // work so later phases still proceed.
        if (assignedPhase) {
            const pb = state.phaseBudgets.get(assignedPhase);
            if (pb) {
                const phaseSpent = shared.spent - pb.startSpent;
                if (phaseSpent >= pb.budget) {
                    throw new WorkflowError(`phase "${assignedPhase}" token sub-budget exhausted (${pb.budget})`, WorkflowErrorCode.TOKEN_BUDGET_EXHAUSTED, { recoverable: false });
                }
                if (!pb.warned && phaseSpent >= pb.budget * 0.8) {
                    pb.warned = true;
                    log(`phase "${assignedPhase}" at ${Math.round((phaseSpent / pb.budget) * 100)}% of its token sub-budget`);
                }
            }
        }
        const requestedLabel = agentOptions.label?.trim();
        // Resolve a named agentType to its bound definition (tools/model/prompt).
        const agentDef = resolveAgentType(agentOptions.agentType, agentRegistry);
        if (agentOptions.agentType && !agentDef) {
            log(`unknown agentType "${agentOptions.agentType}"; using default tools/model`);
        }
        // Model precedence: explicit agentOptions.model > agentType.model > tier > phase model > meta.graph node model.
        // The "explicit-level" model is opts.model, else the definition's model — either
        // beats tier/phase. When only a tier is set, pass undefined here so the tier (not
        // the phase model / metadata default) decides inside WorkflowAgent.run().
        const explicitModel = agentOptions.model ?? agentDef?.model;
        const phaseModel = agentOptions.tier ? undefined : resolveModelForPhase(assignedPhase, routingConfig);
        // A tier is an explicit selector and must beat the node metadata default too
        // (WorkflowAgent ignores `model` whenever a tier is requested).
        const modelSpec = explicitModel ?? phaseModel ?? (agentOptions.tier ? undefined : declaredModel);
        // For display in /workflows: the model / thinking level this agent runs on —
        // its spec or meta.graph metadata, else the session's main model. Resolved
        // session values override these via onModelResolved / onThinkingResolved.
        let displayModel = modelSpec ?? options.mainModel;
        let displayThinking = thinkingSpec ?? (modelSpec ? splitModelSpecThinking(modelSpec).thinkingLevel : undefined) ?? null;
        // Deterministic resume key: assigned at lexical call time, before the limiter,
        // so parallel()/pipeline() fan-out is reproducible for a fixed script.
        const callIndex = state.callSeq++;
        const agentDefKey = agentDefinitionKey(agentDef);
        const callHash = hashAgentCall(prompt, modelSpec, assignedPhase, agentOptions, agentDefKey, thinkingSpec);
        // Old plugin versions supported per-call thinkingLevel but did not fold it into the
        // journal hash. Keep those journals replayable; new entries still include it.
        const legacyCallHash =
            thinkingSpec !== undefined && thinkingSpec !== null
                ? hashAgentCall(prompt, modelSpec, assignedPhase, agentOptions, agentDefKey)
                : null;
        // Store delta key: callIndex alone is NOT run-unique. A nested workflow()
        // call (see workflowFn below) shares this run's SharedStore instance but
        // restarts its own callSeq at 0, so a parent agent and a concurrently
        // running nested-run agent — or two SEQUENTIAL sibling nested runs, whose
        // depth alone would otherwise repeat — can both get callIndex 0 and
        // collide in SharedStore.agentDeltas — whichever commits last
        // steals/overwrites the other's journaled delta (and, via this same
        // deltaKey doubling as the onAgentStart/onAgentEnd/onAgentHistory event
        // id, misattributes one agent's events to the other — see item 2's
        // identity model). Composing the run's own runId (unique per top-level
        // run AND per nested run, see `${runId}-nested${++shared.nestedCallSeq}`
        // below) with callIndex makes the key unique across the whole store.
        const deltaKey = `${runId}:${callIndex}`;
        // Reserve the agent slot synchronously — atomic with the limit/budget gate
        // above (no await in between) — so a parallel() fan-out can't all observe the
        // same agentCount and overshoot maxAgents. (Token budget stays a soft gate:
        // spent accrues after each agent, matching Claude Code; in-flight agents may
        // push slightly past total, then further agent() calls throw.)
        shared.agentCount++;
        const label = requestedLabel || defaultAgentLabel(assignedPhase, shared.agentCount);
        // Longest-unchanged-prefix resume: replay a cached result only while the
        // prefix is still intact — this call's index is before the first changed/new
        // call. Once any call misses, it AND everything after it run live (matching
        // Claude Code's contract), so an edited upstream call never leaves stale
        // downstream results served from the journal.
        // Namespaced the same way as SharedStore's deltaKey (deltaKey IS this
        // exact `${runId}:${callIndex}` string) so a nested workflow()'s
        // callIndex-0 can never accidentally replay the parent's callIndex-0
        // entry, or vice versa (see JournalEntry.runId).
        const cached = options.resumeJournal?.get(deltaKey);
        const hashMatches = cached != null && (cached.hash === callHash || (legacyCallHash !== null && cached.hash === legacyCallHash));
        const cachedEmptyOutput = hashMatches && isEmptyTextAgentResult(cached.result, agentOptions.schema);
        if (hashMatches && !cachedEmptyOutput && callIndex < state.firstMiss) {
            options.onAgentStart?.({
                id: deltaKey,
                label,
                phase: assignedPhase,
                graphId: eventGraphId,
                prompt,
                model: displayModel,
                thinkingLevel: displayThinking,
            });
            options.onAgentEnd?.({
                id: deltaKey,
                label,
                phase: assignedPhase,
                graphId: eventGraphId,
                result: cached.result,
                tokens: 0,
                model: displayModel,
                thinkingLevel: displayThinking,
            });
            // Apply this agent's write delta so live agents later in the run see a
            // consistent store. Additive apply preserves parallel-agent writes that
            // came from higher-callIndex agents finishing before this one.
            if (cached.storeDelta)
                store.applyDelta(cached.storeDelta);
            return cached.result;
        }
        // A genuine miss (no journal entry, or the hash changed) marks where the
        // unchanged prefix ends; this call and every later one then run live.
        if (!hashMatches || cachedEmptyOutput)
            state.firstMiss = Math.min(state.firstMiss, callIndex);
        return limiter(async () => {
            const timeout = agentOptions.timeoutMs !== undefined ? agentOptions.timeoutMs : agentTimeoutMs;
            const retryAttempts = normalizeAgentRetries(agentOptions.retries ?? options.agentRetries ?? 0);
            const maxAttempts = retryAttempts + 1;
            options.onAgentStart?.({ id: deltaKey, label, phase: assignedPhase, graphId: eventGraphId, prompt, model: displayModel, thinkingLevel: displayThinking });
            // Optional per-agent worktree isolation (deterministic name -> stable resume keys).
            // Precedence: explicit call-site isolation > agentDef isolation.
            // Note: passing { isolation: undefined } falls through ?? to the def's value — there
            // is no sentinel to suppress a def's isolation at the call site. Remove the agentType
            // or override with a def that has no isolation field if opt-out is needed.
            let worktree;
            const resolvedIsolation = agentOptions.isolation ?? agentDef?.isolation;
            if (resolvedIsolation === "worktree") {
                worktree = await createWorktree(baseCwd, `${runId}-${callIndex}-${label}`);
                if (!worktree.isolated)
                    log(`isolation ignored for "${label}" (${worktree.reason})`);
            }
            const runCwd = worktree?.isolated ? worktree.cwd : undefined;
            // Captured from the subagent's real session usage; falls back to an
            // estimate when the provider reports no usage (total === 0). Usage is reset
            // per retry attempt so a failed attempt does not double-count the next one.
            let usage;
            const recordTokens = (result) => {
                const tokens = usage && usage.total > 0 ? usage.total : estimateTokens(result) + estimateTokens(prompt);
                if (usage) {
                    shared.tokenUsage.input += usage.input;
                    shared.tokenUsage.output += usage.output;
                    shared.tokenUsage.cost += usage.cost;
                    shared.tokenUsage.cacheRead += usage.cacheRead;
                    shared.tokenUsage.cacheWrite += usage.cacheWrite;
                }
                shared.tokenUsage.total += tokens;
                shared.spent += tokens;
                return tokens;
            };
            try {
                for (let attempt = 1; attempt <= maxAttempts; attempt++) {
                    usage = undefined;
                    const externalSignal = options.signal;
                    let onExternalAbort;
                    let onRunFatal;
                    try {
                        throwIfAborted();
                        // This agent's own fan-out already breached maxAgents while this
                        // call sat queued behind the limiter; bail before spending on the
                        // real API call instead of draining the whole reserved queue.
                        if (batch?.cancelled)
                            throw agentLimitError();
                        // Per-attempt abort: on timeout we abort THIS agent so its session is
                        // disposed and its heavy state (messages, etc.) released, instead of
                        // leaving it streaming in the background — retries would otherwise
                        // stack live sessions on top of each other (#109). Linked to BOTH the
                        // run's external signal (outer abort — pause/stop/Esc) AND
                        // shared.runFatalController (this run's fate has been sealed by a
                        // sibling's non-recoverable error escaping the top-level script — see
                        // SharedRuntime.runFatalController) so an in-flight sibling actually
                        // winds down instead of running to completion on a doomed run. Both
                        // links are torn down per attempt in finally so listeners don't accrue.
                        const agentController = new AbortController();
                        if (isAborted()) {
                            agentController.abort();
                        }
                        else {
                            if (externalSignal) {
                                onExternalAbort = () => agentController.abort();
                                externalSignal.addEventListener("abort", onExternalAbort, { once: true });
                            }
                            onRunFatal = () => agentController.abort();
                            shared.runFatalController.signal.addEventListener("abort", onRunFatal, { once: true });
                        }
                        const runPromise = agentRunner.run(prompt, {
                            label,
                            // Identifiable name for persisted sessions (persistAgentSessions).
                            sessionName: `workflow:${runId} ${label}`,
                            schema: agentOptions.schema,
                            signal: agentController.signal,
                            instructions: buildAgentInstructions(assignedPhase, agentOptions, agentDef, resolvedIsolation),
                            model: modelSpec,
                            thinkingLevel: thinkingSpec,
                            tier: agentOptions.tier,
                            modelRegistry: options.modelRegistry,
                            toolNames: agentDef?.tools,
                            disallowedToolNames: agentDef?.disallowedTools,
                            // Per-agent store tools track this agent's writes by the
                            // run-unique deltaKey so the delta can be journaled and replayed
                            // correctly on resume, even when a nested workflow() run shares
                            // this store concurrently with the parent run.
                            systemTools: createAgentStoreTools(store, deltaKey),
                            cwd: runCwd,
                            onModelResolved: (id) => {
                                displayModel = id;
                                options.onAgentModel?.({
                                    id: deltaKey,
                                    label,
                                    phase: assignedPhase,
                                    graphId: eventGraphId,
                                    model: displayModel ?? null,
                                    thinkingLevel: displayThinking ?? null,
                                });
                            },
                            onThinkingResolved: (level) => {
                                if (level) {
                                    displayThinking = level;
                                    options.onAgentModel?.({
                                        id: deltaKey,
                                        label,
                                        phase: assignedPhase,
                                        graphId: eventGraphId,
                                        model: displayModel ?? null,
                                        thinkingLevel: displayThinking,
                                    });
                                }
                            },
                            onModelFallback: ({ tier, requestedSpec }) => {
                                // Untagged agents' implicit default tier degrading to the session
                                // default must stay visible in the run's own log/event stream, not
                                // just a console.warn (#131) — an explicit model/tier pin instead
                                // throws MODEL_NOT_FOUND and never reaches this callback.
                                log(`default "${tier}" tier model "${requestedSpec}" unavailable — using the session default`);
                            },
                            onUsage: (u) => {
                                usage = u;
                            },
                            // Display-only: never folded into shared.tokenUsage/spent here —
                            // recordTokens() still settles this agent's real spend once, from
                            // the terminal onUsage above.
                            onUsageProgress: options.onAgentUsage
                                ? (u) => {
                                    options.onAgentUsage?.({ id: deltaKey, label, phase: assignedPhase, tokenUsage: u });
                                }
                                : undefined,
                            onHistory: (history) => {
                                options.onAgentHistory?.({ id: deltaKey, label, phase: assignedPhase, history });
                            },
                        });
                        // After a timeout the run() promise still settles later, rejecting with
                        // "aborted" once agentController fires; the race has already resolved,
                        // so swallow that to avoid an unhandled rejection.
                        runPromise.catch(() => { });
                        const result = await withTimeout(runPromise, timeout, label, () => agentController.abort());
                        throwIfAborted();
                        if (isEmptyTextAgentResult(result, agentOptions.schema)) {
                            throw new WorkflowError("Subagent produced no assistant output", WorkflowErrorCode.AGENT_EMPTY_OUTPUT, {
                                recoverable: true,
                                agentLabel: label,
                            });
                        }
                        const tokens = recordTokens(result);
                        options.onAgentJournal?.({
                            index: callIndex,
                            runId,
                            hash: callHash,
                            result,
                            storeDelta: store.commitDelta(deltaKey),
                        });
                        options.onAgentEnd?.({
                            id: deltaKey,
                            label,
                            phase: assignedPhase,
                            graphId: eventGraphId,
                            result,
                            tokens,
                            tokenUsage: usage,
                            worktree: runCwd,
                            model: displayModel,
                            thinkingLevel: displayThinking,
                        });
                        return result;
                    }
                    catch (error) {
                        if (isAborted())
                            throw error;
                        const workflowError = wrapError(error, { agentLabel: label });
                        logger.error(`agent ${label} attempt ${attempt}/${maxAttempts} failed: ${workflowError.message}`);
                        const tokens = recordTokens(null);
                        // This attempt's store writes must not survive it — a failed
                        // attempt shares this call's deltaKey with every other attempt
                        // (retried or not), so without rolling back here its writes would
                        // stay live in the store (visible to concurrently-running sibling
                        // agents) and merge into whatever a later, successful attempt
                        // commits — corrupting both the live run's state and the delta
                        // that resume replay reconstructs from. Unconditional: this
                        // covers the about-to-retry case AND the exhausted/non-recoverable
                        // case, since neither leaves behind a call that "produced" a
                        // result this attempt's writes should be attributed to.
                        store.discardDelta(deltaKey);
                        if (workflowError.recoverable && attempt < maxAttempts) {
                            log(`agent "${label}" attempt ${attempt}/${maxAttempts} failed: ${workflowError.code} ${workflowError.message}; retrying`);
                            // This attempt's spend already accrued into shared.spent/tokenUsage
                            // above (recordTokens) — but it will never reach onAgentEnd (only
                            // the final attempt does), so report it on the dedicated channel
                            // instead (see WorkflowRunOptions.onRetrySpend).
                            options.onRetrySpend?.(tokens);
                            continue;
                        }
                        options.onAgentEnd?.({
                            id: deltaKey,
                            label,
                            phase: assignedPhase,
                            graphId: eventGraphId,
                            result: null,
                            tokens,
                            tokenUsage: usage,
                            worktree: runCwd,
                            model: displayModel,
                            thinkingLevel: displayThinking,
                            error: workflowError.message,
                            errorCode: workflowError.code,
                            recoverable: workflowError.recoverable,
                        });
                        if (workflowError.recoverable) {
                            log(`agent "${label}" exhausted ${maxAttempts} attempt${maxAttempts === 1 ? "" : "s"}: ${workflowError.code} ${workflowError.message}`);
                            return null;
                        }
                        throw workflowError;
                    }
                    finally {
                        // Drop this attempt's abort listeners so they don't accrue one entry
                        // per attempt on the run's signal / runFatalController for the whole
                        // run (#109 hygiene).
                        if (onExternalAbort)
                            externalSignal?.removeEventListener("abort", onExternalAbort);
                        if (onRunFatal)
                            shared.runFatalController.signal.removeEventListener("abort", onRunFatal);
                    }
                }
                return null;
            }
            finally {
                // Always tear down the worktree, even on timeout/abort.
                if (worktree?.isolated)
                    await removeWorktree(worktree);
            }
        });
    };
    const parallel = async (thunks) => {
        throwIfAborted();
        if (!Array.isArray(thunks))
            throw new TypeError("parallel() expects an array of functions");
        if (thunks.some((thunk) => typeof thunk !== "function")) {
            throw new TypeError("parallel() expects an array of functions, not promises. Wrap each call: () => agent(...)");
        }
        // Batch-scoped cancellation: agent() calls made (directly or transitively)
        // from these thunks see this store via fanoutScope.getStore(). A breach in
        // THIS fan-out flips `cancelled` so its own still-queued agents bail, without
        // touching a sibling fan-out running concurrently or an enclosing one.
        const batch = { cancelled: false };
        return fanoutScope.run(batch, () => Promise.all(thunks.map(async (thunk, index) => {
            try {
                return await thunk();
            }
            catch (error) {
                if (isAborted())
                    throw error;
                const workflowError = wrapError(error);
                // Non-recoverable failures (token budget / agent limit exhausted) must
                // halt the whole run, exactly like a directly-awaited agent() — not be
                // swallowed into a null in the result array.
                if (!workflowError.recoverable) {
                    // Only a breached agent cap cancels the rest of this batch; the
                    // token budget stays a soft gate by design (in-flight agents may
                    // finish past it), and other non-recoverable errors don't imply
                    // the rest of the batch is doomed.
                    if (workflowError.code === WorkflowErrorCode.AGENT_LIMIT_EXCEEDED)
                        batch.cancelled = true;
                    throw workflowError;
                }
                log(`parallel[${index}] failed: ${workflowError.message}`);
                return null;
            }
        })));
    };
    const pipeline = async (items, ...stages) => {
        throwIfAborted();
        if (!Array.isArray(items))
            throw new TypeError("pipeline() expects an array as the first argument");
        if (stages.some((stage) => typeof stage !== "function")) {
            throw new TypeError("pipeline() stages must be functions: pipeline(items, item => ..., result => ...)");
        }
        // Batch-scoped cancellation — see parallel() for the rationale.
        const batch = { cancelled: false };
        return fanoutScope.run(batch, () => Promise.all(items.map(async (item, index) => {
            let value = item;
            for (const stage of stages) {
                try {
                    throwIfAborted();
                    value = await stage(value, item, index);
                    throwIfAborted();
                }
                catch (error) {
                    if (isAborted())
                        throw error;
                    const workflowError = wrapError(error);
                    // Non-recoverable failures halt the whole run (see parallel()).
                    if (!workflowError.recoverable) {
                        if (workflowError.code === WorkflowErrorCode.AGENT_LIMIT_EXCEEDED)
                            batch.cancelled = true;
                        throw workflowError;
                    }
                    log(`pipeline[${index}] failed: ${workflowError.message}`);
                    return null;
                }
            }
            return value;
        })));
    };
    // Nested workflow(): run a saved workflow (or a raw script) inline, sharing this
    // run's limiter/counters/budget so the global caps hold. One level deep only.
    const workflowFn = async (nameOrScript, childArgs) => {
        throwIfAborted();
        if (shared.depth >= 1) {
            throw new WorkflowError("workflow() can nest only one level deep", WorkflowErrorCode.SCRIPT_VALIDATION_ERROR, {
                recoverable: false,
            });
        }
        const resolved = options.loadSavedWorkflow?.(String(nameOrScript));
        const childScript = resolved ?? String(nameOrScript);
        const workflowName = String(nameOrScript);
        options.onRuntimeEvent?.({ type: "workflow", stage: "start", name: workflowName, args: childArgs });
        shared.depth++;
        try {
            // Propagate the resumeJournal into the child frame ONLY while the
            // parent's own longest-unchanged-prefix is still intact at the moment
            // of this workflow() call (state.firstMiss === Infinity, i.e. every
            // parent agent()/checkpoint() call BEFORE this one was a cache hit).
            // This is namespacing-safe (see JournalEntry.runId) but namespacing
            // alone is NOT sufficient: SharedStore content itself is not part of
            // any call's hash, so a cached child result was computed against
            // whatever store state the UPSTREAM parent calls had written at the
            // time it originally ran live. If an upstream parent call misses
            // (edited script) and re-runs live, it may write different store
            // values than it did originally — a child cached under the OLD store
            // state would then be replaying a result that's stale with respect to
            // the NEW live state, even though the child's own hash still matches.
            // The prefix contract already treats "this call sits after a miss" as
            // "must run live" for calls within one frame; a nested workflow() is
            // no exception; once anything upstream in the parent has missed, cut
            // the child off from the journal entirely so it runs fully live.
            const prefixIntact = state.firstMiss === Number.POSITIVE_INFINITY;
            const child = await runWorkflow(childScript, {
                ...options,
                args: childArgs,
                sharedRuntime: shared,
                // Propagate the parent's store so nested agents share the same key-value space.
                sharedStore: store,
                resumeJournal: prefixIntact ? options.resumeJournal : undefined,
                resumeFromRunId: undefined,
                // shared.nestedCallSeq, not shared.depth — see its doc comment: depth
                // returns to 0 between sequential sibling calls, which would otherwise
                // mint the same child runId (and hence colliding deltaKeys/event ids)
                // for two different children.
                runId: `${runId}-nested${++shared.nestedCallSeq}`,
                persistLogs: false,
            });
            return child.result;
        }
        finally {
            shared.depth--;
            options.onRuntimeEvent?.({ type: "workflow", stage: "end", name: workflowName, args: childArgs });
        }
    };
    // ── Quality-pattern stdlib: reusable, deterministic helpers built purely on
    // agent()/parallel() (so callSeq ordering stays stable and resume keeps working).
    // Injected as globals so workflow scripts compose them directly. ──
    const VERIFY_SCHEMA = {
        type: "object",
        properties: { real: { type: "boolean" }, reason: { type: "string" } },
        required: ["real"],
    };
    const requireHelperGraph = (helperName, opts) => {
        if (shared.graphMismatch)
            throw shared.graphMismatch;
        const graph = opts && typeof opts === "object" ? opts.graph : undefined;
        if (typeof graph !== "string" || graph.trim() === "") {
            failGraph(`${helperName}() requires options.graph naming a node declared in meta.graph (declared nodes: ${[...graphNodeIds].join(", ")}).`);
        }
        return graph.trim();
    };
    const verify = async (item, opts = {}) => {
        options.onRuntimeEvent?.({ type: "quality", stage: "start", helper: "verify" });
        const graph = requireHelperGraph("verify", opts);
        const reviewers = Math.max(1, opts.reviewers ?? 2);
        const threshold = opts.threshold ?? 0.5;
        const lenses = opts.lens ? (Array.isArray(opts.lens) ? opts.lens : [opts.lens]) : [];
        const claim = typeof item === "string" ? item : JSON.stringify(item);
        const votes = (await parallel(Array.from({ length: reviewers }, (_v, i) => () => agent(`Adversarially review whether the following is REAL/correct. Try to refute it; default to real=false if unsure.${lenses.length ? ` Focus lens: ${lenses[i % lenses.length]}.` : ""}\n\n${claim}`, { label: `verify ${i + 1}`, graph, schema: VERIFY_SCHEMA })))).filter(Boolean);
        const realCount = votes.filter((v) => v?.real).length;
        const verdict = {
            real: votes.length > 0 && realCount / votes.length >= threshold,
            realCount,
            total: votes.length,
            votes,
        };
        options.onRuntimeEvent?.({ type: "quality", stage: "end", helper: "verify" });
        return verdict;
    };
    const JUDGE_SCHEMA = {
        type: "object",
        properties: { score: { type: "number" }, reason: { type: "string" } },
        required: ["score"],
    };
    const judgePanel = async (attempts, opts = {}) => {
        options.onRuntimeEvent?.({ type: "quality", stage: "start", helper: "judgePanel" });
        const graph = requireHelperGraph("judgePanel", opts);
        const judges = Math.max(1, opts.judges ?? 3);
        const rubric = opts.rubric ?? "overall quality and correctness";
        const scored = (await parallel((Array.isArray(attempts) ? attempts : []).map((att, idx) => async () => {
            const text = typeof att === "string" ? att : JSON.stringify(att);
            const js = (await parallel(Array.from({ length: judges }, (_v, j) => () => agent(`Score this candidate from 0 to 1 on: ${rubric}. Reply with the score.\n\nCandidate:\n${text}`, {
                label: `judge ${idx + 1}.${j + 1}`,
                graph,
                schema: JUDGE_SCHEMA,
            })))).filter(Boolean);
            const score = js.length ? js.reduce((s, v) => s + (Number(v?.score) || 0), 0) / js.length : 0;
            return { index: idx, attempt: att, score, judgments: js };
        }))).filter(Boolean);
        // Highest mean score; stable tie-break by input index.
        let best = scored[0];
        for (const s of scored)
            if (s.score > best.score || (s.score === best.score && s.index < best.index))
                best = s;
        options.onRuntimeEvent?.({ type: "quality", stage: "end", helper: "judgePanel" });
        return best;
    };
    const loopUntilDry = async (opts) => {
        if (!opts || typeof opts.round !== "function")
            throw new TypeError("loopUntilDry requires { round: (i) => items[] }");
        const key = opts.key ?? ((x) => JSON.stringify(x));
        const consecutiveEmpty = Math.max(1, opts.consecutiveEmpty ?? 2);
        const maxRounds = opts.maxRounds ?? 50;
        const seen = new Set();
        const all = [];
        let dry = 0;
        for (let r = 0; r < maxRounds && dry < consecutiveEmpty; r++) {
            let items;
            try {
                items = (await opts.round(r)) ?? [];
            }
            catch (error) {
                // Budget / agent-limit exhaustion: return the partial result, don't abort.
                const code = error?.code;
                if (code === WorkflowErrorCode.TOKEN_BUDGET_EXHAUSTED || code === WorkflowErrorCode.AGENT_LIMIT_EXCEEDED)
                    break;
                throw error;
            }
            const fresh = (Array.isArray(items) ? items : []).filter((x) => x != null && !seen.has(key(x)));
            if (!fresh.length) {
                dry++;
                continue;
            }
            dry = 0;
            for (const x of fresh) {
                seen.add(key(x));
                all.push(x);
            }
        }
        return all;
    };
    const COMPLETENESS_SCHEMA = {
        type: "object",
        properties: { complete: { type: "boolean" }, missing: { type: "array", items: { type: "string" } } },
        required: ["complete"],
    };
    const completenessCheck = async (taskArgs, results, opts = {}) => {
        options.onRuntimeEvent?.({ type: "quality", stage: "start", helper: "completenessCheck" });
        const graph = requireHelperGraph("completenessCheck", opts);
        const verdict = await agent(`Given the task and the results gathered so far, list what is still MISSING (modalities not covered, claims unverified, gaps). Be specific and concise.\n\nTask:\n${JSON.stringify(taskArgs)}\n\nResults so far:\n${JSON.stringify(results).slice(0, 4000)}`, { label: "completeness critic", graph, schema: COMPLETENESS_SCHEMA });
        options.onRuntimeEvent?.({ type: "quality", stage: "end", helper: "completenessCheck" });
        return verdict;
    };
    // Thin bounded-retry / validation-gate combinators. Sugar over the for-loop +
    // agent() pattern, but each attempt is a real agent() call so it auto-journals
    // under a stable callSeq (resume-safe). No backoff: there is no timer in the vm
    // and a delay has no resume value. NOTE: attempt N+1's call hash depends on N's
    // live result, so a retry/gate chain cache-miss-cascades on resume (correct).
    const retry = async (thunk, opts = {}) => {
        const attempts = Math.max(1, opts.attempts ?? 3);
        let last;
        for (let i = 0; i < attempts; i++) {
            last = await thunk(i);
            const accepted = !opts.until || opts.until(last);
            options.onRuntimeEvent?.({ type: "control-attempt", helper: "retry", attempt: i + 1, accepted });
            if (accepted)
                return last;
        }
        return last; // attempts exhausted — return the last result (caller inspects it)
    };
    const gate = async (thunk, validator, opts = {}) => {
        const attempts = Math.max(1, opts.attempts ?? 3);
        let feedback;
        let last;
        for (let i = 0; i < attempts; i++) {
            last = await thunk(feedback, i);
            const verdict = await validator(last);
            const accepted = Boolean(verdict?.ok);
            options.onRuntimeEvent?.({ type: "control-attempt", helper: "gate", attempt: i + 1, accepted });
            if (accepted)
                return { ok: true, value: last, attempts: i + 1 };
            feedback = verdict?.feedback; // fed into the next attempt
        }
        return { ok: false, value: last, attempts };
    };
    // Deterministic, journaled, replayable human checkpoint. Spends no tokens, so it
    // is gated on the agent counter + abort (not budget). On resume the human's reply
    // replays by callIndex exactly like a cached agent() — the genuine edge over CC,
    // whose steering is in-session only. Headless (no UI threaded in): takes the
    // declared default and journals THAT, so a detached/background run never hangs.
    const checkpoint = async (promptText, checkpointOptions = {}) => {
        throwIfAborted();
        if (typeof promptText !== "string")
            throw new TypeError("checkpoint(promptText, options?) needs a prompt string");
        if (shared.agentCount >= maxAgents) {
            throw agentLimitError();
        }
        const callIndex = state.callSeq++;
        const callHash = hashCheckpoint(promptText, checkpointOptions);
        // Namespaced by runId like agent()'s deltaKey — see JournalEntry.runId.
        const journalKey = `${runId}:${callIndex}`;
        const cached = options.resumeJournal?.get(journalKey);
        if (cached != null && cached.hash === callHash && callIndex < state.firstMiss) {
            shared.agentCount++;
            return cached.result; // replay the journaled human reply
        }
        if (cached == null || cached.hash !== callHash)
            state.firstMiss = Math.min(state.firstMiss, callIndex);
        shared.agentCount++;
        let reply;
        if (options.confirm) {
            reply = await options.confirm(promptText, checkpointOptions);
        }
        else if (checkpointOptions.headless === "abort") {
            throw new WorkflowError(`checkpoint "${promptText}" needs human input but none is available (headless run)`, WorkflowErrorCode.WORKFLOW_ABORTED, { recoverable: false });
        }
        else {
            reply = checkpointOptions.default ?? true;
        }
        throwIfAborted();
        options.onAgentJournal?.({ index: callIndex, runId, hash: callHash, result: reply });
        return reply;
    };
    const runtimeImplementations = {
        agent,
        parallel,
        pipeline,
        workflow: workflowFn,
        verify,
        judgePanel,
        loopUntilDry,
        completenessCheck,
        retry,
        gate,
        checkpoint,
        log,
        phase,
        args: options.args,
        cwd: options.cwd ?? process.cwd(),
        process: Object.freeze({ cwd: () => options.cwd ?? process.cwd() }),
        budget,
        console: {
            log,
            info: log,
            warn: (m) => log(`[warn] ${String(m)}`),
            error: (m) => log(`[error] ${String(m)}`),
        },
    };
    const { globals: projectGlobals, diagnostics: bindingDiagnostics } = WORKFLOW_CAPABILITY_CONTRACT.assembleRuntimeBindings(runtimeImplementations);
    for (const diagnostic of bindingDiagnostics)
        logger.warn(diagnostic.message);
    const context = vm.createContext({
        ...projectGlobals,
        // Object/Array/JSON/Math/Date/Promise/Set/Map/etc. come from the vm realm
        // itself — we deliberately do NOT inject host built-ins, whose .constructor
        // would be the host Function (a determinism-guard bypass). Math/Date are
        // neutered in-realm by DETERMINISM_PRELUDE below.
    });
    const wrapped = `${DETERMINISM_PRELUDE}\n(async () => {\n${body}\n})()`;
    try {
        const result = await new vm.Script(wrapped, { filename: `${meta.name || "workflow"}.js` }).runInContext(context);
        const coverageMismatch = graphCoverageMismatch(graphRefs, executedGraphIds, meta);
        if (coverageMismatch)
            failGraph(coverageMismatch);
        if (shared.graphMismatch)
            throw shared.graphMismatch;
        // Persist logs
        const logFile = logger.persist();
        if (logFile) {
            log(`Logs persisted to ${logFile}`);
        }
        // Emit final token usage
        options.onTokenUsage?.(shared.tokenUsage);
        return {
            meta,
            result: result,
            logs: state.logs,
            phases: state.phases,
            agentCount: shared.agentCount,
            durationMs: Date.now() - started,
            runId,
            tokenUsage: shared.tokenUsage,
        };
    }
    catch (error) {
        // This error just escaped THIS frame's own vm script execution completely
        // uncaught. For the top-level frame that means nothing anywhere in the
        // whole call chain (this script, any enclosing try/catch around a nested
        // workflow()/parallel()/agent()) caught it — the run's fate is genuinely
        // sealed now (see SharedRuntime.runFatalController). Sealing it here, not
        // inside agent()/parallel(), is what preserves parallel()'s "a thrown
        // thunk resolves to null without failing the others" contract and a
        // script's own try/catch around agent()/workflow(): both those cases are
        // swallowed well before an error would ever reach this catch. A NESTED
        // frame reaching here does NOT seal anything — the parent script may still
        // catch workflow()'s rejection and continue, so only isTopLevelRun acts.
        // Idempotent: if this is already an intentional pause/stop (options.signal
        // aborted) or a second escape after the fatal signal already fired,
        // aborting an already-aborted controller is a no-op.
        //
        // This also fires on a PROVIDER_USAGE_LIMIT escape (a quota/rate-limit
        // hit), not just a genuine bug — that error is non-recoverable too (see
        // errors.ts), so it escapes exactly like any other run-fatal error and
        // seals the same way. Deliberate tradeoff: any sibling still in flight
        // when the quota was hit gets aborted rather than allowed to finish and
        // journal — this stops burning an already-exhausted budget right now, at
        // the cost of that sibling's work being thrown away and re-run live when
        // the paused run resumes (it was never journaled, so it isn't cached).
        if (isTopLevelRun)
            shared.runFatalController.abort();
        throw error;
    }
    finally {
        // Only the top-level frame drains/disposes (see isTopLevelRun) — a nested
        // workflow()'s in-flight agents are still tracked in this SAME shared set
        // and get drained once, here, when the whole run finishes.
        if (isTopLevelRun) {
            // Wait out every agent() call spawned anywhere in this run — including
            // ones the script never awaited — before the store goes away. Without
            // this, a forgotten `await agent(...)` could keep mutating store/journal
            // state after the run is marked complete/failed and torn down. Loop
            // (not a single Promise.allSettled) because draining can itself let a
            // still-running call schedule further work that adds to the set.
            //
            // Caveat: this can block indefinitely. A run-fatal abort (see the catch
            // above) aborts the AbortSignal passed to each in-flight agent, but that
            // is cooperative — an agent runner that ignores its signal (or one still
            // waiting out a real subagent process that won't die) never settles on
            // its own. Combined with agentTimeoutMs: null (no hard timeout, the
            // default), a single hung, signal-ignoring, un-awaited agent() call can
            // wedge this drain — and therefore the whole run's completion — forever.
            // Configure a finite agentTimeoutMs (run- or per-agent-level) for any
            // workflow where this is a real risk; there is no drain-side timeout.
            if (shared.inFlight.size > 0) {
                log(`waiting for ${shared.inFlight.size} outstanding agent() call(s) to settle before this run completes`);
            }
            while (shared.inFlight.size > 0) {
                await Promise.allSettled(Array.from(shared.inFlight));
            }
            store.dispose();
        }
    }
}
export function parseWorkflowScript(script) {
    if (DETERMINISM_BLOCKLIST.test(script)) {
        throw new WorkflowError("Workflow scripts must be deterministic: Date.now()/Math.random()/new Date() are unavailable", WorkflowErrorCode.SCRIPT_VALIDATION_ERROR, { recoverable: false });
    }
    const ast = parse(script, {
        ecmaVersion: "latest",
        sourceType: "module",
        allowAwaitOutsideFunction: true,
        allowReturnOutsideFunction: true,
        ranges: false,
    });
    const first = ast.body?.[0];
    if (first?.type !== "ExportNamedDeclaration") {
        throw new WorkflowError("`export const meta = { name, description, phases }` must be the first statement in the script", WorkflowErrorCode.SCRIPT_VALIDATION_ERROR, { recoverable: false });
    }
    const declaration = first.declaration;
    if (declaration?.type !== "VariableDeclaration" || declaration.kind !== "const") {
        throw new WorkflowError("meta export must be `export const meta = ...`", WorkflowErrorCode.SCRIPT_VALIDATION_ERROR, {
            recoverable: false,
        });
    }
    if (declaration.declarations.length !== 1) {
        throw new WorkflowError("meta export must declare only `meta`", WorkflowErrorCode.SCRIPT_VALIDATION_ERROR, {
            recoverable: false,
        });
    }
    const declarator = declaration.declarations[0];
    if (declarator.id?.type !== "Identifier" || declarator.id.name !== "meta") {
        throw new WorkflowError("meta export must declare `meta`", WorkflowErrorCode.SCRIPT_VALIDATION_ERROR, {
            recoverable: false,
        });
    }
    if (!declarator.init)
        throw new WorkflowError("meta must have a literal value", WorkflowErrorCode.SCRIPT_VALIDATION_ERROR, {
            recoverable: false,
        });
    const meta = evaluateLiteral(declarator.init, "meta");
    validateMeta(meta);
    const graphRefs = validateGraphBindings(ast, meta, script);
    return {
        meta,
        body: script.slice(0, first.start) + script.slice(first.end),
        graphRefs,
    };
}
function graphValidationError(message) {
    return new WorkflowError(`Workflow graph mismatch: ${message} Fix the script and call workflow again.`, WorkflowErrorCode.SCRIPT_VALIDATION_ERROR, { recoverable: false });
}
function lineOfOffset(script, offset) {
    let line = 1;
    for (let i = 0; i < offset && i < script.length; i++) {
        if (script.charCodeAt(i) === 10)
            line++;
    }
    return line;
}
function staticStringLiteral(node) {
    if (!node)
        return null;
    if (node.type === "Literal" && typeof node.value === "string")
        return node.value;
    if (node.type === "TemplateLiteral" && node.expressions.length === 0) {
        return node.quasis.map((quasi) => quasi.value.cooked ?? quasi.value.raw).join("");
    }
    return null;
}
function validateGraphBindings(ast, meta, script) {
    const declaredIds = new Set(meta.graph.nodes.map((node) => node.id));
    const referencedIds = new Set();
    let hasDynamicBindings = false;
    const declaredText = [...declaredIds].join(", ");
    const where = (node) => `line ${lineOfOffset(script, node.start ?? 0)}`;
    const inspectOptions = (callName, options, node) => {
        if (!options) {
            throw graphValidationError(`${callName} at ${where(node)} must pass options with graph: "<node-id>" naming a node declared in meta.graph (declared nodes: ${declaredText}).`);
        }
        if (options.type === "SpreadElement") {
            hasDynamicBindings = true;
            return;
        }
        if (options.type !== "ObjectExpression") {
            if (options.type === "Literal" && (options.value === null || typeof options.value !== "object")) {
                throw graphValidationError(`${callName} at ${where(node)} must pass an options object with graph: "<node-id>" naming a node declared in meta.graph (declared nodes: ${declaredText}).`);
            }
            hasDynamicBindings = true;
            return;
        }
        let graphProp = null;
        let hasSpread = false;
        for (const prop of options.properties) {
            if (prop.type === "SpreadElement") {
                hasSpread = true;
                continue;
            }
            if (prop.type !== "Property")
                continue;
            const key = prop.key;
            const isGraphKey = (!prop.computed && ((key.type === "Identifier" && key.name === "graph") || (key.type === "Literal" && key.value === "graph"))) ||
                (prop.computed && key.type === "Literal" && key.value === "graph");
            if (isGraphKey)
                graphProp = prop;
        }
        if (!graphProp) {
            if (hasSpread) {
                hasDynamicBindings = true;
                return;
            }
            throw graphValidationError(`${callName} at ${where(node)} is missing graph: "<node-id>"; every agent() call must reference a node declared in meta.graph (declared nodes: ${declaredText}).`);
        }
        const literal = staticStringLiteral(graphProp.value);
        if (literal === null) {
            const valueNode = graphProp.value;
            if (valueNode?.type === "Literal" || (valueNode?.type === "TemplateLiteral" && valueNode.expressions.length === 0)) {
                throw graphValidationError(`${callName} at ${where(node)} has a non-string graph value; use a node id declared in meta.graph (declared nodes: ${declaredText}).`);
            }
            hasDynamicBindings = true;
            return;
        }
        const id = literal.trim();
        if (!id) {
            throw graphValidationError(`${callName} at ${where(node)} has an empty graph node id (declared nodes: ${declaredText}).`);
        }
        if (!declaredIds.has(id)) {
            throw graphValidationError(`${callName} at ${where(node)} references graph node "${id}" which is not declared in meta.graph (declared nodes: ${declaredText}).`);
        }
        referencedIds.add(id);
    };
    const visit = (node) => {
        if (!node || typeof node !== "object")
            return;
        if (Array.isArray(node)) {
            for (const item of node)
                visit(item);
            return;
        }
        if (node.type === "CallExpression" && node.callee?.type === "Identifier") {
            const name = node.callee.name;
            if (name === "agent") {
                if (node.arguments.some((arg) => arg?.type === "SpreadElement")) {
                    hasDynamicBindings = true;
                }
                else {
                    inspectOptions("agent() call", node.arguments[1], node);
                }
            }
            else if (name === "verify" || name === "judgePanel" || name === "completenessCheck") {
                const optionsIndex = name === "completenessCheck" ? 2 : 1;
                if (node.arguments.some((arg) => arg?.type === "SpreadElement")) {
                    hasDynamicBindings = true;
                }
                else {
                    inspectOptions(`${name}() call`, node.arguments[optionsIndex], node);
                }
            }
        }
        for (const [key, value] of Object.entries(node)) {
            if (key === "start" || key === "end" || key === "loc")
                continue;
            if (value && typeof value === "object")
                visit(value);
        }
    };
    visit(ast);
    if (!hasDynamicBindings) {
        const unused = [...declaredIds].filter((id) => !referencedIds.has(id));
        if (unused.length > 0) {
            throw graphValidationError(`meta.graph declares node(s) ${unused.map((id) => JSON.stringify(id)).join(", ")} that are not referenced by any agent() call (referenced nodes: ${[...referencedIds].join(", ") || "none"}). Bind every declared node to an agent() call or remove it from meta.graph.`);
        }
    }
    return { referencedNodeIds: [...referencedIds], hasDynamicBindings };
}
function graphCoverageMismatch(graphRefs, executedGraphIds, meta) {
    const covered = new Set([...(graphRefs.referencedNodeIds ?? []), ...executedGraphIds]);
    const unused = meta.graph.nodes.map((node) => node.id).filter((id) => !covered.has(id));
    if (unused.length > 0) {
        return `meta.graph declares node(s) ${unused.map((id) => JSON.stringify(id)).join(", ")} but no agent() call used them in this run. Bind each declared node to an agent() call or remove it from meta.graph.`;
    }
    return null;
}
function evaluateLiteral(node, path) {
    switch (node.type) {
        case "ObjectExpression": {
            const out = {};
            for (const prop of node.properties) {
                if (prop.type === "SpreadElement")
                    throw new Error(`spread not allowed in ${path}`);
                if (prop.type !== "Property")
                    throw new Error(`only plain properties allowed in ${path}`);
                if (prop.computed)
                    throw new Error(`computed keys not allowed in ${path}`);
                if (prop.kind !== "init" || prop.method)
                    throw new Error(`methods/accessors not allowed in ${path}`);
                const key = propertyKey(prop.key, path);
                if (key === "__proto__" || key === "constructor" || key === "prototype") {
                    throw new Error(`reserved key name not allowed in ${path}: ${key}`);
                }
                out[key] = evaluateLiteral(prop.value, `${path}.${key}`);
            }
            return out;
        }
        case "ArrayExpression":
            return node.elements.map((element, index) => {
                if (!element)
                    throw new Error(`sparse arrays not allowed in ${path}`);
                if (element.type === "SpreadElement")
                    throw new Error(`spread not allowed in ${path}`);
                return evaluateLiteral(element, `${path}[${index}]`);
            });
        case "Literal":
            return node.value;
        case "TemplateLiteral":
            if (node.expressions.length > 0)
                throw new Error(`template interpolation not allowed in ${path}`);
            return node.quasis.map((quasi) => quasi.value.cooked ?? quasi.value.raw).join("");
        case "UnaryExpression":
            if (node.operator === "-" && node.argument?.type === "Literal" && typeof node.argument.value === "number") {
                return -node.argument.value;
            }
            throw new Error(`only negative-number unary allowed in ${path}`);
        default:
            throw new Error(`non-literal node type in ${path}: ${node.type}`);
    }
}
function propertyKey(node, path) {
    if (node.type === "Identifier")
        return node.name;
    if (node.type === "Literal" && (typeof node.value === "string" || typeof node.value === "number"))
        return String(node.value);
    throw new Error(`unsupported key type in ${path}: ${node.type}`);
}
function validateMeta(meta) {
    if (!meta || typeof meta !== "object")
        throw new Error("meta must be an object");
    const value = meta;
    if (typeof value.name !== "string" || !value.name.trim())
        throw new Error("meta.name must be a non-empty string");
    if (typeof value.description !== "string" || !value.description.trim())
        throw new Error("meta.description must be a non-empty string");
    if (value.model !== undefined && typeof value.model !== "string")
        throw new Error("meta.model must be a string");
    if (value.phases !== undefined) {
        if (!Array.isArray(value.phases))
            throw new Error("meta.phases must be an array");
        for (const phase of value.phases) {
            if (!phase || typeof phase !== "object" || typeof phase.title !== "string") {
                throw new Error("each meta phase must have a title string");
            }
        }
    }
    if (value.graph === undefined) {
        throw graphValidationError("meta.graph is required: declare nodes and edges for the workflow and set graph: \"<node-id>\" on every agent() call.");
    }
    validateGraph(value.graph);
}
function validateGraph(graph) {
    if (!graph || typeof graph !== "object")
        throw new Error("meta.graph must be an object");
    const value = graph;
    if (!Array.isArray(value.nodes) || value.nodes.length === 0) {
        throw new Error("meta.graph.nodes must be a non-empty array");
    }
    if (!Array.isArray(value.edges))
        throw new Error("meta.graph.edges must be an array");
    const ids = new Set();
    for (const node of value.nodes) {
        if (!node || typeof node !== "object")
            throw new Error("each meta.graph node must be an object");
        if (typeof node.id !== "string" || node.id.trim() === "") {
            throw new Error("each meta.graph node needs a non-empty id");
        }
        // Node ids are matched exactly by agent({ graph }) and by Studio's graph
        // view. A padded declaration can never match the trimmed call-site id, so
        // reject the declaration instead of silently storing an unreachable node.
        if (node.id !== node.id.trim()) {
            throw new Error(`meta.graph node id must not have surrounding whitespace: ${JSON.stringify(node.id)}`);
        }
        if (ids.has(node.id))
            throw new Error(`duplicate meta.graph node id: ${node.id}`);
        ids.add(node.id);
        if (node.label !== undefined && typeof node.label !== "string") {
            throw new Error(`meta.graph node "${node.id}" label must be a string`);
        }
        if (node.phase !== undefined && typeof node.phase !== "string") {
            throw new Error(`meta.graph node "${node.id}" phase must be a string`);
        }
        if (node.kind !== undefined && node.kind !== "work" && node.kind !== "decision") {
            throw new Error(`meta.graph node "${node.id}" kind must be "work" or "decision"`);
        }
        if (node.model !== undefined) {
            if (typeof node.model !== "string" || node.model.trim() === "") {
                throw new Error(`meta.graph node "${node.id}" model must be a non-empty string`);
            }
            const suffix = splitModelSpecThinking(node.model).thinkingLevel;
            if (typeof node.thinkingLevel === "string" && suffix !== undefined && node.thinkingLevel.trim() !== suffix) {
                throw new Error(`meta.graph node "${node.id}" thinkingLevel conflicts with the thinking suffix in its model`);
            }
        }
        if (node.thinkingLevel !== undefined) {
            const level = typeof node.thinkingLevel === "string" ? node.thinkingLevel.trim() : "";
            if (!isConfiguredThinkingLevel(level)) {
                throw new Error(`meta.graph node "${node.id}" thinkingLevel must be one of ${CONFIGURED_THINKING_LEVELS.join(", ")}`);
            }
        }
    }
    for (const edge of value.edges) {
        if (!edge || typeof edge !== "object")
            throw new Error("each meta.graph edge must be an object");
        if (typeof edge.from !== "string" || !ids.has(edge.from)) {
            throw new Error(`meta.graph edge from unknown node: ${String(edge.from)}`);
        }
        if (typeof edge.to !== "string" || !ids.has(edge.to)) {
            throw new Error(`meta.graph edge to unknown node: ${String(edge.to)}`);
        }
        if (edge.label !== undefined && typeof edge.label !== "string") {
            throw new Error("meta.graph edge label must be a string");
        }
        if (edge.kind !== undefined && edge.kind !== "flow" && edge.kind !== "loop") {
            throw new Error('meta.graph edge kind must be "flow" or "loop"');
        }
    }
}
function createLimiter(limit) {
    let active = 0;
    const queue = [];
    const next = () => {
        active--;
        queue.shift()?.();
    };
    return async (fn) => {
        if (active >= limit)
            await new Promise((resolve) => queue.push(resolve));
        active++;
        try {
            return await fn();
        }
        finally {
            next();
        }
    };
}
function defaultAgentLabel(phase, index) {
    return phase ? `${phase} agent ${index}` : `agent ${index}`;
}
/**
 * Stable identity hash for a checkpoint() call — a cache miss on resume when
 * anything that could change its outcome changes. Must cover every
 * CheckpointOptions field that participates in the outcome, not just
 * promptText/kind/choices:
 *   - `default` and `headless` decide the reply in the headless (no `confirm`
 *     threaded in) path — a script edited to change either must not resume
 *     with the OLD default/behavior's stale journaled reply.
 *   - `timeoutMs` bounds the interactive prompt; a host `confirm` may itself
 *     fall back to `default` when the human doesn't answer in time, so it can
 *     also affect the outcome and is included for the same reason.
 * NOTE: widening this hash is a one-time invalidation of any checkpoint
 * answers already persisted under the old (narrower) hash — on the first
 * resume after upgrading, those checkpoints will cache-miss and re-prompt (or
 * re-apply the default) once, live. That's intentional: a silently-stale
 * cached decision from before the identity surface was fixed is worse than a
 * one-time re-ask.
 */
function hashCheckpoint(promptText, options) {
    const identity = JSON.stringify({
        promptText,
        kind: options.kind ?? "confirm",
        choices: options.choices ?? null,
        default: options.default ?? null,
        headless: options.headless ?? "default",
        timeoutMs: options.timeoutMs ?? null,
    });
    return createHash("sha256").update(identity).digest("hex");
}
function hashAgentCall(prompt, model, phase, options, agentDefKey, thinkingLevel) {
    // Keep the pre-thinking-level field order and omit the key when no thinking
    // level was set: journals written by older versions must keep replaying
    // instead of re-running every completed agent once after an upgrade.
    const identity = JSON.stringify({
        prompt,
        model: model ?? null,
        tier: options.tier ?? null,
        phase: phase ?? null,
        agentType: options.agentType ?? null,
        // Resolved definition (tools/model/prompt) so editing an agent .md invalidates
        // this call's cached result on a later resume.
        agentDef: agentDefKey,
        schema: options.schema ?? null,
        ...(thinkingLevel !== undefined && thinkingLevel !== null ? { thinkingLevel } : {}),
    });
    return createHash("sha256").update(identity).digest("hex");
}
function buildAgentInstructions(phase, options, def, resolvedIsolation) {
    const lines = [];
    // A resolved agentType binds a real role prompt (the definition body). Only
    // fall back to the prose hint when the agentType named no known definition.
    if (def?.prompt)
        lines.push(def.prompt);
    else if (options.agentType)
        lines.push(`Act as workflow subagent type: ${options.agentType}`);
    if (phase)
        lines.push(`Workflow phase: ${phase}`);
    // Use resolvedIsolation so the annotation fires whether isolation came from
    // the call site or from the agentDef's isolation field.
    if (resolvedIsolation)
        lines.push(`Requested isolation: ${resolvedIsolation}`);
    // Note: options.model is applied for real via the session, not injected as prose.
    return lines.length ? lines.join("\n\n") : undefined;
}
function isEmptyTextAgentResult(result, schema) {
    return schema === undefined && typeof result === "string" && result.trim().length === 0;
}
function estimateTokens(value) {
    return Math.ceil(JSON.stringify(value ?? "").length / 4);
}
function normalizeConcurrency(value) {
    if (typeof value !== "number" || !Number.isFinite(value) || value < 1)
        return 1;
    return Math.min(MAX_CONCURRENCY, Math.floor(value));
}
function normalizeAgentRetries(value) {
    if (typeof value !== "number" || !Number.isFinite(value) || value < 0)
        return 0;
    return Math.min(MAX_AGENT_RETRIES, Math.floor(value));
}
/**
 * Run a promise with a timeout.
 *
 * `onTimeout` fires when the deadline hits, BEFORE the timeout rejection wins the
 * race — the caller uses it to abort the underlying work (e.g. the subagent
 * session) so it can release its resources instead of streaming on in the
 * background with the whole session graph (messages, etc.) retained (#109). The
 * losing promise still settles later; the caller must swallow its rejection.
 */
async function withTimeout(promise, ms, label, onTimeout) {
    if (ms === null)
        return promise;
    let timeoutId;
    const timeoutPromise = new Promise((_, reject) => {
        timeoutId = setTimeout(() => {
            try {
                onTimeout?.();
            }
            catch {
                // Best-effort cleanup; never let it mask the timeout error.
            }
            reject(new WorkflowError(`Agent "${label}" timed out after ${ms}ms; raise or omit timeoutMs/agentTimeoutMs to allow longer runs`, WorkflowErrorCode.AGENT_TIMEOUT, { recoverable: true }));
        }, ms);
    });
    try {
        return await Promise.race([promise, timeoutPromise]);
    }
    finally {
        if (timeoutId)
            clearTimeout(timeoutId);
    }
}
