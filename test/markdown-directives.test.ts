// omp 的 `:::name Title` … `:::` rich blocks（system prompt 里的 callout / tabs / details 等）：
// 之前 Studio 的 markdown-it 渲染不认识这些语法，Gemini 等照着 omp 提示词输出的 `:::insight` 会原样显示。
import { createElement as h, Fragment } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { parseBlocks, parseStreaming } from "../src/renderer/src/markdown/parse.ts";
import { renderBlock, type RenderContext } from "../src/renderer/src/markdown/render.ts";

const ctx: RenderContext = { openLink: () => undefined };

function render(source: string): string {
  const blocks = parseBlocks(source);
  const nodes = blocks.map((block) => renderBlock(block, ctx));
  return renderToStaticMarkup(h(Fragment, null, nodes));
}

describe("markdown ::: directives", () => {
  it("renders the Gemini :::insight callout with kind, title, math and body", () => {
    const source = [
      ":::insight 切纤维动词消歧 + $\\Delta$-CKA 保度量对齐",
      "我们前两轮主要把自然语言建模为 $C_\\ell(z)$，并把**动词**定义为切纤维上的向量。",
      ":::",
    ].join("\n");
    const blocks = parseBlocks(source);
    expect(blocks).toHaveLength(1);
    const tokens = blocks[0]!.tokens ?? [];
    const types = tokens.map((token) => token.type);
    expect(types).toContain("directive_open");
    expect(types).toContain("directive_close");
    const inlineChildren = tokens.flatMap((token) => token.children ?? []).map((child) => child.type);
    expect(inlineChildren).toContain("math_inline");
    expect(inlineChildren.filter((type) => type === "math_inline")).toHaveLength(2);

    const html = render(source);
    expect(html).toContain('class="md-callout"');
    expect(html).toContain('data-name="insight"');
    expect(html).toContain('data-tone="accent"');
    expect(html).toContain("md-callout-kind");
    expect(html).toContain('class="ui-badge"');
    expect(html).toContain("Insight");
    expect(html).toContain("切纤维动词消歧");
    expect(html).toContain("<strong>动词</strong>");
    expect(html).not.toContain(":::insight");
    expect(html).not.toContain(":::");
  });

  it("supports nested ::::tabs with :::tab members and keeps ::: inside code fences as code", () => {
    const source = [
      "::::tabs",
      ":::tab 甲",
      "甲的内容",
      "```text",
      ":::not-a-directive",
      "```",
      ":::",
      ":::tab 乙",
      "乙的内容",
      ":::",
      "::::",
    ].join("\n");
    const blocks = parseBlocks(source);
    expect(blocks).toHaveLength(1);
    const types = blocks[0]!.tokens?.map((token) => token.type) ?? [];
    expect(types.filter((type) => type === "directive_open")).toHaveLength(3);
    expect(types.filter((type) => type === "directive_close")).toHaveLength(3);
    const html = render(source);
    expect(html).toContain("md-directive-tabs");
    expect(html).toContain('role="tablist"');
    expect(html).toContain("甲");
    expect(html).toContain("乙");
    expect(html).toContain("甲的内容");
    expect(html).toContain(":::not-a-directive");
    expect(html).not.toContain("::::tabs");
  });

  it("renders warnings, details folds, columns and card groups", () => {
    const warning = render(":::warn 注意\n不要直接对齐静态状态。\n:::");
    expect(warning).toContain('data-name="warning"');
    expect(warning).toContain('data-tone="warning"');
    expect(warning).toContain("注意");

    const details = render(":::details 完整日志\n第一行\n:::");
    expect(details).toContain("md-directive-fold");
    expect(details).toContain("完整日志");
    expect(details).not.toContain(":::details");

    const columns = render(":::columns\n:::column 左\n左栏\n:::\n:::column 右\n右栏\n:::\n:::");
    expect(columns).toContain("md-directive-columns");
    expect(columns).toContain("左栏");
    expect(columns).toContain("右栏");

    const cards = render(":::cards\n:::card 卡片 A\n内容 A\n:::\n:::card 卡片 B\n内容 B\n:::\n:::");
    expect(cards).toContain("md-directive-cards");
    expect(cards).toContain("卡片 A");
    expect(cards).toContain("内容 B");
  });

  it("streams an unclosed directive as a rendered callout instead of raw markers", () => {
    const partial = parseStreaming(null, "前面\n\n:::note 提示\n还没有闭合的正文");
    expect(partial.blocks).toHaveLength(2);
    const html = renderToStaticMarkup(
      h(Fragment, null, partial.blocks.map((block) => renderBlock(block, ctx))),
    );
    expect(html).toContain("md-callout");
    expect(html).toContain("还没有闭合的正文");
    expect(html).not.toContain(":::note");
  });
});
