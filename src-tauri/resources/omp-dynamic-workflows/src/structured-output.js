import { defineTool } from "./omp-api.js";
/**
 * Create a schema-validated tool that captures a subagent's structured result.
 * OMP validates `params` against the supplied JSON schema before execution.
 */
export function createStructuredOutputTool({ schema, capture, name = "structured_output", }) {
    return defineTool({
        name,
        label: "Structured Output",
        description: "Return the final machine-readable result for this subagent task.",
        promptSnippet: "Return final machine-readable output",
        promptGuidelines: [
            `${name} is the final answer channel for this task; call ${name} exactly once when done.`,
            `Do not write a prose final answer after calling ${name}.`,
        ],
        parameters: schema,
        async execute(_toolCallId, params) {
            capture.value = params;
            capture.called = true;
            return {
                content: [{ type: "text", text: "Structured output received." }],
                details: params,
            };
        },
    });
}
