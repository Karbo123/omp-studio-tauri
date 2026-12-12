/**
 * `/workflows-models` command registration.
 *
 * The implementation lives in workflows-models-ui.ts and is imported on first
 * invocation: it pulls in the pi-tui component tree, which costs real time to
 * evaluate inside omp's extension loader and is not needed to register a
 * command that most sessions never run.
 */
export function registerWorkflowModelsCommand(pi) {
    pi.registerCommand("workflows-models", {
        description: "View and edit model tiers used by workflows (small/medium/big)",
        handler: async (_args, ctx) => {
            const { runWorkflowModelsCommand } = await import("./workflows-models-ui.js");
            await runWorkflowModelsCommand(ctx);
        },
    });
}
