// 侧栏批量动作：置顶（只操作状态不同的项；纯历史会话先恢复成任务再 /pin）。归档 / 删除在各自模块里。
import type { TFunction } from "../../../../shared/i18n/index.ts";
import type { TaskId } from "../../../../shared/ipc.ts";
import { errorDetail } from "../../../../shared/ui/errors.ts";
import { pinTarget, type SidebarItem } from "../../../../shared/ui/sidebar-model.ts";
import { pushToast } from "../dialogs/index.ts";
import { refreshProjects } from "./projects-store.ts";
import { refreshHistorySessions } from "./use-history-sessions.ts";

/** 批量置顶 / 取消置顶：目标状态 = 全部已置顶 ? 取消置顶 : 置顶；仅对状态不同的项操作，逐项执行，最后弹一条汇总。 */
export async function batchPin(items: readonly SidebarItem[], t: TFunction): Promise<void> {
  const target = pinTarget(items);
  const desired = target === "pin";
  const differ = items.filter((item) => item.pinned !== desired);
  if (differ.length === 0) return;
  let acted = 0;
  let failed = 0;
  let firstMessage: string | null = null;
  for (const item of differ) {
    try {
      let taskId: TaskId;
      if (item.kind === "task") {
        taskId = item.task.id;
      } else {
        const task = await window.studio.resumeSession(item.session.id);
        taskId = task.id;
      }
      // /pin 是切换命令：只对状态和目标不同的项调，所以这里都是 toggle 到目标状态。
      await window.studio.runTaskCommand(taskId, { kind: "pin" });
      acted += 1;
    } catch (error) {
      failed += 1;
      firstMessage ??= errorDetail(error);
    }
  }
  await Promise.all([refreshHistorySessions(), refreshProjects()]);
  if (failed > 0 && firstMessage !== null) {
    pushToast({ level: "error", message: t("sidebar.batchPinFailed", { failed, message: firstMessage }) });
  } else if (acted > 0) {
    pushToast({ message: t(desired ? "sidebar.batchPinned" : "sidebar.batchUnpinned", { n: acted }) });
  }
}
