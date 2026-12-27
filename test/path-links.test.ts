import { describe, expect, it } from "vitest";
import {
  LINE_SUFFIX,
  findPathCandidates,
  findWholePathCandidate,
  parsePathSelector,
  splitPathSelector,
  stripPathSelector,
  suppressedPathPrefixes,
} from "../src/shared/path-links.ts";

describe("conversation path candidates", () => {
  it("finds Windows, POSIX, home and relative paths without swallowing line suffixes", () => {
    const text = "See C:\\work\\a.ts:12, ~/notes.md, /mnt/c/Users/x.txt and ./src/b.ts.";
    expect(findPathCandidates(text).map((item) => item.text)).toEqual([
      "C:\\work\\a.ts",
      "~/notes.md",
      "/mnt/c/Users/x.txt",
      "./src/b.ts",
    ]);
  });

  it("supports quoted paths with spaces and bare filenames", () => {
    expect(
      findPathCandidates('Open "C:\\Program Files\\App\\readme.txt" or package.json.').map((item) => item.text),
    ).toEqual(["C:\\Program Files\\App\\readme.txt", "package.json"]);
  });

  it("ignores URLs and non-path prose", () => {
    expect(findPathCandidates("https://example.com/a and use src/a.ts and v1.2").map((item) => item.text)).toEqual([
      "src/a.ts",
    ]);
  });

  it("recognizes local:// session mount paths and keeps their line selector", () => {
    expect(
      findPathCandidates("计划书 local://sidebar-organize-multiselect-plan.md，见 local://notes/plan.md:12-20。").map((item) => ({
        text: item.text,
        line: item.line,
        endLine: item.endLine,
      })),
    ).toEqual([
      { text: "local://sidebar-organize-multiselect-plan.md", line: undefined, endLine: undefined },
      { text: "local://notes/plan.md", line: 12, endLine: 20 },
    ]);
    expect(findWholePathCandidate("local://my%20plan.md")).toMatchObject({ text: "local://my%20plan.md" });
    expect(findPathCandidates("https://example.com/local://x.md")).toEqual([]);
  });

  it("strips leading mentions and trailing Chinese punctuation", () => {
    const text = "请看 @src/a.ts，以及 src/b.ts。";
    expect(findPathCandidates(text).map((item) => item.text)).toEqual(["src/a.ts", "src/b.ts"]);
  });

  it("keeps each quoted path separate and prefers the full file over its parent folder", () => {
    const full = "../../dev-omp-studio-dynamic-workflows/omp-studio/test/workflow-model.test.ts";
    const folder = "../../dev-omp-studio-dynamic-workflows/omp-studio/test";
    for (const quote of ['"', "“", "`"]) {
      const close = quote === "“" ? "”" : quote;
      const text = `路径 ${quote}${full}${close} 你会匹配到 ${quote}${folder}${close}`;
      expect(findPathCandidates(text).map((item) => item.text)).toEqual([full]);
    }
  });

  it("strips Markdown emphasis wrapped around a path", () => {
    const full = "../../dev-omp-studio-dynamic-workflows/omp-studio/test/workflow-model.test.ts";
    expect(findPathCandidates(`**${full}**`).map((item) => item.text)).toEqual([full]);
  });

  it("suppresses a parent folder when the full file is a separate Markdown/TSP text node", () => {
    const full = "../../dev-omp-studio-dynamic-workflows/omp-studio/test/workflow-model.test.ts";
    const folder = "../../dev-omp-studio-dynamic-workflows/omp-studio/test";
    const candidates = [...findPathCandidates(full), ...findPathCandidates(folder)];
    expect([...suppressedPathPrefixes(candidates)]).toEqual([folder]);
  });

  it("strips line/range selectors and keeps their line metadata", () => {
    const full = "../../dev-omp-studio-dynamic-workflows/omp-studio/test/workflow-model.test.ts";
    expect(findWholePathCandidate(`${full}:173-318:raw`)).toMatchObject({
      text: full,
      start: 0,
      end: full.length,
      line: 173,
      endLine: 318,
    });
    expect(findWholePathCandidate(`"${full}:40:7"`)).toMatchObject({ text: full, line: 40, column: 7 });
    expect(findPathCandidates(`\`${full}:173-318\``).map((item) => item.text)).toEqual([full]);
    expect(findPathCandidates(`(${full}:12-14)`)[0]).toMatchObject({ text: full, line: 12, endLine: 14 });
  });

  it("supports full-width parentheses, bare home and fenced-code paths", () => {
    expect(findPathCandidates("（C:/Users/Karbo/omp-studio/chats）").map((item) => item.text)).toEqual([
      "C:/Users/Karbo/omp-studio/chats",
    ]);
    expect(findWholePathCandidate("~")).toMatchObject({ text: "~" });
    expect(findPathCandidates("```\nC:/work/a.ts:12\n```").map((item) => item.text)).toEqual(["C:/work/a.ts"]);
  });
});

describe("line/range/column selectors", () => {
  const path = "C:/work/a.ts";
  const selectors: [string, { line: number; endLine?: number; column?: number }][] = [
    [":12", { line: 12 }],
    [":12-120", { line: 12, endLine: 120 }],
    [":12~120", { line: 12, endLine: 120 }],
    [":12..120", { line: 12, endLine: 120 }],
    [":12-", { line: 12 }],
    [":12:7", { line: 12, column: 7 }],
    [":12:7:raw", { line: 12, column: 7 }],
    [":1:80", { line: 1, column: 80 }],
    [":12:7-120:15", { line: 12, endLine: 120, column: 7 }],
    [":12:7-20:15", { line: 12, endLine: 20, column: 7 }],
    [":12:7-120", { line: 12, endLine: 120, column: 7 }],
    [":12+30", { line: 12, endLine: 41 }],
    [":50+150", { line: 50, endLine: 199 }],
    [":12-120:raw", { line: 12, endLine: 120 }],
    [":raw:12-120", { line: 12, endLine: 120 }],
    [":4-12,17-24", { line: 4, endLine: 12 }],
    ["#L12", { line: 12 }],
    ["#L10-L20", { line: 10, endLine: 20 }],
    ["#L12-L120", { line: 12, endLine: 120 }],
    ["#L12-120", { line: 12, endLine: 120 }],
    ["#L12C5", { line: 12, column: 5 }],
    ["#L12C5-L120C10", { line: 12, endLine: 120, column: 5 }],
    ["#L12-C5", { line: 12, column: 5 }],
    ["(12)", { line: 12 }],
    ["(10,5)", { line: 10, column: 5 }],
    ["(12,5)", { line: 12, column: 5 }],
    ["(12,5-20,8)", { line: 12, endLine: 20, column: 5 }],
    ["(12-120)", { line: 12, endLine: 120 }],
  ];

  it.each(selectors)("parses %s in prose and inline code", (selector, expected) => {
    expect(parsePathSelector(selector)).toMatchObject({ selector, ...expected });
    expect(findWholePathCandidate(`${path}${selector}`)).toMatchObject({ text: path, ...expected });
    const [candidate] = findPathCandidates(`See ${path}${selector} now.`);
    expect(candidate).toMatchObject({ text: path, ...expected });
  });

  it("supports standalone :raw after a path without a line number", () => {
    expect(parsePathSelector(":raw")).toEqual({ selector: ":raw" });
    const raw = "~/dev-omp-studio-dynamic-workflows/omp-studio-tauri/test/conversation-line-groups.test.ts:raw";
    const file = "~/dev-omp-studio-dynamic-workflows/omp-studio-tauri/test/conversation-line-groups.test.ts";
    expect(findWholePathCandidate(raw)).toMatchObject({ text: file, selector: ":raw" });
    expect(findPathCandidates(`Read ${raw} now`)[0]).toMatchObject({ text: file, selector: ":raw" });
    expect(splitPathSelector(raw)).toEqual({
      path: file,
      selector: { selector: ":raw" },
    });
    expect(stripPathSelector(raw)).toBe(file);
    expect(findPathCandidates("notes2.md:raw")[0]).toMatchObject({ text: "notes2.md", selector: ":raw" });
    expect(findPathCandidates("src/a.ts:12:30:45")[0]).toMatchObject({ text: "src/a.ts:12:30:45" });
  });

  it("reads a colon pair as line:column, not as a line range", () => {
    expect(parsePathSelector(":1:80")).toMatchObject({ line: 1, column: 80 });
    expect(parsePathSelector(":1:80")?.endLine).toBeUndefined();
    expect(parsePathSelector(":1-80")).toMatchObject({ line: 1, endLine: 80 });
    expect(parsePathSelector(":1-80")?.column).toBeUndefined();
    expect(findWholePathCandidate("src/a.ts:1:80:raw")).toMatchObject({
      text: "src/a.ts",
      line: 1,
      column: 80,
    });
  });

  it("splits `:1-80:raw` off home / Windows paths, but not a timestamp", () => {
    expect(splitPathSelector("~/dev/a.ts:1-80:raw")).toEqual({
      path: "~/dev/a.ts",
      selector: expect.objectContaining({ selector: ":1-80:raw", line: 1, endLine: 80 }),
    });
    expect(splitPathSelector("C:\\work\\a.ts:1-80:raw")).toMatchObject({
      path: "C:\\work\\a.ts",
      selector: expect.objectContaining({ line: 1, endLine: 80 }),
    });
    expect(splitPathSelector("C:/work/a.ts:1-80:raw")).toMatchObject({
      path: "C:/work/a.ts",
      selector: expect.objectContaining({ line: 1, endLine: 80 }),
    });
    expect(splitPathSelector("C:/work/a.ts")).toEqual({ path: "C:/work/a.ts", selector: null });
    expect(splitPathSelector("C:/work/a.ts:12:30:45")).toEqual({ path: "C:/work/a.ts:12:30:45", selector: null });
  });

  it("keeps the open range, swaps inverted ranges and ignores line 0", () => {
    const open = findWholePathCandidate("src/a.ts:12-");
    expect(open).toMatchObject({ text: "src/a.ts", line: 12 });
    expect(open?.endLine).toBeUndefined();
    expect(findWholePathCandidate("src/a.ts:20-12")).toMatchObject({ line: 12, endLine: 20 });
    expect(findWholePathCandidate("src/a.ts:0")?.line).toBeUndefined();
    expect(findWholePathCandidate("src/a.ts#L0")?.line).toBeUndefined();
    expect(findWholePathCandidate("src/a.ts(0)")?.line).toBeUndefined();
    expect(parsePathSelector(":0")).toBeNull();
    expect(parsePathSelector("#L0")).toBeNull();
    expect(parsePathSelector("(0)")).toBeNull();
  });

  it("keeps the single authoritative LINE_SUFFIX and strip helper in sync", () => {
    expect(LINE_SUFFIX.test(":12-120:raw")).toBe(true);
    expect(LINE_SUFFIX.test("#L12C5-L120C10")).toBe(true);
    expect(LINE_SUFFIX.test("(12,5)")).toBe(true);
    expect(LINE_SUFFIX.test(":0")).toBe(false);
    expect(stripPathSelector("C:/work/a.ts:12-120:raw")).toBe("C:/work/a.ts");
    expect(stripPathSelector("C:/work/a.ts#L12-L20")).toBe("C:/work/a.ts");
    expect(stripPathSelector("C:/work/a.ts(12,5)")).toBe("C:/work/a.ts");
    expect(stripPathSelector("C:/work/a.ts")).toBe("C:/work/a.ts");
    // 时间戳不是选择器，路径原样保留。
    expect(stripPathSelector("C:/work/a.ts:12:30:45")).toBe("C:/work/a.ts:12:30:45");
  });

  it("attaches a selector on the next line without swallowing the gap", () => {
    const file = "~/dev-omp-studio-dynamic-workflows/omp-dynamic-workflows/extensions/workflow.ts";
    for (const text of [`${file}\n:1-120`, `${file} \n :1-120`, `\`${file}\n:1-120\``]) {
      const [candidate] = findPathCandidates(text);
      expect(candidate).toMatchObject({ text: file, selector: ":1-120", line: 1, endLine: 120 });
      expect(candidate?.end).toBe(text.indexOf(file) + file.length);
    }
    const whole = findWholePathCandidate(`${file}\n:1-120`);
    expect(whole).toMatchObject({
      text: file,
      selector: ":1-120",
      line: 1,
      endLine: 120,
    });
    expect(whole?.end).toBe(file.length);
    expect(findWholePathCandidate("C:\\Program Files\\App\\a.ts\n:1-120")).toMatchObject({
      text: "C:\\Program Files\\App\\a.ts",
      line: 1,
      endLine: 120,
    });
    expect(findWholePathCandidate(`${file}\n:1-120:raw`)).toMatchObject({
      text: file,
      selector: ":1-120:raw",
      line: 1,
      endLine: 120,
    });
    expect(findPathCandidates(`${file}\n#L10-L20`)[0]).toMatchObject({
      text: file,
      selector: "#L10-L20",
      line: 10,
      endLine: 20,
    });
  });

  it("does not attach prose colons or malformed next-line suffixes", () => {
    expect(findPathCandidates("Read src/a.ts, then: 12 items")[0]).toMatchObject({ text: "src/a.ts" });
    expect(findPathCandidates("Read src/a.ts: then 12 items")[0]?.line).toBeUndefined();
    const file = "~/dev/workflow.ts";
    expect(findPathCandidates(`${file}\n:12abc`)[0]?.line).toBeUndefined();
    expect(findPathCandidates(`${file}\n\n:1-120`)[0]?.line).toBeUndefined();
    expect(findPathCandidates(`${file}\n:0`)[0]?.line).toBeUndefined();
    expect(findPathCandidates(`${file}\n:12:30:45`)[0]?.line).toBeUndefined();
  });

  it("never treats ports, timestamps or URLs as local paths", () => {
    expect(findPathCandidates("localhost:3000 and 127.0.0.1:8080")).toEqual([]);
    expect(findPathCandidates("meeting at 12:30:45")).toEqual([]);
    expect(findPathCandidates("https://example.com/a.ts:12")).toEqual([]);
    const timestamp = findPathCandidates("src/a.ts:12:30:45")[0];
    expect(timestamp?.line).toBeUndefined();
    expect(timestamp?.text).toBe("src/a.ts:12:30:45");
  });

  it("supports Windows, home, WSL and full-width parentheses with selectors", () => {
    expect(findPathCandidates("C:\\work\\a.ts:12-14")[0]).toMatchObject({
      text: "C:\\work\\a.ts",
      line: 12,
      endLine: 14,
    });
    expect(findPathCandidates("~\\notes.md:12")[0]).toMatchObject({ text: "~\\notes.md", line: 12 });
    expect(findPathCandidates("/mnt/c/Users/x/a.ts:12")[0]).toMatchObject({
      text: "/mnt/c/Users/x/a.ts",
      line: 12,
    });
    expect(findPathCandidates("（C:/work/a.ts:12）")[0]).toMatchObject({ text: "C:/work/a.ts", line: 12 });
    expect(findPathCandidates("C:\\work\\a.ts(10,5)")[0]).toMatchObject({
      text: "C:\\work\\a.ts",
      line: 10,
      column: 5,
    });
    expect(findWholePathCandidate("C:\\Program Files\\App\\a.ts:12")).toMatchObject({
      text: "C:\\Program Files\\App\\a.ts",
      line: 12,
    });
  });

  it("reads selectors inside quotes, backticks and fenced code blocks", () => {
    expect(findPathCandidates('"C:\\work\\a.ts:12-14"')[0]).toMatchObject({
      text: "C:\\work\\a.ts",
      line: 12,
      endLine: 14,
    });
    expect(findPathCandidates("`src/a.ts:12`")[0]).toMatchObject({ text: "src/a.ts", line: 12 });
    expect(findPathCandidates("“src/a.ts(10,5)”")[0]).toMatchObject({ text: "src/a.ts", line: 10, column: 5 });
    expect(findPathCandidates("```\nC:/work/a.ts:12-14\n```")[0]).toMatchObject({
      text: "C:/work/a.ts",
      line: 12,
      endLine: 14,
    });
  });
});
