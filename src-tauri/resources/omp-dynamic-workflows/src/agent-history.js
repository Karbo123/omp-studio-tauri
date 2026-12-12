const DEFAULT_MAX_ENTRIES = 80;
const DEFAULT_MAX_TEXT_CHARS = 3000;
const DEFAULT_MAX_TOTAL_CHARS = 60000;
/** Any single string field in structured arguments/details is capped at this length. */
const MAX_STRUCTURED_STRING_CHARS = 1200;
/** Defensive bound for recursive argument/detail trimming (tool args are shallow). */
const MAX_STRUCTURED_DEPTH = 8;
export function compactAgentHistory(messages, options = {}) {
    const maxEntries = positiveInt(options.maxEntries, DEFAULT_MAX_ENTRIES);
    const maxTextChars = positiveInt(options.maxTextChars, DEFAULT_MAX_TEXT_CHARS);
    const maxTotalChars = positiveInt(options.maxTotalChars, DEFAULT_MAX_TOTAL_CHARS);
    const entries = [];
    for (const raw of messages) {
        const message = asRecord(raw);
        if (!message)
            continue;
        const role = message.role;
        const timestamp = typeof message.timestamp === "number" ? message.timestamp : undefined;
        if (role === "user") {
            const text = textFromContent(message.content);
            if (text.trim())
                entries.push({ role: "user", kind: "text", text, timestamp });
            continue;
        }
        if (role === "assistant") {
            for (const part of Array.isArray(message.content) ? message.content : []) {
                const block = asRecord(part);
                if (!block || typeof block.type !== "string")
                    continue;
                if (block.type === "text" && typeof block.text === "string" && block.text.trim()) {
                    entries.push({ role: "assistant", kind: "text", text: block.text, timestamp });
                }
                else if (block.type === "thinking" && typeof block.thinking === "string" && block.thinking.trim()) {
                    entries.push({ role: "assistant", kind: "thinking", text: block.thinking, timestamp });
                }
                else if (block.type === "toolCall" && typeof block.name === "string") {
                    const args = asRecord(block.arguments);
                    const filePath = (block.name === "write" || block.name === "edit") && typeof args?.path === "string" ? args.path : undefined;
                    const writeContent = block.name === "write" && filePath && typeof args?.content === "string" ? args.content : undefined;
                    entries.push({
                        role: "assistant",
                        kind: "toolCall",
                        toolName: block.name,
                        toolCallId: typeof block.id === "string" ? block.id : undefined,
                        arguments: trimStructured(args),
                        // A write's JSON envelope is both noisy and likely to be truncated
                        // into invalid JSON. Preserve its source directly so the pager can
                        // render it as code. Edit calls retain their path so the pager can
                        // pair the compact call header with the result's native Pi diff.
                        text: writeContent ?? stringifyCompact(block.arguments ?? {}),
                        path: filePath,
                        timestamp,
                    });
                }
            }
            if (typeof message.errorMessage === "string" && message.errorMessage.trim()) {
                entries.push({ role: "assistant", kind: "error", text: message.errorMessage, isError: true, timestamp });
            }
            continue;
        }
        if (role === "toolResult") {
            const toolName = typeof message.toolName === "string" ? message.toolName : undefined;
            const text = textFromContent(message.content) || "(no text output)";
            const details = asRecord(message.details);
            const diff = toolName === "edit" && typeof details?.diff === "string" ? details.diff : undefined;
            entries.push({
                role: "tool",
                kind: message.isError ? "error" : "toolResult",
                toolName,
                toolCallId: typeof message.toolCallId === "string" ? message.toolCallId : undefined,
                details: trimStructured(details),
                text,
                diff,
                isError: Boolean(message.isError),
                timestamp,
            });
        }
    }
    return fitEntries(entries, maxEntries, maxTextChars, maxTotalChars);
}
function fitEntries(entries, maxEntries, maxTextChars, maxTotalChars) {
    const fitted = [];
    let total = 0;
    for (const entry of entries.slice(-maxEntries).reverse()) {
        const remaining = maxTotalChars - total;
        if (remaining <= 0)
            break;
        // Structured arguments/details are display payload too: count their JSON
        // length against the same per-entry/total budget, and drop them (rather
        // than truncating mid-JSON) when they cannot fit alongside the text.
        let structured = 0;
        let structuredLength = 0;
        if (entry.arguments || entry.details) {
            structuredLength = structuredSize(entry.arguments) + structuredSize(entry.details);
        }
        let entryBudget = Math.min(maxTextChars, remaining);
        if (structuredLength > 0 && structuredLength <= entryBudget) {
            structured = structuredLength;
            entryBudget -= structuredLength;
        }
        else {
            entry.arguments = undefined;
            entry.details = undefined;
        }
        // Treat an edit diff as the entry's primary display payload. Keeping it
        // within the same per-entry and total bounds prevents EditToolDetails from
        // bypassing history compaction with a large changed file.
        const diff = entry.diff ? truncateText(entry.diff, entryBudget) : undefined;
        entryBudget -= diff?.length ?? 0;
        const text = truncateText(entry.text, Math.max(0, entryBudget));
        fitted.unshift({ ...entry, text, diff });
        total += text.length + (diff?.length ?? 0) + structured;
    }
    return fitted;
}
function structuredSize(value) {
    if (!value)
        return 0;
    try {
        return JSON.stringify(value).length;
    }
    catch {
        return 0;
    }
}
/**
 * Recursively cap any string field in structured tool data. Keeps the object
 * shape (so the pager can still read `filePath`, `exitCode`, etc.) while a
 * pasted 200KB file body cannot bloat the run JSON.
 */
function trimStructured(value, depth = 0) {
    if (!value)
        return undefined;
    const trimmed = {};
    for (const [key, entry] of Object.entries(value)) {
        trimmed[key] = trimStructuredValue(entry, depth);
    }
    return trimmed;
}
function trimStructuredValue(value, depth) {
    if (typeof value === "string")
        return truncateText(value, MAX_STRUCTURED_STRING_CHARS);
    if (depth >= MAX_STRUCTURED_DEPTH || !value || typeof value !== "object")
        return value;
    if (Array.isArray(value)) {
        return value.map((item) => trimStructuredValue(item, depth + 1));
    }
    const record = value;
    const trimmed = {};
    for (const [key, entry] of Object.entries(record)) {
        trimmed[key] = trimStructuredValue(entry, depth + 1);
    }
    return trimmed;
}
function textFromContent(content) {
    if (typeof content === "string")
        return content;
    if (!Array.isArray(content))
        return "";
    return content
        .map((part) => {
        const block = asRecord(part);
        return block?.type === "text" && typeof block.text === "string" ? block.text : "";
    })
        .filter(Boolean)
        .join("");
}
function stringifyCompact(value) {
    try {
        return JSON.stringify(value);
    }
    catch {
        return String(value);
    }
}
function truncateText(text, maxChars) {
    if (text.length <= maxChars)
        return text;
    if (maxChars <= 20)
        return text.slice(0, maxChars);
    return `${text.slice(0, maxChars - 20)}... [truncated]`;
}
function positiveInt(value, fallback) {
    return typeof value === "number" && Number.isInteger(value) && value > 0 ? value : fallback;
}
function asRecord(value) {
    return value && typeof value === "object" ? value : undefined;
}
