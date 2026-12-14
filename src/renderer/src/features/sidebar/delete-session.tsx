// 删除会话（不可撤销，spec §4.2）：任务菜单（侧栏行 / 顶栏 ⋯）、会话菜单和批量菜单都只往这里放请求，DeleteSessionHost（挂在 App 里）
// 弹 danger 确认框；确认后由主进程经 omp 自己的 `/delete` 删掉会话文件（TaskPool.deleteTask / deleteSession）。
// 单条确认沿用原文案；多条用批量文案。成功时任务行随 taskRemoved 消失、会话列表重取；失败 toast 带 omp 的原话，任务和会话都不动。
import type { TFunction } from "../../../../shared/i18n/index.ts";
import type { TaskId } from "../../../../shared/ipc.ts";
import { describeError, errorDetail } from "../../../../shared/ui/errors.ts";
import { useT } from "../../i18n/use-t.ts";
import { createStore, useStoreValue } from "../../store/create-store.ts";
import { ConfirmDialog } from "../../ui/Dialog.tsx";
import { pushToast } from "../dialogs/index.ts";
import { refreshHistorySessions } from "./use-history-sessions.ts";

/** 要删的：任务（有任务记录的，含没在跑的）或会话行（已归档的、终端里开的）。`title` 是界面上显示的标题，空串 = 未命名。 */
export type DeleteTarget =
  | { kind: "task"; taskId: TaskId; title: string }
  | { kind: "session"; sessionId: string; title: string };

let serial = 0;
const request = createStore<{ key: number; targets: DeleteTarget[] } | null>(null);

/** 弹出删除确认框（一条）。 */
export function confirmDelete(target: DeleteTarget): void {
  confirmDeleteMany([target]);
}

/** 弹出删除确认框（一条或多条）：多条共用一次确认、逐项删除。 */
export function confirmDeleteMany(targets: readonly DeleteTarget[]): void {
  if (targets.length === 0) return;
  serial += 1;
  request.set({ key: serial, targets: [...targets] });
}

function failureReason(t: TFunction, error: unknown): string {
  // omp 拒绝（vibe 模式里的 `Exit vibe mode first.` 等）的原话就是原因，直接放进正文；已知的错误用翻译好的那句。
  const known = describeError(t, error);
  return known === t("error.generic") ? errorDetail(error) : known;
}

async function runDelete(t: TFunction, target: DeleteTarget): Promise<void> {
  try {
    if (target.kind === "task") await window.studio.deleteTask(target.taskId);
    else await window.studio.deleteSession(target.sessionId);
  } catch (error) {
    pushToast({
      level: "error",
      message: t("task.deleteFailed", { message: failureReason(t, error) }),
      title: errorDetail(error),
    });
  }
}

async function runDeleteMany(t: TFunction, targets: readonly DeleteTarget[]): Promise<void> {
  if (targets.length === 1) {
    await runDelete(t, targets[0]!);
    await refreshHistorySessions();
    return;
  }
  let failed = 0;
  let firstMessage: string | null = null;
  // 逐项删除：一个失败不拦其余项；最后只弹一条汇总错误（含失败数 + 第一条原话）。
  for (const target of targets) {
    try {
      if (target.kind === "task") await window.studio.deleteTask(target.taskId);
      else await window.studio.deleteSession(target.sessionId);
    } catch (error) {
      failed += 1;
      firstMessage ??= failureReason(t, error);
    }
  }
  await refreshHistorySessions();
  if (failed > 0 && firstMessage !== null) {
    pushToast({
      level: "error",
      message: t("sidebar.batchDeleteFailed", { failed, message: firstMessage }),
    });
  }
}

export function DeleteSessionHost() {
  const t = useT();
  const current = useStoreValue(request, (state) => state);
  if (current === null) return null;
  const { targets } = current;
  const single = targets.length === 1 ? targets[0]! : null;
  const close = () => {
    if (request.get()?.key === current.key) request.set(null);
  };
  return (
    <ConfirmDialog
      key={current.key}
      danger
      testId="delete-session-dialog"
      title={single !== null ? t("task.deleteTitle") : t("sidebar.batchDeleteTitle", { n: targets.length })}
      body={
        single !== null
          ? t("task.deleteBody", { title: single.title === "" ? t("task.untitled") : single.title })
          : t("sidebar.batchDeleteBody", { n: targets.length })
      }
      confirmLabel={t("task.deleteConfirm")}
      onCancel={close}
      onConfirm={() => {
        close();
        void runDeleteMany(t, targets);
      }}
    />
  );
}
