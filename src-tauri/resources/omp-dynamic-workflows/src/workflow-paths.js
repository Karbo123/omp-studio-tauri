/**
 * Filesystem layout for omp-dynamic-workflows state.
 *
 * Machine-local state (runs, settings) lives under the user's `.omp/workflows`
 * home, isolated per project by a stable cwd-derived namespace. Saved workflows
 * are user-authored artifacts, so a project-scoped one is written INSIDE the
 * project (`<cwd>/.omp/workflows/saved`) where it can be reviewed and committed
 * with the code it automates — the same place Claude Code keeps `.claude`
 * commands. `homeSavedDir` is the pre-move location, still read for compat.
 */
import { createHash } from "node:crypto";
import { homedir } from "node:os";
import { basename, join, resolve } from "node:path";
import { WORKFLOW_SAVED_DIR } from "./config.js";
export const WORKFLOW_HOME_RELATIVE_DIR = ".omp/workflows";
export const WORKFLOW_PROJECTS_SUBDIR = "projects";
export function workflowHomeDir() {
    return join(homedir(), WORKFLOW_HOME_RELATIVE_DIR);
}
export function workflowUserSavedDir() {
    return join(workflowHomeDir(), "saved");
}
export function workflowProjectKey(cwd) {
    const projectPath = resolve(cwd);
    const slug = sanitizePathSegment(basename(projectPath) || "project");
    const hash = createHash("sha256").update(projectPath).digest("hex").slice(0, 12);
    return `${slug}-${hash}`;
}
export function workflowProjectPaths(cwd) {
    const key = workflowProjectKey(cwd);
    const rootDir = join(workflowHomeDir(), WORKFLOW_PROJECTS_SUBDIR, key);
    return {
        key,
        rootDir,
        runsDir: join(rootDir, "runs"),
        projectSavedDir: resolve(cwd, WORKFLOW_SAVED_DIR),
        homeSavedDir: join(rootDir, "saved"),
        settingsPath: join(rootDir, "settings.json"),
    };
}
/**
 * Per-session Studio handoff file advertising the web console: the URL carries
 * a bearer token that only exists in this process, so OMP Studio can't derive
 * it. Keyed by session id so two omp processes in one project don't clobber
 * each other's handle; the reader validates pid + session before using it.
 */
export function workflowWebConsolePath(cwd, sessionId) {
    const safe = sessionId.replace(/[^A-Za-z0-9._-]/g, "_").slice(0, 128) || "session";
    return join(workflowProjectPaths(cwd).rootDir, "web", `${safe}.json`);
}
function sanitizePathSegment(value) {
    const sanitized = value
        .toLowerCase()
        .replace(/[^a-z0-9._-]+/g, "-")
        .replace(/^-+|-+$/g, "")
        .slice(0, 48);
    return sanitized || "project";
}
