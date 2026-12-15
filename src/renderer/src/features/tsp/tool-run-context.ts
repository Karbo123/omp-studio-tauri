// 连续工具组的组员（展开时由 MainFlow 用 Provider 包住，不增加 DOM 节点）：告诉工具卡它是某组头下面的子调用。
// 工具卡据此缩进并在左侧画一条父级引导线，让「组头（parent）→ 工具卡（children）」在视觉上不是平的。
import { createContext, useContext } from "react";

export interface ToolRunChildInfo {
  readonly first: boolean;
  readonly last: boolean;
}

export const ToolRunChildContext = createContext<ToolRunChildInfo | null>(null);

export function useToolRunChild(): ToolRunChildInfo | null {
  return useContext(ToolRunChildContext);
}
