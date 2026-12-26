// omp 系统提示词里读者界面会画的剩余写法：`> [!KIND]` 提示框、`<details>` 折叠、单独一行的 `<iframe>` 链接。
import { createElement as h, Fragment } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { parseBlocks, parseStreaming } from "../src/renderer/src/markdown/parse.ts";
import { renderBlock, type RenderContext } from "../src/renderer/src/markdown/render.ts";

const ctx: RenderContext = { openLink: () => undefined };

function render(source: string, context: RenderContext = ctx): string {
  const blocks = parseBlocks(source);
  const nodes = blocks.map((block) => renderBlock(block, context));
  return renderToStaticMarkup(h(Fragment, null, nodes));
}

describe("omp markdown 提示框与折叠", () => {
  it("<details> 同一行写完（<summary> 和 </details> 都在开头行）也能闭合", () => {
    const blocks = parseBlocks("<details><summary>短</summary>正文</details>\n\n后文");
    expect(blocks).toHaveLength(2);
    expect(blocks[0]!.tokens?.[0]!.meta).toMatchObject({ name: "details", title: "短", closed: true });
    expect(
      blocks[0]!.tokens?.some((token) => token.type === "inline" && token.content === "正文"),
    ).toBe(true);
    expect(render("<details><summary>短</summary>正文</details>\n\n后文")).toContain("<p>后文</p>");
  });
  it("> [!WARNING] 标题换成提示框，标记不进正文，正文照常渲染", () => {
    const source = ["> [!WARNING] 数据会丢", "> 先备份 **重要数据**"].join("\n");
    const blocks = parseBlocks(source);
    expect(blocks).toHaveLength(1);
    expect(blocks[0]!.tokens?.map((token) => token.type)).toEqual([
      "directive_open",
      "paragraph_open",
      "inline",
      "paragraph_close",
      "directive_close",
    ]);
    const out = render(source);
    expect(out).toContain('class="md-callout"');
    expect(out).toContain('data-name="warning"');
    expect(out).toContain('data-tone="warning"');
    expect(out).toContain("Warning");
    expect(out).toContain("数据会丢");
    expect(out).toContain("<strong>重要数据</strong>");
    expect(out).not.toContain("[!WARNING]");
  });

  it("没标题的 > [!NOTE] 用默认标签；别名和行内格式照常", () => {
    const out = render("> [!TIP] **提示**\n> 正文");
    expect(out).toContain('data-name="tip"');
    expect(out).toContain("Tip");
    expect(out).toContain("<strong>提示</strong>");
    expect(out).toContain("<p>正文</p>");
    const noTitle = render("> [!NOTE]\n>\n> 第二段");
    expect(noTitle).toContain("Note");
    expect(noTitle).toContain("<p>第二段</p>");
    expect(noTitle).not.toContain("[!NOTE]");
  });

  it("不是提示框名字的引用照旧是引用", () => {
    const out = render("> [!FOO] x");
    expect(out).toContain("<blockquote>");
    expect(out).not.toContain("md-callout");
    expect(render("> [!DETAILS] x")).toContain("<blockquote>");
  });

  it("<details><summary> 解析成折叠块，标签本身不进 DOM", () => {
    const source = ["<details>", "<summary>完整日志</summary>", "", "- 一行", "</details>", "", "之后"].join("\n");
    const blocks = parseBlocks(source);
    const tokens = blocks[0]!.tokens ?? [];
    expect(tokens[0]!.type).toBe("directive_open");
    expect(tokens[0]!.meta).toMatchObject({ name: "details", kind: "fold", title: "完整日志", closed: true });
    expect(tokens.some((token) => token.type === "inline" && token.content === "一行")).toBe(true);
    const out = render(source);
    expect(out).toContain("md-directive-fold");
    expect(out).toContain("完整日志");
    expect(out).toContain("<p>之后</p>");
    expect(out).not.toContain("&lt;");
    expect(out).not.toContain("</details>");
  });

  it("<details> 的 summary 可以在下一行；嵌套 details 正确配对；围栏里的 </details> 不算", () => {
    const nextLine = parseBlocks("<details>\n<summary>日志</summary>\n正文\n</details>");
    expect(nextLine[0]!.tokens?.[0]!.meta).toMatchObject({ name: "details", title: "日志", closed: true });
    expect(
      nextLine[0]!.tokens?.some((token) => token.type === "inline" && token.content === "正文"),
    ).toBe(true);
    const nested = parseBlocks(
      ["<details><summary>外</summary>", "<details><summary>内</summary>", "里", "</details>", "</details>"].join("\n"),
    );
    const opens = (nested[0]!.tokens ?? []).filter(
      (token) => token.type === "directive_open" && token.meta?.["name"] === "details",
    );
    expect(opens.map((token) => token.meta?.["title"])).toEqual(["外", "内"]);
    const fenced = parseBlocks(
      ["<details>", "<summary>日志</summary>", "```", "</details>", "```", "</details>"].join("\n"),
    );
    const tokens = fenced[0]!.tokens ?? [];
    expect(tokens[0]!.meta).toMatchObject({ name: "details", title: "日志", closed: true });
    expect(tokens.some((token) => token.type === "fence" && token.content.includes("</details>"))).toBe(true);
    const fencedHtml = render(
      ["<details>", "<summary>日志</summary>", "```", "</details>", "```", "</details>"].join("\n"),
    );
    expect(fencedHtml).toContain("md-directive-fold");
    expect(fencedHtml).not.toContain("&lt;");
  });

  it("块里的围栏按自己算闭合：没闭合的不当成写完的代码", () => {
    const blocks = parseBlocks(":::details 日志\n```ts\na\n");
    expect(blocks[0]!.closed).toBe(false);
    const seen: boolean[] = [];
    render(":::details 日志\n```ts\na\n```\n```mermaid\ngraph", {
      openLink: () => undefined,
      renderCode: ({ closed }) => {
        seen.push(closed);
        return null;
      },
    });
    expect(seen).toEqual([true, false]);
  });

  it("流式时未闭合的 <details> 边写边画", () => {
    const partial = parseStreaming(null, "前文\n\n<details>\n<summary>日志</summary>\n正在输出");
    const directive = partial.blocks.find((block) => block.tokens?.[0]?.type === "directive_open");
    expect(directive?.tokens?.[0]!.meta).toMatchObject({ name: "details", title: "日志", closed: false });
    expect(
      directive?.tokens?.some((token) => token.type === "inline" && token.content === "正在输出"),
    ).toBe(true);
    const out = renderToStaticMarkup(
      h(Fragment, null, partial.blocks.map((block) => renderBlock(block, ctx))),
    );
    expect(out).toContain("md-directive-fold");
    expect(out).not.toContain("&lt;details&gt;");
  });
});

describe("omp markdown iframe 链接", () => {
  it("单独一行的 <iframe> 画成链接，不在回答里加载网页", () => {
    const opened: string[] = [];
    const files: string[] = [];
    const context: RenderContext = {
      openLink: (href) => opened.push(href),
      openFile: (href) => files.push(href),
    };
    const remote = render('<iframe src="https://example.com/page" title="示例页"></iframe>', context);
    expect(remote).not.toMatch(/<iframe/i);
    expect(remote).toContain('href="https://example.com/page"');
    expect(remote).toContain("示例页");
    const local = render('<iframe src="report.html"></iframe>', context);
    expect(local).toContain('href="report.html"');
    expect(local).toContain("report.html");
    expect(render('<iframe src="javascript:alert(1)"></iframe>', context)).not.toContain("href=");
    // 不是单独一行的 iframe 仍是文字（html:false）。
    const inline = render('看 <iframe src="x"></iframe> 这里', context);
    expect(inline).not.toContain("href=");
    expect(inline).toContain("&lt;iframe");
  });
});
