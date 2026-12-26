// 按注册表画一个节点的全部子节点。每个子节点自己按 id 订阅（useTspNode），记录没换就不重画。
import { memo, useEffect, useState, type ComponentType } from "react";
import type { DocNode } from "../../../../shared/tsp/document.ts";
import type { NodeProps, TspContext } from "./node-props.ts";
import { nodeRegistry } from "./registry.ts";
import { TextFallback } from "./nodes/fallback.tsx";
import { peekTspNode, useHasTrailingErrorCard, useTspNode } from "./tsp-store.ts";
import { getTask, useTaskValue } from "../../store/index.ts";
import { neverDrawn } from "./node-blank.ts";
import { ERROR_BANNER_ROLE, isOmpErrorDuplicate } from "../../../../shared/tsp/error-turn.ts";

// 哪些节点不画（omp 自己的输入框 / 欢迎块 / HUD / 重复的错误节点 / 旁路提问弹窗 / 审批重复按钮）见 node-blank.ts 的 neverDrawn，
// 父容器据此判断自己有没有可显示的子节点（data-blank）。

export const TspNode = memo(function TspNode({ id, ctx }: { id: string; ctx: TspContext }) {
  const node = useTspNode(ctx.taskId, ctx.sf, id);
  if (node === null || neverDrawn(node, (other) => peekTspNode(ctx.taskId, ctx.sf, other))) return null;
  // Studio 切模型时要在后台点开 omp 的模型选择器并 activate 目标项；那个浮层是内部操作，不画给用户。
  if (ctx.hideModelPicker === true && node.k === "picker") return null;
  if (isModelPicker(node)) return <ModelPickerGate node={node} ctx={ctx} />;
  const nodeRole = node.p["role"];
  const Component = nodeRegistry()[node.k] ?? TextFallback;
  // 错误横幅只在有错误卡时才不画：只有它订阅"有没有错误卡"，别的节点不多订阅。
  if (nodeRole === ERROR_BANNER_ROLE) return <ErrorBanner Component={Component} node={node} ctx={ctx} />;
  return <Component node={node} ctx={ctx} />;
});

function isModelPicker(node: DocNode): boolean {
  return (
    node.k === "picker" &&
    (node.p["noun"] === "models" || node.p["title"] === "Switch model")
  );
}

/// omp 的模型选择器是 Studio 切模型的内部手段。taskState 的 modelSwitching 和 TSP 批次走两条事件，
/// 首帧可能先画出来再被隐藏；先空等一小会儿再挂载，内部切换期间始终不插入 DOM。用户自己打开的
/// 模型选择器仍然会出现（只是晚 100ms）。
function ModelPickerGate({ node, ctx }: { node: DocNode; ctx: TspContext }) {
  const switching = useTaskValue(ctx.taskId, (task) => task?.modelSwitching === true) ?? false;
  const [armed, setArmed] = useState(false);
  useEffect(() => {
    setArmed(false);
    const timer = window.setTimeout(() => {
      if (getTask(ctx.taskId)?.modelSwitching !== true) setArmed(true);
    }, 100);
    return () => window.clearTimeout(timer);
  }, [node.id, ctx.taskId]);
  if (switching || ctx.hideModelPicker === true || !armed) return null;
  const Component = nodeRegistry()[node.k] ?? TextFallback;
  return <Component node={node} ctx={ctx} />;
}

function ErrorBanner({ Component, node, ctx }: NodeProps & { Component: ComponentType<NodeProps> }) {
  const hasErrorCard = useHasTrailingErrorCard(ctx.taskId, ctx.sf);
  return isOmpErrorDuplicate(node, hasErrorCard) ? null : <Component node={node} ctx={ctx} />;
}

export function TspChildren({ node, ctx }: NodeProps) {
  return (
    <>
      {node.c.map((id) => (
        <TspNode key={id} id={id} ctx={ctx} />
      ))}
    </>
  );
}
