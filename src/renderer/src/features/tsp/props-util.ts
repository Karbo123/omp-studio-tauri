// 节点 props 是 `Record<string, unknown>`（来自程序，不可信）：读嵌套字段前先收窄，不靠断言。
import type { DocNode } from "../../../../shared/tsp/document.ts";
import { finiteNumber, isRecord } from "../../../../shared/type-guards.ts";

export function asString(value: unknown): string | undefined {
  return typeof value === "string" ? value : undefined;
}

export function asNumber(value: unknown): number | undefined {
  return finiteNumber(value) ?? undefined;
}

export function asArray(value: unknown): readonly unknown[] {
  return Array.isArray(value) ? value : [];
}

/**
 * section 的头部子节点：老格式由 `p.head` 指定；omp 19.x 进行中的思考（`omp.thinking.live`）不写 `p.head`，
 * 第一个子节点就是状态行（spinner + "Thinking…" + elapsed），后面才是流式正文。不把这个 row 当头部，
 * sparkle 图标会单独占一行，状态行掉进 body 里（缩进 + 折叠轨），看起来像两行错位。
 */
export function sectionHeadChildId(
  node: Pick<DocNode, "p" | "c">,
  peek?: (id: string) => DocNode | null | undefined,
): string | null {
  const { head, role } = node.p;
  if (typeof head === "string" && node.c.includes(head)) return head;
  if (role === "omp.thinking.live" && node.c.length > 1) {
    const first = node.c[0];
    if (first !== undefined && peek?.(first)?.k === "row") return first;
  }
  return null;
}

/** preview 属性（`{lines:N}` / `"auto"`）→ 行数；不是正数或没给返回 null。`auto` = 10。 */
export function previewToLines(preview: unknown): number | null {
  if (preview === "auto") return 10;
  if (isRecord(preview)) {
    const lines = asNumber(preview.lines);
    if (lines !== undefined && Math.floor(lines) >= 1) return Math.floor(lines);
  }
  return null;
}
