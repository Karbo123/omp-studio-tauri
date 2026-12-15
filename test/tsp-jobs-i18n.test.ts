import { describe, expect, it } from "vitest";
import { createT } from "../src/shared/i18n/index.ts";
import { localizeJobKvKey, localizeJobText } from "../src/renderer/src/features/tsp/interactive/jobs-i18n.ts";

const zh = createT("zh-CN");
const en = createT("en");

describe("/jobs overlay localization", () => {
  it("localizes fixed chrome strings while keeping raw commands and output untouched", () => {
    expect(localizeJobText("omp.jobs.state", [{ t: "●", fx: "pulse" }, { t: " Running" }], zh)).toEqual([
      { t: "●", fx: "pulse" },
      { t: " 运行中" },
    ]);
    expect(localizeJobText("omp.jobs.summary", "1 running · 0 recent", zh)).toBe("1 个运行中 · 0 个最近");
    expect(localizeJobText("omp.jobs.summary", "1 running", en)).toBe("1 running");
    expect(localizeJobText("omp.jobs.label", "Output", zh)).toBe("输出");
    expect(localizeJobText("omp.jobs.nooutput", "No output yet", zh)).toBe("暂无输出");
    expect(localizeJobText("omp.jobs.command", "sleep 60", zh)).toBe("sleep 60");
  });

  it("keeps English values and unknown fact keys unchanged", () => {
    expect(localizeJobText("omp.jobs.state", "Done", en)).toBe("Done");
    expect(localizeJobText("omp.jobs.label", "Output", en)).toBe("Output");
    expect(localizeJobKvKey("Directory", zh)).toBe("目录");
    expect(localizeJobKvKey("PID", zh)).toBe("PID");
    expect(localizeJobKvKey(undefined, zh)).toBeUndefined();
  });
});
