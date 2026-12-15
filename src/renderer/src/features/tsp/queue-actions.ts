// 排队消息的 Studio 操作（立即发送指定条目 / 编辑指定条目 / 移除 / 拖拽重排）：主进程把 omp 队列全部取回再按目标顺序放回。
// 失败只弹 toast；操作期间调用方（QueueCol）用 busy 禁用按钮和拖拽。
import type { TaskId } from "../../../../shared/ipc.ts";
import type { TFunction } from "../../../../shared/i18n/index.ts";
import { appendToDraft } from "../composer/draft-store.ts";
import { reportError } from "../../ui/errors.ts";

export async function submitQueuedMessageNow(taskId: TaskId, itemId: string, t: TFunction): Promise<void> {
  try {
    await window.studio.submitQueuedMessageNow(taskId, itemId);
  } catch (error) {
    reportError(t, error);
  }
}

export async function editQueuedMessage(taskId: TaskId, itemId: string, t: TFunction): Promise<void> {
  try {
    const draft = await window.studio.editQueuedMessage(taskId, itemId);
    appendToDraft(taskId, [draft]);
  } catch (error) {
    reportError(t, error);
  }
}

export async function removeQueuedMessage(taskId: TaskId, itemId: string, t: TFunction): Promise<void> {
  try {
    await window.studio.removeQueuedMessage(taskId, itemId);
  } catch (error) {
    reportError(t, error);
  }
}

export async function reorderQueuedMessages(
  taskId: TaskId,
  itemIds: readonly string[],
  t: TFunction,
): Promise<boolean> {
  try {
    await window.studio.reorderQueuedMessages(taskId, [...itemIds]);
    return true;
  } catch (error) {
    reportError(t, error);
    return false;
  }
}
