// 画布悬停的轮次：只给底部提示条用。放在外部小 store 里，鼠标滑过刻度时不触发整个 ChatGraphDialog 重渲染。
import { useSyncExternalStore } from "react";
import type { ProjectChatGraphLayoutNode } from "../../../../shared/project-chat-graph-layout.ts";

let hovered: ProjectChatGraphLayoutNode | null = null;
const listeners = new Set<() => void>();

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

export function setHoveredNode(node: ProjectChatGraphLayoutNode | null): void {
  if (hovered === node) return;
  hovered = node;
  for (const listener of listeners) listener();
}

export function useHoveredNode(): ProjectChatGraphLayoutNode | null {
  return useSyncExternalStore(
    subscribe,
    () => hovered,
    () => null,
  );
}
