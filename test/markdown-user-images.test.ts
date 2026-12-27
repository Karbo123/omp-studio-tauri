// omp 19.6 的用户消息图片占位：Markdown 里画成图片芯片（而不是裸 `<IMG>`），分叉草稿恢复成图片附件。
import { describe, expect, it, vi, afterEach } from "vitest";
import {
  imagePathFromHref,
  listImagePlaceholders,
  parseImagePlaceholder,
  parseTspImageMark,
  replaceImagePlaceholders,
  splitImagePlaceholders,
} from "../src/shared/tsp/image-placeholders.ts";
import type { TspDocument } from "../src/shared/tsp/document.ts";
import { outlineLabel, outlineParts, userMessages } from "../src/shared/tsp/user-messages.ts";
import { splitMarks } from "../src/renderer/src/markdown/marks.ts";
import { prepareUserImages } from "../src/renderer/src/markdown/user-images.ts";
import { mdMarks } from "../src/renderer/src/features/tsp/span-tokens.ts";
import { restoredDraftFromSessionText } from "../src/renderer/src/features/composer/session-draft.ts";
import type { TaskId } from "../src/shared/ipc.ts";

afterEach(() => {
  vi.unstubAllGlobals();
});

const IMG = '<IMG id="1" size="989x256" path="C:/Users/x/AppData/Local/Temp/shot.webp"/>';

describe("omp image placeholders", () => {
  it("parses id, size and path from an IMG tag", () => {
    expect(parseImagePlaceholder(IMG)).toEqual({
      raw: IMG,
      id: 1,
      width: 989,
      height: 256,
      path: "C:/Users/x/AppData/Local/Temp/shot.webp",
    });
    expect(parseImagePlaceholder('<IMG path="C:/a.png"/>')).toBeNull();
    expect(parseImagePlaceholder('<img id="2" path="C:/a.png">')).toMatchObject({ id: 2, width: null });
  });

  it("splits placeholders into image and text parts while leaving code alone", () => {
    const parts = splitImagePlaceholders(`看图 ${IMG} 和 \`${IMG}\` 结束`);
    expect(parts.map((part) => (typeof part === "string" ? part : `#${part.id}`))).toEqual([
      "看图 ",
      "#1",
      ` 和 \`${IMG}\` 结束`,
    ]);
    expect(typeof parts[1] === "object" ? parts[1].path : null).toBe(
      "C:/Users/x/AppData/Local/Temp/shot.webp",
    );
    expect(splitImagePlaceholders("没有图片")).toEqual(["没有图片"]);
  });

  it("turns placeholders into image marks before Markdown parsing", () => {
    const source = `看这个 ${IMG} 问题`;
    const prepared = prepareUserImages(source, undefined);
    expect(prepared.source).not.toContain("<IMG");
    expect(prepared.marks).toHaveLength(1);
    const mark = prepared.marks![0]!;
    expect(mark.image).toEqual({
      href: "C:/Users/x/AppData/Local/Temp/shot.webp",
      number: 1,
      width: 989,
      height: 256,
    });
    const pieces = splitMarks(prepared.source, prepared.marks!);
    expect(pieces.some((piece) => piece.image?.number === 1)).toBe(true);
    expect(pieces.map((piece) => piece.text).join("")).toBe(prepared.source);
    expect(pieces.find((piece) => piece.image !== undefined)?.image?.href).toBe(
      "C:/Users/x/AppData/Local/Temp/shot.webp",
    );
  });

  it("leaves literal IMG tags inside fenced and inline code alone", () => {
    const source = [
      "```html",
      IMG,
      "```",
      "",
      `行内 \`${IMG}\` 仍是代码`,
      "",
      IMG,
    ].join("\n");
    const placeholders = listImagePlaceholders(source);
    expect(placeholders).toHaveLength(1);
    const replaced = replaceImagePlaceholders(source, () => "[chip]");
    expect(replaced).toContain("```html\n" + IMG + "\n```");
    expect(replaced).toContain("`" + IMG + "`");
    expect(replaced).toContain("[chip]");
  });

  it("normalizes file:/// and rejects remote or UNC hrefs", () => {
    expect(imagePathFromHref("file:///C:/Users/x/a%20b.webp")).toBe("C:/Users/x/a b.webp");
    expect(imagePathFromHref("C:\\Users\\x\\a.webp")).toBe("C:\\Users\\x\\a.webp");
    expect(imagePathFromHref("https://example.com/a.png")).toBeNull();
    expect(imagePathFromHref("local://plan.md")).toBeNull();
    expect(imagePathFromHref("//server/share/a.png")).toBeNull();
  });

  it("turns a TSP #N mark with an href into an image mark with size", () => {
    const marks = mdMarks([
      {
        t: "\uF03E #1",
        s: "accent strong",
        href: "file:///C:/Users/x/shot.webp",
        hovercard: { k: "text", p: { spans: [{ t: "989×256 · ~/shot.webp" }] } },
      },
    ]);
    expect(marks).toEqual([
      {
        t: "#1",
        className: "tsp-t-accent tsp-t-strong",
        image: { href: "file:///C:/Users/x/shot.webp", number: 1, width: 989, height: 256 },
      },
    ]);
    // 旧的 TSP 图片标记没有 href（图片在单独的 omp.user.images 行）：仍按原来的文字 span 画。
    const plain = mdMarks([{ t: "\uF03E #1", s: "accent strong" }]);
    expect(plain?.[0]?.image).toBeUndefined();
    expect(plain?.[0]?.className).toBe("tsp-t-accent tsp-t-strong");
  });

  it("parses a TSP image mark with href and local dimensions", () => {
    expect(
      parseTspImageMark({
        t: "\uF03E #2",
        href: "file:///C:/Users/x/a%20b.webp",
        hovercard: { k: "text", p: { spans: [{ t: "320×180 · ~/a b.webp" }] } },
      }),
    ).toEqual({
      number: 2,
      href: "file:///C:/Users/x/a%20b.webp",
      path: "C:/Users/x/a b.webp",
      width: 320,
      height: 180,
    });
    expect(parseTspImageMark({ t: "\uF03E #1", href: "https://example.com/a.png" })).toBeNull();
    expect(parseTspImageMark({ t: "#1" })).toBeNull();
  });

  it("turns outline rows into image + text parts without exposing IMG tags or tofu glyphs", () => {
    expect(outlineParts(`${IMG} 界面右手边，当我的对话记录很长很长的时候`)).toEqual([
      {
        kind: "image",
        number: 1,
        path: "C:/Users/x/AppData/Local/Temp/shot.webp",
        width: 989,
        height: 256,
      },
      { kind: "text", text: "界面右手边，当我的对话记录很长很长的时候" },
    ]);
    expect(outlineLabel(`${IMG} **界面**右手边`)).toBe("界面右手边");
    const images = [
      {
        number: 1,
        href: "file:///C:/Users/x/shot.webp",
        path: "C:/Users/x/shot.webp",
        width: 989,
        height: 256,
      },
    ];
    expect(outlineParts("\uF03E #1 为什么这种没有识别为超链接", images)).toEqual([
      { kind: "image", number: 1, path: "C:/Users/x/shot.webp", width: 989, height: 256 },
      { kind: "text", text: "为什么这种没有识别为超链接" },
    ]);
    // 旧标记没有 href 时不把豆腐块漏到界面上，交给缩略图组件画图标占位。
    expect(outlineParts("\uF03E #1 旧消息")).toEqual([
      { kind: "image", number: 1, path: null, width: null, height: null },
      { kind: "text", text: "旧消息" },
    ]);
    expect(outlineParts("[Image #2, 320x180] 排队中的消息")).toEqual([
      { kind: "image", number: 2, path: null, width: null, height: null },
      { kind: "text", text: "排队中的消息" },
    ]);
  });

  it("extracts image paths from a user card's md marks for the outline", () => {
    const surface = {
      id: "s",
      mode: "inline" as const,
      title: null,
      role: null,
      nodes: new Map([
        ["main", { id: "main", k: "col", p: {}, c: ["u1"], parent: null }],
        ["u1", { id: "u1", k: "card", p: { role: "omp.user" }, c: ["md1"], parent: "main" }],
        [
          "md1",
          {
            id: "md1",
            k: "md",
            p: {
              text: "\uF03E #1 为什么不能跳转",
              marks: [
                {
                  t: "\uF03E #1",
                  href: "file:///C:/Users/x/shot.webp",
                  hovercard: { k: "text", p: { spans: [{ t: "989×256 · ~/shot.webp" }] } },
                },
              ],
            },
            c: [],
            parent: "u1",
          },
        ],
      ]),
      focus: null,
      reveal: null,
      scrolls: [],
      suspended: false,
      lastFrame: 0,
      statusNotes: [],
      toolsExpanded: false,
    };
    const doc: TspDocument = {
      surfaces: new Map([["s", surface]]),
      live: new Set(["s"]),
      blobs: new Map(),
      revealSeq: 0,
    };
    const messages = userMessages(doc);
    expect(messages).toHaveLength(1);
    expect(messages[0]!.images).toEqual([
      {
        number: 1,
        href: "file:///C:/Users/x/shot.webp",
        path: "C:/Users/x/shot.webp",
        width: 989,
        height: 256,
      },
    ]);
    expect(outlineParts(messages[0]!.text, messages[0]!.images)).toEqual([
      { kind: "image", number: 1, path: "C:/Users/x/shot.webp", width: 989, height: 256 },
      { kind: "text", text: "为什么不能跳转" },
    ]);
  });

  it("restores fork/branch text into draft image markers and falls back for unreadable files", async () => {
    vi.stubGlobal("window", {
      studio: {
        readLinkedImage: vi.fn(async (_taskId: TaskId, path: string) =>
          path.endsWith("shot.webp") ? { name: "shot.webp", type: "image/webp", data: "AQID" } : null,
        ),
      },
    });
    const missing = '<IMG id="2" size="10x10" path="C:/tmp/missing.png"/>';
    const draft = await restoredDraftFromSessionText("t1" as TaskId, `${IMG} 说明 ${missing}`);
    expect(draft.text).toContain("[Image #1]");
    expect(draft.text).toContain("#2");
    expect(draft.text).not.toContain("<IMG");
    expect(draft.images).toEqual([{ mimeType: "image/webp", data: "AQID" }]);
  });
});
