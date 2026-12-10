// Chat Graph 曲线的拖拽长度只属于 Studio 的视图状态：按项目目录存在 localStorage，不碰会话文件。
// 键里带项目 cwd，切换项目 / 重开对话框仍保留；「重置布局」清掉。
import type { ProjectChatGraphAdjustments } from "../../../../shared/project-chat-graph-layout.ts";

const STORAGE_PREFIX = "omp-studio.chat-graph.curves:";

function key(cwd: string): string {
  return `${STORAGE_PREFIX}${cwd}`;
}

export function loadCurveAdjustments(cwd: string): ProjectChatGraphAdjustments {
  try {
    const raw = localStorage.getItem(key(cwd));
    if (raw === null) return {};
    const parsed: unknown = JSON.parse(raw);
    if (typeof parsed !== "object" || parsed === null) return {};
    const result: Record<string, { startDx?: number; startDy?: number; endDx?: number; endDy?: number }> = {};
    for (const [curveId, value] of Object.entries(parsed as Record<string, unknown>)) {
      if (typeof value !== "object" || value === null) continue;
      const record = value as Record<string, unknown>;
      const adjustment: { startDx?: number; startDy?: number; endDx?: number; endDy?: number } = {};
      for (const field of ["startDx", "startDy", "endDx", "endDy"] as const) {
        const number = record[field];
        if (typeof number === "number" && Number.isFinite(number)) adjustment[field] = number;
      }
      result[curveId] = adjustment;
    }
    return result;
  } catch {
    return {};
  }
}

export function saveCurveAdjustments(cwd: string, adjustments: ProjectChatGraphAdjustments): void {
  try {
    localStorage.setItem(key(cwd), JSON.stringify(adjustments));
  } catch {
    // 隐私模式 / 配额满：视图状态存不下不影响图本身。
  }
}
