// 跟随全局时显示的自动压缩阈值百分比。omp 输入框卡片上的 mark 在运行中改写覆盖层阈值后要等下一次会话事件
// 才重算（omp 19.6.1 的 status-line computed 只追踪 auto-compact 开关），所以优先用全局/项目 compaction 设置
// 按当前模型算；设置还没读到时退回 TaskState.contextCompaction 里 omp 给的生效值。
import type { TaskState } from "../../../../shared/ipc.ts";
import { compactionTrigger } from "../../../../shared/compaction-trigger.ts";
import { useCompaction } from "./compaction-settings.ts";

type AutoCompactTask = Pick<
  TaskState,
  "projectId" | "model" | "autoCompactThreshold" | "contextCompaction"
>;

export function useInheritedAutoCompact(task: AutoCompactTask | undefined): number | null {
  const settings = useCompaction(task?.projectId ?? null, task?.autoCompactThreshold === null);
  const model = task?.model ?? null;
  const window = model?.contextWindow ?? null;
  if (settings !== null && model !== null && window !== null && window > 0) {
    if (!settings.enabled) return null;
    const trigger = compactionTrigger(settings, model.key, window);
    return trigger.percent !== null
      ? trigger.percent
      : Math.round((trigger.tokens / window) * 100);
  }
  return task?.contextCompaction == null ? null : Math.round(task.contextCompaction.autoAtPercent);
}
