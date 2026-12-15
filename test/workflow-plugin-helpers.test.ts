// 内嵌 Dynamic Workflow 插件的本地 host helpers（OMP 19.6 不让插件动态 import
// @oh-my-pi/*）：thinking 选择器、frontmatter、JSON Schema 兜底、语言映射。
import { describe, expect, it } from "vitest";
// @ts-expect-error bundled plugin JS has no declaration file
import * as ompLazy from "../src-tauri/resources/omp-dynamic-workflows/src/omp-lazy.js";

const {
  isJsonSchemaValueValid,
  languageFromPath,
  parseConfiguredThinkingLevel,
  parseFrontmatter,
  warmFrontmatter,
  warmLanguageFromPath,
  warmSchemaValidator,
} = ompLazy;

describe("omp-dynamic-workflows omp-lazy helpers", () => {
  it("parses configured thinking selectors like the host", async () => {
    expect(await parseConfiguredThinkingLevel("max")).toBe("max");
    expect(await parseConfiguredThinkingLevel("med")).toBe("medium");
    expect(await parseConfiguredThinkingLevel("xhi")).toBe("xhigh");
    expect(await parseConfiguredThinkingLevel("m")).toBeUndefined();
    expect(await parseConfiguredThinkingLevel("auto")).toBe("auto");
    expect(await parseConfiguredThinkingLevel(undefined)).toBeUndefined();
  });

  it("parses frontmatter and normalizes kebab-case keys", async () => {
    await warmFrontmatter();
    const parsed = parseFrontmatter(
      '---\nname: auditor\ntools: read, grep\ndisallowed-tools: ["bash", "write"]\n---\nAudit the repo.\n',
    );
    expect(parsed.frontmatter).toEqual({
      name: "auditor",
      tools: "read, grep",
      disallowedTools: ["bash", "write"],
    });
    expect(parsed.body).toBe("Audit the repo.");
    expect(parseFrontmatter("no frontmatter").frontmatter).toEqual({});
  });

  it("validates JSON schema structurally without the injected TypeBox shim", async () => {
    await warmSchemaValidator();
    const schema = {
      type: "object",
      properties: {
        summary: { type: "string" },
        findings: {
          type: "array",
          items: {
            type: "object",
            properties: { id: { type: "string" }, severity: { type: "string", enum: ["high", "low"] } },
            required: ["id", "severity"],
          },
        },
      },
      required: ["summary", "findings"],
    };
    expect(isJsonSchemaValueValid(schema, { summary: "s", findings: [{ id: "1", severity: "high" }] })).toBe(true);
    expect(isJsonSchemaValueValid(schema, { summary: "s", findings: [{ id: "1", severity: "other" }] })).toBe(false);
    expect(isJsonSchemaValueValid(schema, { summary: "s", findings: [{ id: "1" }] })).toBe(false);
    expect(isJsonSchemaValueValid({ type: "number", minimum: 1 }, 0)).toBe(false);
    expect(isJsonSchemaValueValid({ anyOf: [{ type: "string" }, { type: "number" }] }, 2)).toBe(true);
  });

  it("maps common extensions to highlight language ids", async () => {
    await warmLanguageFromPath();
    expect(languageFromPath("src/app.ts")).toBe("typescript");
    expect(languageFromPath("src/view.tsx")).toBe("tsx");
    expect(languageFromPath("src-tauri/src/lib.rs")).toBe("rust");
    expect(languageFromPath("Dockerfile")).toBe("dockerfile");
    expect(languageFromPath("README")).toBeUndefined();
  });
});
