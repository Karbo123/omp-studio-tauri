/**
 * Best-effort *static* outline of a workflow script, for the web editor's
 * design-time graph.
 *
 * This is deliberately advisory. The real agent graph is dynamic: `runWorkflow`
 * numbers agents by runtime call sequence, and fan-out width routinely comes
 * from `args`, a loop, or a previous agent's output (see src/workflow.ts —
 * acorn is otherwise only used there to read `export const meta`). Anything this
 * outline cannot resolve is reported as `dynamic`, so the UI can show "N agents,
 * width unknown until run" instead of pretending a fixed DAG exists.
 *
 * What it *does* guarantee is topology: siblings are emitted in source order
 * (= execution order for straight-line code), control-flow scopes become
 * explicit container nodes, and the statements a `phase()` marker governs are
 * nested under that phase — the same shape the runtime graph has.
 */
import { parse } from "acorn";
/** Runtime globals worth drawing. Mirrors WORKFLOW_CAPABILITY_CONTRACT's call surface. */
const TRACKED = new Set([
    "phase",
    "agent",
    "parallel",
    "pipeline",
    "workflow",
    "checkpoint",
    "verify",
    "judgePanel",
    "loopUntilDry",
    "completenessCheck",
    "retry",
    "gate",
]);
/** Tracked calls whose children run concurrently rather than one after another. */
const CONCURRENT = new Set(["parallel", "judgePanel"]);
/** Statements whose body makes the enclosed call count unknowable without running. */
const SCOPE_KIND = new Map([
    ["ForStatement", { kind: "loop", name: "for" }],
    ["ForOfStatement", { kind: "loop", name: "for…of" }],
    ["ForInStatement", { kind: "loop", name: "for…in" }],
    ["WhileStatement", { kind: "loop", name: "while" }],
    ["DoWhileStatement", { kind: "loop", name: "do…while" }],
    ["IfStatement", { kind: "branch", name: "if" }],
    ["ConditionalExpression", { kind: "branch", name: "?:" }],
    ["SwitchStatement", { kind: "branch", name: "switch" }],
]);
export function outlineWorkflowScript(script) {
    const outline = { nodes: [], phases: [], agentCallSites: 0, hasDynamicFanout: false };
    let program;
    try {
        program = parse(script, {
            ecmaVersion: "latest",
            sourceType: "module",
            allowAwaitOutsideFunction: true,
            allowReturnOutsideFunction: true,
        });
    }
    catch (error) {
        outline.error = error instanceof Error ? error.message : String(error);
        return outline;
    }
    const walk = (node, parent, inDynamicScope) => {
        if (!node || typeof node !== "object")
            return;
        if (Array.isArray(node)) {
            for (const child of node)
                walk(child, parent, inDynamicScope);
            return;
        }
        const ast = node;
        if (typeof ast.type !== "string")
            return;
        if (ast.type === "CallExpression") {
            const callee = ast.callee;
            const name = callee?.type === "Identifier" ? callee.name : undefined;
            if (name && TRACKED.has(name)) {
                const args = (ast.arguments ?? []);
                const label = staticLabel(name, args);
                const entry = {
                    kind: name,
                    name: label.name,
                    detail: label.detail,
                    start: ast.start,
                    end: ast.end,
                    dynamic: inDynamicScope || label.dynamic,
                    flow: CONCURRENT.has(name) ? "parallel" : "sequence",
                    children: [],
                };
                parent.push(entry);
                if (name === "agent")
                    outline.agentCallSites++;
                if (name === "phase" && label.name)
                    outline.phases.push(label.name);
                if (entry.dynamic)
                    outline.hasDynamicFanout = true;
                for (const arg of args)
                    walk(arg, entry.children, inDynamicScope);
                return;
            }
        }
        // Control flow and named helpers become containers, but only when they
        // actually enclose tracked calls — an unrelated `if` is not orchestration.
        const scope = scopeFor(ast);
        if (scope) {
            const children = [];
            for (const key of childKeys(ast))
                walk(ast[key], children, scope.dynamic || inDynamicScope);
            if (children.length > 0) {
                parent.push({
                    kind: scope.kind,
                    name: scope.name,
                    start: ast.start,
                    end: ast.end,
                    dynamic: scope.dynamic,
                    flow: "sequence",
                    children,
                });
                if (scope.dynamic)
                    outline.hasDynamicFanout = true;
            }
            return;
        }
        for (const key of childKeys(ast))
            walk(ast[key], parent, inDynamicScope);
    };
    const drafts = [];
    walk(program.body, drafts, false);
    const lineAt = lineIndex(script);
    outline.nodes = finalize(drafts, lineAt);
    return outline;
}
function childKeys(ast) {
    return Object.keys(ast).filter((key) => key !== "type" && key !== "start" && key !== "end" && key !== "loc");
}
function scopeFor(ast) {
    const flow = SCOPE_KIND.get(ast.type);
    if (flow)
        return { ...flow, dynamic: true };
    if (ast.type === "FunctionDeclaration") {
        const id = ast.id;
        const name = id?.type === "Identifier" ? id.name : "fn";
        // A helper's calls fire wherever it is invoked, which the outline cannot see.
        return { kind: "fn", name: `${name}()`, dynamic: true };
    }
    return undefined;
}
/** Sort each sibling list into execution order, fold phases, and map offsets to lines. */
function finalize(drafts, lineAt) {
    const ordered = foldPhases([...drafts].sort((a, b) => a.start - b.start));
    return ordered.map((draft) => ({
        kind: draft.kind,
        name: draft.name,
        detail: draft.detail,
        line: lineAt(draft.start),
        endLine: lineAt(draft.end),
        dynamic: draft.dynamic,
        flow: draft.flow,
        children: finalize(draft.children, lineAt),
    }));
}
/**
 * `phase("x")` is a marker, not a container: everything between it and the next
 * marker belongs to that phase at runtime. Re-parent those siblings so the
 * static graph has the same phase→agents shape the live graph has.
 */
function foldPhases(list) {
    if (!list.some((draft) => draft.kind === "phase"))
        return list;
    const out = [];
    let current;
    for (const draft of list) {
        if (draft.kind === "phase") {
            current = draft;
            out.push(draft);
        }
        else if (current) {
            current.children.push(draft);
            current.end = Math.max(current.end, draft.end);
        }
        else {
            out.push(draft);
        }
    }
    return out;
}
function staticLabel(fn, args) {
    const first = args[0];
    if (fn === "phase" || fn === "workflow") {
        const literal = stringLiteral(first);
        return { name: literal, dynamic: literal === undefined };
    }
    const options = args[1];
    const label = objectStringProp(options, "label");
    const prompt = stringLiteral(first);
    return {
        name: label,
        detail: prompt?.slice(0, 120),
        // A computed prompt is normal and fine; an unlabeled agent inside a
        // computed expression is what makes the node count unknowable.
        dynamic: label === undefined && prompt === undefined,
    };
}
function stringLiteral(node) {
    if (!node)
        return undefined;
    if (node.type === "Literal" && typeof node.value === "string")
        return node.value;
    if (node.type === "TemplateLiteral") {
        const quasis = node.quasis;
        const expressions = node.expressions;
        if (quasis && (expressions?.length ?? 0) === 0)
            return quasis.map((q) => q.value.cooked ?? "").join("");
    }
    return undefined;
}
function objectStringProp(node, key) {
    if (!node || node.type !== "ObjectExpression")
        return undefined;
    const properties = node.properties;
    for (const property of properties ?? []) {
        if (property.type !== "Property")
            continue;
        const propKey = property.key;
        const name = propKey.type === "Identifier" ? propKey.name : stringLiteral(propKey);
        if (name === key)
            return stringLiteral(property.value);
    }
    return undefined;
}
/** Byte offset -> 1-based line, via one prefix scan. */
function lineIndex(source) {
    const starts = [0];
    for (let i = 0; i < source.length; i++)
        if (source.charCodeAt(i) === 10)
            starts.push(i + 1);
    return (offset) => {
        let low = 0;
        let high = starts.length - 1;
        while (low < high) {
            const mid = (low + high + 1) >> 1;
            if (starts[mid] <= offset)
                low = mid;
            else
                high = mid - 1;
        }
        return low + 1;
    };
}
