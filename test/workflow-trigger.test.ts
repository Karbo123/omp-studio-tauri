// 内嵌 Dynamic Workflow 插件的触发词匹配（实际打包进 exe 的 JS）。
import { describe, expect, it } from "vitest";
// @ts-expect-error bundled plugin JS has no declaration file
import { endsWithTrigger, matchesKeywordTriggers } from "../src-tauri/resources/omp-dynamic-workflows/src/workflow-trigger.js";

describe("omp-dynamic-workflows trigger matching", () => {
  it("matches any configured word and the default plural", () => {
    expect(matchesKeywordTriggers("please run the workflow now", ["workflow"])).toBe("workflow");
    expect(matchesKeywordTriggers("run all workflows", ["workflow"])).toBe("workflow");
    expect(matchesKeywordTriggers("please audit this repo", ["workflow", "audit"])).toBe("audit");
  });

  it("keeps slash commands, paths and identifier fragments untouched", () => {
    expect(matchesKeywordTriggers("/workflows run audit", ["workflow"])).toBeNull();
    expect(matchesKeywordTriggers("open ~/dev/workflows/settings.json", ["workflow"])).toBeNull();
    expect(matchesKeywordTriggers("my-workflow-helper", ["workflow"])).toBeNull();
    expect(matchesKeywordTriggers("workflow_runner", ["workflow"])).toBeNull();
    expect(matchesKeywordTriggers("auditing the repo", ["audit"])).toBeNull();
  });

  it("matches configured Chinese trigger words in continuous Chinese sentences", () => {
    expect(matchesKeywordTriggers("请用工作流分析这个项目", ["workflow", "工作流"])).toBe("工作流");
    expect(matchesKeywordTriggers("用workflow分析这个仓库", ["workflow"])).toBe("workflow");
    expect(matchesKeywordTriggers("工作流", ["工作流"])).toBe("工作流");
    expect(matchesKeywordTriggers("C:/dev/工作流/file", ["工作流"])).toBeNull();
    expect(endsWithTrigger("请用工作流", "工作流")).toBe(true);
  });
});
