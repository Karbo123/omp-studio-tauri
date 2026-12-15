// 分叉 / 回溯把用户消息原文带回输入框：omp 19.6 的会话文件里图片是 `<IMG .../>`，
// 直接放进草稿会是一段裸 HTML。这里把它们恢复成输入框的 `[Image #N]` + 附件（经主进程读字节）。
// 读不到或不是支持的图片时换成 `#N` 文字，至少不把 HTML 原样显示在输入框里。
import type { PromptImage, RestoredDraft, TaskId } from "../../../../shared/ipc.ts";
import {
  listImagePlaceholders,
  replaceImagePlaceholders,
} from "../../../../shared/tsp/image-placeholders.ts";

const PROMPT_MIMES: ReadonlySet<string> = new Set<PromptImage["mimeType"]>([
  "image/png",
  "image/jpeg",
  "image/webp",
  "image/gif",
]);

/** 把分叉 / 回溯返回的用户消息原文变成可放进草稿的 RestoredDraft。 */
export async function restoredDraftFromSessionText(taskId: TaskId, text: string): Promise<RestoredDraft> {
  if (!/<img/i.test(text)) return { text };
  const placeholders = listImagePlaceholders(text);
  if (placeholders.length === 0) return { text };
  const paths = [...new Set(placeholders.map((placeholder) => placeholder.path))];
  const loaded = new Map<string, PromptImage>();
  await Promise.all(
    paths.map(async (path) => {
      try {
        const file = await window.studio.readLinkedImage(taskId, path);
        if (file === null || !PROMPT_MIMES.has(file.type)) return;
        loaded.set(path, { mimeType: file.type as PromptImage["mimeType"], data: file.data });
      } catch {
        // 读失败不挡分叉：下面把占位符降级成 `#N` 纯文字。
      }
    }),
  );
  const images: PromptImage[] = [];
  const pathNumbers = new Map<string, number>();
  const nextText = replaceImagePlaceholders(text, (placeholder) => {
    const image = loaded.get(placeholder.path);
    if (image === undefined) return `#${placeholder.id}`;
    let number = pathNumbers.get(placeholder.path);
    if (number === undefined) {
      images.push(image);
      number = images.length;
      pathNumbers.set(placeholder.path, number);
    }
    return `[Image #${number}]`;
  });
  return images.length === 0 ? { text: nextText } : { text: nextText, images };
}
