// 全局/项目的压缩设置（omp config list 的 compaction.* 生效值）：按项目记住，草稿的圆环一出现就预读，
// 打开构成时直接有，再在后台重读。读不到就不画预留段。
import { useEffect, useState } from "react";
import type { CompactionSettings, ProjectId } from "../../../../shared/ipc.ts";

const compactionCache = new Map<string, CompactionSettings | null>();
const compactionInflight = new Map<string, Promise<CompactionSettings | null>>();

function loadCompaction(projectId: ProjectId | null): Promise<CompactionSettings | null> {
  const key = projectId ?? "";
  const pending = compactionInflight.get(key);
  if (pending !== undefined) return pending;
  const job = window.studio
    .getModelInsights(projectId, [])
    .then(
      (insights) => insights.compaction,
      () => compactionCache.get(key) ?? null,
    )
    .then((settings) => {
      compactionCache.set(key, settings);
      return settings;
    })
    .finally(() => compactionInflight.delete(key));
  compactionInflight.set(key, job);
  return job;
}

/** 草稿的圆环挂上时调：还没读过这个项目的压缩设置就先读。 */
export function prefetchCompaction(projectId: ProjectId | null): void {
  if (!compactionCache.has(projectId ?? "")) void loadCompaction(projectId);
}

export function useCompaction(projectId: ProjectId | null, enabled = true): CompactionSettings | null {
  const [settings, setSettings] = useState<CompactionSettings | null>(
    () => compactionCache.get(projectId ?? "") ?? null,
  );
  useEffect(() => {
    if (!enabled) return undefined;
    let current = true;
    setSettings(compactionCache.get(projectId ?? "") ?? null);
    void loadCompaction(projectId).then((next) => current && setSettings(next));
    return () => {
      current = false;
    };
  }, [projectId, enabled]);
  return settings;
}
