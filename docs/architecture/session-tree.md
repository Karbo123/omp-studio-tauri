# 会话树、分叉、回溯

任务是交互式 omp（TSP）。会话树用 omp 自己的两样东西：会话文件（只读）、`/tree` 选择器（回溯、打标签）；分叉不再用 `--fork`，由 studio 写一份裁剪过的**新**会话文件再用 `--resume` 起（见「分叉」）。**studio 不修改任何已有的会话文件。**

实现：`src-tauri/src/features/history/session_tree.rs`（会话文件 → 条目 → 树；`build_session_tree`、`prepare_fork`、`prune_session_for_fork` / `fork_session_file_path`）、`src-tauri/src/features/history/chat_graph.rs`（项目会话图）、`src/shared/tsp/session-tree.ts`（omp `/tree` 选择器、输入框、用户消息卡片的纯函数）、`src/shared/project-chat-graph-layout.ts`（会话图布局）、`src-tauri/src/tasks/runner.rs`（`rewind_at` / `label_entry` / `candidate_session_files`）、`src-tauri/src/tasks/pool.rs` 的 `fork_task`；`TaskRecord.forkFrom`（旧记录兼容）。界面 `src/renderer/src/features/conversation/`（`SessionTreePanel.tsx`、`session-tree-store.ts`、`fork-actions.ts`）、`src/renderer/src/features/chat-graph/`；`src/renderer/src/features/tsp/actions.ts` 接管 omp 的 `rewind` 图标。测试：Rust 单测在 `session_tree.rs` / `chat_graph.rs` / `pool.rs` 的测试模块（真实会话文件 `fixtures/omp-session/*.jsonl`，含 `branched.jsonl`）。

## 实测（omp 18.12.5，真实 omp、临时 `PI_CODING_AGENT_DIR`、deepseek-v4-flash，两轮对话 ALPHA / BETA；2026-10-21）

**会话文件**：第 1 行 `{"type":"title",…,"pad":"<空格>"}`（定宽标题槽），第 2 行 `{"type":"session",id,cwd,…}`；之后每行是带 `id`（8 位十六进制）和 `parentId` 的条目：`model_change`（根，`parentId:null`）、`thinking_level_change`、`message`（user / assistant）、`custom`（`system-prompt-digest`、`session_exit`）。两个文件头没有 `parentId`，不是树的一部分。omp 追加的每个条目都挂在当时的叶子下面，所以**文件最后一个条目 = 叶子**；omp `/tree` 选择器的 `current` 也是它。

**`/tree` 在 TSP 里**（录制 `fixtures/tsp/session-tree.jsonl`）：`send "/tree"` → layer 里出现 `picker`（`title:"Session tree"`、`layout:"tree"`、`items[].id` 就是会话条目 id、`items[].node` 是 `user` / `assistant` / `marker`、`depth` 是分叉深度、`order` 是默认过滤下可见的条目、`selected`、`current`（叶子）、`tabs`、`actions`（switch / summarize / label / filter / close））。

**回溯 = 在选择器里 `activate item=<用户消息的条目 id>`**：选择器关闭；叶子移到这条消息的**父条目**；omp 重画对话（只剩到新叶子为止的卡片）；omp 自己的输入框（dock 里 `omp.editor` 下的 `editor` 节点）被填成这条消息的文字，出现 toast `Navigated to selected point`。**会话文件一个字节没动**，OSC `omp_session_file` 也不变——叶子移动只在 omp 进程内存里。之后发的第一条消息才在文件里长出新分支：它的 `parentId` 是回溯到的位置，两条分支在同一个文件里（`fixtures/omp-session/branched.jsonl`）。

- 选**助手消息**：叶子移到它本身，输入框不预填（toast 同上）。回答上的分叉用它（见下「回答上的分叉」；当时面板只列用户消息，现在面板也列合并后的 AI Output）。
- 选**当前叶子**：什么都不发生（选择器留着、没有 toast）。studio 等不到选择器关闭就按 Esc 并报错（`omp did not move to that message`）。
- omp 的预填**只在输入框为空时才写**（omp 文档 `tree.md`）：studio 回溯前后都把 omp 的输入框清空（`edit` 整段替换成空串），否则下一次回溯拿不到文字。返回给界面的文字取自会话文件里那条消息的全部文本块，不依赖输入框。
- **摘要提示**（`branchSummary.enabled` 打开时；录制 `fixtures/tsp/session-tree-prompt.jsonl`）：`activate` 用户消息后树选择器被换成 `title:"Summarize branch?"`、`layout:"rows"` 的 picker，items `0` No summary / `1` Summarize / `2` Summarize with custom prompt。`0` 直接回溯；`1` omp 调一次模型写摘要（约 2 秒），在文件末尾追加 `branch_summary` 条目（`parentId` = 新叶子）再回溯；`2` 出现 `omp.hook-editor` 覆盖层（自定义指令）；Esc = 回到树选择器。studio 不提供自定义指令。
- **直接摘要**（选择器底栏动作 `summarize` = Shift+Enter，录制 `session-tree-summarize.jsonl`）：`select item=<条目>` 再 `action act="summarize"`，**不管 `branchSummary.enabled`** 都不弹提示直接摘要并回溯，同样追加 `branch_summary`。studio 的"回溯时摘要"就是它。
- **压缩过的会话**（`compaction` 条目，`firstKeptEntryId` = 保留的最早条目）：`--resume` 后 omp **只画压缩点之后的内容**（没有任何 `omp.user` 卡片），但 `/tree` 仍列出整份文件的全部条目；`activate` 压缩点**之前**的用户消息照常成功。录制 `session-tree-compacted.jsonl`，会话 `fixtures/omp-session/compacted.jsonl`。

**`--fork=<会话文件>`**（`omp --help` 18.12.5 **没有列出**，但 omp 文档 `session-operations-export-share-fork-resume.md` 写了，实测可用）：复制整个会话文件，新 `session` 头（新 `id`、`parentSession` = 原会话 id，其余条目 id 原样保留），建在当前 cwd 对应的会话目录里；**新文件在启动时就已落盘**，OSC `omp_session_file` 启动时就报它的路径（所以 `persistSessionFile` 立刻能记下）。原文件逐字节不变。`--fork` 总是整份复制，叶子是文件最后一个条目；要回到某条消息之前，只能在新进程里再用 `/tree` 回溯。和 `--model` / `--thinking` 一起用没问题。**studio 不再用它**（整份复制会把父会话的废弃分支带进新会话，见「分叉」）。

**端到端复核**（真实 omp，经 `TaskPool`，旧 `--fork` 流程）：`forkTask` 后新会话文件 1 个、原文件不变、新任务记下 `sessionFile`；在新任务里发消息，新消息的 `parentId` = 被选消息的父条目；原任务里连续两次 `branchTask` 都成功，文件不变，树里的"当前"跟着移动。现在的裁剪流程由 `src-tauri/src/tasks/pool.rs` 的测试覆盖：新文件条目 = `root → leafId`、原文件逐字节不变、启动参数是 `--resume=<新文件>`、新进程不再收 `/tree`。

## 设计

- **树**：`getSessionTree` 只读会话文件，不拉起进程（还没有会话文件 = 第一条回复之前，nodes 为空；文件过大拒绝读）。条目 → `{entry, children}` 嵌套（没有父或父不在文件里的当根），再用 `build_session_tree`：列用户消息（不含 `attribution:"agent"` 的 omp 注入消息）、压缩点和分支摘要（下一节），先序，分叉处缩进一级，叶子所在分支标 `onCurrentBranch`，分支上最后一条标 `current`；显式栈遍历（长会话的树很深）。studio 按文件顺序（omp 自己的 `/tree` 把当前分支排前）。中间坏行抛错，写到一半的最后一行跳过。
  - **AI Output 合并**：一条直线上的助手正常文本拼成一个节点，`entryId` = 最后一条助手消息，`firstEntryId` / `lastEntryId` 是这段的首尾。`entryIds` 记下这段覆盖的所有会话条目（助手消息、工具调用 / 工具结果；一轮开头还没出现助手文本的工具条目并进随后创建的节点），只有多条时才下发。停在工具调用 / 工具结果上的叶子也算这个节点在当前分支上，所以 `onCurrentBranch` / `current` 看的是所有 `entryIds`，不只是 canonical 的 `entryId`。节点有多个孩子（retry、`/tree` 回溯出的另一条回答）时每条分支各自一段，不把兄弟分支揉进同一个节点。标签从所有 `entryIds` 里取（时间戳晚者胜、同时间按文件遍历顺序，空标签负责清除）。
- **回溯后"当前"的空档**：叶子移动不写文件，发新消息之前从文件看不出叶子在哪。`TspRunner` 在回溯成功后记 `LeafOverride{after_entry_id: 回溯时文件最后一个条目, leaf_id: 那条消息的父条目}`，连同当时的会话文件：文件一长出新条目、或 omp 换了会话文件（下面「omp 19.2 的回溯换新会话文件」，复制出的新文件里条目 id 一样）都自动失效。不是 studio 发起的回溯（用户在 omp 自己的界面里）看不到。
- **摘要**：面板底部开关"回溯时让 omp 摘要被放弃的分支"（`session-tree-summarize`，默认关，不记忆）；勾上后选中 = `branchTask(id, entry, true)` → `select` + `action summarize`，面板保持打开、标题换成 `tree.summarizing` 直到 omp 写完，成功后关面板；`BranchTaskResult.summarized` 回报。没勾时如果 omp 开着 `branchSummary.enabled` 弹出摘要提示，studio 自动答 No summary（所以分叉出的新任务也不会被提示卡住）。
- **回溯**（`TspRunner::rewind_at`，串行）：校验目标是这个会话的用户消息 → `start()` → 要求这一轮已结束（`working`、有对话框、有在跑的工具/子代理都拒绝：`the session is busy; wait for the current turn to finish`，界面 `error.sessionBusy`）→ 清空 omp 输入框 → `send "/tree"` → 等 tree picker，目标不在 `items` 里就 Esc 并报错 → `activate` → 等选择器关闭 → 短暂等预填/toast（等不到不算失败）→ 再清空输入框 → 记 `LeafOverride`。`branchTask`（面板选中）就是它：就地回溯，会话文件不变。
  - omp 的 `treeFilterMode` 默认是 `branches`：会话一分叉，`/tree` 就开成 Branches 图，`items` 只有每条分支的叶子。目标是旧分支中间的用户消息时它不在 `items` 里；studio 先 `action {act:"tab", value:"all"}` 切到 All（旧版没有 tab 时按一次 `filter`，Ctrl+O），等目标出现再 `activate`。
- **分叉**（`TaskPool::fork_task`，2026-12-10 改为自己裁剪新文件）：`prepare_fork` 校验（这一轮已结束；有会话文件；目标条目存在；`before-user` 要求是用户消息，`after-answer` 也要求用户消息且它在当前分支上有回答，`at-entry` / `before-entry` 要求是 AI Output 节点——User 消息走 `at-entry` 直接报错，因为 omp 没有 `leaf=user` 入口，那会落到下一条助手消息上）→ 返回 `{mode, leafId, text}`。
  - `fork_task` 按 `leafId` 从原文件里取出 `root → leafId` 的父链（`prune_session_for_fork`），丢掉所有旁支和继承来的废弃分支；链上的 `model_change` / `custom` 等非消息条目原样保留，断链时链头的 `parentId` 写成 null。标题槽按原行宽补齐（255 字节）、只换 `updatedAt`；会话头写新 `id`、`parentSession` = 原文件路径、`forkTrigger:"edit"`、`forkedAt:leafId`、`branchOf` = 原会话 id、`providerPromptCacheKey`（照 omp 自己的消息级分叉格式，omp 19.4.8 实测）。`label` 条目挂在打标当时的文件叶子上，不一定是这条链上的条目：目标仍在保留历史里的最终标签重接到链尾（空标签只用来清除链上已有的非空标签），新文件仍是闭合单链，分叉点之前打的标签不会丢。
  - 新文件用 `settings::write_text_atomic` 写到**原父文件同目录**、按 omp 命名 `<时间戳>_<id>.jsonl`（`fork_session_file_path`）；原父会话文件一个字节不碰。任务记录直接 `{sessionFile:<新文件>, forkFrom:null, 同项目/cwd/worktree/模型/思考强度}`，第一次启动就是 `--resume=<新文件>`：**新进程内存里没有任何废弃分支**，不再需要 `--fork` + `/tree` 两步，也没有"移动叶子失败"的中间态。
  - 第三个参数 `mode`：面板 / Chat Graph 的 User 节点、用户消息上的分叉、`/fork` 都是 `before-user`（`text` = 那条消息原文，回填新任务输入框）；回答上的分叉是 `after-answer`（`leafId` = 这一轮最后一条助手消息）；Chat Graph 的 AI Output 节点是 `at-entry` / `before-entry`（后者从 `firstEntryId` 沿 `parentId` 跳过整轮工具结果 / 助手消息，停在用户消息或用户消息之后的非消息条目上，不会留半截工具调用）。返回 `text:""` 的模式输入框空着。`before-user` 的原文保留 omp 19.6 的 `<IMG .../>` 占位；渲染进程 `composer/session-draft.ts` 调 `readLinkedImage` 读图片字节，把占位恢复成草稿的 `[Image #N]` 和附件，读不到时降级为 `#N` 文字。
  - 标题照抄原任务，不加后缀：侧栏按新会话头的 `parentSession` 把它缩进在原会话下面（issue #9，见 `session-history.md`）。
  - worktree 任务的分叉共用同一个 worktree（omp 会话绑 cwd，分叉必须在同一目录恢复），后果是两个任务改的是同一份工作区；`discardWorktree` 在还有别的任务（**含已归档的**）用它时拒绝（`the worktree is shared with another task`，界面 `error.worktreeShared`）。
- **用户消息的回退图标**：omp 在每张 `omp.user` 卡片的工具行里画了 `icon` 节点（`actions.click:"rewind"`）；studio 接管：`features/tsp/actions.ts` 的 `rewind` 打开面板，并按"这张卡片从末尾数第几张"对位到当前分支上同序的用户消息（从末尾数，因为压缩过的会话 omp 只画压缩点之后的消息）。`rewind` 不发给 omp（omp 自己的全屏回退选择器不出现）。
- **IPC 收窄**：`getSessionTree(taskId)`、`forkTask(taskId, entryId|null, mode)`（`parse_fork_mode`）、`branchTask(taskId, entryId, summarize?, include?)` 只作用于已存在的任务；entryId 限长，由主进程对照会话文件校验；渲染进程不传路径。
- **入口**：`/tree`、命令面板「会话树」、用户消息上 omp 的回退图标（对准那条消息）、任务菜单（`task-menu.tsx`；不是当前任务时先选中再打开，面板只画在当前任务上）。`/fork`（`studio-slash-table.ts`）= 从当前分支最后一条用户消息分叉（不是 omp 自己 `/fork` 的"复制整个会话"语义）。
- **界面**：外壳 `ui/Dialog`（`data-testid="session-tree"`）；列表是 listbox，`Enter` = 回溯、`Shift+Enter` = 分叉（User 行 = 回到它之前，AI 行 = 含这条回答），点击一行复制原文。行尾 ⋯ 菜单里 User 行只有一条回溯项（`session-tree-rewind`，"回到此消息之前，并把原文放回输入框"）和一条分叉项（`session-tree-fork`，"回到此消息之前新建会话，并把原文填入输入框"），AI 行回溯只有一条（`session-tree-rewind-include`，"含这条回答"）、分叉有两条（`session-tree-fork-include` / `session-tree-fork-exclude`）；User 行不再提供"含此条消息"，因为 omp 没有 `leaf=user` 入口，那会落到下一条助手消息上，把这一轮的 AI 回答带回来。AI 行也不提供"不含这条回答"：要回到回答之前，操作它上面的用户消息（`rewind_at` 对 AI Output 传 `include=false` 会直接拒绝）。分叉成功后关面板、选中新任务、那条消息的文字进它的输入框，失败 toast `tree.forkFailed`。

## 标签、压缩点、分支摘要、搜索和回溯提示（omp 18.12.6）

- **节点种类**：`SessionTreeNode.kind` = `user` / `assistant`（合并后的 AI Output） / `compaction` / `branch_summary`。`compaction` → 分隔节点（`tokensBefore` 是压缩前 token 数）；`branch_summary` → 摘要节点（`text` = 去掉 omp 固定开头后摘要的第一句，`summaryPreview`）。实测位置：`compacted.jsonl` 的压缩点是叶子，树里是 ALPHA → BETA → 压缩点；`summarized.jsonl` 的摘要条目和 BETA 是兄弟，所以 BETA（别的分支）和摘要（当前分支）缩进一级。用户消息和 AI Output 都能回溯 / 分叉，压缩点、摘要节点不能；`prepare_fork(None)` 取当前分支上最后一条**用户消息**（压缩点可能是 `current`）；回退图标的倒数对位（`tree-focus.ts`）也只数用户消息。
- **标签**：会话文件里的 `label` 条目（`{type:"label", targetId, label}`，`label` 为空 / 缺失 = 清除）打在 `targetId` 对应的节点上，显示成节点上的 `Badge`；同一个目标多次打标签，`timestamp` 最晚的算（同时间按遍历顺序）。标签只对列表里的节点显示。
- **打标签（实测，真实 omp 18.12.6，录制 `fixtures/tsp/session-tree-label.jsonl`、会话 `fixtures/omp-session/labeled.jsonl`；2026-10-23）**：`send "/tree"` → `select item=<条目 id>` → `action act="label"`：选择器 `set focus:"preview"`、`actions` 变成 `label-save` / `close`，预览里 `add` 一个 `input` 节点（`sendable:false`）并 `focus` 到它；`edit {from:0,to:0,text,cursor,len}`（`len` = 输入框当前长度，已有标签时整段替换）；`action act="label-save"` → 那一项多出 `badges`，**选择器没有关**，回到树视图；之后要 Esc 关选择器。会话文件末尾追加 `{"type":"label",…,"parentId":<当时的叶子>,"targetId":…,"label":…}`，**不动叶子、不动对话**（`parentId` 是原叶子，所以 `file_leaf_id` 沿父链仍落在原分支上）。omp 源码（`tree-selector.ts`）确认：标签输入框收 `edit`；`label` 动作在搜索框有字时无效（studio 不碰 omp 的搜索框）。
- **studio 的做法**（`TspRunner::label_entry`，`TaskPool::label_tree_entry`，IPC `labelTreeEntry(taskId, entryId, label|null)`，串行）：校验条目可打标签（`is_labellable_entry`）→ `start()` → 要求这一轮已结束 → 清空 omp 输入框 → `send "/tree"` → 等 tree 选择器含该条目且有 `label` 动作（否则 Esc + 报错）→ `select` → `action label` → 等 `input`（`find_tree_label_input`）→ `edit` 整段替换（文字一致就不发）→ `action label-save` → 等输入框消失 → **无论成败都发 Esc** 关选择器。完成后渲染进程重读会话文件。清除 = 传 null / 空串（omp 源码：`label.trim() || undefined`）。测试：`session_tree.rs` 的标签用例（覆盖 / 清除 / 时间顺序 / 合并节点）、`tsp/commands.rs` 的选择器用例。
- **搜索**：面板顶部搜索框（`filterTreeNodes`，`shared/session-tree-view.ts`）按消息文字和标签过滤：空白分词、全部词都要出现、不分大小写；不改缩进和当前标记。不用 omp 选择器的搜索（要在 omp 里打字再读回结果，只读会话文件就够了）。
- **回溯提示**（`discardedTurns`）：光标在一条用户消息上时提示"回到它之前，当前对话里有 N 轮会离开"。omp 的回溯把叶子移到目标的父条目，原来的消息仍在文件里成为另一条分支，所以是"离开"不是删除。N = 当前分支上不在目标祖先链里的用户消息数；压缩点、摘要节点不算一轮；N = 0 不提示。
- **界面**：搜索框（`session-tree-search`）里 `↑↓` / `Enter` 照常作用于列表，`Esc` 有字时先清字。`Shift+L` 或行上的标签按钮（`session-tree-label-edit`）让这一行就地变成输入框（`session-tree-label-input`），失败 toast `tree.labelFailed`；任务不空闲时置灰。压缩点行（`data-kind="compaction"`）和摘要行点击无事发生、没有分叉按钮。回溯提示是 `session-tree-discard`（`data-count`）。点击一行默认复制这条消息的文字；悬停时右侧出现「回到这条消息」（`session-tree-jump`），走原来的回溯动作。

## 回答上的分叉（2026-11-09，issue #9，仓库所有者批准）

**实测（omp 18.18.2，真实 omp 经 `TaskPool`、临时 `PI_CODING_AGENT_DIR`，两轮 ALPHA / BETA；一次性探针）**：
- `/tree` 选择器的 `items` 里助手消息是 `node:"assistant"` 的项（`order` 里也有），`current` 是文件最后一个条目（BETA 的回答）。
- `activate item=<ALPHA 的回答>`：选择器关闭，toast `Navigated to selected point`，**omp 的输入框为空（不预填）**；对话重画到只剩 ALPHA 和它的回答。之后发 GAMMA：`parentId` = ALPHA 的回答，即叶子停在那条助手消息本身。

**做法**：回答下方用量行里的分叉按钮 = `forkTask(id, 那一轮的用户消息条目, "after-answer")`。
- 主进程（`features/history/session_tree.rs` 的 `prepare_fork`）：按当前叶子（含 `LeafOverride`）找这条用户消息在当前分支上的回答 = 到下一条用户消息（`attribution:"agent"` 不算）之前最后一条助手消息（`find_answer_target`）。不在当前分支上、或这一轮没有助手消息时拒绝（`that message has no answer on the current branch`），不建任务。
- 新任务照常裁剪新会话文件（见上「分叉」）：`after-answer` 的 `leafId` = 这条回答，新文件里到它为止、后面什么都没有，`--resume` 起来就停在它上面，不用再在新进程里 `/tree`。返回 `text:""`，新任务的输入框不放东西。
- Chat Graph 的 AI Output 节点用 `at-entry` / `before-entry`（同一套裁剪，`before-entry` 停在 `firstEntryId` 之前）；User 节点固定 `before-user`。
- 渲染进程（`fork-actions.ts` 的 `forkAfterAnswer`）：按钮所在的助手容器后面还有几张用户消息卡片（`answerTurnFromEnd`，从末尾数）→ 会话树当前分支上倒数同序的用户消息（`focusIndexFromEnd`）→ 它的 `entryId`。
- 测试：`src-tauri/src/features/history/session_tree.rs` 的 `fork_tests`（`after-answer` / `before-entry`）、`src-tauri/src/tasks/pool.rs` 的分叉测试（新文件内容、原文件不变、启动参数）。

## omp 19.2 的回溯换新会话文件（实测 omp 19.2.1，2026-11-26）

**实测**（真实 omp 经 `TaskPool`、临时 `PI_CODING_AGENT_DIR` / `HOME`、临时 agent 目录里指向 `.env` DeepSeek 地址的 provider；两轮 ALPHA / BETA；一次性探针，录制裁成 `fixtures/tsp/rewind-19.jsonl`）：
- studio 自己的回溯（`/tree` → `activate`，上面「设计」）**没变**：同一个文件里移动叶子，toast `Navigated to selected point`，OSC 不变。
- omp 自己的回溯入口：用户卡片工具行的 Edit（`edit-turn` 图标，studio 照画、点了发 `action`，实测）；回答上的 Retry、Esc Esc、`/branch`（`/rewind`，实测打开全屏 `omp.rewind` surface）、回答上的 Fork 走同一段代码 [推测：源码 `selector-controller.ts`，只实测了 Edit]。它们把会话**搬到一个新文件**：会话头 `parentSession` = 原文件**路径**，内容是根到回溯点的那一段（条目 id 原样复制）；原文件一个字节不动。OSC `omp_session_file` 马上报新文件。状态行 toast `Rewound N turn(s) in a new session`，带 `action:"undo"`、`label:"Undo"`、没有 `ttl`（Retry 是 `Retrying the turn`，不带按钮 [推测：源码]）。Edit 把那条消息放进 omp 的输入框，studio 照常挪进自己的输入框。
- 点 Undo（`{ev:"action", sf, id:<toast 节点>, act:"undo"}`）：omp 回到原文件（OSC 再报原文件），toast 节点删掉、新加 `Rewind undone`；刚才的新文件留在磁盘上。再 Edit 一次又是另一个新文件（父会话还是原文件）。
- 回溯到第一条消息之前时新文件里没有用户消息（空壳，会话列表不列），发下一句话之后才有。

**studio 的做法**：
- **Undo 按钮**：状态行（`shared/tsp/status-notes.ts` 记 `action` / `label`；没给 label 时按规范由动作名得出）后面画一个按钮（`MainFlow.tsx`，`tsp-status-note-action`），点了发上面的 `action` 事件并收起；omp 删掉 toast 节点或 `set` 掉 action 时按钮也没了，那一行字留着。
- **离开的文件**：`TspRunner::persist_session_file` 记下新文件时，如果新旧两个文件是回溯关系（新文件的 `parentSession` 是旧文件路径 = 回溯；旧文件的 `parentSession` 是新文件路径 = Undo；`runner.rs` 的 `next_left_session_files`），把旧文件记进 `TaskRecord.leftSessionFiles`，回到的那个文件从里面去掉。`/new`、`/resume`、omp 18 的租约分叉（`parentSession` 写的是会话 id）不算，18.x 的行为不变。会话列表（`src-tauri/src/features/history/summaries.rs`）不列任何任务（含已归档的）`leftSessionFiles` 里的文件，所以侧栏和命令面板里这个任务始终只有一行；文件本身不删不改，任务删掉后没人引用它们，又照常作为历史会话列出（所有者定，2026-11-26）。
- **代价**：被回溯掉的那几轮在 studio 里看不到了：新文件只含根到回溯点，会话树面板读的是新文件。要回去只能趁 omp 进程还在时点 Undo。
- 测试：`src-tauri/src/features/history/summaries.rs`（不列离开的文件）、`src-tauri/src/tasks/registry.rs`（字段落盘和校验）；`next_left_session_files` 没有单测。

## 用户消息上的"编辑"（2026-11-09，仓库所有者批准）

用户消息按钮行（`omp.user.tools`，`layout.tsx` 的 `UserToolsRow`，常显在气泡下方，不再等悬停）里，omp 的复制、回退后面 studio 加了"编辑"（`tsp-user-edit`）和"分叉"（`tsp-user-fork`）。omp 19.6 把 `edit-turn` 编辑图标加进这一行后，`UserToolsRow` 把它接管成 studio 的"编辑"（行为仍是 `editUserCard`，不回溯），所以只有一个编辑按钮；按钮统一排在时间前面（`· 时间` 在行尾），omp 的 `copy-message` / `rewind` 图标标题也按当前语言显示。

- **编辑只填输入框，不回溯**（仓库所有者定，2026-11-09：编辑是省得重打，不该删记录）：`fork-actions.ts` 的 `editUserCard` 按卡片取这条消息的原文（`shared/tsp/user-messages.ts` 的 `userCardText`），追加进输入框，焦点给输入框、光标在末尾（`composer/insert-into-draft.ts` 的 `focusDraftEnd`）。不给 omp 发任何事件，对话和会话文件都不变；要回到这条消息之前用会话树（回退图标）。
- 任务在跑时也能点。找不到这条消息的正文时 toast（`reportErrorNow`）。
- 测试：没有 e2e；编辑逻辑在 `fork-actions.ts` 的 `editUserCard`，渲染进程没有单独覆盖。

## 项目会话图（Chat Graph）

侧栏会话 ⋯ 菜单的「会话图」把同一项目（会话头 `cwd` 相同）里未归档的会话拼成一张图（IPC `getProjectChatGraph`，`src-tauri/src/features/history/chat_graph.rs`；布局在 `src/shared/project-chat-graph-layout.ts`，界面在 `src/renderer/src/features/chat-graph/`）。

- **节点**：用户消息、合并后的 AI Output（同会话树的 `entryIds` 口径），以及 `summary` 类型节点（omp 的 `compaction` 压缩点 / `branch_summary` 分支摘要）。压缩点只在自己的位置多画一个带方法、token 数的 summary 节点，**不隐藏压缩前的 user / assistant 节点**：会话树里有多少条节点，会话图里就有多少条（和对话区“压缩前历史”一致，2026-12-19 仓库所有者要求）。分支摘要本身也是 summary 节点，不隐藏原分支历史。跨会话连边优先读会话头的 `parentSession`（路径形态直接读文件，id 形态经会话索引换成文件）；fork 复制的共享前缀仍按父会话去重。
- **画布编辑（框选 / 删除 / 合并 / 压缩）**：左键拖拽空白画框选线条（穿过矩形即命中，Shift / Ctrl 加选，Shift / Ctrl 点线切换，Ctrl+A 全选，Esc 清选择）；空格 + 左键或中键拖拽平移，滚轮缩放，右键打开画布菜单。菜单始终有「合并选中线条… / 压缩为摘要… / 删除选中线条…」，没有选中时禁用；合并至少两条。三个动作都先弹确认框；删除按下面「精确删除」走，合并 / 压缩仍默认保留源会话文件，只有完整选中（`deletableGraphSessionIds` 覆盖该会话全部节点、无折叠/隐藏分支）并显式勾选彻底删除时才在成功后经 omp `/delete` 删除源会话，否则只隐藏选中的源线；真正删文件前也会从主进程重新拉取完整图校验，图变化就降级为只隐藏。合并调用 `mergeChatGraphLines`：后端按视觉 lane 顺序读每条选中线的根→叶父链，共享前缀只留一份，写一份新的线性派生会话文件（`chat_graph_edit.rs`，同边界例外 6）。压缩调用 `compressChatGraphLines`：对每条选中线各写一份派生会话，再起临时 omp 进程执行 `/compact [soft|remote|snapcompact]` 或 `/handoff`（auto 用 `/compact` 默认顺序），omp 自己把 compaction 条目写进派生文件，新增的派生会话按 summary 节点画在图上；逐条返回结果，失败项清理派生文件并报错；omp 提前跳过（`Already compacted` / `Nothing to compact` 等）时按它显示的通知原文立刻失败，不等压缩超时。完整选中并勾选彻底删除时，同一源会话有选中的线压缩失败也不会删除该源会话文件；部分彻底删除失败时其余成功项照常生效并汇总报错，未删掉的源会话只隐藏已成功处理的选中源线。
- **精确删除（仓库所有者 2026-12-16 要求）**：删除选中线条走 `deleteChatGraphLines(projectCwd, selected, remaining)`（`chat_graph_delete.rs` + `pool.pause_session_file_owner_for_rewrite`）。前端删除前重新拉取完整图，按未折叠 / 未隐藏的全图计算选中线条的完整 `leafEntryId` 和同会话剩余线条；选中的线条如果被折叠截断或图已变化，直接拒绝并提示先展开/刷新，不做任何修改。后端按会话分组：如果剩余线条为空，调用现有 `deleteSession` 经 omp `/delete` 彻底删掉会话文件；如果还有剩余线条，先让空闲任务进程暂停并释放文件（正在运行 / 等待确认 / 执行工作流则拒绝本次精确删除），原子重写该 `.jsonl` 后通过 `restart_task` 让任务重新加载裁剪后的会话。裁剪只保留所有剩余线条的父链（含共享前缀），删除选中分支独占的条目及其孤儿后代（尾部工具记录、元数据、指向被删条目的标签），保留指向剩余条目的标签，检查保留的 `compaction.firstKeptEntryId` / `branch_summary.fromId` 不能指向被删条目，否则拒绝写入；标题行和会话头按原行保留，写入走 `write_text_atomic`。
- **没有用户消息的会话**：侧栏展示的会话（有标题或有首条用户消息）都参与构图，不按“必须有用户节点”过滤。计划审核自动开的构建会话在收到用户输入前没有 user 条目：已有助手文本时按正常的合并 AI Output 节点画；只有思考链 / 工具调用（或刚有开发者审批消息）时，从原始会话文件取最后一条助手活动（思考文本或工具名）造一个 AI Output 节点，因此侧栏会话数、图里曲线数和“计划 → 构建”连边保持一致。
- **计划 → 构建**：omp 的 “Approve and execute” 会开一个**没有 `parentSession`** 的新会话（`/new` 也不写）。新会话开头的 `mode_change.data.approvedPlanFilePath` 指向它执行的 plan；图里在同一个项目内找启动更早、且 `<会话文件去掉 .jsonl>/local/<plan>` 仍存在这份文件的会话，把新会话画成它的分支（跨任务也成立）。同一份 plan 再次构建出来的会话带着同样的路径，不作为候选。
- **构建会话的计划书条目**：构建会话的对话列最前面有一条 studio 自己的 `PlanNotice`（`data-role="studio.plan"`），经 `getTaskPlan` 读同一个 `approvedPlanFilePath`，用 Studio 文件条显示 `local://…`（`PathText` 悬停提示里带按当前会话 `local/` 挂载解析出的绝对路径），点 quiet `Button`「打开计划书」在右侧预览；不写 `~/.omp`，也不改 omp 会话。
- **fork 的共享前缀**：`omp --fork` 会整份复制父会话文件，子会话里和父会话同名的条目是复制来的共享前缀，不画；只画子会话自己新产生的消息，挂到父会话真实的分叉点上。父会话自己把锚点当共享前缀去掉了就到更上面的祖先会话里找宿主（三级及以上分叉），找不到时按时间取父会话里分叉前最后一条用户消息。
- **回溯到第一条消息之前**：leaf override 的 `leafId` 为 null 时整条会话都不在当前分支上，会话行带 `ProjectChatGraphSession.rewoundToRoot: true`，布局不要把末尾节点兜底点亮。
- **当前分支**：`SessionTreeNode.entryIds` 里任意一条在叶子上就算这个 AI Output 在当前分支；图里的 `onCurrentBranch` / `current` 因此能看见停在工具调用 / 工具结果上的叶子。
- **悬停刻度**：选中一条曲线后，指针落在曲线附近（屏幕 24px 内）时先把指针投影到曲线折线上，再按曲线位置选最近刻度（`projectGraphNearestTickOnCurve`）。不能只比较到刻度点的距离：压缩 / 合并后的稀疏曲线（如摘要后只剩少量节点）刻度间距远大于吸附半径，只按刻度点判定会让线条中段出现大片“悬浮没有刻度”的死区。
- **摘要胶囊**：`summary` 节点画成固定屏幕尺寸的胶囊 + 8px 引线，放在曲线标题的对侧（标题下方时胶囊在上方，标题被防碰撞翻到上方时胶囊在下方），不再骑在曲线上。缩小时按曲线屏幕长度 / 胶囊宽度比例（2.4 倍开始淡出、3.6 倍完全显现，smoothstep）淡出并轻微向曲线收拢；淡出期间不接收指针事件，也从悬停命中里排除，不会出现“看不见却弹出摘要卡片”。这样缩得很小时胶囊不会显得过大，也不会盖住端点圆点、曲线标题或自己的消息卡片。
- **分支标题**：图里的“线”是会话内部的分支（回溯 / 中断 / 续发都可能在同一会话文件里留下分支），侧栏仍只列一个会话。同一 session 的多条曲线只在当前 / 主分支画一次会话标题，其余分支不重复画标题，避免被误认为多个会话；非当前分支仍是虚线。
- **旧 fork 文件**：裁剪前留下的整份复制 fork 仍按上面的共享前缀去重，不会重复画 A→K 前缀，也不会把继承来的废弃分支当成子会话自己的分支。
- **编辑后的派生会话**：合并 / 压缩产生的是新会话文件（标题带「合并 · …」/「摘要 · …」）；默认保留源会话文件，只隐藏画布上选中的源线；只有完整选中会话并显式勾选彻底删除时，才在成功后通过 omp `/delete` 删除源会话文件。被选中父链上的消息标签会跟着条目一起复制并重挂到派生文件链尾（omp 的 `label` 条目通常不在消息父链上），会话标题不自动继承（合并是全新会话）。压缩失败时源线不会被隐藏，彻底模式也不会删除失败的源会话；部分选中时即使压缩成功也不会删除源会话文件，只隐藏成功的选中源线。

## 已知限制和没测的

- **计划分支靠文件**：`approvedPlanFilePath` 的源会话目录里没有那份 plan 文件（被删 / 移走）时无法自动连线，新会话按根节点画；同一份 plan 的多个源会话取启动时间最晚的那个。
- **只有思考 / 工具调用的节点**：这类会话造出的 AI Output 节点没有正式回复原文，卡片显示的是最后一段思考或工具名摘要；点“打开并定位”会切到该任务，但没有对应消息可滚动定位（分叉 / 标签仍然作用在那条助手条目上）。
- **回溯不持久**：叶子移动只在 omp 进程内存里。回溯后不发消息就关掉任务/退出应用，下次 `--resume` 回到文件最后一个条目，回溯丢了；在分叉出的新任务里回溯也一样。omp 终端版也是这样。studio 不该写文件让它持久。
- **分叉文件是裁剪过的**：新任务的会话文件只保留 `root → 分叉点` 的父链（加上落在保留历史上的 `label`），父会话在分叉点之后的废弃分支不在里面；旧版本留下的整份复制 fork 文件在会话图里仍按共享前缀去重。
- 运行中（或有未答对话框、在跑的工具/子代理）的任务不能回溯和分叉；分叉按钮置灰，回溯由主进程拒绝。
- 压缩后 omp 里没有 `omp.user` 卡片的那些消息没有回退图标，只能从面板进。
- 打在助手消息、工具调用等面板不列的条目上的标签（omp 的 `/tree` 里可以给任何条目打）面板不显示，也不能从面板给这些条目打标签。
- 界面没有 e2e 覆盖；会话树、裁剪、Chat Graph 摘要 / 合并和任务池分叉由 Rust 单测覆盖（`session_tree.rs`、`chat_graph.rs`、`chat_graph_edit.rs`、`pool.rs`），画布隐藏 / 框选 / 摘要布局由前端单测 `test/chat-graph-edit.test.ts` 覆盖。
