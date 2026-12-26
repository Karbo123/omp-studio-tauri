// 文字里的"字面标记"（TSP md.marks：用户消息里的 @文件、技能、提及、图片）：把 text 按标记切成 普通 / 标记 片段（纯函数）。
// 同一位置多个标记可匹配时取最长的；不重叠、按出现顺序，空标记忽略。

export interface ImageMark {
  /** 本地图片 href（TSP 的 file:///… 或原始路径）。 */
  readonly href: string;
  /** omp 的编号（#N）。 */
  readonly number: number;
  readonly width: number | null;
  readonly height: number | null;
}

/** 舰队标记（omp 的 `agent://` / `job://` 提及）：命中时由 Markdown 的 renderMark 画成状态胶囊。 */
export interface FleetMark {
  readonly kind: "agent" | "job";
  /** 子代理 / 后台任务的 id（也是标记文字）。 */
  readonly id: string;
  readonly href: string;
  /** TspTrayStatus；omp 没给时为 undefined。 */
  readonly status?: string | undefined;
}

export interface TextMark {
  /** 要匹配的字面文字。 */
  readonly t: string;
  /** 命中时包的 span 的类名；图片标记可以不给。 */
  readonly className?: string | undefined;
  /** 命中时画成图片芯片（带缩略图 + #N）而不是文字 span。 */
  readonly image?: ImageMark | undefined;
  /** 舰队标记：命中时交给 Markdown 的 renderMark 画成状态胶囊。 */
  readonly fleet?: FleetMark | undefined;
}

export interface MarkPiece {
  readonly text: string;
  /** 命中普通标记时的类名；普通文字为 undefined。 */
  readonly className?: string | undefined;
  /** 命中图片标记时的图片信息。 */
  readonly image?: ImageMark | undefined;
  /** 命中的舰队标记（状态胶囊）。 */
  readonly fleet?: FleetMark | undefined;
}

export function splitMarks(text: string, marks: readonly TextMark[]): MarkPiece[] {
  const live = marks
    .filter((mark) => mark.t !== "" && (mark.className !== undefined || mark.image !== undefined || mark.fleet !== undefined))
    .sort((a, b) => b.t.length - a.t.length);
  if (live.length === 0 || text === "") return [{ text }];
  const pieces: MarkPiece[] = [];
  let plainFrom = 0;
  let at = 0;
  while (at < text.length) {
    const hit = live.find((mark) => text.startsWith(mark.t, at));
    if (!hit) {
      at += 1;
      continue;
    }
    if (at > plainFrom) pieces.push({ text: text.slice(plainFrom, at) });
    pieces.push(
      hit.image !== undefined
        ? { text: hit.t, image: hit.image }
        : {
            text: hit.t,
            ...(hit.className !== undefined ? { className: hit.className } : {}),
            ...(hit.fleet !== undefined ? { fleet: hit.fleet } : {}),
          },
    );
    at += hit.t.length;
    plainFrom = at;
  }
  if (plainFrom < text.length) pieces.push({ text: text.slice(plainFrom) });
  return pieces;
}
