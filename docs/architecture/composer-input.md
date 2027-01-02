# 输入框：斜杠菜单、参数接管、发送方式、输入历史、omp 输入框回填

> 实测 omp **18.12.6**，2026-10-23（`PI_TUI_TSP_RECORD`，临时 `PI_CODING_AGENT_DIR`，`deepseek/deepseek-v4-flash`）。录制：`fixtures/tsp/history-select.jsonl`、`queue-follow-up-esc.jsonl`、`queue-command.jsonl`。`queue-follow-up-esc.jsonl` 里没录下 Esc 键，第 307 行的 `k` 条目是事后补的，放在 omp 中断这一轮、把排队文字写回输入框的那一帧（第 308 行）之前，这样回放时假 omp 收到 Esc 才放这一帧。

## 1. 斜杠菜单的命令表

- 来源：任务目录（`TspRunner.cwd`，含 `/move`、worktree）里的项目 rpc-ui（`main/service/project-omp-instance.ts` 的 `ProjectOmpPool`）的 `get_available_commands`；项目 skill、自定义命令、扩展命令都在里面。草稿页（没有目录）用服务进程。
- **按目录缓存**（`main/service/slash-commands.ts`，单例在 `slash-commands-instance.ts`，第一次用到时才建：启动缓存要等 userData 定下来；存在启动缓存文件里，目录数有上限）：取一次就要起一个完整的 omp（约 600 MB、几秒 CPU，omp 18.13.3），而打开任务、每次敲 `/` 都会来要。目录的输入指纹（studio 版本 + omp 版本 + omp 找命令、skill、扩展、MCP 服务器的那些位置的修改时间，位置清单见 `slashCommandInputs`，取自 `omp://slash-command-internals.md`、`skills.md`、`extension-loading.md`、`marketplace.md`、`mcp-config.md`，omp 18.13.3，没有逐个实测）和记下时一样就直接给上次的列表，不起 omp；没记过或指纹变了才现取。空列表不记。测试：`test/slash-command-cache.test.ts`。
- 盲区：目录的修改时间只在增删子项时变，只改已有 skill / 命令文件的内容不会让指纹变；`.claude/commands` 只看到下一层子目录；`~/.claude.json`（Claude Code 一直在写）不进指纹；MCP 服务器上 prompt 的增减不改任何文件。这些要等别的输入变了或项目进程推来新列表才更新。
- 推送：池里的进程在 `spawn` 之后同步挂 `onFrame`（`IdleOmp.onSpawn`，不漏握手期间的帧），收到 `available_commands_update` 就记进缓存，按目录找任务，发 `slashCommands` 事件；渲染进程整份替换。用户敲 `/` 时再主动取一次（`refreshSlashCommands`）：输入没变就给缓存，新建了命令、skill 时指纹变了才现取，不用重启。
- TUI 才有的命令：TSP 任务跑的是 TUI，`/plan` `/vibe` `/loop` `/queue` 等能用，但 rpc-ui 列表只含有 `handle` 的内置命令。`src/shared/omp-tui-commands.ts` 是从 omp 18.12.6 `slash-commands/builtin-*.ts`（只有 `handleTui`、没有 `handle`）整理的表，渲染进程 `slash-commands.ts` 发布列表时合并（`mergeTuiCommands`）。**omp 升级后要重新对一遍。**
- 守卫（`slash-guard.ts`）：只有这张合并表和 studio 接管的命令里都没有的才提示"没有这个命令"。
- 菜单里隐藏会结束或重启 omp 进程的命令（`MENU_HIDDEN_COMMANDS`；依据 omp 18.12.6 `builtin-control.ts`、`builtin-lifecycle.ts`）。只过滤菜单（`slash-match.ts` 的 `matchSlashToken`）；守卫仍认得它们，手敲照常发给 omp。`/new` `/delete` 由 studio 接管，`/clear` 只清上下文，不在此列。
- 正文里的 skill：omp 认空白分隔的 `/skill:<名字>`，不止行首；草稿以别的 `/` 命令或 `!` `$` 开头时不认（据 `omp://skills.md`，omp 19.4.1，未实测）。所以光标前的词以 `/` 开头且前面是空白时菜单也打开，只列 `source: "skill"` 的命令（去掉 `skill:` 的名字也参与前缀匹配，敲 `/rev` 先出 `skill:review…`），补全只换这个词；没有匹配的 skill（比如敲的是路径 `/usr/bin`）时不开。判定在 `slash-match.ts` 的 `slashToken`，菜单状态在 `use-slash-menu.ts`（任务输入框和草稿页共用）。

## 2. 按参数接管（`composer/slash-args.ts`）

| 命令 | 规则 |
|---|---|
| `/model` | 无参数开选择器；`@角色` 开选择器的角色范围；词用选择器同一个 `groupModels` 匹配：唯一（或 id / `provider/id` 全等的唯一一个）直接切换，多个开选择器并填好搜索词，没有交给 omp；`:档位` 后缀同时设思考强度 |
| `/effort` | 档位在 `TaskState.thinkingLevels` 里直接设置，否则交给 omp |
| `/todo` | `start/done/drop/rm/append` 走 `TaskCommand { kind: "todo" }`（返回 omp 的 toast 文字）；无参数开待办板；其余子命令交给 omp |
| `/settings 词` | 打开设置并搜索；`/usage` `/hotkeys` 打开界面（设置页搜索只覆盖 omp 配置项，快捷键页不支持搜索词，参数忽略） |
| `/mcp` `/ssh` `/tools` `/memory` `/changelog` `/plugins` `/marketplace` | 无参数打开设置里对应的页；任务里带参数（`/mcp reauth github`、`/plugins enable x`）交给 omp；草稿页没有 omp，带参数报错、草稿放回输入框 |

`run` 返回 `"omp"` = 原文照常发给 omp（`sendDraft` 里 studio 分支落空后走普通发送）。斜杠菜单里 studio 接管的命令行尾带 ↗（`External` 图标，悬停"由 studio 处理"），和 omp 原生命令区分开。

## 3. 运行中的发送方式

运行中只有停止键（`SendStop.tsx`），发送方式只看键：Enter = 插话（`send`，运行中 omp 把它放进队列，条目标题 `Steering`），Ctrl+Enter = 等这一轮结束再发（普通运行中进入 Studio 待发送队列，不再发 omp `/queue`；工作流确认框选“是”时仍走 omp `/queue`）（设置里可对调；`shared/tsp/queue-command.ts`，只在运行中且文字不是 `/` `!` `$` 开头时由 `TspRunner.sendPrompt` 套上）。实测：

- omp 弹 toast `Queued message for when the agent yields`，队列条目标题 `After yield`；这一轮结束后作为一条用户消息发出，多行文字保留。
- 排队区（`omp.queue`）由 studio 统一画成 Studio 风格的小卡片（`nodes/layout.tsx` 的 `QueueCol` / `QueueItemRow`）：左侧序号 `#1`、`#2`…（发送顺序，等宽数字）+ 类型标签「插话 / 稍后」（复用 Studio `Badge`）+ 单行消息，右侧是 Studio quiet `Button`（铅笔图标 +「编辑」）和 `IconButton`（叉号移除）；不再显示 omp 原生的 `⌥ ↑ Edit` 键帽行和 `N queued` 徽标。整行按住拖动（按钮除外）在同类型（插话 / 稍后）组内重排——用 pointer 事件自己实现（按下行主体 → 移动超过 5px → 指针捕获；Windows WebView2 上 Tauri 的 drag-drop 处理器会拦截页面 HTML5 DnD）；同类型组至少两条时才可拖（`queue-drag-model.ts` 的 `canReorderQueueKind`，行上是 `data-reorderable`，单条时没有抓手光标、序号悬停提示也不带拖拽说明且不拦截文本选择）。拖拽时按基线布局计算槽位，只给原 DOM 行写 `transform` 让位（不改 DOM 顺序、不删除行）；松手后先渲染目标顺序的快照行（`QueuePendingItem` / `QueueSnapshotRow`）并保持到 omp 重新排队完成，同时 `TspRunner` 在重排期间把 TSP 批次压住，等队列被取空并重新入队到目标数量后合成一批发出，所以界面不会出现 3 → 2 → 1 → 0 → 3 的抖动。真实鼠标拖拽与「重排期间始终保留全部行」由 `test/parity/queue-edit-smoke.mjs` 覆盖；omp 的 `popLastQueuedMessage` 先取回最后一条 Steering，再取回最后一条 Follow-Up，跨组没有交付顺序语义，所以拖拽不跨组，后端也拒绝跨组顺序。
- 编辑 / 移除 / 重排都按**指定条目**走主进程（IPC `editQueuedMessage` / `removeQueuedMessage` / `reorderQueuedMessages`，`tsp/queue.rs` + `TspRunner::change_queued_messages`）：omp TUI 的 `queue.edit` 动作不分条目、永远只取回最后一条；主进程改为按住 `ui_lock` + `editor_claims`，用 omp `app.message.dequeue` 当前绑定的键（默认 Alt+Up，用户改过 keybindings 也跟着变）把队列全部取回到主进程（此时 `sync_editor_prefill` 让开、不弹回 studio 草稿），按目标顺序重新发送：Steering 直接 `send`，Follow-Up 发 `/queue`；带图片的走原来的粘贴编辑器提交，follow-up 原稿重新记入 `queued_follow_up_images`。取回中途失败按原顺序放回已取回的条目。编辑那条作为 `RestoredDraft` 返回，渲染进程 `appendToDraft` 进输入框，其余按原顺序留在队列。follow-up 恢复仍由 `take_editor_text` 剥掉 omp 的 `=> ` 内部标记（`strip_queue_edit_prefix`），Steering 不动正文；omp 每次取回都会留一条内部状态行 `Restored last queued message to editor`，Studio 的 `MainFlow` 不画它。
- 文字像编号清单（`1. a` / `2. b`）时 omp 拆成多条；空 `/queue` 报 usage 错误。
- `/queue` 带图片排队、随后点编辑撤回：omp 19.4.8 只回文字会丢图，主进程按发送时记下的原稿补回图片（见 [composer-attachments.md](composer-attachments.md) 的 follow-up 例外）。`@"路径"` 提及放在 `/queue` 文字里是否展开**没有实测**。

立即发送指定条目：排队卡片在「编辑」左边有「立即」（向上发送箭头图标，和主输入框发送键同一套 arrow-up 造型）按钮，走 `submitQueuedMessageNow`（`TspRunner::submit_queued_message_now`）。omp 的空提交会消费整队，所以队列只有一条时直接空提交；多条时先用同一套 Alt+Up 机制把队列全部取回，只把目标条目放回队列再空提交中断当前轮并交付目标，其余条目在目标交付后按原顺序重新入队（保持插话 / 稍后类型和图片原稿）。审批、提问、全屏面板、聚焦子代理、输入框有草稿时与空提交同样报 `composer_unavailable`，不取回队列。

排队区紧凑布局（所有者定，2026-12-16）：外框 4px 内边距、行间距 1px，每行 32px（28px 按钮 + 上下各 2px 留白），动作按钮用 `--fs-xs` 字号；图片芯片压成 24px 高（18px 缩略图 + `#N`，像素尺寸只在正文图片芯片里显示），多图不再把单行撑高。队列默认最多显示前三条，超过时底部出现一条 24px 高的 quiet 按钮「还有 N 条待发送」/「收起」（`data-testid="tsp-queue-toggle"`，`aria-expanded`；展开后全部显示并受 dock 最大高度滚动约束）；拖拽期间的 pending 快照按同一可见条数渲染，避免重排时行数跳动。有排队消息时过程区滚动区撑满剩余高度（`.tsp-surface:has(> .tsp-dock .tsp-col.tsp-queue) > .tsp-scroller`），排队卡片始终贴在 Composer 上方，dock 下边距收为 `--space-2`（8px）。

**发送串行与交付确认**：文本消息和带图消息一样，发送前拿任务的 `ui_lock` + `claim_editor`（`TspRunner::send_prompt` / `send_prompt_core`）；等待队列的自动发送无论有没有模型快照都走同一把锁，`await_composer` 在内部模型选择器（`TaskState.modelSwitching`）或旁路提问驱动期间等待。拿到 `submit_gate` 后重新读一次输入框目标，避免等锁期间目标被面板 / 审批换掉。普通聊天消息（不是 `/` `!` `$` 开头、且当前不在审批里）发出后，主进程等文档里出现新的 `omp.user` 卡片或排队条目才返回成功；5 秒内等不到就报错，`sendDraft` 会把草稿放回输入框，不再出现"输入框清空但消息没发出去"。斜杠 / shell 命令不按这个口径等。

### 运行中切换模型 / 思考强度：暂存 +「立即应用」按钮

- 任务处于 `running` / `needs_you` 时，任何切模型 / 改思考档位的入口都**只暂存、不碰进行中的会话**：模型胶囊 / `ModelPicker`、`Alt M` / `Alt T`、命令面板、`/model`、`/effort`、自然语言命令走同一个 `stage-model.ts`（`stageModelChoiceWhileRunning` / `stageThinkingWhileRunning`），把目标写进渲染进程 `pending-model-store.ts`（按任务、内存，不调 `setTaskModel` / `setTaskThinkingLevel`）。模型胶囊显示目标模型 / 档位（悬停标题说明尚未应用），**行内不显示“待应用”文字徽标**，避免挤动右侧图标；空闲（不在运行）时切换仍照旧立即调用 IPC，并先清掉残留暂存。
- 模型胶囊（`ModelChip`）右边的工具行：**模型名、思考档位、审批模式（「全自动」）文字胶囊宽度全部随内容自适应，不再固定宽度**。模型名列宽度 = 左右 6px 内边距 + 14px 品牌 logo（`ModelBrandLogo`，按模型 id → 显示名 → provider id → 名字首字母兜底；同样的 16px 组件也放在 `ModelPicker` 每行模型名左侧和自定义 provider 模型表 id 左侧）+ 4px 间距 + 名字本身；短名字紧凑、不居中留白，只有超长名字在 `max-width: min(20em, 100%)` 处末尾省略。思考档位胶囊宽度 = 左右 6px 内边距 + 12px 刻度盒 + 4px 间距 + 具体档位名本身（Auto / Off / Low / High / XHigh / Max…；暂无具体档位时按该模型第一档显示；完整显示不截断），悬停 / 按下底色罩住整颗胶囊，刻度盒与 `line-height: 1` 的档位名在 flex 里光学中心对齐（Geist 大写字母中心即行盒中心）。审批胶囊宽度 = 左右 6px + 图标 + 4px + 模式名，自身居中；加载骨架宽 `3em` 与默认「全自动」同宽，数据到达时宽度不跳。三类文字胶囊统一 **6px 左右内边距 + 4px 图标/文字间距**；纯图标按钮尺寸即内容：纸飞机「立即应用」(`ModelApplyButton`，`testId="model-apply-button"`) 与滑杆会话开关（`tg-button`，16px 图标）各自固定 28×28 正方形（四周留白同为 6px，纸飞机在左、滑杆右对齐）。模型名 ↔ 思考、思考 ↔ 应用、应用 ↔ 审批、审批 ↔ 开关四个盒间距统一为 4px（工具行 8px gap 用负 margin 压缩），因此各元素可见间距基本都是 16px。**注意**：宽度自适应后切换模型或思考档位会改变后续按钮的横向位置（不再有固定列宽）；应用按钮一般情况灰色禁用（`--text-disabled`）；只要暂存目标跟 `TaskState.model` / `thinkingLevel` 还有差别（运行中改了设置且未应用）就点亮成 `--accent` 可点；点击按 `pendingApplyPlan` 先 `setTaskModel`（模型不同）再 `setTaskThinkingLevel`（档位需要设时，切换模型时即使用户选的档位和旧模型同名也重设），用 `optimisticModel` 过渡，成功后清掉暂存、按钮因为已无差异恢复灰色禁用；失败报错 toast 并保留暂存可重试。上下文超过目标模型窗口时由 omp 在切模型时先压缩；不再弹旧的 `ModelSwitchDialog` 确认框（组件已删除）。
- 没按按钮之前暂存目标**不会生效**：任务结束回到 `idle` 也不会自动应用（旧 idle 自动应用逻辑已删除），待应用的按钮保持可点直到按下或用户改回会话实际设置；发送消息（插话 / followUp / 工作流立即发送）一律按主会话实际的模型 / 档位带目标，不把未应用的暂存目标作为快照塞进待发送队列；选回当前会话模型 / 档位会清掉暂存，按钮变灰。
- 没选过档位（`level=null`）时不动思考档位，交给 omp 在切模型时按新模型默认值处理；选过档位则随暂存一起在按下按钮时设置。`/model`、`/effort`、自然语言命令在运行中同样暂存，自然语言成功提示改用 `natural.modelStaged` / `modelStagedEffort` / `effortStaged` 文案。
- 交互延迟：`ModelPicker` 打开时 `TspRunner::list_models` 立即返回已有目录（当前任务缓存 / 启动缓存），不挡界面；最多每 30 秒在后台现读一次 `omp models --json`（`MODEL_CATALOG_REFRESH_TTL`），新目录再经 `apply_model_catalog` 推给任务，不再每次打开模型选择器都同步等子进程。点「立即应用」时 `Composer` 用 `optimisticModel` 先显示目标模型和档位，omp 的 `setTaskModel` / `setTaskThinkingLevel` 在后台按顺序完成，状态追上（或 1.5 秒兜底）后撤销，失败回退并 toast；点胶囊档位条仍在 `ModelChip` 里做 `pendingLevel` 乐观显示。

- 已经暂存思考档位并点「立即应用」后：omp 在流式生成期间会忽略 TSP `thinking.cycle` action（旧实现等 5 秒超时、弹「操作没有完成」并回退）。现在 `TspRunner::set_thinking_level` 在 `working` 时立即把目标写入 `pending_thinking_level` 并持久化任务记录，`TaskState.thinkingLevel` 先覆盖成目标值（界面立刻保持新档位，不报错、不回弹）；后台 `pending-thinking` 只在 omp 可交互时补切——工具执行阶段（`running_work=true`）或本轮结束 `idle`，每次 action 等 700ms 超时、失败每 600ms 节流重试，`handle_change` 触发调度；omp 的实际 effort 追上目标后自动清掉暂存。运行中发送带思考档位目标（插话 / 待发送消息）时，`apply_prompt_target_locked` 也改为记暂存，不在 `ui_lock` 里干等 TSP 超时；换模型会清掉旧模型的暂存档位。另外 `auto` / `off` 都是全灭刻度，单独补了 `Auto` / `Off` 文字标签（`chip-thinking-label`），避免从 `Auto` 切到 `Off` 时视觉上像“没变化”。

### 运行中的工作流：发送确认与等待队列

- `TaskState.workflows` 里有 `running` / `pending` 的 workflow 时，在输入框发送普通消息会先弹 `WorkflowSendDialog`：默认焦点在“是”（立即发送，和原来的发送路径一样）；点“否”把消息交给主进程的等待队列，等工作流和前面的工作都结束后自动发送；Esc / 点遮罩是取消并保留草稿。studio 接管的斜杠命令和自然语言命令不弹这个确认。
- 等待队列（`Composer` 上方的 `DeferredQueue.tsx`，复用 omp 排队区的 `tsp-queue` 卡片样式）不显示“等待工作流”之类的工作流专属标签，对用户就是普通待发送消息：序号 `#N`、紧凑的模型 + 思考档位胶囊、单行正文和“立即 / 编辑 / 移除”；至少两条时可拖拽重排（pointer 事件，和 omp 排队区一致），默认最多显示三条。IPC：`deferPrompt` / `editDeferredPrompt` / `removeDeferredPrompt` / `reorderDeferredPrompts` / `sendDeferredPromptNow`，状态在 `TspRunner.deferred_prompts`，随 `TaskState.deferredPrompts` 发布；关任务（`TspRunner::close`）时清空，和 omp 自己的内存队列一致。“编辑”返回 `RestoredDraft`（保留图片附件和模型 / 思考快照，取回时顺带恢复输入框选择），“立即”跳过等待直接发送。
- 按下发送键时的模型与思考档位作为快照随 `deferPrompt` 的 `model` / `thinkingLevel` 保存（`DeferredPromptView.model` / `thinkingLevel`）；队列里模型名限宽省略、悬停显示完整 `provider/modelId` 与档位。自动发送或“立即发送”时，主进程在同一个 `ui_lock` 内先切到该快照的模型 / 思考档位，再发送消息（发送失败会把条目放回队列）；每条排队消息各自使用自己的快照，不再共用发送那一刻会话里的选择。
- 2026-12-31 统一待发送队列：运行中的 followUp（Ctrl+Enter，且没有工作流确认“是”路径）由主进程 `send_prompt_with_target` 直接放进同一个 Studio 队列；`PromptInput` 与 `DeferPromptInput` 都带按下发送键时的 `model` / `thinkingLevel` 快照。两条队列的每一行都由同一个 `QueueTarget.tsx` 画模型 / 思考胶囊（模型名限宽省略，悬停完整 `name · provider/modelId` 与思考档位），行结构统一为「`#N` + 时钟 / 类型 Badge（稍后 / 插话）+ 模型胶囊 + 单行正文 + 立即 / 编辑 / 移除」，默认最多三条、可拖拽重排。插话（steer）发送时主进程也在 `ui_lock` 内按快照切模型 / 思考档位再发；omp 排队区的行用任务当前模型 / 思考档位画同一个胶囊。按 Stop 时如果 Studio 队列非空会置 `paused_deferred`，停止后不自动发送，等用户点立即 / 编辑 / 移除或再排队。
- 自动发送条件在 `TspRunner.deferred_prompts_ready`：任务 `idle`、没有对话 / 问题 / 审批、进程活着、没有 `running` / `pending` 的 workflow，且没有在跑的工具 / 子代理 / 旁路提问（`restartable()` 的口径）。工作流刚结束先等 `DEFERRED_PROMPT_SETTLE_MS`（700ms），避免抢在 workflow-result 触发的续轮前面；发出一条后记录 `deferred_pending_turn`，等下一轮开始或 `lastTurn.endedAt` 变化（或 `DEFERRED_TURN_WAIT_MS` 超时）再处理下一条，保证队列按顺序逐条发送。

运行中有队列、studio 和 omp 的输入框都是空的时候，Enter 经 `submitQueuedMessages` 向 omp 主输入框发 `action submit`，等同终端版空输入框再按一次 Enter：omp 中断当前轮，把队列交给下一次请求。空 `send` 会被 omp 忽略，所以用 `submit`；队列文字始终由 omp 持有，studio 不取回、不重发。主进程按任务合并连按，提交期间的 `sendPrompt` 等它结束；队列显示撤掉算确认，超时只报错、不重试。提问、审批、全屏面板、聚焦子代理、omp 输入框有字或图片时不提交（`shared/tsp/queue-submit.ts`）。omp 文档没写这个行为，依据是 omp 源码和实测：**18.22.0**（2026-11-16）+ 本地持有 SSE 的假模型，原请求被断开，排队消息在下一次主请求里只出现一次（`test/e2e/queue-submit.e2e.ts`）。

## 4. 输入历史

studio 自己持久化（`userData/input-history.json`，按项目，只存文字，条数和单条长度上限见 `shared/input-history.ts`；`main/tasks/input-history-store.ts`，IPC `getInputHistory` / `recordInputHistory`）。↑ 翻看和 Ctrl+R 浮层（`HistorySearch.tsx`）共用 `mergeEntries(会话里的用户消息, 项目历史)`。Ctrl+R 在 studio 输入框里归 studio（React 的 keydown 先 `preventDefault`，`use-forward-omp-keys` 看 `defaultPrevented` 不转发）；焦点在过程区时仍转发给 omp，omp 自己的 `History` 选择器照常。

## 5. omp 输入框回填（通用规则）

studio 的 `send` 从不往 omp 的输入框填字（录制 `queue-command` 里输入框始终为空），所以那里出现的任何文字都是 omp 自己放的：Ctrl+R 选中的历史（`history-select`：选择器关闭时整张 `omp.editor` 卡重新 `add`，带着文字）、Esc 中断时退回的排队消息（`queue-follow-up-esc`，`/queue` 条目也一样）、⌥↑ 取回、回溯预填、`/annotate`、`/plan`。`TspRunner.#syncEditorText` 看到非空文字就 `#takeEditorText`（读出来、发 `edit` 清空、等确认）并发 `composerPrefill` 事件，渲染进程 `appendToDraft`。Esc 取回排队消息和 `#exclusive` 里的界面操作（回溯）自己读自己清，期间 `#editorClaims > 0`，通用规则让开，结束后再检查一次。
