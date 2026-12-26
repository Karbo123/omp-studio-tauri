// omp 19.8.2：审批门改成 dock 里的 omp.approval，扩展界面放进 omp.dock.dialog，弹窗可点 × 关。
import { describe, expect, it } from "vitest";
import { applyMessage, createDocument } from "../src/shared/tsp/document.ts";
import {
  findGateButton,
  findMessageTarget,
  GATE_ACTION_APPROVE,
  GATE_ACTION_DENY,
  isApprovalDuplicateButton,
  isExtensionView,
} from "../src/shared/tsp/gate.ts";
import { deriveTaskStatus } from "../src/shared/tsp/task-status.ts";
import { closesOnOutsideClick, hasCloseButton } from "../src/shared/tsp/overlay-esc.ts";
import { swipeActions } from "../src/renderer/src/features/tsp/swipe-actions.ts";
import { loadTspFixture, tspDocMessages } from "./tsp-fixtures.ts";

function replay(name: string) {
  const doc = createDocument();
  return {
    doc,
    steps: tspDocMessages(loadTspFixture(name)).map(({ message }) => {
      applyMessage(doc, message);
      return {
        target: findMessageTarget(doc),
        ask: deriveTaskStatus(doc).ask,
        approve: findGateButton(doc, GATE_ACTION_APPROVE),
        deny: findGateButton(doc, GATE_ACTION_DENY),
      };
    }),
  };
}

describe("approval-19.jsonl（omp 19.8.2）", () => {
  const { doc, steps } = replay("approval-19");
  const waiting = steps.filter((step) => step.ask !== null);
  const input = { kind: "ready", sf: "s:1", id: "dock/composer/composer/line/input" } as const;

  it("dock 里的 omp.approval 是审批门：输入框仍可发送（发消息 = 拒绝并说明理由）", () => {
    expect(waiting.length).toBeGreaterThan(0);
    for (const step of waiting) {
      expect(step.ask).toEqual({ title: "bash", approval: true });
      expect(step.target).toEqual({ ...input, approval: true });
    }
    const first = steps.findIndex((step) => step.ask !== null);
    const last = steps.findLastIndex((step) => step.ask !== null);
    expect(steps[first - 1]?.target).toEqual({ ...input, approval: false });
    expect(steps[last + 1]?.target).toEqual({ ...input, approval: false });
  });

  it("Deny / Approve 按动作名找得到；19.8 的按钮不藏", () => {
    for (const step of waiting) {
      expect(step.approve).toEqual({ sf: "s:1", id: "dock/composer/approval/0/actions/approve" });
      expect(step.deny).toEqual({ sf: "s:1", id: "dock/composer/approval/0/actions/deny" });
    }
    const hidden = new Set<string>();
    for (const sf of doc.live) {
      const nodes = doc.surfaces.get(sf)!.nodes;
      for (const node of nodes.values()) {
        if (isApprovalDuplicateButton(node, (id) => nodes.get(id) ?? null)) hidden.add(node.id);
      }
    }
    expect([...hidden]).toEqual([]);
  });
});

describe("18 的审批卡仍不画重复的 Deny / Approve", () => {
  it("只藏 18 门（omp.editor.ask.approval）底栏的两个按钮", () => {
    const doc = createDocument();
    const hidden = new Set<string>();
    for (const { message } of tspDocMessages(loadTspFixture("approval"))) {
      applyMessage(doc, message);
      const nodes = doc.surfaces.get("s:1")!.nodes;
      for (const node of nodes.values()) {
        if (isApprovalDuplicateButton(node, (id) => nodes.get(id) ?? null)) hidden.add(node.id);
      }
    }
    expect([...hidden].sort()).toEqual(["t.actions/approve", "t.actions/deny"]);
  });
});

describe("ask-booldeck.jsonl（omp 19.8.2 的 <booldeck>）", () => {
  it("卡片上的 actions.swipe 解析成方向动作；用按钮答掉后卡片换成 omp.swipe.gone", () => {
    const doc = createDocument();
    const sides: unknown[] = [];
    let sawGone = false;
    for (const { message } of tspDocMessages(loadTspFixture("ask-booldeck"))) {
      applyMessage(doc, message);
      for (const surface of doc.surfaces.values()) {
        for (const node of surface.nodes.values()) {
          if (node.p["role"] === "omp.swipe.gone") sawGone = true;
          const parsed = swipeActions(node.p["actions"]);
          if (parsed !== null && !sides.includes(JSON.stringify(parsed))) sides.push(JSON.stringify(parsed));
        }
      }
    }
    expect(sides).toContain(JSON.stringify({ left: "no", right: "yes", up: "skip" }));
    expect(sawGone).toBe(true);
  });
});

describe("omp 19.8 的扩展界面（omp.dock.dialog）", () => {
  it("rows 在输入框上方的对话框里也算扩展自绘界面（面板占着输入框），删掉后不算", () => {
    const doc = createDocument();
    applyMessage(doc, { verb: "o", body: { id: "s:1", mode: "inline", title: "omp", role: "omp.session" } });
    applyMessage(doc, {
      verb: "f",
      body: { sf: "s:1", s: 1, ops: [["add", "dock", "s:1", null, { id: "dock", k: "col" }]] },
    });
    applyMessage(doc, {
      verb: "f",
      body: {
        sf: "s:1",
        s: 2,
        ops: [
          ["add", "dock/composer", "dock", null, { id: "dock/composer", k: "col" }],
          ["add", "dock/composer/dialog", "dock/composer", null, { id: "dock/composer/dialog", k: "col", p: { role: "omp.dock.dialog" } }],
          ["add", "dock/composer/dialog/0", "dock/composer/dialog", null, { id: "dock/composer/dialog/0", k: "rows" }],
        ],
      },
    });
    const surface = doc.surfaces.get("s:1")!;
    const dialog = surface.nodes.get("dock/composer/dialog")!;
    const rows = surface.nodes.get("dock/composer/dialog/0")!;
    expect(isExtensionView(rows, dialog)).toBe(true);
    applyMessage(doc, {
      verb: "f",
      body: { sf: "s:1", s: 3, ops: [["del", "dock/composer/dialog/0"]] },
    });
    expect(findMessageTarget(doc).kind).not.toBe("panel");
  });
});

describe("overlay 关闭安全", () => {
  it("模态弹窗有右上角 ×（终端弹窗除外）；只读弹窗点外面关，要填写的弹窗不关", () => {
    expect(hasCloseButton("omp.overlay.jobs")).toBe(true);
    expect(hasCloseButton(undefined)).toBe(true);
    expect(hasCloseButton("omp.overlay.console")).toBe(false);
    expect(closesOnOutsideClick("omp.overlay.jobs")).toBe(true);
    expect(closesOnOutsideClick("omp.overlay.sessionInfo")).toBe(true);
    expect(closesOnOutsideClick("omp.overlay.planReview")).toBe(false);
    expect(closesOnOutsideClick("omp.overlay.login")).toBe(false);
    expect(closesOnOutsideClick(undefined)).toBe(false);
  });
});
