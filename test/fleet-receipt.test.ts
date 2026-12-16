// 后台任务收据：分清后台命令 / 子代理，并按 Studio 的本地能力映射动作与命令定位。
import { describe, expect, it } from "vitest";
import { createT } from "../src/shared/i18n/index.ts";
import { applyMessage, createDocument } from "../src/shared/tsp/document.ts";
import type { TspNode, TspOp } from "../src/shared/tsp/tsp.generated.ts";
import {
  jobCommandFromCard,
  jobToolCardId,
  receiptActionCopy,
  receiptActionRef,
  receiptActionRole,
  receiptKindFromActionClicks,
  receiptKindLabelKey,
  receiptKindTitleKey,
  receiptLineLabelKey,
  receiptMetaText,
} from "../src/renderer/src/features/tsp/fleet-receipt-model.ts";

function add(id: string, parent: string, k: "col" | "row" | "tool" | "code" | "text", p: Record<string, unknown>): TspOp {
  return ["add", id, parent, null, { id, k, p } as TspNode];
}

function documentWithJobs() {
  const doc = createDocument();
  applyMessage(doc, { verb: "o", body: { id: "s:1", mode: "inline", title: "omp", role: "omp.session" } });
  applyMessage(doc, {
    verb: "f",
    body: {
      sf: "s:1",
      s: 1,
      ops: [
        add("main", "s:1", "col", {}),
        add("r", "main", "tool", { role: "omp.tool.bash", name: "bash", status: "done", command: "fallback-command" }),
        add("r.run", "r", "col", {}),
        add("r.run/input", "r.run", "code", { role: "omp.tool.bash.command", text: "sleep 60" }),
        add("r.run/foot", "r.run", "row", {}),
        add("r.run/foot/facts", "r.run/foot", "text", { role: "omp.run.facts", spans: [{ t: "Job bg_1" }] }),
        add("r2", "main", "tool", { role: "omp.tool.bash", name: "bash", status: "done", command: "echo ten" }),
        add("r2.run", "r2", "col", {}),
        add("r2.run/foot", "r2.run", "row", {}),
        add("r2.run/foot/facts", "r2.run/foot", "text", { role: "omp.run.facts", spans: [{ t: "Job bg_10" }] }),
        // 超时失败的命令卡片：facts 已变成 Timed out，只能按收据说明行回退。
        add("t", "main", "tool", {
          role: "omp.tool.bash",
          name: "bash",
          status: "error",
          command: "sleep 6 && echo done",
          intent: "Wait in the background",
          target: "Wait in the background",
          took: 4017,
        }),
        add("activity", "main", "col", { role: "omp.activity" }),
        add("receipt", "activity", "col", { role: "omp.fleet.receipt", status: "failed" }),
      ],
    },
  });
  return doc.surfaces.get("s:1")!;
}

describe("receipt classification", () => {
  it("distinguishes background commands from subagents by their Show action", () => {
    expect(receiptKindFromActionClicks(["tray.thread=node-run-4", "tray.retry=node-run-4"])).toBe("job");
    expect(receiptKindFromActionClicks(["fleet.thread=bg_1"])).toBe("job");
    expect(receiptKindFromActionClicks(["tray.open=Alpha", "tray.retry=Alpha"])).toBe("agent");
    expect(receiptKindFromActionClicks([])).toBe("other");
    expect(receiptKindFromActionClicks(["tray.retry=unknown"])).toBe("other");
  });

  it("maps receipt actions and unsupported subagent retry", () => {
    expect(receiptActionRole("tray.thread=node-run-4", "job")).toBe("show-job");
    expect(receiptActionRole("tray.open=Alpha", "agent")).toBe("show-agent");
    expect(receiptActionRole("tray.retry=node-run-4", "job")).toBe("retry-job");
    expect(receiptActionRole("tray.retry=Alpha", "agent")).toBe("retry-agent");
    expect(receiptActionRole("mystery", "job")).toBe("other");
    expect(receiptActionRef("tray.thread=node-run-4")).toBe("node-run-4");
    expect(receiptActionRef("tray.open=Alpha")).toBe("Alpha");
    expect(receiptActionRef("tray.retry=bg_1")).toBe("bg_1");
    expect(receiptActionRef("mystery")).toBeNull();

    expect(receiptActionCopy("show-job")).toEqual({
      labelKey: "tsp.receiptShowJob",
      titleKey: "tsp.receiptShowJobTitle",
    });
    expect(receiptActionCopy("show-agent")).toEqual({
      labelKey: "tsp.receiptShowAgent",
      titleKey: "tsp.receiptShowAgentTitle",
    });
    expect(receiptActionCopy("retry-job")).toEqual({
      labelKey: "tsp.receiptRetryJob",
      titleKey: "tsp.receiptRetryJobTitle",
    });
    // 失败子代理的重试需要 omp tray 会话，Studio 不画成死按钮。
    expect(receiptActionCopy("retry-agent")).toBeNull();
  });

  it("uses kind-specific labels for headers and description lines", () => {
    expect(receiptKindLabelKey("job")).toBe("tsp.receiptKindJob");
    expect(receiptKindLabelKey("agent")).toBe("tsp.receiptKindAgent");
    expect(receiptKindLabelKey("other")).toBe("tsp.receiptKind");
    expect(receiptKindTitleKey("job")).toBe("tsp.receiptKindTitleJob");
    expect(receiptKindTitleKey("agent")).toBe("tsp.receiptKindTitleAgent");
    expect(receiptLineLabelKey("job")).toBe("tsp.receiptJobPurpose");
    expect(receiptLineLabelKey("agent")).toBe("tsp.receiptAgentResult");
    expect(receiptLineLabelKey("other")).toBeNull();
  });

  it("localizes duration and exit code meta parts", () => {
    expect(receiptMetaText("14.8s · exit 1 · $0.02", createT("zh-CN"))).toBe("用时 14.8s · 退出码 1 · $0.02");
    expect(receiptMetaText("1m 17s · exit 2", createT("en"))).toBe("took 1m 17s · exit code 2");
  });
});

describe("job tool card lookup", () => {
  it("finds the original tool card by its Job <id> facts without matching longer ids", () => {
    const surface = documentWithJobs();
    expect(jobToolCardId(surface, "bg_1")).toBe("r");
    expect(jobToolCardId(surface, "bg_10")).toBe("r2");
    expect(jobToolCardId(surface, "missing")).toBeNull();
  });

  it("falls back to the receipt summary and stays before the receipt when facts are gone", () => {
    const surface = documentWithJobs();
    expect(
      jobToolCardId(surface, "sleep-1", { summary: "Wait in the background", nodeId: "receipt" }),
    ).toBe("t");
    expect(jobToolCardId(surface, "missing", { summary: "   " })).toBeNull();
    // 收据之前没有匹配这个用途的工具卡（工具卡在收据后面时不回退到未来卡片）。
    const doc = createDocument();
    applyMessage(doc, { verb: "o", body: { id: "s:1", mode: "inline", title: "omp", role: "omp.session" } });
    applyMessage(doc, {
      verb: "f",
      body: {
        sf: "s:1",
        s: 1,
        ops: [
          add("main", "s:1", "col", {}),
          add("activity", "main", "col", {}),
          add("receipt", "activity", "col", { role: "omp.fleet.receipt", status: "failed" }),
          add("t", "main", "tool", { role: "omp.tool.bash", name: "bash", intent: "Wait in the background" }),
        ],
      },
    });
    const late = doc.surfaces.get("s:1")!;
    expect(jobToolCardId(late, "sleep-1", { summary: "Wait in the background", nodeId: "receipt" })).toBeNull();
  });

  it("reads the command from the tool card code block, falling back to the card parameter", () => {
    const surface = documentWithJobs();
    expect(jobCommandFromCard(surface, "r")).toBe("sleep 60");
    expect(jobCommandFromCard(surface, "r2")).toBe("echo ten");
    expect(jobCommandFromCard(surface, "missing")).toBeNull();
  });
});
