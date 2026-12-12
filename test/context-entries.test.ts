// Context 详情显示层的压缩：前缀只留辨认信息，正文尽量多；复制仍走原始 entry.text。
import { describe, expect, it } from "vitest";
import {
  compactContextLabel,
  contextPreview,
  flattenContextText,
} from "../src/renderer/src/features/composer/context-entries.ts";

describe("context entry display", () => {
  it("compacts repetitive labels", () => {
    expect(compactContextLabel("System Block 1")).toBe("#1");
    expect(compactContextLabel("developer · message 1")).toBe("dev");
    expect(compactContextLabel("user · message 2")).toBe("user");
    expect(compactContextLabel("text · message 5")).toBe("reply");
    expect(compactContextLabel("Thinking 1/1 · message 3")).toBe("think");
    expect(compactContextLabel("read")).toBe("read");
    expect(compactContextLabel("new-api-price-compare-channel")).toBe("new-api-price-compare-channel");
  });

  it("drops builtin markers and a repeated tool name from the preview", () => {
    const text = "builtin · <builtin:read>\nread\n\nUse `read` for static web; browser only if needed.";
    expect(contextPreview(text, "read")).toBe("Use `read` for static web; browser only if needed.");
  });

  it("drops tool call ids and timestamps from the preview", () => {
    const text =
      "call_5791c71129ab412782e2e52f|fc_b62094caa9d948e9bd74ca7054b3c6d3\n\n2026/12/12 下午06:25\n\n{\n  \"command\": \"printf hi\",\n  \"i\": \"Running printf hi\"\n}";
    const preview = contextPreview(text, "bash");
    expect(preview.startsWith("{ ↵ \"command\": \"printf hi\"")).toBe(true);
    expect(preview).not.toContain("call_5791");
    expect(preview).not.toContain("2026/12/12");
  });

  it("flattens real newlines into a visible return marker", () => {
    expect(flattenContextText("a\nb\r\nc")).toBe("a ↵ b ↵ c");
    expect(flattenContextText("")).toBe("—");
  });
});
