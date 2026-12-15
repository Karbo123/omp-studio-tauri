/**
 * Host helpers used by the workflow extension.
 *
 * OMP 19.6's extension loader no longer resolves `@oh-my-pi/*` dynamic imports
 * from plugin code (`Cannot find package '@oh-my-pi/pi-coding-agent' imported
 * from .../omp-lazy.js`), and the first `thinking` subpath was removed in OMP 19.
 * These helpers therefore run locally:
 *  - thinking selectors follow the host parser (including abbreviations);
 *  - frontmatter uses Bun's built-in YAML parser (already present inside omp)
 *    with a small key/value fallback for non-Bun tests;
 *  - JSON Schema validation uses the injected TypeBox shim (`Type.Unsafe`) when
 *    available, with a compact structural fallback;
 *  - language ids cover the common file types used by the navigator.
 */
import { hostTypeBox, isHostRuntimeInstalled } from "./omp-host.js";

const THINKING_LEVELS = ["inherit", "off", "minimal", "low", "medium", "high", "xhigh", "max"];

/** Parse a configured thinking selector (`auto` plus agent-local levels, with unambiguous abbreviations). */
export async function parseConfiguredThinkingLevel(value) {
    if (value === "auto")
        return "auto";
    if (value === null || value === undefined)
        return undefined;
    if (typeof value !== "string" || value.length === 0)
        return undefined;
    if (THINKING_LEVELS.includes(value))
        return value;
    if (value.length < 2)
        return undefined;
    const matches = THINKING_LEVELS.filter((level) => level.startsWith(value));
    return matches.length === 1 ? matches[0] : undefined;
}

function normalizeFrontmatterKeys(value) {
    if (value === null || typeof value !== "object")
        return value;
    if (Array.isArray(value))
        return value.map((item) => normalizeFrontmatterKeys(item));
    const result = {};
    for (const [key, child] of Object.entries(value)) {
        const normalized = key.includes("-") ? key.replace(/-([a-z])/g, (_, c) => c.toUpperCase()) : key;
        result[normalized] = normalizeFrontmatterKeys(child);
    }
    return result;
}

function stripLeadingHtmlComments(content) {
    const match = /^(?:(?:\s*<!--[\s\S]*?-->)+)/.exec(content);
    if (!match)
        return content;
    const rest = content.slice(match[0].length);
    return /^\s*---/.test(rest) ? rest.replace(/^\s+/, "") : content;
}

function parseScalar(raw) {
    const value = raw.trim();
    if (value === "")
        return "";
    if (value === "true")
        return true;
    if (value === "false")
        return false;
    if (value === "null" || value === "~")
        return null;
    if (/^[+-]?(?:\d+\.?\d*|\.\d+)(?:[eE][+-]?\d+)?$/.test(value))
        return Number(value);
    if (value.startsWith("[") && value.endsWith("]")) {
        const inner = value.slice(1, -1).trim();
        if (inner === "")
            return [];
        return inner.split(",").map((item) => parseScalar(item));
    }
    if (value.startsWith('"') && value.endsWith('"')) {
        try {
            return JSON.parse(value);
        }
        catch {
            return value.slice(1, -1);
        }
    }
    if (value.startsWith("'") && value.endsWith("'"))
        return value.slice(1, -1).replace(/''/g, "'");
    return value;
}

/** Small synchronous fallback for frontmatter when `Bun.YAML` is not present (unit tests under Node). */
function parseYamlFallback(metadata) {
    const result = {};
    let listKey = null;
    for (const rawLine of metadata.split("\n")) {
        if (rawLine.trim() === "" || rawLine.trim().startsWith("#"))
            continue;
        const item = /^\s*-\s+(.*)$/.exec(rawLine);
        if (item && listKey !== null) {
            result[listKey].push(parseScalar(item[1]));
            continue;
        }
        const pair = /^([A-Za-z_][\w-]*):\s*(.*)$/.exec(rawLine.trim());
        if (!pair) {
            listKey = null;
            continue;
        }
        const [, key, raw] = pair;
        if (raw.trim() === "") {
            result[key] = [];
            listKey = key;
        }
        else {
            result[key] = parseScalar(raw);
            listKey = null;
        }
    }
    return result;
}

function parseYamlRecord(metadata) {
    const bunYaml = globalThis.Bun?.YAML;
    if (bunYaml && typeof bunYaml.parse === "function") {
        const loaded = bunYaml.parse(metadata.replaceAll("\t", "  "));
        if (loaded !== null && typeof loaded === "object" && !Array.isArray(loaded))
            return loaded;
        return {};
    }
    return parseYamlFallback(metadata);
}

function parseFrontmatterRecord(content) {
    const normalized = String(content ?? "").replace(/\r\n?/g, "\n");
    const repaired = stripLeadingHtmlComments(normalized);
    if (!repaired.startsWith("---"))
        return { frontmatter: {}, body: normalized };
    const endIndex = repaired.indexOf("\n---", 3);
    if (endIndex === -1)
        return { frontmatter: {}, body: normalized };
    const metadata = repaired.slice(4, endIndex).replace(/<!--[\s\S]*?-->/g, "");
    const body = repaired.slice(endIndex + 4).trim();
    try {
        return { frontmatter: normalizeFrontmatterKeys(parseYamlRecord(metadata)), body };
    }
    catch {
        // Malformed YAML: mirror the host fallback and keep parsable scalar keys.
        return { frontmatter: normalizeFrontmatterKeys(parseYamlFallback(metadata)), body };
    }
}

let frontmatterCache = null;
let schemaReady = false;

/** Preload the frontmatter parser (local implementation; kept async for API compatibility). */
export async function warmFrontmatter() {
    frontmatterCache = parseFrontmatterRecord;
}

/** Parse agent-definition frontmatter. Requires a prior `warmFrontmatter()`. */
export function parseFrontmatter(content) {
    const parse = frontmatterCache ?? parseFrontmatterRecord;
    return parse(content);
}

function deepEqual(a, b) {
    if (Object.is(a, b))
        return true;
    if (typeof a !== typeof b || a === null || b === null || typeof a !== "object" || typeof b !== "object")
        return false;
    if (Array.isArray(a) !== Array.isArray(b))
        return false;
    if (Array.isArray(a))
        return a.length === b.length && a.every((item, index) => deepEqual(item, b[index]));
    const aKeys = Object.keys(a);
    const bKeys = Object.keys(b);
    return aKeys.length === bKeys.length && aKeys.every((key) => Object.hasOwn(b, key) && deepEqual(a[key], b[key]));
}

function matchesType(type, value) {
    switch (type) {
        case "null":
            return value === null;
        case "boolean":
            return typeof value === "boolean";
        case "string":
            return typeof value === "string";
        case "number":
            return typeof value === "number" && Number.isFinite(value);
        case "integer":
            return typeof value === "number" && Number.isFinite(value) && Number.isInteger(value);
        case "array":
            return Array.isArray(value);
        case "object":
            return value !== null && typeof value === "object" && !Array.isArray(value);
        default:
            return true;
    }
}

/** Compact JSON Schema validator used only when the injected TypeBox shim is unavailable. */
function validateJsonSchema(schema, value) {
    if (schema === true || schema === undefined || schema === null)
        return true;
    if (schema === false)
        return false;
    if (typeof schema !== "object")
        return true;
    if (Array.isArray(schema.enum) && !schema.enum.some((candidate) => deepEqual(candidate, value)))
        return false;
    if (Object.hasOwn(schema, "const") && !deepEqual(schema.const, value))
        return false;
    if (Array.isArray(schema.anyOf) && !schema.anyOf.some((branch) => validateJsonSchema(branch, value)))
        return false;
    if (Array.isArray(schema.oneOf) && schema.oneOf.filter((branch) => validateJsonSchema(branch, value)).length !== 1)
        return false;
    if (Array.isArray(schema.allOf) && !schema.allOf.every((branch) => validateJsonSchema(branch, value)))
        return false;
    if (schema.not !== undefined && validateJsonSchema(schema.not, value))
        return false;
    const types = Array.isArray(schema.type) ? schema.type : schema.type !== undefined ? [schema.type] : [];
    if (types.length > 0 && !types.some((type) => matchesType(type, value)))
        return false;
    if (typeof value === "string") {
        if (typeof schema.minLength === "number" && value.length < schema.minLength)
            return false;
        if (typeof schema.maxLength === "number" && value.length > schema.maxLength)
            return false;
        if (typeof schema.pattern === "string") {
            try {
                if (!new RegExp(schema.pattern, "u").test(value))
                    return false;
            }
            catch {
                // Ignore invalid patterns, matching permissive validators.
            }
        }
    }
    if (typeof value === "number") {
        if (typeof schema.minimum === "number" && value < schema.minimum)
            return false;
        if (typeof schema.maximum === "number" && value > schema.maximum)
            return false;
        if (typeof schema.exclusiveMinimum === "number" && value <= schema.exclusiveMinimum)
            return false;
        if (typeof schema.exclusiveMaximum === "number" && value >= schema.exclusiveMaximum)
            return false;
    }
    if (Array.isArray(value)) {
        if (typeof schema.minItems === "number" && value.length < schema.minItems)
            return false;
        if (typeof schema.maxItems === "number" && value.length > schema.maxItems)
            return false;
        if (schema.items !== undefined && !Array.isArray(schema.items))
            return value.every((item) => validateJsonSchema(schema.items, item));
        if (Array.isArray(schema.prefixItems))
            return schema.prefixItems.every((itemSchema, index) => index >= value.length || validateJsonSchema(itemSchema, value[index]));
    }
    if (value !== null && typeof value === "object" && !Array.isArray(value)) {
        if (Array.isArray(schema.required) && !schema.required.every((key) => Object.hasOwn(value, key)))
            return false;
        const properties = schema.properties && typeof schema.properties === "object" ? schema.properties : {};
        for (const [key, propertySchema] of Object.entries(properties)) {
            if (Object.hasOwn(value, key) && !validateJsonSchema(propertySchema, value[key]))
                return false;
        }
        if (schema.additionalProperties === false) {
            if (Object.keys(value).some((key) => !Object.hasOwn(properties, key)))
                return false;
        }
        else if (schema.additionalProperties && typeof schema.additionalProperties === "object") {
            for (const [key, child] of Object.entries(value)) {
                if (!Object.hasOwn(properties, key) && !validateJsonSchema(schema.additionalProperties, child))
                    return false;
            }
        }
    }
    return true;
}

/** Preload schema validation (kept async for API compatibility; validation uses the injected shim). */
export async function warmSchemaValidator() {
    schemaReady = true;
}

/** JSON-Schema validation fallback for schemas that carry no `safeParse`. */
export function isJsonSchemaValueValid(schema, value) {
    if (!schemaReady)
        schemaReady = true;
    if (schema !== null && typeof schema === "object" && typeof schema.safeParse === "function")
        return Boolean(schema.safeParse(value).success);
    if (isHostRuntimeInstalled()) {
        try {
            const unsafe = hostTypeBox()?.Type?.Unsafe?.(schema);
            const result = unsafe?.safeParse?.(value);
            if (result && typeof result.success === "boolean")
                return result.success;
        }
        catch {
            // Fall through to the local structural validator for exotic schemas.
        }
    }
    return validateJsonSchema(schema, value);
}

const LANGUAGE_BY_EXTENSION = {
    ts: "typescript", cts: "typescript", mts: "typescript", tsx: "tsx",
    js: "javascript", jsx: "javascript", mjs: "javascript", cjs: "javascript",
    rs: "rust", go: "go", c: "c", h: "c", cpp: "cpp", cc: "cpp", cxx: "cpp", hpp: "cpp", hh: "cpp", hxx: "cpp",
    zig: "zig", py: "python", pyi: "python", rb: "ruby", lua: "lua", sh: "bash", bash: "bash", zsh: "bash",
    fish: "fish", pl: "perl", pm: "perl", php: "php", java: "java", kt: "kotlin", kts: "kotlin",
    scala: "scala", sc: "scala", groovy: "groovy", clj: "clojure", cljs: "clojure", el: "emacs-lisp",
    cs: "csharp", fs: "fsharp", vb: "vb", html: "html", htm: "html", css: "css", scss: "scss", sass: "sass",
    less: "less", vue: "vue", svelte: "svelte", astro: "astro", json: "json", jsonc: "jsonc",
    yaml: "yaml", yml: "yaml", toml: "toml", xml: "xml", svg: "xml", ini: "ini",
    md: "markdown", markdown: "markdown", mdx: "markdown", mdc: "markdown", rst: "restructuredtext",
    adoc: "asciidoc", tex: "latex", sql: "sql", graphql: "graphql", gql: "graphql", proto: "protobuf",
    tf: "hcl", hcl: "hcl", nix: "nix", ex: "elixir", exs: "elixir", erl: "erlang", hs: "haskell",
    ml: "ocaml", swift: "swift", r: "r", jl: "julia", dart: "dart", elm: "elm", v: "verilog",
    nim: "nim", cr: "crystal", d: "d", pas: "pascal", lisp: "lisp", scm: "scheme", rkt: "racket",
    ps1: "powershell", psm1: "powershell", bat: "bat", cmd: "bat", sol: "solidity", vim: "vim",
    diff: "diff", patch: "diff", mk: "make", cmake: "cmake", txt: "text", log: "log", csv: "csv",
    tsv: "tsv", cfg: "conf", conf: "conf", config: "conf", properties: "conf", env: "env",
};

/** Preload the language lookup (local implementation; kept async for API compatibility). */
export async function warmLanguageFromPath() {}

/** Highlight language for a file path, or undefined when unknown. */
export function languageFromPath(filePath) {
    const path = String(filePath ?? "").replaceAll("\\", "/");
    const base = path.slice(path.lastIndexOf("/") + 1).toLowerCase();
    if (base.startsWith(".env."))
        return "env";
    if (base === "dockerfile" || base.startsWith("dockerfile.") || base === "containerfile")
        return "dockerfile";
    if (base === ".emacs")
        return "emacs-lisp";
    if (base === "justfile")
        return "just";
    if (base === "cmakelists.txt")
        return "cmake";
    const dot = base.lastIndexOf(".");
    const ext = dot !== -1 ? base.slice(dot + 1) : base;
    return LANGUAGE_BY_EXTENSION[ext];
}
