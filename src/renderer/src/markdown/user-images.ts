// 把会话正文里的 omp `<IMG .../>` 占位换成渲染层私有的字面标记：Markdown 解析前换掉，
// 这样图片不会进 Markdown 段落或路径识别，渲染时走 UserImageChip（缩略图 + #N）。
import { replaceImagePlaceholders } from "../../../shared/tsp/image-placeholders.ts";
import type { TextMark } from "./marks.ts";

const TOKEN_START = "\uE200";
const TOKEN_END = "\uE201";

function imageToken(index: number): string {
  return `${TOKEN_START}img${index}${TOKEN_END}`;
}

/** 返回换过占位符的正文和合并后的 marks；没有占位符时原样返回，不制造新对象。 */
export function prepareUserImages(
  source: string,
  marks: readonly TextMark[] | undefined,
): { source: string; marks: readonly TextMark[] | undefined } {
  if (!/<img/i.test(source)) return { source, marks };
  const extra: TextMark[] = [];
  const next = replaceImagePlaceholders(source, (placeholder, index) => {
    const token = imageToken(index);
    extra.push({
      t: token,
      image: {
        href: placeholder.path,
        number: placeholder.id,
        width: placeholder.width,
        height: placeholder.height,
      },
    });
    return token;
  });
  if (extra.length === 0) return { source, marks };
  return { source: next, marks: [...(marks ?? []), ...extra] };
}
