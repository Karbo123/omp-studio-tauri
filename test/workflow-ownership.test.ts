// Workflow ownership after fork: the run record has exactly one owner; adoption
// is compare-and-set, refuses live owners/terminal records, and the plugin
// command re-binds the manager from live session context (rewind switches).
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
// @ts-expect-error bundled plugin JS has no declaration file
import { WorkflowManager } from "../src-tauri/resources/omp-dynamic-workflows/src/workflow-manager.js";
// @ts-expect-error bundled plugin JS has no declaration file
import { UsageLimitScheduler } from "../src-tauri/resources/omp-dynamic-workflows/src/usage-limit-scheduler.js";
// @ts-expect-error bundled plugin JS has no declaration file
import { registerWorkflowCommands } from "../src-tauri/resources/omp-dynamic-workflows/src/workflow-commands.js";
import { hasRunningWorkflow, workflowRunView } from "../src/shared/workflows.ts";

const startedAt = "2026-12-20T00:00:00.000Z";
const updatedAt = "2026-12-20T00:00:01.000Z";

function savedRun(overrides: Record<string, unknown> = {}) {
  return {
    runId: "run-1",
    workflowName: "demo",
    startedAt,
    updatedAt,
    status: "paused",
    sessionId: "owner-a",
    script: "return 1;",
    autoResume: false,
    ...overrides,
  };
}

describe("dynamic workflow run ownership", () => {
  let fakeHome = "";
  let originalHome: string | undefined;
  let originalUserProfile: string | undefined;

  beforeEach(() => {
    originalHome = process.env.HOME;
    originalUserProfile = process.env.USERPROFILE;
    fakeHome = mkdtempSync(join(tmpdir(), "omp-workflow-home-"));
    process.env.HOME = fakeHome;
    process.env.USERPROFILE = fakeHome;
  });

  afterEach(() => {
    if (originalHome === undefined) delete process.env.HOME;
    else process.env.HOME = originalHome;
    if (originalUserProfile === undefined) delete process.env.USERPROFILE;
    else process.env.USERPROFILE = originalUserProfile;
    rmSync(fakeHome, { recursive: true, force: true });
  });

  it("adopts a disk-only stale running run under the lease and normalizes it to paused", () => {
    const cwd = mkdtempSync(join(tmpdir(), "omp-workflow-adopt-"));
    try {
      const manager = new WorkflowManager({ cwd, sessionId: "session-b" });
      manager.getPersistence().save(savedRun({ runId: "run-stale", status: "running" }));

      const result = manager.adoptRun("run-stale", { fromSessionId: "owner-a" });
      expect(result).toMatchObject({ ok: true, status: "paused", resume: false });
      const record = manager.getPersistence().load("run-stale");
      expect(record.sessionId).toBe("session-b");
      expect(record.status).toBe("paused");
      expect(record.pauseReason).toBe("interrupted");
      expect(record.interruptedResumeAttempts).toBe(1);
      expect(record.adoptedFrom).toBe("owner-a");
      expect(record.originSessionId).toBe("owner-a");
      expect(manager.listRuns().map((run: { runId: string }) => run.runId)).toContain("run-stale");

      const sibling = new WorkflowManager({ cwd, sessionId: "session-c" });
      expect(sibling.listRuns()).toEqual([]);
      expect(sibling.adoptRun("run-stale", { fromSessionId: "owner-a" })).toEqual({
        ok: false,
        reason: "owner-mismatch",
      });
    } finally {
      rmSync(cwd, { recursive: true, force: true });
    }
  });

  it("refuses adoption while a live process holds the run lease", () => {
    const cwd = mkdtempSync(join(tmpdir(), "omp-workflow-live-"));
    let lease: unknown;
    try {
      const owner = new WorkflowManager({ cwd, sessionId: "owner-a" });
      owner.getPersistence().save(savedRun({ runId: "run-live", status: "running" }));
      lease = owner.getPersistence().acquireRunLease("run-live");
      expect(lease).not.toBeNull();
      const successor = new WorkflowManager({ cwd, sessionId: "session-b" });
      expect(successor.adoptRun("run-live", { fromSessionId: "owner-a" })).toEqual({
        ok: false,
        reason: "live-owner",
      });
      expect(successor.getPersistence().load("run-live").sessionId).toBe("owner-a");
    } finally {
      if (lease) {
        new WorkflowManager({ cwd }).getPersistence().releaseRunLease(lease);
      }
      rmSync(cwd, { recursive: true, force: true });
    }
  });

  it("re-homes a live in-memory run without touching its lease", () => {
    const cwd = mkdtempSync(join(tmpdir(), "omp-workflow-live-memory-"));
    try {
      const manager = new WorkflowManager({ cwd, sessionId: "new-session" });
      const lease = manager.getPersistence().acquireRunLease("run-memory");
      expect(lease).not.toBeNull();
      const managed = {
        runId: "run-memory",
        status: "running",
        snapshot: {
          name: "demo",
          phases: [],
          logs: [],
          agents: [],
          agentCount: 0,
          runningCount: 0,
          doneCount: 0,
          errorCount: 0,
        },
        controller: new AbortController(),
        startedAt: new Date(startedAt),
        script: "return 1;",
        graph: undefined,
        args: [],
        journal: [],
        background: true,
        sessionId: "old-session",
        lease,
        autoResume: false,
        agentTimestamps: new Map(),
        agentsById: new Map(),
      };
      manager.runs.set("run-memory", managed);
      const result = manager.adoptRun("run-memory", { fromSessionId: "old-session" });
      expect(result).toMatchObject({ ok: true, status: "running" });
      expect(managed.sessionId).toBe("new-session");
      const persisted = manager.getPersistence().load("run-memory");
      expect(persisted.sessionId).toBe("new-session");
      expect(persisted.status).toBe("running");
      expect(persisted.adoptedFrom).toBe("old-session");
      // Same lease token survives the adopt (no release/reacquire).
      expect(manager.getPersistence().acquireRunLease("run-memory")).toBeNull();
    } finally {
      rmSync(cwd, { recursive: true, force: true });
    }
  });

  it("refuses resume, stop, and delete for a run owned by another session", async () => {
    const cwd = mkdtempSync(join(tmpdir(), "omp-workflow-guard-"));
    try {
      const manager = new WorkflowManager({ cwd, sessionId: "session-b" });
      manager.getPersistence().save(savedRun({ runId: "run-paused", status: "paused" }));
      await expect(manager.resume("run-paused")).resolves.toBe(false);
      expect(manager.stop("run-paused")).toBe(false);
      expect(manager.deleteRun("run-paused")).toBe(false);
      expect(manager.getPersistence().load("run-paused").sessionId).toBe("owner-a");
    } finally {
      rmSync(cwd, { recursive: true, force: true });
    }
  });

  it("scopes usage-limit auto-resume to the bound session and re-arms on session change", () => {
    const cwd = mkdtempSync(join(tmpdir(), "omp-workflow-scheduler-"));
    try {
      const manager = new WorkflowManager({ cwd });
      manager.getPersistence().save(
        savedRun({
          runId: "owned-a",
          status: "paused",
          pauseReason: "usage_limit",
          autoResume: true,
          sessionId: "session-a",
        }),
      );
      manager.getPersistence().save(
        savedRun({
          runId: "owned-b",
          status: "paused",
          pauseReason: "usage_limit",
          autoResume: true,
          sessionId: "session-b",
        }),
      );
      const scheduler = new UsageLimitScheduler(manager, {
        setTimer: () => 1,
        clearTimer: () => {},
        onDiagnostic: () => {},
      });
      scheduler.sessionChanged();
      expect(scheduler.hasArmedTimer("owned-a")).toBe(false);
      manager.setSessionId("session-a");
      scheduler.sessionChanged();
      expect(scheduler.hasArmedTimer("owned-a")).toBe(true);
      expect(scheduler.hasArmedTimer("owned-b")).toBe(false);
      scheduler.dispose();
    } finally {
      rmSync(cwd, { recursive: true, force: true });
    }
  });

  it("binds from live context and adopts through /workflows adopt", async () => {
    const cwd = mkdtempSync(join(tmpdir(), "omp-workflow-command-"));
    try {
      const commands = new Map<string, { handler: (args: string, ctx: unknown) => Promise<void> }>();
      const pi = {
        getCommands: () => [],
        registerCommand: (name: string, definition: { handler: (args: string, ctx: unknown) => Promise<void> }) =>
          commands.set(name, definition),
      };
      const manager = new WorkflowManager({ cwd, sessionId: "stale-session" });
      manager.getPersistence().save(
        savedRun({
          runId: "run-command",
          status: "paused",
          pauseReason: "interrupted",
          autoResume: false,
        }),
      );
      registerWorkflowCommands(pi, manager, {});
      const notices: Array<{ text: string; level: string }> = [];
      const ctx = {
        hasUI: false,
        sessionManager: { getSessionId: () => "session-b" },
        ui: { notify: (text: string, level: string) => notices.push({ text, level }) },
      };
      await commands.get("workflows")!.handler("adopt run-command owner-a", ctx);
      expect(manager.sessionId).toBe("session-b");
      expect(manager.getPersistence().load("run-command").sessionId).toBe("session-b");
      expect(notices[0]).toEqual({ text: "Adopted run-command", level: "info" });
    } finally {
      rmSync(cwd, { recursive: true, force: true });
    }
  });

  it("only counts owned active runs and preserves legacy ownership default", () => {
    const base = { runId: "r", name: "w", startedAt, updatedAt, phase: null, phases: [], graph: null, agents: [], completedAt: null, durationMs: null, tokens: 0, cost: 0 };
    expect(hasRunningWorkflow([{ ...base, status: "running", owned: true } as never])).toBe(true);
    expect(hasRunningWorkflow([{ ...base, status: "running", owned: false } as never])).toBe(false);
    expect(workflowRunView({ runId: "r", workflowName: "w", startedAt, status: "completed", owned: false })?.owned).toBe(false);
    expect(workflowRunView({ runId: "r", workflowName: "w", startedAt, status: "completed" })?.owned).toBe(true);
  });
});
