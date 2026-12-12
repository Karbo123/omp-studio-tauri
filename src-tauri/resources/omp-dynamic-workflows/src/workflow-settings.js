/**
 * User-level settings for pi-dynamic-workflows.
 *
 * Stored separately from Pi's own settings.json so extension preferences remain
 * stable without depending on host-internal config shape.
 */
import { existsSync, mkdirSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { MAX_AGENT_RETRIES, MAX_CONCURRENCY, normalizeKeywordTriggerWord } from "./config.js";
import { workflowHomeDir, workflowProjectPaths } from "./workflow-paths.js";
export const DEFAULT_WORKFLOW_TRIGGER_MODE = "keyword";
export const DEFAULT_HEURISTIC_TRIGGER_SETTINGS = {
    minChars: 24,
    minActionSignals: 2,
};
export const DEFAULT_SEMANTIC_TRIGGER_SETTINGS = {
    model: null,
    threshold: 0.65,
    timeoutMs: 4000,
};
/**
 * Decide whether (and where) to start the web console.
 *
 * Precedence: `OMP_WORKFLOW_WEB` wins over settings, because it is what a user
 * reaches for to flip the behaviour of one launch. `0`/`false`/`off` disable;
 * an integer above 1 pins that port; anything else (`1`, `true`, empty) just
 * enables with an ephemeral port. Absent the variable, the console is on unless
 * `web.enabled` is explicitly false — see the cost note on WorkflowSettings.web.
 */
export function resolveWebConsoleConfig(settings, env = process.env) {
    const web = settings.web ?? {};
    const announce = web.announce !== false;
    const open = web.open === true;
    const override = env.OMP_WORKFLOW_WEB;
    if (override === undefined) {
        return { enabled: web.enabled !== false, port: web.port ?? 0, announce, open };
    }
    const flag = override.trim().toLowerCase();
    if (flag === "0" || flag === "false" || flag === "off")
        return { enabled: false, port: 0, announce, open };
    const pinned = Number(flag);
    const port = Number.isInteger(pinned) && pinned > 1 && pinned <= 65_535 ? pinned : (web.port ?? 0);
    return { enabled: true, port, announce, open };
}
/** Path to the user-level workflow settings JSON file (~/.omp/workflows/settings.json). */
export function getWorkflowSettingsPath() {
    return join(workflowHomeDir(), "settings.json");
}
/** Path to this project's optional workflow settings override. */
export function getWorkflowProjectSettingsPath(cwd) {
    return workflowProjectPaths(cwd).settingsPath;
}
/** Load settings from disk. Missing, corrupt, or invalid files resolve to {}. */
export function loadWorkflowSettings(settingsPathOrOptions) {
    const options = normalizeOptions(settingsPathOrOptions);
    const globalSettings = readSettings(options.settingsPath ?? getWorkflowSettingsPath());
    const projectPath = options.projectSettingsPath ?? (options.cwd ? getWorkflowProjectSettingsPath(options.cwd) : undefined);
    if (!projectPath)
        return globalSettings;
    return { ...globalSettings, ...readSettings(projectPath) };
}
/** Merge known settings into the user-level settings file. */
export function saveWorkflowSettings(settings, settingsPathOrOptions) {
    const options = normalizeOptions(settingsPathOrOptions);
    const projectPath = options.projectSettingsPath ?? (options.cwd ? getWorkflowProjectSettingsPath(options.cwd) : undefined);
    const path = options.scope === "project" && projectPath ? projectPath : (options.settingsPath ?? getWorkflowSettingsPath());
    const dir = dirname(path);
    if (!existsSync(dir))
        mkdirSync(dir, { recursive: true });
    const existing = readObject(path);
    writeFileSync(path, `${JSON.stringify({ ...existing, ...normalizeSettings(settings) }, null, 2)}\n`, "utf-8");
    settingsFileCache.delete(path);
}
/** Save a global preference and update an existing project override if one is present. */
export function saveWorkflowSettingsForCwd(settings, cwd) {
    saveWorkflowSettings(settings);
    const projectPath = getWorkflowProjectSettingsPath(cwd);
    if (existsSync(projectPath)) {
        saveWorkflowSettings(settings, { projectSettingsPath: projectPath, scope: "project" });
    }
}
function normalizeOptions(settingsPathOrOptions) {
    return typeof settingsPathOrOptions === "string"
        ? { settingsPath: settingsPathOrOptions }
        : (settingsPathOrOptions ?? {});
}
/**
 * Parsed-settings cache keyed by absolute path and validated against the
 * file's mtime + size. Interactive arming re-reads settings on every keystroke
 * (`input`) and every turn (`before_agent_start`), so an unchanged file must
 * not pay a JSON parse; an external write (Studio panel, editor) changes the
 * mtime and is picked up on the very next hook. `saveWorkflowSettings` also
 * invalidates its own entry so a same-tick save/load round-trip is correct even
 * on filesystems with coarse mtime resolution.
 */
const settingsFileCache = new Map();
function readSettings(path) {
    let stat;
    try {
        stat = statSync(path);
    }
    catch {
        settingsFileCache.delete(path);
        return {};
    }
    if (!stat.isFile())
        return {};
    const cached = settingsFileCache.get(path);
    if (cached && cached.mtimeMs === stat.mtimeMs && cached.size === stat.size) {
        return cached.value;
    }
    try {
        const value = normalizeSettings(JSON.parse(readFileSync(path, "utf-8")));
        settingsFileCache.set(path, { mtimeMs: stat.mtimeMs, size: stat.size, value });
        return value;
    }
    catch {
        settingsFileCache.delete(path);
        return {};
    }
}
function normalizeSettings(value) {
    if (!value || typeof value !== "object" || Array.isArray(value))
        return {};
    const raw = value;
    const settings = {};
    if (typeof raw.keywordTriggerEnabled === "boolean") {
        settings.keywordTriggerEnabled = raw.keywordTriggerEnabled;
    }
    const keywordTriggerWord = normalizeKeywordTriggerWord(raw.keywordTriggerWord);
    const keywordTriggerWords = normalizeTriggerWords(raw.keywordTriggerWords);
    if (keywordTriggerWords) {
        // The first word is mirrored onto the legacy singular field so older
        // readers (and older omp builds) keep arming on the same token.
        settings.keywordTriggerWords = keywordTriggerWords;
        settings.keywordTriggerWord = keywordTriggerWords[0];
    }
    else if (keywordTriggerWord !== undefined) {
        settings.keywordTriggerWord = keywordTriggerWord;
        settings.keywordTriggerWords = [keywordTriggerWord];
    }
    if (isTriggerMode(raw.triggerMode))
        settings.triggerMode = raw.triggerMode;
    const heuristicTrigger = normalizeHeuristicTrigger(raw.heuristicTrigger);
    if (heuristicTrigger)
        settings.heuristicTrigger = heuristicTrigger;
    const semanticTrigger = normalizeSemanticTrigger(raw.semanticTrigger);
    if (semanticTrigger)
        settings.semanticTrigger = semanticTrigger;
    if (raw.defaultAgentTimeoutMs === null) {
        settings.defaultAgentTimeoutMs = null;
    }
    else if (typeof raw.defaultAgentTimeoutMs === "number" &&
        Number.isFinite(raw.defaultAgentTimeoutMs) &&
        raw.defaultAgentTimeoutMs > 0) {
        settings.defaultAgentTimeoutMs = raw.defaultAgentTimeoutMs;
    }
    if (raw.defaultTokenBudget === null) {
        settings.defaultTokenBudget = null;
    }
    else {
        const defaultTokenBudget = normalizeInteger(raw.defaultTokenBudget, 1, Number.MAX_SAFE_INTEGER);
        if (defaultTokenBudget !== undefined)
            settings.defaultTokenBudget = defaultTokenBudget;
    }
    const defaultConcurrency = normalizeInteger(raw.defaultConcurrency, 1, MAX_CONCURRENCY);
    if (defaultConcurrency !== undefined)
        settings.defaultConcurrency = defaultConcurrency;
    const defaultAgentRetries = normalizeInteger(raw.defaultAgentRetries, 0, MAX_AGENT_RETRIES);
    if (defaultAgentRetries !== undefined)
        settings.defaultAgentRetries = defaultAgentRetries;
    if (raw.progressPanelMode === "compact" || raw.progressPanelMode === "detailed") {
        settings.progressPanelMode = raw.progressPanelMode;
    }
    if (typeof raw.progressPanelMaxAgents === "number" &&
        Number.isFinite(raw.progressPanelMaxAgents) &&
        raw.progressPanelMaxAgents >= 1) {
        settings.progressPanelMaxAgents = Math.min(1000, Math.floor(raw.progressPanelMaxAgents));
    }
    if (typeof raw.persistAgentSessions === "boolean") {
        settings.persistAgentSessions = raw.persistAgentSessions;
    }
    const deliveredResultMaxChars = normalizeInteger(raw.deliveredResultMaxChars, 1, 1_000_000);
    if (deliveredResultMaxChars !== undefined)
        settings.deliveredResultMaxChars = deliveredResultMaxChars;
    if (Array.isArray(raw.excludeSubagentTools)) {
        const names = raw.excludeSubagentTools.filter((t) => typeof t === "string" && t.trim().length > 0);
        if (names.length)
            settings.excludeSubagentTools = names;
    }
    const web = normalizeWebSettings(raw.web);
    if (web)
        settings.web = web;
    return settings;
}
function isTriggerMode(value) {
    return value === "keyword" || value === "heuristic" || value === "semantic" || value === "hybrid";
}
function normalizeTriggerWords(value) {
    if (!Array.isArray(value))
        return undefined;
    const words = [];
    const seen = new Set();
    for (const candidate of value) {
        const word = normalizeKeywordTriggerWord(candidate);
        if (!word)
            continue;
        const key = word.toLowerCase();
        if (seen.has(key))
            continue;
        seen.add(key);
        words.push(word);
        // A pathological list would make every keystroke test hundreds of regexes.
        if (words.length >= 32)
            break;
    }
    return words.length > 0 ? words : undefined;
}
function normalizeHeuristicTrigger(value) {
    if (!value || typeof value !== "object" || Array.isArray(value))
        return undefined;
    const raw = value;
    const trigger = {};
    const minChars = clampNumber(raw.minChars, 1, 2000);
    if (minChars !== undefined)
        trigger.minChars = minChars;
    const minActionSignals = clampNumber(raw.minActionSignals, 1, 10);
    if (minActionSignals !== undefined)
        trigger.minActionSignals = minActionSignals;
    return Object.keys(trigger).length > 0 ? trigger : undefined;
}
function normalizeSemanticTrigger(value) {
    if (!value || typeof value !== "object" || Array.isArray(value))
        return undefined;
    const raw = value;
    const trigger = {};
    if (raw.model === null) {
        trigger.model = null;
    }
    else if (typeof raw.model === "string") {
        const model = raw.model.trim();
        trigger.model = model.length > 0 ? model : null;
    }
    if (typeof raw.threshold === "number" && Number.isFinite(raw.threshold)) {
        trigger.threshold = Math.min(0.95, Math.max(0.1, raw.threshold));
    }
    const timeoutMs = clampNumber(raw.timeoutMs, 500, 15_000);
    if (timeoutMs !== undefined)
        trigger.timeoutMs = timeoutMs;
    return Object.keys(trigger).length > 0 ? trigger : undefined;
}
function normalizeWebSettings(value) {
    if (!value || typeof value !== "object" || Array.isArray(value))
        return undefined;
    const raw = value;
    const web = {};
    if (typeof raw.enabled === "boolean")
        web.enabled = raw.enabled;
    if (typeof raw.announce === "boolean")
        web.announce = raw.announce;
    if (typeof raw.open === "boolean")
        web.open = raw.open;
    const port = normalizeInteger(raw.port, 1, 65_535);
    if (port !== undefined)
        web.port = port;
    return Object.keys(web).length > 0 ? web : undefined;
}
function normalizeInteger(value, min, max) {
    if (typeof value !== "number" || !Number.isFinite(value) || value < min)
        return undefined;
    return Math.min(max, Math.floor(value));
}
/** Clamp (rather than reject) numeric trigger settings to their documented range. */
function clampNumber(value, min, max) {
    if (typeof value !== "number" || !Number.isFinite(value))
        return undefined;
    return Math.min(max, Math.max(min, Math.floor(value)));
}
function readObject(path) {
    if (!existsSync(path))
        return {};
    try {
        const parsed = JSON.parse(readFileSync(path, "utf-8"));
        return parsed && typeof parsed === "object" && !Array.isArray(parsed) ? parsed : {};
    }
    catch {
        return {};
    }
}
