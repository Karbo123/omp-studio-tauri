// 连续工具组的组员（展开时由 MainFlow 用 Provider 包住，不增加 DOM 节点）：告诉工具卡它是某组头下面的子调用。
// 工具卡据此缩进并在左侧画一条父级引导线，让「组头（parent）→ 工具卡（children）」在视觉上不是平的。
import { createContext, useContext } from "react";

export interface ToolRunChildInfo {
  readonly first: boolean;
  readonly last: boolean;
  /** 这一组连续工具共用的 id：悬停组引导线任意一段时整条竖线一起加粗。 */
  readonly group: string;
  /** 点这行左侧的组引导线收起整个连续工具组。 */
  readonly collapse: () => void;
}

export const ToolRunChildContext = createContext<ToolRunChildInfo | null>(null);

export function useToolRunChild(): ToolRunChildInfo | null {
  return useContext(ToolRunChildContext);
}
