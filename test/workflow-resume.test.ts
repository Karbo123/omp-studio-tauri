// Interrupted workflow auto-resume: stale "running" records become paused with
// pauseReason "interrupted" on manager startup, and session_start schedules one
// journal-preserving resume per eligible run (bounded attempts).
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
// @ts-expect-error bundled plugin JS has no declaration file
import { WorkflowManager } from "../src-tauri/resources/omp-dynamic-workflows/src/workflow-manager.js";
// @ts-expect-error bundled plugin JS has no declaration file
import { scheduleInterruptedResumes } from "../src-tauri/resources/omp-dynamic-workflows/src/interrupted-resume.js";

describe("workflow interrupted-run recovery", () => {
  it("marks stale running records as interrupted paused runs with an attempt counter", () => {
    const cwd = mkdtempSync(join(tmpdir(), "omp-workflow-recovery-"));
    try {
      const first = new WorkflowManager({ cwd });
      first.getPersistence().save({
        runId: "run-interrupted",
        workflowName: "demo",
        startedAt: "2026-12-20T00:00:00.000Z",
        updatedAt: "2026-12-20T00:00:01.000Z",
        status: "running",
        sessionId: "session-1",
        script: "return 1;",
        autoResume: true,
        interruptedResumeAttempts: 1,
      });
      const second = new WorkflowManager({ cwd });
      const recovered = second.getPersistence().load("run-interrupted");
      expect(recovered.status).toBe("paused");
      expect(recovered.pauseReason).toBe("interrupted");
      expect(recovered.interruptedResumeAttempts).toBe(2);
    } finally {
      rmSync(cwd, { recursive: true, force: true });
    }
  });

  it("schedules only eligible interrupted runs for the current session", async () => {
    const resumed: string[] = [];
    const timers: Array<() => void> = [];
    const manager = {
      sessionId: "session-1",
      listAllRuns: () => [
        {
          runId: "eligible",
          status: "paused",
          pauseReason: "interrupted",
          sessionId: "session-1",
          autoResume: true,
          interruptedResumeAttempts: 1,
        },
        {
          runId: "manual-pause",
          status: "paused",
          sessionId: "session-1",
          autoResume: true,
        },
        {
          runId: "other-session",
          status: "paused",
          pauseReason: "interrupted",
          sessionId: "session-2",
          autoResume: true,
          interruptedResumeAttempts: 1,
        },
        {
          runId: "opt-out",
          status: "paused",
          pauseReason: "interrupted",
          sessionId: "session-1",
          autoResume: false,
          interruptedResumeAttempts: 1,
        },
        {
          runId: "capped",
          status: "paused",
          pauseReason: "interrupted",
          sessionId: "session-1",
          autoResume: true,
          interruptedResumeAttempts: 4,
        },
      ],
      resume: async (runId: string) => {
        resumed.push(runId);
        return true;
      },
    };
    const stop = scheduleInterruptedResumes(manager, {
      maxAttempts: 3,
      delayMs: 1,
      setTimer: (fn: () => void) => {
        timers.push(fn);
        return fn;
      },
      clearTimer: () => {},
      onDiagnostic: () => {},
    });
    expect(timers).toHaveLength(1);
    timers[0]?.();
    await Promise.resolve();
    await Promise.resolve();
    expect(resumed).toEqual(["eligible"]);
    stop();
  });
});
