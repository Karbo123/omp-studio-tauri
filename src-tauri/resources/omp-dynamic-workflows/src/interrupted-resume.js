/**
 * Auto-resume workflow runs that were interrupted mid-flight (omp process died
 * or was restarted while the run record was still "running").
 *
 * WorkflowManager.recoverStaleRuns() flips those records to "paused" with
 * pauseReason "interrupted" and preserves their journal. This helper runs on
 * session_start (after setSessionId) and schedules manager.resume(runId) for
 * the current session's interrupted runs. resume() replays the unchanged
 * journal prefix for free and only executes the remaining agents live, so
 * completed subagents are never re-run.
 *
 * Attempts are capped and persisted by the manager's stale recovery; a workflow
 * that keeps crashing the process stops auto-resuming after maxAttempts and
 * remains paused for a manual Resume click.
 */
const DEFAULT_MAX_ATTEMPTS = 3;
const DEFAULT_DELAY_MS = 1500;

export function scheduleInterruptedResumes(manager, options = {}) {
    const maxAttempts = options.maxAttempts ?? DEFAULT_MAX_ATTEMPTS;
    const delayMs = options.delayMs ?? DEFAULT_DELAY_MS;
    const setTimer = options.setTimer ?? ((fn, ms) => setTimeout(fn, ms));
    const clearTimer = options.clearTimer ?? ((handle) => clearTimeout(handle));
    const diagnostic = options.onDiagnostic ??
        ((message, detail) => {
            console.warn(message, detail ?? "");
        });
    const timers = [];
    let disposed = false;
    let runs = [];
    try {
        runs = manager.listAllRuns();
    }
    catch (error) {
        diagnostic("[interrupted-resume] listAllRuns failed", error);
        return () => { };
    }
    const sessionId = manager.sessionId;
    for (const run of runs) {
        if (run.status !== "paused" || run.pauseReason !== "interrupted")
            continue;
        if (run.autoResume === false)
            continue;
        // Only resume runs owned by this session. Legacy records without an
        // owner are left for manual resume instead of guessing across sessions.
        if (!sessionId || run.sessionId !== sessionId)
            continue;
        const attempts = run.interruptedResumeAttempts ?? 0;
        if (attempts > maxAttempts) {
            diagnostic(`[interrupted-resume] ${run.runId}: giving up auto-resume after ${maxAttempts} interrupted attempt(s); leaving paused for manual resume`);
            continue;
        }
        const timer = setTimer(() => {
            if (disposed)
                return;
            Promise.resolve(manager.resume(run.runId)).catch((error) => {
                diagnostic(`[interrupted-resume] ${run.runId}: resume failed`, error);
            });
        }, delayMs);
        timers.push(timer);
    }
    return () => {
        disposed = true;
        for (const timer of timers)
            clearTimer(timer);
        timers.length = 0;
    };
}
