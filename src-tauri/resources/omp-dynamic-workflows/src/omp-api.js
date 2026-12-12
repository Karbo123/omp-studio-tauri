/** OMP-native coding tools available to restricted workflow subagents. */
export const OMP_CODING_TOOL_NAMES = ["read", "bash", "edit", "glob", "grep", "write"];
/**
 * Translate Pi-only prompt/argument hooks into OMP's native tool contract.
 * Extra metadata is retained for the reference implementation's release checks,
 * while OMP receives the same guidance through `description`.
 */
export function defineTool(tool) {
    const guidance = tool.promptGuidelines ?? [];
    const description = [tool.description, tool.promptSnippet, ...guidance].filter(Boolean).join("\n\n");
    if (!tool.prepareArguments)
        return { ...tool, description };
    const execute = tool.execute.bind(tool);
    return {
        ...tool,
        description,
        execute(toolCallId, params, signal, onUpdate, ctx) {
            return execute(toolCallId, tool.prepareArguments(params), signal, onUpdate, ctx);
        },
    };
}
