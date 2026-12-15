// 弹窗壳给内部节点提供的上下文：omp 固定发来的英文界面文案（/jobs 的标题、状态、Close 等）按 Studio 当前语言显示；
// 命令、输出、工具名、id 等数据保持原样。Overlay 挂 provider，Button / Text / Kv / Clamp / Elapsed 消费。
import { createContext } from "react";
import type { TFunction } from "../../../../../shared/i18n/index.ts";

export interface OverlayChrome {
  /** `omp.overlay.<role>` 去掉前缀后的 role；普通 overlay 没有 role 时为 null。 */
  role: string | null;
  t: TFunction;
}

export const OverlayChromeContext = createContext<OverlayChrome | null>(null);
