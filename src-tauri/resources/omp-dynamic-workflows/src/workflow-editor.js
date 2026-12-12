/**
 * "Workflows mode" keyword trigger: while the submitted message contains the
 * bounded word `workflow`/`workflows` (or a configured custom trigger word),
 * the turn is marked as armed and a hidden context note tells the model it may
 * use the workflow tool. Detection is purely textual (`event.text` on the
 * `input` hook) — it does not depend on, or own, the host's editor component.
 * The user's message itself is never rewritten.
 */
import { DEFAULT_KEYWORD_TRIGGER_WORD, normalizeKeywordTriggerWord, } from "./config.js";
import { effortDirective, isSubstantive, } from "./effort-command.js";
import { loadWorkflowSettings, saveWorkflowSettings, } from "./workflow-settings.js";
import { classifySemanticWorkflowIntent, matchesKeywordTriggers, resolveHeuristicSettings, resolveSemanticSettings, resolveTriggerMode, resolveTriggerWords, scoreHeuristicWorkflowIntent, } from "./workflow-trigger.js";
// Re-exported for the extension barrel and older callers; the implementations
// now live in workflow-trigger.ts so the editor, commands, and classifier share
// one boundary-regex definition.
export { endsWithTrigger, hasTrigger } from "./workflow-trigger.js";
/**
 * Appended to the effort-path directive: standing `/effort` arms on every
 * substantive message, so the model must be told it can decline the workflow on
 * a conversational or trivial turn (mirrors "solo only on conversational turns").
 */
export const EFFORT_CONVERSATIONAL_ESCAPE = "This turn was armed by standing effort mode, not by an explicit workflow request: if it is conversational or trivial, skip the workflow and just respond directly.";
/** The one-line, truthful "why armed" clause for each arming path. */
function armReasonClause(reason) {
    switch (reason) {
        case "keyword":
            return "you typed the workflow trigger word, which counts as an explicit opt-in to multi-agent orchestration";
        case "effort":
            return "standing effort mode armed this turn (you did not explicitly ask for a workflow)";
        case "heuristic":
            return "a local heuristic recognized a multi-step orchestration request (no model was consulted)";
        case "semantic":
            return "a bounded semantic check (fast model) judged this a multi-step orchestration request (you did not type the trigger word)";
    }
}
/**
 * The #89 reassurance shared by every arming banner: a background run ENDING the
 * turn is expected, not a stall — the result auto-delivers back — so the model
 * shouldn't feel it must stay and block, nor avoid the tool to stay interactive.
 * Names when `background:false` is the right call (user waiting inline).
 */
const BACKGROUND_DELIVERY_REASSURANCE = "If you do call `workflow`, it runs in the background by default: this turn will end and the result is delivered back into the conversation automatically when it finishes — that's expected, not a stall, so you do not need to stay and block. Only pass background:false if the user is waiting for the result inline in this same turn.";
/** Custom message type for the hidden, model-only arming note. */
export const WORKFLOW_ARMED_MESSAGE_TYPE = "workflow-armed";
/**
 * The hidden context note injected when workflows mode is ARMED by a HEURISTIC
 * path — the keyword trigger or standing `/effort`. (The explicit `/workflows
 * run` command uses {@link buildForcedWorkflowPrompt} instead.)
 *
 * This is a `before_agent_start` custom message with `display: false`, not text
 * appended to the user's message: the model sees the authorization, while the
 * chat bubble stays exactly what the user typed. The old text transform leaked
 * the whole banner into every armed user bubble.
 *
 * This authorizes — it does not force. Arming is a confirmed opt-in signal that
 * lifts the always-on "do not call the tool" gate for THIS message; the model
 * still decides whether the message is actually a request to do work (→ call the
 * `workflow` tool) or just talk about workflows (→ answer directly). The banner
 * therefore (1) LEADS with the decision boundary (question/trivial → answer
 * directly; a real decomposable request → call `workflow`); (2) states the
 * truthful opt-in `reason` for THIS path; and (3) carries the #89
 * background/deliver-back reassurance so an ending turn reads as expected.
 *
 * `extraDirective` (e.g. an effort-tier nudge + EFFORT_CONVERSATIONAL_ESCAPE) is
 * appended when present.
 */
export function buildArmedWorkflowDirective(opts = {}) {
    const reason = opts.reason ?? "keyword";
    const lines = [
        "[workflows mode armed. Decide first: if this message is a question, a trivial task, or",
        "just talk (about workflows, this repo, or the tool itself), answer it directly and stay",
        "conversational — arming authorizes the tool, it does not force it. If it is a real,",
        "decomposable request to do work, handle it by calling the `workflow` tool: write a script",
        "that fans the task out across subagents via agent()/parallel()/pipeline().",
        `Why this turn is armed: ${armReasonClause(reason)}.`,
        BACKGROUND_DELIVERY_REASSURANCE + "]",
    ];
    if (opts.extraDirective)
        lines.push("", opts.extraDirective);
    return lines.join("\n");
}
/**
 * The directive for the explicit `/workflows run <prompt>` command. Unlike the
 * heuristic {@link buildArmedWorkflowDirective}, `/workflows run` is a
 * maximal-intent command — the user typed a command whose whole purpose is to
 * execute a workflow now — so it does NOT get the "if it's a question, just
 * answer" escape. It still avoids the old MUST/ONLY forcing language (which
 * caused #88/#89) and still carries the #89 background/deliver-back reassurance
 * so an ending turn reads as expected. `extraDirective` (e.g. a standing
 * effort-tier nudge) is appended.
 */
export function buildForcedWorkflowPrompt(text, extraDirective) {
    const lines = [
        text,
        "",
        "---",
        "[/workflows run — you ran an explicit command to execute a workflow for this request.",
        "Call the `workflow` tool now: write a script that fans this task out across subagents",
        "via agent()/parallel()/pipeline(). (This is a direct command, not a heuristic guess, so",
        "do not answer in prose instead of running the workflow.)",
        BACKGROUND_DELIVERY_REASSURANCE + "]",
    ];
    if (extraDirective)
        lines.push("", extraDirective);
    return lines.join("\n");
}
/** The exact name of the workflow tool that workflows mode forces. */
export const WORKFLOW_TOOL_NAME = "workflow";
export function registerWorkflowTriggerCommand(pi, state, settingsStore = DEFAULT_SETTINGS_STORE) {
    pi.registerCommand?.("workflows-trigger", {
        description: "Workflow trigger: on | off | mode <keyword|heuristic|semantic|hybrid> | words | add <word> | remove <word> | set <word> | reset | status",
        async handler(args, _ctx) {
            const raw = args.trim();
            const [command = "status", ...rest] = raw.split(/\s+/);
            const arg = command.toLowerCase();
            const say = (content) => pi.sendMessage({
                customType: "workflows-trigger",
                content,
                display: true,
            });
            if (arg === "on") {
                state.keywordTriggerEnabled = true;
                state.suppressedKeywordText = undefined;
                const saved = persistWorkflowTriggerSettings(settingsStore, {
                    keywordTriggerEnabled: true,
                });
                await say(saved
                    ? `Workflows auto-trigger on — mentioning ${triggerDisplayName(state.keywordTriggerWords)} in an interactive message can arm workflows mode. Saved for new sessions.`
                    : "Workflows auto-trigger on for this session, but the preference could not be saved.");
                return;
            }
            if (arg === "off") {
                state.keywordTriggerEnabled = false;
                state.active = false;
                state.suppressedKeywordText = undefined;
                const saved = persistWorkflowTriggerSettings(settingsStore, {
                    keywordTriggerEnabled: false,
                });
                await say(saved
                    ? `Workflows auto-trigger off — messages can mention ${triggerDisplayName(state.keywordTriggerWords)} without auto-arming workflows mode. Saved for new sessions. Use /workflows-trigger on to restore.`
                    : "Workflows auto-trigger off for this session, but the preference could not be saved. Use /workflows-trigger on to restore.");
                return;
            }
            if (arg === "mode") {
                const requested = (rest[0] ?? "").toLowerCase();
                if (!requested) {
                    await say(`Workflow trigger mode is "${state.triggerMode}". Usage: /workflows-trigger mode keyword | heuristic | semantic | hybrid`);
                    return;
                }
                if (!isTriggerModeValue(requested)) {
                    await say(`Invalid mode "${requested}". Use keyword | heuristic | semantic | hybrid.`);
                    return;
                }
                state.triggerMode = requested;
                state.suppressedKeywordText = undefined;
                const saved = persistWorkflowTriggerSettings(settingsStore, {
                    triggerMode: requested,
                });
                await say(saved
                    ? `Workflow trigger mode set to "${requested}". Saved for new sessions.`
                    : `Workflow trigger mode set to "${requested}" for this session, but the preference could not be saved.`);
                return;
            }
            if (arg === "words") {
                await say(`Workflow trigger words: ${state.keywordTriggerWords.map((word) => `"${word}"`).join(", ")}. Usage: /workflows-trigger add <word> | remove <word> | set <word> | reset`);
                return;
            }
            if (arg === "add") {
                const word = normalizeKeywordTriggerWord(rest.join(" "));
                if (!word) {
                    await say('Invalid trigger word. Use a non-empty term with no spaces and no leading "/", e.g. /workflows-trigger add ship');
                    return;
                }
                if (state.keywordTriggerWords.some((existing) => existing.toLowerCase() === word.toLowerCase())) {
                    await say(`"${word}" is already a workflow trigger word.`);
                    return;
                }
                const words = [...state.keywordTriggerWords, word];
                applyTriggerWords(state, words);
                const saved = persistWorkflowTriggerSettings(settingsStore, {
                    keywordTriggerWords: words,
                    keywordTriggerWord: words[0],
                });
                await say(saved
                    ? `Added workflow trigger word "${word}". Saved for new sessions.`
                    : `Added workflow trigger word "${word}" for this session, but the preference could not be saved.`);
                return;
            }
            if (arg === "remove") {
                const word = normalizeKeywordTriggerWord(rest.join(" "));
                if (!word) {
                    await say('Invalid trigger word. Use a non-empty term with no spaces and no leading "/", e.g. /workflows-trigger remove ship');
                    return;
                }
                const remaining = state.keywordTriggerWords.filter((existing) => existing.toLowerCase() !== word.toLowerCase());
                if (remaining.length === state.keywordTriggerWords.length) {
                    await say(`"${word}" is not a workflow trigger word.`);
                    return;
                }
                const words = remaining.length > 0 ? remaining : [DEFAULT_KEYWORD_TRIGGER_WORD];
                applyTriggerWords(state, words);
                const saved = persistWorkflowTriggerSettings(settingsStore, {
                    keywordTriggerWords: words,
                    keywordTriggerWord: words[0],
                });
                await say(saved
                    ? remaining.length > 0
                        ? `Removed workflow trigger word "${word}". Saved for new sessions.`
                        : `Removed workflow trigger word "${word}"; the last word resets to "workflow". Saved for new sessions.`
                    : `Removed workflow trigger word "${word}" for this session, but the preference could not be saved.`);
                return;
            }
            if (arg === "set") {
                const requested = rest.join(" ");
                const keywordTriggerWord = normalizeKeywordTriggerWord(requested);
                if (!keywordTriggerWord) {
                    await say('Invalid trigger word. Use a non-empty term with no spaces and no leading "/", e.g. /workflows-trigger set pi-workflow');
                    return;
                }
                applyTriggerWords(state, [keywordTriggerWord]);
                const saved = persistWorkflowTriggerSettings(settingsStore, {
                    keywordTriggerWord,
                    keywordTriggerWords: [keywordTriggerWord],
                });
                await say(saved
                    ? `Workflows keyword trigger word set to "${keywordTriggerWord}". Saved for new sessions.`
                    : `Workflows keyword trigger word set to "${keywordTriggerWord}" for this session, but the preference could not be saved.`);
                return;
            }
            if (arg === "reset") {
                applyTriggerWords(state, [DEFAULT_KEYWORD_TRIGGER_WORD]);
                const saved = persistWorkflowTriggerSettings(settingsStore, {
                    keywordTriggerWord: DEFAULT_KEYWORD_TRIGGER_WORD,
                    keywordTriggerWords: [DEFAULT_KEYWORD_TRIGGER_WORD],
                });
                await say(saved
                    ? 'Workflows keyword trigger word reset to "workflow" (also matches "workflows"). Saved for new sessions.'
                    : 'Workflows keyword trigger word reset to "workflow" for this session, but the preference could not be saved.');
                return;
            }
            await say(`Workflow auto-trigger is ${state.keywordTriggerEnabled ? "on" : "off"}; mode is "${state.triggerMode}"; trigger words: ${state.keywordTriggerWords.map((word) => `"${word}"`).join(", ")}. Changes take effect immediately and are saved for new sessions. Usage: /workflows-trigger on | off | mode <keyword|heuristic|semantic|hybrid> | words | add <word> | remove <word> | set <word> | reset | status`);
        },
    });
}
function isTriggerModeValue(value) {
    return value === "keyword" || value === "heuristic" || value === "semantic" || value === "hybrid";
}
function applyTriggerWords(state, words) {
    state.keywordTriggerWords = words;
    state.keywordTriggerWord = words[0];
    state.suppressedKeywordText = undefined;
}
/**
 * Register the bottom progress-panel preference command:
 *  - `/workflows-progress compact|detailed|status` — switch (or report) the panel mode.
 *  - `/workflows-progress max <1-1000>` — cap agents shown per phase in detailed mode.
 * Both persist via `settingsStore` and take effect on the next live run (the panel
 * live-reads its settings), so no session restart is needed.
 */
export function registerWorkflowProgressCommands(pi, settingsStore = DEFAULT_SETTINGS_STORE) {
    pi.registerCommand?.("workflows-progress", {
        description: "Bottom progress panel: compact | detailed | status | max <N>",
        async handler(args, _ctx) {
            const trimmed = args.trim();
            const say = (content) => pi.sendMessage({
                customType: "workflows-progress",
                content,
                display: true,
            });
            const spaceIdx = trimmed.indexOf(" ");
            const verb = (spaceIdx === -1 ? trimmed : trimmed.slice(0, spaceIdx)).toLowerCase();
            const rest = spaceIdx === -1 ? "" : trimmed.slice(spaceIdx + 1).trim();
            if (verb === "compact" || verb === "detailed") {
                const saved = persistProgressSettings(settingsStore, {
                    progressPanelMode: verb,
                });
                await say(saved
                    ? `Workflow progress panel set to ${verb} — takes effect on the next render of a live run (no restart needed).`
                    : `Workflow progress panel set to ${verb} for this session, but the preference could not be saved.`);
                return;
            }
            if (verb === "max") {
                if (!rest) {
                    await say(`Detailed progress shows up to ${loadProgressMaxAgents(settingsStore)} agents per phase. Usage: /workflows-progress max <1-1000>`);
                    return;
                }
                const n = Number.parseInt(rest, 10);
                if (!Number.isFinite(n) || n < 1) {
                    await say(`Invalid value "${rest}". Usage: /workflows-progress max <1-1000> (a whole number ≥ 1).`);
                    return;
                }
                const clamped = Math.min(1000, n);
                const saved = persistProgressSettings(settingsStore, {
                    progressPanelMaxAgents: clamped,
                });
                await say(saved
                    ? `Detailed progress now shows up to ${clamped} agents per phase.`
                    : `Set to ${clamped} for this session, but the preference could not be saved.`);
                return;
            }
            await say(`Workflow progress panel is ${loadProgressMode(settingsStore)}, showing up to ${loadProgressMaxAgents(settingsStore)} agents per phase. Usage: /workflows-progress compact | detailed | status | max <N>`);
        },
    });
}
/**
 * Install the keyword-trigger arming hook (submit-time detection + prompt
 * rewrite) and the related trigger/progress commands. Call once (e.g. in
 * `session_start`).
 */
export function installWorkflowKeywordArming(pi, effort, options = {}) {
    const settingsStore = options.settingsStore ?? DEFAULT_SETTINGS_STORE;
    const initialSettings = readRuntimeSettings(settingsStore);
    let lastDiskSnapshot = initialSettings.snapshot;
    const state = {
        active: false,
        keywordTriggerEnabled: initialSettings.keywordTriggerEnabled,
        keywordTriggerWord: initialSettings.keywordTriggerWords[0],
        keywordTriggerWords: initialSettings.keywordTriggerWords,
        triggerMode: initialSettings.triggerMode,
    };
    registerWorkflowTriggerCommand(pi, state, settingsStore);
    registerWorkflowProgressCommands(pi, settingsStore);
    // Active tools saved while a turn is restricted to `workflow`; restored on turn_end.
    let savedTools;
    // The input hook runs before the turn starts; before_agent_start then injects
    // this note as a hidden custom message instead of rewriting the visible text.
    let pendingArm = null;
    // Semantic mode cannot decide synchronously: stage the prompt, then classify
    // in before_agent_start (which may await) and inject the hidden note there.
    let semanticCandidate = null;
    const ensureWorkflowTool = () => {
        try {
            if (savedTools === undefined) {
                savedTools = pi.getActiveTools?.() ?? [];
                const current = [...savedTools];
                if (!current.includes(WORKFLOW_TOOL_NAME)) {
                    current.push(WORKFLOW_TOOL_NAME);
                }
                pi.setActiveTools?.(current);
            }
        }
        catch {
            // Tool restriction is best-effort; the armed directive still authorizes the workflow.
        }
    };
    // Re-read settings on every hook so a Studio-side settings write takes effect
    // in the current session. `readRuntimeSettings` is disk-mtime cached, so an
    // unchanged file costs a stat, not a JSON parse; the snapshot comparison also
    // preserves session-only command changes when a save failed.
    const refreshSettings = () => {
        const disk = readRuntimeSettings(settingsStore);
        if (disk.snapshot !== lastDiskSnapshot) {
            lastDiskSnapshot = disk.snapshot;
            state.keywordTriggerEnabled = disk.keywordTriggerEnabled;
            state.keywordTriggerWords = disk.keywordTriggerWords;
            state.keywordTriggerWord = disk.keywordTriggerWords[0];
            state.triggerMode = disk.triggerMode;
        }
        return {
            ...disk,
            keywordTriggerEnabled: state.keywordTriggerEnabled,
            keywordTriggerWords: state.keywordTriggerWords,
            triggerMode: state.triggerMode,
        };
    };
    // When armed at submit time, stage a model-only note AND ensure the `workflow`
    // tool is in the active tool set, so the model can call it. The note is
    // injected on before_agent_start with display:false; the user's bubble is not
    // rewritten. We keep all existing tools (bash, read, edit, write, web_search,
    // etc.) because the model often needs them BEFORE writing the workflow script
    // (e.g. exploring the codebase, reading files, searching for context). This
    // only ADDS the workflow tool to the active set; no tools are removed (the
    // original set is saved in `savedTools` and restored elsewhere).
    //
    // NOTE: we check event.text directly rather than state.active from the editor,
    // because the editor's state is reset synchronously by submitValue() BEFORE the
    // input event fires (the actual prompt processing is async).
    pi.on("input", (event) => {
        if (event.source !== "interactive" || !event.text)
            return;
        const settings = refreshSettings();
        const normalizedText = event.text.trim();
        const suppressed = state.suppressedKeywordText === normalizedText;
        if (suppressed)
            state.suppressedKeywordText = undefined;
        pendingArm = null;
        semanticCandidate = null;
        // Keyword: the historical explicit opt-in path. It is checked in every
        // mode — a typed trigger word always arms, even when semantic detection is
        // enabled — and in hybrid mode it short-circuits the other paths.
        const keywordMatched = settings.keywordTriggerEnabled && !suppressed
            ? matchesKeywordTriggers(event.text, settings.keywordTriggerWords)
            : null;
        // Effort is a standing opt-in independent of the trigger mode.
        const byEffort = !keywordMatched &&
            !!effort &&
            effort.level !== "off" &&
            isSubstantive(event.text);
        // Heuristic: pure local scoring, no model call.
        const byHeuristic = !keywordMatched &&
            !byEffort &&
            settings.keywordTriggerEnabled &&
            (settings.triggerMode === "heuristic" || settings.triggerMode === "hybrid") &&
            scoreHeuristicWorkflowIntent(event.text, settings.heuristic).matched;
        if (keywordMatched || byEffort || byHeuristic) {
            ensureWorkflowTool();
            // Effort path: the trigger word was NOT typed — this arms on ANY substantive
            // message while standing effort is on. So the directive must (a) state the
            // truthful "effort" reason (not "the word you typed"), and (b) let the model
            // skip the workflow entirely on conversational/trivial turns, not just on
            // questions about workflows.
            const extra = byEffort && effort
                ? [effortDirective(effort.level), EFFORT_CONVERSATIONAL_ESCAPE]
                    .filter(Boolean)
                    .join(" ")
                : undefined;
            pendingArm = {
                reason: keywordMatched ? "keyword" : byEffort ? "effort" : "heuristic",
                extraDirective: extra,
            };
            return;
        }
        // Semantic/hybrid: defer to before_agent_start, which can await the
        // bounded classifier. The input hook itself never blocks on the network.
        if (settings.keywordTriggerEnabled &&
            (settings.triggerMode === "semantic" || settings.triggerMode === "hybrid")) {
            semanticCandidate = { text: event.text };
        }
    });
    // Keep the user's bubble untouched: the arming note is model-only context.
    pi.on("before_agent_start", async (event) => {
        // `reason` exists on newer hosts; older hosts fire this only for prompts.
        const reason = event
            .reason;
        if (reason !== undefined && reason !== "prompt")
            return;
        // Re-read here too: a Studio-side write between submit and turn start must
        // take effect without a restart.
        const settings = refreshSettings();
        if (pendingArm !== null) {
            const arm = pendingArm;
            pendingArm = null;
            semanticCandidate = null;
            return {
                message: {
                    customType: WORKFLOW_ARMED_MESSAGE_TYPE,
                    content: buildArmedWorkflowDirective(arm),
                    display: false,
                },
            };
        }
        const candidate = semanticCandidate;
        semanticCandidate = null;
        if (!candidate)
            return;
        if (!settings.keywordTriggerEnabled ||
            (settings.triggerMode !== "semantic" && settings.triggerMode !== "hybrid")) {
            return;
        }
        const result = await classifySemanticWorkflowIntent(event.prompt || candidate.text, {
            settings: settings.semantic,
            modelRegistry: options.modelRegistry,
            sessionModel: options.getSessionModel?.(),
            complete: options.semanticComplete,
        });
        if (!result.shouldArm)
            return;
        ensureWorkflowTool();
        return {
            message: {
                customType: WORKFLOW_ARMED_MESSAGE_TYPE,
                content: buildArmedWorkflowDirective({
                    reason: "semantic",
                    extraDirective: `Semantic check: confidence ${result.confidence.toFixed(2)}${result.reason ? ` (${result.reason})` : ""}.`,
                }),
                display: false,
            },
        };
    });
    // Restore the user's full tool set once the forced turn completes.
    pi.on("turn_end", () => {
        pendingArm = null;
        semanticCandidate = null;
        if (savedTools === undefined)
            return;
        const restore = savedTools;
        savedTools = undefined;
        try {
            pi.setActiveTools?.(restore);
        }
        catch {
            // ignore — nothing we can do if the host rejects the restore
        }
    });
    return state;
}
const DEFAULT_SETTINGS_STORE = {
    load: loadWorkflowSettings,
    save: saveWorkflowSettings,
};
function readRuntimeSettings(settingsStore) {
    let settings = {};
    let snapshot = "{}";
    try {
        settings = settingsStore.load() ?? {};
        snapshot = settingsSnapshot(settings);
    }
    catch {
        // Missing/corrupt settings fall back to the historical defaults.
    }
    return {
        keywordTriggerEnabled: settings.keywordTriggerEnabled ?? true,
        keywordTriggerWords: resolveTriggerWords(settings),
        triggerMode: resolveTriggerMode(settings),
        heuristic: resolveHeuristicSettings(settings),
        semantic: resolveSemanticSettings(settings),
        snapshot,
    };
}
function settingsSnapshot(settings) {
    try {
        return JSON.stringify(settings);
    }
    catch {
        return "";
    }
}
function persistWorkflowTriggerSettings(settingsStore, settings) {
    try {
        settingsStore.save(settings);
        return true;
    }
    catch {
        return false;
    }
}
function triggerDisplayName(words) {
    if (words.length === 1 && words[0].toLowerCase() === DEFAULT_KEYWORD_TRIGGER_WORD) {
        return "workflow/workflows";
    }
    return words.map((word) => `"${word}"`).join(", ");
}
function persistProgressSettings(settingsStore, settings) {
    try {
        settingsStore.save(settings);
        return true;
    }
    catch {
        return false;
    }
}
function loadProgressMode(settingsStore) {
    try {
        return settingsStore.load().progressPanelMode ?? "compact";
    }
    catch {
        return "compact";
    }
}
function loadProgressMaxAgents(settingsStore) {
    try {
        return settingsStore.load().progressPanelMaxAgents ?? 8;
    }
    catch {
        return 8;
    }
}
