// 构建会话顶部的批准计划卡片：从主进程读取会话开头的 mode_change.approvedPlanFilePath。
// 只读 ~/.omp 的会话文件，不改 omp 的对话；路径按当前任务会话自己的 local:// 挂载解析。
// 卡片本身不冒充 omp.user，不参与对话轮次 / 对话线统计。
import { useEffect, useState } from "react";
import type { TaskId, TaskPlanInfo } from "../../../../shared/ipc.ts";
import { useTaskValue } from "../../store/index.ts";
import { FileIcon } from "../../icons.tsx";
import { useT } from "../../i18n/use-t.ts";
import { Button, Badge } from "../../ui/controls.tsx";
import { PathText } from "../../markdown/PathText.tsx";
import { openFilePreview } from "../file-preview/index.ts";
import "./plan-notice.css";

export function PlanNotice({ taskId, refreshKey }: { taskId: TaskId; refreshKey: string }) {
  const t = useT();
  const status = useTaskValue(taskId, (task) => task?.status);
  const [plan, setPlan] = useState<TaskPlanInfo | null>(null);

  useEffect(() => {
    let cancelled = false;
    window.studio.getTaskPlan(taskId).then(
      (info) => {
        if (!cancelled) setPlan(info);
      },
      () => {
        if (!cancelled) setPlan(null);
      },
    );
    return () => {
      cancelled = true;
    };
  }, [taskId, refreshKey, status]);

  if (plan === null) return null;
  const canOpen = plan.exists && plan.path !== null;
  const open = () => {
    if (!canOpen || plan.path === null) return;
    openFilePreview(taskId, plan.path);
  };

  return (
    <section className="plan-notice" data-testid="plan-notice" data-role="studio.plan" aria-label={t("tsp.planTitle")}>
      <div className="plan-notice-head">
        <span className="plan-notice-icon" aria-hidden="true">
          <FileIcon size={15} />
        </span>
        <span className="plan-notice-title">{t("tsp.planTitle")}</span>
        {!plan.exists && (
          <Badge tone="warning" testId="plan-notice-missing">
            {t("tsp.planMissing")}
          </Badge>
        )}
        <Button
          className="plan-notice-open"
          size="sm"
          variant="secondary"
          icon={<FileIcon size={14} />}
          testId="plan-notice-open"
          disabled={!canOpen}
          title={plan.exists ? undefined : t("tsp.planMissingTitle")}
          onClick={open}
        >
          {t("tsp.planOpen")}
        </Button>
      </div>
      <div className="plan-notice-uri" data-testid="plan-notice-uri">
        <PathText text={plan.uri} taskId={taskId} />
      </div>
      {plan.path !== null && (
        <div className="plan-notice-resolved" data-testid="plan-notice-resolved" title={plan.path}>
          {plan.path}
        </div>
      )}
    </section>
  );
}
