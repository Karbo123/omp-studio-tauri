# Verify and judge

Keep work IDs outside helper results that may omit failed agents.

Both helpers spawn agents, so both require `graph: string` naming a node declared in `meta.graph`; the helper's agent calls bind to that node.

| Call | Contract |
| --- | --- |
| `verify(item, { graph: string, reviewers?: number, threshold?: number, lens?: string | string[] })` | `graph` is required. Defaults: 2 reviewers, inclusive `0.5`, one lens or a cycled array. Returns `{ real, realCount, total, votes }`. Failed reviewers are omitted; successful votes are the denominator; zero survivors means `real: false`. |
| `judgePanel(attempts, { graph: string, judges?: number, rubric?: string })` | `graph` is required. Defaults: 3 judges and `"overall quality and correctness"`. Failed judgments are omitted. Returns the highest mean `{ index, attempt, score, judgments }`; input order wins ties; empty input returns `undefined`. |
