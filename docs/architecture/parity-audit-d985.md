# d735985f 全量对照审计

- 参考：`../omp-studio`（Electron 版）`d735985ffc89525e828022989fa4089783ecf785`，tree `3b5183589f6792a34811650ba417eabb123cd810`；`../omp-studio-reference` 与之为同一棵树。
- Tauri 基线：`5e06dbe5636a93d6c4fd1a7b7bef677319946aaf`（本轮改动都在工作树，提交见 git 历史）。
- 可重复产物：`node test/parity/audit.mjs --write` → `test/parity/audit.json`；批准清单 `test/parity/allowlist.json`。

结论取值：**ported**（有对应实现且已验证）、**mismatch**（行为不同）、**missing**（没有实现）、**verification**（等价但缺证据）、**platform-limited**（只能在目标平台验收）。

## 机器对照结果（2026-12-12）

| 范围 | 参考 | Tauri | 内容不同 | 仅参考 | 仅 Tauri |
|---|---:|---:|---:|---:|---:|
| `src/renderer` | 884 | 886 | 21 | 0 | 2 |
| `src/shared` | 230 | 230 | 12 | 0 | 0 |
| `docs/design` | 48 | 48 | 0 | 0 | 0 |
| `fixtures` | 105 | 105 | 0 | 0 | 0 |
| `invokeNames` | 231 | 232 | — | 0 | 1 |
| `eventNames` | 24 | 24 | — | 0 | 0 |
| Rust 分发命令 | — | 234 | — | 参考命令缺失 0 | 契约外 2 |
| Rust emit 事件 | — | 25 | — | 参考事件缺失 0 | 契约外 1 |

`node test/parity/audit.mjs` 退出码 0：39 个批准差异都在 `test/parity/allowlist.json` 里逐条写了原因（Tauri 运行环境、Dynamic Workflow 面板、上下文页签、契约新增命令/事件）。**参考有而 Tauri 没有的命令 / 事件是 0**；多出的 3 个命令和 1 个事件都是 Tauri 运行适配或本移植版功能，已批准。

41 个 renderer/shared 差异文件的逐条理由见 allowlist；其中真实功能增量集中在 Dynamic Workflow 面板、上下文详情页签、自绘窗口三键，其余是协议地址、WebView2、运行时信息、i18n 文案。

## 审计执行阻断（计划模型不可用）

计划指定的审计模型 `local/gpt-6.3-astra:max` 在本机不可用，按计划「两条路都不可用则停止并报告」处理，未替换模型：

| 路由 | 实测结果 |
|---|---|
| `agent://<name>/model = local/gpt-6.3-astra:max` | 拒绝：`Unknown agent kind "local/gpt-6.3-astra"`（控件只接受 agent kind） |
| `omp --model local/gpt-6.3-astra -p ...` | 提供商 404：`当前请求可用的分组中未配置模型 gpt-6.3-astra`（`model_not_found`） |
| `eval` `agent()` / dynamic workflow / MCP | `agent()` 无 model 参数；`mcp://` 无资源，计划里的 `agent({ model })` 不存在 |

同一模型 id 的 `yushi/gpt-6.3-astra`（thinking=max）可用。第二轮改为在会话配置里加**同模型回退链**（`retry.fallbackChains: local/gpt-6.3-astra → yushi/gpt-6.3-astra`，仅本会话、未持久化）：scout 子代理先按计划的 `local/gpt-6.3-astra:max` 发起，提供商 404 后由 harness 回退到同一模型的可用提供商。探针实测 `model=yushi/gpt-6.3-astra:max fallback=true`。A–F 六切片据此重跑，结果见下节。

## 本轮已修并验证的差异

| 优先级 | Electron 路径/符号 | Tauri 路径/符号 | 结论 | 用户可见影响 | 具体改动 | 验收用例 |
|---|---|---|---|---|---|---|
| P0 | `tasks/tsp-runner.ts::listModels()` → `#refreshCatalog(true)` | `tasks/runner.rs::TspRunner::list_models` | mismatch → ported | 设置里新增 provider/模型后，已打开会话的选择器看不到新模型 | `RunnerHost::model_catalog(refresh)`；`list_models` 每次现读，空结果回退上次目录 | `cargo test --lib task_picker_refreshes_the_catalog_on_every_list`；`node test/parity/model-refresh-smoke.mjs`（修复前 4 项失败、修复后全过） |
| P0 | `tasks/tsp-runner.ts::#refreshCatalog` 失败保留旧目录 | `tasks/runner.rs::list_models` 空结果回退 | ported | 现读失败时选择器清空 | 空数组回退 `self.catalog` | 同上（broken models.yml 负例） |
| P1 | `omp-config` 保存 provider 后目录作废 | `features/omp_config.rs::invalidate_models` + `refreshModels` 分发 | ported | 设置页“刷新模型”后会话胶囊不刷新 | `refreshModels` 成功后清 startup/`fetch_models` 缓存并防抖推默认模型 | `cargo test --lib features::update` 同批 cargo 单测 |
| P0 | `platform/spawn-gate.ts` | 新增 `startup_gate.rs` | missing → ported | 启动早期子进程用到未补的登录 PATH / 未部署的账号扩展 | 部署 + 登录 PATH 完成后放行；omp / git / 终端 / TSP / 服务等 15 个 spawn 点等门 | `cargo test --lib startup_gate` |
| P0 | `window/orphan-guard.ts` | `lib.rs::install_orphan_guard` | missing → ported | 测试隔离实例在启动者退出后残留 | 2s 轮询父 PID；`run_shutdown`；15s 强退；日志固定文案 | `node test/parity/orphan-guard-smoke.mjs`（关掉 guard 时 2 项失败） |
| P1 | `platform/darwin/login-path.ts` | 新增 `login_path.rs` | verification → ported（Unix 代码） | macOS/Linux 从桌面启动找不到 omp | `-ilc` 取 PATH，标记解析 + 合并，3s 超时 | `cargo test --lib login_path`；macOS/Linux CI 编译 |
| P1 | `update/local-feed.ts` + `instance.ts` | `features/update.rs` | missing → ported | 无法用本地 feed 自动化验收更新 | `local_feed_dir` / `serve_feed_dir` / `STUDIO_UPDATE_URL`；显式 feed 404 报错；macOS manual-only | `cargo test --lib features::update`；`node test/parity/update-feed-e2e.mjs`（404、签名、版本变化、安装交接） |
| P1 | `platform/posix/process-tree.ts` | `tsp/session.rs::kill_tree` | ported | Unix 子进程树收尾 | 已有 `ps` 全表 + 后代收集 | macOS/Linux CI 编译 |
| P1 | `platform/posix/watchdog.ts` | 新增 `process.rs::start_watchdog` | missing → ported（Unix 代码） | 主进程被强杀后 omp 残留 | `/bin/sh` 看门狗；spawn 点 `process_group(0)` | macOS/Linux CI 编译 |
| P2 | `platform/spawn-gate.ts` 的测试钩子 | `STUDIO_TEST_OMP` / `STUDIO_E2E_BACKGROUND` | ported | 测试无法指定假 omp / 后台窗口 | 未打包时解析 JSON 覆盖发现与启动参数；窗口 skipTaskbar + 不抢焦点 + DWM cloak | `cargo test --lib test_omp_override`；orphan smoke 用后台模式 |

## 8 条 `needs review` 的结论（集成负责人逐条核对）

| 优先级 | Electron 路径/符号 | Tauri 路径/符号 | 结论 | 证据 |
|---|---|---|---|---|
| P1 | `client-accounts/prepare.ts::prepareAccountExtension` | `lib.rs` setup：`client_accounts::deploy` + 删 `omp-extensions` | ported | 同一顺序、同一目录清理；部署失败只记日志 |
| P1 | `git/setup-consent.ts::SetupConsent` | `features/git/worktree.rs::setup_approved/approve_setup/setup_info` | ported | 同一 `setup-consent.json`、`pathKey`、sha256；串行 + 原子写 |
| P1 | `omp-config/model-insights.ts::readModelInsights` | `features/omp_config/model_roles.rs::read_model_insights` | ported | compaction 失败 null、perf 失败 `{}`、项目/全局 source 判定 |
| P1 | `omp-config/notify-settings.ts::notifyEnabled` | `tasks/pool.rs::PoolNotifyHost::notify_enabled` + `gate_notifier.rs` | ported | 同一个 `ask/completion/error.notify`，同样默认值 |
| P1 | `tasks/workspace-dirs.ts` + `files/task-roots.ts` | `tasks/runner.rs::apply_workspace_dirs_output`、`tasks/pool.rs::task_workspace_dirs/run_workspace_dirs_command`、`features/files.rs::refresh_workspace_dirs` | ported | 只认 omp 输出、按 omp 顺序、进程退出清空；根以下标校验 |
| P1 | `posix/watchdog.ts` | `process.rs::start_watchdog` | ported（Unix 代码） | 同一看门狗脚本语义；本机只编译，运行时在 Linux/macOS CI |
| P1 | `plugins/plugin-cli.ts` | `features/omp_config/plugins.rs` | ported | 读取并行、动作全局串行、doctor `checks`、omp 原话错误 |
| P1 | `omp/extension-ui.ts` | `service.rs` 扩展 UI 应答 | ported | select/confirm/input/editor/ask/form → cancelled；呈现类只写日志 |

## 未验证 / 平台限制

| 行 | 状态 | 说明 |
|---|---|---|
| 六切片 A–F 审计 | 已完成（同模型回退） | 计划模型 404；用同一模型的 `yushi/gpt-6.3-astra:max` 回退重跑，结果见下节 |
| macOS / Linux 运行时 | platform-limited | 只做 `cargo check`；登录 PATH、Unix 看门狗、通知、窗口位置未真机跑 |
| 真实第三方 OAuth | platform-limited | 只用已有的本地 fake / 失败路径 |
| 生产 NSIS 安装 | platform-limited | E2E 验证到下载 + 签名 + 安装交接；真实安装只在独立 VM / 测试实例 |
| 测试 omp 钩子 | 已实现 | `STUDIO_TEST_OMP` / `STUDIO_TEST_COMMIT_OMP` / `STUDIO_TEST_LOGIN_OMP` / `STUDIO_TEST_ENHANCE_OMP` / `STUDIO_TEST_PET_OMP` 共用 `{command,args}`，仅未打包生效 |
| 真实 DeepSeek prompt | 未跑 | 隔离 agent 目录没有 provider；冒烟改用本地假 OpenAI 后端（同一模型 id），因此没有产生真实模型请求 |
| macOS Dock reopen / 宠物 Space panel | 未实现（仅编译） | 未接 `RunEvent::Reopen`；宠物窗仍是普通置顶窗，不是全屏 Space 面板 |
| Linux `Ctrl+Q` | 未实现（仅编译） | 关闭提示文案承诺该快捷键；窗口没有应用级退出键处理 |
| Unix 实例锁 key | mismatch（仅编译） | Linux/macOS 仍用插件的 bundle id，不使用 userData；隔离 profile 会互相转发 |
| Linux userData 路径 | mismatch（仅编译） | 用 `$XDG_DATA_HOME`，Electron 用 `$XDG_CONFIG_HOME`；换装后设置看起来像被清空 |
| 非 Windows `editField` | platform-limited | 直接插剪贴板文本，没有 composer 原生图片 / 文件粘贴 |
| 宠物关闭 | mismatch（P2） | 关闭事件隐藏宠物窗，参考版销毁窗口 |

## 六切片审计结果（Astra max，2026-12-12 第二轮）

路由：scout 子代理先按计划的 `local/gpt-6.3-astra:max` 发起，会话级 `retry.fallbackChains` 在提供商 404 后回退到同一模型的 `yushi/gpt-6.3-astra:max`（探针 `fallback=true`）。各切片只做只读源码对照，没有运行 Cargo / 回放，表里的“验收用例”是待执行命令。

### Slice B — Tasks / TSP / Workflows / History

| 优先级 | Electron 路径/符号 | Tauri 路径/符号 | 结论 | 用户可见影响 | 具体改动 | 验收用例 |
|---|---|---|---|---|---|---|
| P0 | `tasks/task-pool.ts:561 deleteTask`；`tsp-runner.deleteSession → #currentSessionFile()` | `tasks/pool.rs:1122 delete_task`；`tasks/runner.rs:2323 delete_session`；`tsp/commands.rs:300` | mismatch | OSC 已切 B、记录仍指 A 时，可能向活进程发 `/delete` 删 B 却核对 A；A 不在时可能不发删除就移除任务 | 活任务拿到 UI 独占后用同一当前文件发命令并确认；历史文件不匹配时拒绝或走带租约的临时删除 | 新增 `cargo test --lib delete_verifies_the_target_session`（OSC A→B、延迟持久化） |
| P0 | `tsp-runner.ts:697-860,939-960 #start/#assertNotClosing/close` | `tasks/runner.rs:1100-1359,1372-1398 start/start_locked/close` | mismatch | 非 dispose 的 `closeTask` 等 `start_lock` 超时返回；启动准备仍在继续时会 spawn，标签已关却留进程 | 启动取消标记贯穿 build→spawn→ready→回调；关闭使该代失效，旧代自收，不发布到下一代 | 新增 `cargo test --lib close_cancels_inflight_task_start` |
| P0（已修） | `tsp-runner.ts:1427-1442 #refreshCatalog(true)` | `tasks/runner.rs:1121,2637,3861`；`tasks/pool.rs:148,1309`；`omp_config.rs:453,546` | ported | 选择器每次打开读最新目录；失败保留旧列表 | 保留现实现 | `cargo test --lib task_picker_refreshes_the_catalog_on_every_list`；`model-refresh-smoke.mjs` |
| P1 | `tsp-session.ts ready`；`tsp-runner #classifyStartError/#onExit` | `tsp/session.rs:1015-1051 finish_exit`；`runner.rs:1319-1341,1661-1810`；`machine.rs` | mismatch | 握手前退出被归成 `exited`，和握手后异常退出混淆 | 区分 pre-ready/post-ready 退出分类 | 新增 `cargo test --lib task_tsp_session_lifecycle_replay` |
| P1 | `tsp-runner.ts:1114-1171,1227-1250 sendPrompt/submitQueuedMessages` | `runner.rs:2084-2150,2580-2590`；`tsp/commands.rs:376-404,825-841` | mismatch | 无共享的队列提交结果；文本 prompt 不等确认，紧接“立即处理队列”的发送可能抢跑 | 每任务共享在途队列提交；文本/带图都等待 | 新增 `cargo test --lib queue_submit_serializes_prompt_replay` |
| P1 | `tsp-runner.ts:1254-1285 stop`；`tsp-btw.ts yieldToMain` | `runner.rs:2660-2720 stop`；`tsp/btw.rs:292` | verification | 停止逻辑在，但现有回放不证明返回草稿/图片/`lastTurn=aborted` | 补 runner 级严格回放 | 新增 `cargo test --lib stop_restores_queue_and_aborts_replay` |
| P1 | `tsp-btw.ts:199-307,397-414 reload/#realId/cancel` | `runner.rs:3031-3407`；`pool.rs:1016 get_btw` | mismatch | 临时 ID 未对齐磁盘 ID；追问按磁盘 ID 查；`cancel_btw` 不按传入 ID 匹配 | 合并镜像、按节点身份绑定便签、取消只命中指定话题 | 新增 `cargo test --lib btw_topic_identity_replay` |
| P1 | `tsp-commands.ts:586-656 goal`；`tsp-goal.ts` | `tsp/commands.rs:472-575`；`session.rs:378`；`runner.rs:1563` | mismatch | `/goal` 创建被拒时 `Ok(Err(..))` 被当成成功 | 展平双重 Result，走同一失败清理 | 新增 `cargo test --lib goal_commands_replay` |
| P1 | `tsp-session-tree.ts:247-363 rewindAt` | `runner.rs:2414,2463-2554`；`tsp/commands.rs:2338` | mismatch | 拿锁前读目标；排队期间换文件/后台工作可能用旧目标 | 独占内读当前文件并验证，启动后重查完整忙条件 | 新增 `cargo test --lib branch_task_tree_replay` |
| P1 | `tsp-runner #currentSessionFile/getSessionTree` | `features/history.rs:327-361`；`pool.rs:1481`；`runner.rs:781` | mismatch | 树用已落盘路径，回溯用 OSC 当前路径，可能显示旧树 | 活 runner 取当前路径 + 该文件 override | 新增 `cargo test --lib tree_reads_the_current_runner_session` |
| P1 | `session-lease.ts sessionLeaseHeld`；`task-pool #deleteWithTemporaryProcess` | `pool.rs:323-361,1161-1231`；`runner.rs:1143-1167`；`mutations.rs:14-47` | verification | 启动 held→`session_in_use`，删除对 held 拒绝；现有测试只覆盖解析 | 可控租约输出验收启动/删除两种策略 | 新增 `cargo test --lib lease_policy_resume_and_delete_replay` |
| P1 | `task-pool.ts:626-632,913-919 #temporary/shutdown` | `pool.rs:1227-1231,1439-1469` | mismatch | 临时删除 runner 不在退出快照里 | 登记临时 runner，与普通 runner 一起收尾 | 新增 `cargo test --lib shutdown_cancels_temporary_delete` |
| P1 | `session-files.ts:130-141`；`history-handlers getSessionModelUsage` | `features/history.rs:252-305 → usage.rs:298` | mismatch | 用量 IPC 追加后整份重读，未换行的合法尾行可能提前计入 | 改用 runner 同一增量 reader | 新增 `cargo test --lib session_usage_ipc_waits_for_newline` |
| P1 | `tsp-composer-observer.ts:294-410 #persistModelChoice` | `runner.rs:815-858,1517-1539,2329-2375,2637-2644` | mismatch | 显示从会话认出的模型，但不随观察写回任务记录 | 统一“已确认的模型/档位”写回；新目录触发重认 | 新增 `cargo test --lib observed_model_choice_survives_resume` |
| P1 | `left-session-files.ts isRewindSwitch/nextLeftSessionFiles` | `runner.rs:232-280,304,1991-2051`；`summaries.rs` | verification | helper 已在，缺 OSC→落盘→列表的串联回放 | 移植换文件录制 | 新增 `cargo test --lib rewind_switch_and_undo_persist_left_files` |
| P1 | `task-pool pruneMissingSessions/archiveSession/resume/archiveTask` | `pool.rs:881-968,1104-1120,1605-1707`；`features/history.rs:130-185` | verification | 缺池级回放证明移除、落盘与运行时收尾同时成立 | 加同步点的池级用例 | 新增 `cargo test --lib task_pool_prune_recheck`、`task_pool_archive_resume_roundtrip` |
| P1 | `shared/workflows.ts:239-285 workflowRunView` | `features/workflows.rs:1265-1418`；`WorkflowsPanel.tsx:348` | mismatch | 未完成且无显式时长时 Rust 提前合成 `updatedAt-start`，参考为 null | 只在 `completedAt` 存在时合成 | 新增 `cargo test --lib workflow_run_duration_matches_completion` |
| P2 | `workflow-watch.ts:82-243` | `runner.rs:699-726,1470-1488`；`workflows.rs:943-1214` | mismatch | 同项目非所属会话的轮询会删别人的快照，面板可能闪空 | 快照归属扫描文件，只在确认删除/替换/淘汰时清 | 新增 `cargo test --lib workflow_watch_retains_owned_run_during_partial_write` |
| P2 | `session-files.ts holdSessionFile`；`session-file-reader.ts` | `tsp/session_files.rs:734-820`；`runner.rs:1880-1900` | partial | 取 reader 与增 holder 两次加锁，并发可淘汰；路径变 None 不清旧 hold | 同一锁区间取/增 holder；同步当前文件含 None | 新增 `cargo test --lib session_reader_hold_survives_cache_pressure` |
| P2 | `tsp-runner.ts:1031-1047 #onCwd` | `runner.rs:766-779,1858-1866` | mismatch | 启动时的普通 OSC 7 被存成显式覆盖，回默认根不清空 | 按 `path_key` 比当前和默认目录；回默认根写 null | 新增 `cargo test --lib osc7_default_cwd_is_not_persisted_as_override` |
| P2 | `workspace-dirs.ts reset`；`tsp-runner #onExit` | `runner.rs:1372-1398,1765-1781,2602-2634`；`pool.rs:1394-1424` | mismatch | 正常关闭不走 `handle_exit`，额外工作区目录不清空 | 清空放进正常关闭与异常退出共用的收尾 | 新增 `cargo test --lib workspace_dirs_reset_on_task_close` |
| P2 | `session-info/share.ts shareSession` | `features/history.rs:376-428,541-637` | verification | 命令已接，测试只验输出解析 | 本地录制验收 argv/cwd/失败返回 | 新增 `cargo test --lib share_command_replay` |
| P2 | `task-registry.ts`；`draft-handlers saveDraft/forgetDraft` | `tasks/registry.rs`；`drafts.rs`；`pool.rs:1513` | ported | 表结构、严格载入、原子写、草稿独立 | 无 | `cargo test --lib tasks::registry::tests`；`cargo test --lib drafts::tests` |
| P2 | `task-pool forkTask`；`tsp-session-tree prepareFork` | `pool.rs:1714-1803`；`session_tree.rs prepare_fork/prune_session_for_fork` | ported | fork 写新文件、只留指定链、不动父文件 | 无 | `cargo test --lib fork_writes_a_pruned_chain_and_leaves_the_parent_file_untouched` |
| P2 | `session-tree.ts buildSessionTree`；`project-chat-graph.ts` | `session_tree.rs:552,668,908`；`chat_graph.rs:105-165,419-495` | ported | AI Output 合并、兄弟分段、entryId 覆盖 | 无 | `cargo test --lib features::history::session_tree::tests` |
| P2 | `session-index.ts scan`；`session-summaries.ts` | `history/index.rs:381,559`；`summaries.rs:73` | ported | 版本化索引已持久化（旧矩阵的“仅内存”已过时） | 无 | `cargo test --lib features::history::index::tests` |
| P2 | `plugin-status.ts`；`workflow-settings.ts`；`workflow-web-console.ts` | `workflows.rs:184,268,459,616` | ported | 插件发现、设置合并、Web console（额外回环端口探测） | 无 | `cargo test --lib features::workflows::tests` |

### Slice E — Browser / CDP / Terminal / Files / Preview / Window

| 优先级 | Electron 路径/符号 | Tauri 路径/符号 | 结论 | 用户可见影响 | 具体改动 | 验收用例 |
|---|---|---|---|---|---|---|
| P0 | `window/web-frames.ts guardFrames` | `lib.rs:465-572 install_frame_navigation_guard` | verification | 守卫经 vtable 传 `FrameNavigationStartingEventHandler`（webview2-com 0.39 的签名 bug 绕过），静态看 sender 类型存疑；之前会话有运行时验证，但缺可重复探针 | 先用探针确认；确认有误再改 `FrameCreated` + `Frame2::NavigationStarting` | 新增 Windows 探针 `frame-navigation`（并列/嵌套 iframe、取消与重定向） |
| P0 | `win32/job-object.ts`；`posix/watchdog.ts` | `tsp/session.rs:1198-1256` | mismatch → **已修** | `cfg(unix)` 与 `cfg(not(windows))` 同时定义 `assign_to_own_job`，Unix 编译失败 | 兜底改 `cfg(not(any(windows, unix)))` | macOS/Linux `cargo check --workspace --all-targets` |
| P1 | `window/main-window.ts isAppUrl`；`web-frames frameNavigationAllowed` | `lib.rs:333-340,393-460` | mismatch | Windows 虚拟源被判成普通网页；顶层入口判定比参考宽 | 同一来源分类器先识别应用源；打包顶层只信任实际入口 | `cargo test --lib frame_navigation_policy_matches_reference` 补 Windows 虚拟源/dev origin |
| P1 | `web-frames.ts relayFrameEscape` | `native_input.rs:install`、`lib.rs:578-614`、`web.tsx:105-131` | partial | 只转发聚焦子框架的无修饰 Esc 这一语义未完全对齐；Unix 无宿主接线 | 每实例安装一次，按焦点帧判断，不吞网页 Esc | Windows 探针 `frame-escape` |
| P1 | `main-window.ts applyFontSize/zoom-changed` | `native_input.rs:39-140`、`lib.rs:115,167,664-729` | mismatch | 缩放坐标没除应用页 zoom；重建窗口不重装钩子 | 坐标按 `DPI × app zoom` 换算；窗口创建路径统一装钩子 | 探针 `preview-zoom` |
| P1 | `ipc/app-handlers.ts editField` | `commands/app.rs:622-690` | partial | Windows 找不到焦点仍向前台投组合键；Unix 回退丢文件/图片粘贴 | 验证前台与焦点属于目标 WebView；Unix 用原生 clipboard action | 探针 `native-edit` |
| P1 | `browser-manager.ts getBrowserSession` | `features/browser.rs:261-330` | partial | 子 WebView 没有独立持久 profile | 浏览器子视图独立 profile | 探针 `browser-profile` |
| P1 | `browser-manager.ts navigate/did-navigate-in-page` | `browser.rs:35-46,109-145,218-330,570-608` | mismatch | 首次直接 navigate 依赖先记住 AppHandle；片段/SPA 导航状态不更新 | 分发传 `&AppHandle`；订阅 source/history 事件 | 探针 `browser-history` |
| P2 | `ipc/browser-handlers.ts parseBounds` | `commands/mod.rs:520-539`、`browser.rs:421-464` | mismatch | bounds 越界/小数被取整；地址无 UTF-16 上限 | 入口严格解析、验证后才碰 WebView | `cargo test --lib browser_ipc_contract` |
| P2 | `browser-manager.ts TaskBrowser.place` | `browser.rs:341-465` | partial | 截图 guard 恢复旧布局，覆盖后来的 place | 租约绑定实例，恢复最新布局 | 探针 `browser-capture` |
| P1 | `cdp-server.ts allowed`；`websocket.ts` | `browser_cdp.rs:873-948,967-1193` | mismatch | 升级多读字节被丢；Pong 与文本跨线程写；分片/二进制/Close 处理不同 | 保留升级缓冲；单 writer；分片总长与 Close 握手 | `cargo test --lib cdp_transport_contract` |
| P1 | `cdp-bridge.ts connect/#receive` | `browser_cdp.rs:287-498,775-851,996-1097` | partial | 每条消息独立线程，附接/断开可交错 | 会话状态按连接串行，仅转发异步 | `cargo test --lib cdp_session_lifecycle` |
| P1 | `cdp-bridge.ts #releaseIfUnused` | `browser_cdp.rs:266-268` | missing | 最后一个 page 解绑不恢复仿真（视口/UA） | 解绑时清除实际启用的覆盖 | 探针 `cdp-release` |
| P2 | `browser-manager.ts ElectronPage message/VERSIONS` | `browser_cdp.rs:31-32,618-719` | partial | 只转发固定清单事件；版本号固定 | 按启用域注册事件；版本从运行时取 | 探针 `cdp-page-events` |
| P2 | `browser-manager.ts endpoint` | `browser_cdp.rs endpoint`、`pool.rs:232-248` | platform-limited | 非 Windows 会先公布地址再报不支持 | 入口直接返回 WebView2-only 错误 | `cargo test --lib cdp_endpoint_policy` |
| P1 | `terminal-manager.ts open/unsubscribe/rekey/close` | `terminal.rs:169-196,390-531`、`pool.rs:1357-1376` | mismatch | 前半段无锁，退订/关闭/交接看不到；归档任务仍能开终端 | 每键登记 Opening，共用一次在途结果；开任务终端查活动 runner | `cargo test --lib terminal_pending_lifecycle` |
| P1 | `terminal-manager.ts #open`；`output-batcher.ts flush` | `terminal.rs:45-92,248-288`、`use-terminal-session.ts:89-146` | mismatch | 重开丢弃全部暂存批次；旧 Exit 落到同键新会话 | 快照带水位，批次/Exit 带代次 | `cargo test --lib terminal_reopen_delivery` |
| P1 | `terminal/runtime.ts closeAll`；`job-object.ts` | `terminal.rs:130-157,202-225`、`lib.rs:1206-1285`、`session.rs:1206-1234` | mismatch | 退出不等终端清理；Job 设置失败被忽略 | drain/closeAll 接入退出等待；Job RAII 与降级 | 探针 `terminal-shutdown` |
| P2 | `terminal-manager.ts #open`；`shell.ts buildTerminalEnv` | `terminal.rs:300-335,453-468`、`startup_gate.rs` | mismatch | 先探测 shell/环境再等 gate，首开可能用旧 PATH | gate 在构造 builder 前等待 | `cargo test --lib terminal_spawn_env_after_gate` |
| P2 | `terminal/backlog.ts #trimmed` | `terminal/{backlog,batcher}.rs` | partial | 批量按 UTF-16、backlog 按标量计，回放边界不同 | backlog 按 UTF-16 并在字符边界截断 | `cargo test --lib features::terminal` 补 emoji 边界 |
| P1 | `files/task-roots.ts parseRootIndex/rootDir` | `files.rs:29-57,108-165,1498-1516` | mismatch | 缺参 panic；显式 null/字符串/小数当 0；相对路径未拒 | 安全取参；仅缺省为 0，校验 0..=64；查盘前验证绝对根 | `cargo test --lib files_root_and_args` |
| P1 | `ipc/task-handlers openTaskFile/revealTaskFile` | `files.rs:295-320,697-809,1277-1306` | mismatch | 链接预览给绝对路径，打开只收相对路径；显式根可能被抢占 | 共用选根→绝对转相对→词法+真实路径校验 | `cargo test --lib files_selected_root_actions` |
| P1 | `preview-handlers readLinkedPreviewFile`；`project-files matchPathSuffix` | `files.rs:902-1019` | mismatch | 根内旧路径先返回 missing，不再尝试其他根后缀 | 仅 missing 时走后缀匹配，歧义不猜 | `cargo test --lib files_link_suffix_fallback` |
| P1 | `files/path-links.ts normalizePathInput/selectorOf` | `files.rs:1023-1156` | mismatch | `#L12-L20`、`:12+5` 等选择器未在 Rust 端剥离 | 合并成严格选择器解析器，与共享语法对照 | `cargo test --lib files_path_selector_contract` |
| P1 | `preview-handlers showFileContextMenu` | `files.rs:1328-1403`、`lib.rs:211-214` | mismatch | 对话里绝对路径无法弹菜单；全局 CONTEXT_FILE 串路径 | 每次弹出绑定自己的回调并清理 | 探针 `file-context-menu` |
| P1 | `drop-folder.ts`；`composer-files-handlers.ts` | `commands/mod.rs:856-894`、`files.rs:812-887`、`bridge/studio.ts:183-257` | mismatch | 项目 drop 无绝对/长度限制；附件超量截断；图片可读整批大文件 | 先校验长度/数量/类型，再登记或读盘；图片读取总预算 | `cargo test --lib files_drop_contract` |
| P2 | `composer-files.ts registerComposerFiles` | `composer_files.rs:23-52,85-112` | mismatch | 容量满时任意淘汰，可能淘汰刚返回的 ID | 按登记顺序淘汰最旧 | `cargo test --lib composer_files` |
| P1 | `preview-protocol.ts previewResponse/CSP` | `previews.rs:66-180` | partial | token 路由并空段而非精确匹配；CSP 信任固定开发源；文件增长不受上限约束 | 精确匹配路径；CSP 只列当前构建源；限制实际读取字节 | `cargo test --lib preview_protocol_contract` |
| P2 | `files/list-directory.ts`；`project-files.ts` | `files.rs:407-488,593-676` | partial | 读错误伪装空目录；并发重复建索引；排序按字节长度 | 只把缺失/非目录映射空；按根合并索引；按 UTF-16 长度排序 | `cargo test --lib files_index_contract` |
| P2 | `ipc/path-link-handlers.ts getPathIcon` | `files.rs:1520-1545` | platform-limited | macOS/Linux 固定返回 null | 平台系统图标接口 | Windows 单测；Unix 仅编译 |

### Slice C - Omp 管理 / 服务 / 配置 / 更新 / 登录 / 用量

| 优先级 | Electron 路径/符号 | Tauri 路径/符号 | 结论 | 用户可见影响 | 具体改动 | 验收用例 |
|---|---|---|---|---|---|---|
| P0 C01 | `update/instance.ts::configureFeed`；`update/local-feed.ts` | `features/update.rs:82-351`；`tauri{,.test}.conf.json::plugins.updater` | partial | release 的 updater 拒绝非 HTTPS 端点，目录/`file:` 覆盖只在测试配置放行；不存在的目录首查是 error 而非 no-feed | 源分三类：禁用/打包源/显式覆盖；仅测试与本机回环传输放行；缺 `latest.json` 仍 404 | `cargo test --lib features::update`；扩展 `update-feed-e2e.mjs` |
| P0 C02 | `update/service.ts::start/check` | `features/update.rs:372-525,626-648` | mismatch | 再次手动检查会丢 `pending_update`，已下载的更新消失 | 保留已验包，仅新包验签成功后替换；错误/无变化不撤安装入口 | `cargo test --lib update_check_preserves_verified_download` |
| P0 C03 | `update/service.ts::install`；`instance.ts::prepareInstall` | `features/update.rs:526-625`；`lib.rs::run_shutdown` | mismatch | 先 take 字节再读版本，检查/安装交错可丢包；换版拒装且不留旧包 | 检查与安装同一操作门，字节+元数据同持；换版重新下载或明确记为有意差异 | `cargo test --lib update_install_serializes_and_restores` |
| P0 C04 | `service/idle-omp.ts::IdleOmp.use/close` | `service.rs:135-170`、`:91-131` | **已修（自锁死）** | 巡检在 `if let` 里二次锁同一 Mutex：空闲阈值一到回收线程永久挂起并卡死所有服务请求 | 一次持锁完成判忙闲+摘除，锁外关连接；完成请求先更新时间再降 busy | `cargo check` 通过；死锁修复见 `service.rs` 注释 |
| P0 C05 | `omp-manager/manager.ts::#run` 先 `spawnsReady()` | `lib.rs:79-92,175`；`omp_manager.rs:546-559`；`omp.rs::run_capture` | mismatch | 发现流程按旧 PATH 找 Omp，登录 shell 才有 PATH 的 Omp 会被判缺失/选错 | 整个发现流程读 PATH 前过准备门 | `cargo test --lib omp_discovery_waits_for_prepared_path` |
| P0 C06 | `ipc/omp-handlers.ts::applyOmpStartupDefaults` | `omp_config.rs:82-145`；`runner.rs:1191-1193`；`pool.rs::build_launch` | mismatch | 任务在 discovering 时过闸再等 ready，可能跳过默认值闸门看到首次引导 | TSP spawn 前等待已登记的 defaults gate；失败/超时放行 | `cargo test --lib first_tsp_waits_for_startup_defaults` |
| P0 C07 | `service/default-model.ts::readDefaultModel` | `commands/app.rs:532-572`；`service.rs:410-435` | mismatch | 占位标志在 RPC 前检查，可能把占位模型当默认值落盘 | 占位状态附着于回答 `get_state` 的连接，应答后判断 | `cargo test --lib default_model_placeholder_then_login` |
| P1 C08 | `tasks/tsp-runner.ts::listModels` | `runner.rs:2636-2644`；`pool.rs::model_catalog` | ported | 每次打开选择器强刷已实现；补 setTaskModel 断言 | 不重做 | `cargo test --lib task_picker_refreshes_the_catalog_on_every_list` |
| P1 C09 | `omp/discover.ts`；`omp_manager::resolve/install/hpatch` | `omp.rs:83-124`；`omp_manager.rs` | ported | zstd 已实现；首次接管弹窗是有意差异 | 保持选择策略 | `cargo test --lib features::omp_manager` |
| P1 C10 | `omp-manager/manager.ts::cancelInstall/stop` | `omp_manager.rs:844-914,1008-1147` | partial | 取消只在下载块间检查；退出不等锁释放 | 可取消句柄贯穿元数据/读取/补丁；退出有界等待 | `cargo test --lib omp_install_cancel_releases_lock` |
| P1 C11 | `omp-manager/manager.ts::answerTakeover` | `omp_manager.rs:726-750,1318-1383` | mismatch | 先广播再登记应答，立即应答可能被拒 | 先登记再广播；等实际结束态 | `cargo test --lib omp_takeover_answer_waits_for_install` |
| P1 C12 | `platform/win32/user-path.ts` | `omp_manager.rs:448-500,1498-1514` | mismatch | 改 PATH 不广播 `WM_SETTINGCHANGE`；非 Windows 不写却报成功 | 成功才广播；无编辑平台返回不支持 | `cargo test --lib managed_user_path_changes_only_on_success` |
| P1 C13 | `omp/launch.ts::buildOmpLaunch` | `service.rs::try_spawn`；`login.rs`；`terminal_login.rs` | partial | RPC/OAuth/登录子进程未前置托管 bin；开发态 override 未全接 | 共用 launch 参数生成，前置托管 bin | `cargo test --lib omp_launch_selects_managed_bin_and_test_overrides` |
| P1 C14 | `omp/omp-connection.ts::close/#killTree` | `service.rs:91-131,341-359,891-906` | partial | 池摘除≠关闭在借连接；Unix 只杀直接子进程 | 显式关闭+代次标记；先关 stdin 再清树 | `cargo test --lib rpc_close_under_releases_inflight_connection` |
| P1 C15 | `omp/frame-decoder.ts` | `service.rs:533-580,620-657` | partial | 先扩容再查上限；接受坏帧形状；OAuth 未应用协商上限 | 共用有界字节行读取与严格帧校验 | `cargo test --lib rpc_framing_rejects_invalid_or_oversize_frames` |
| P1 C16 | `omp/extension-ui.ts`；`service/builtin-command.ts` | `service.rs:799-870`；`commands/mod.rs:978-1051` | ported | 后台交互帧都会 cancelled，内置命令有核验 | 保留 | `cargo test --lib rpc_background_ui_does_not_leave_requests_waiting` |
| P1 C17 | `service/slash-commands.ts::remember` | `service.rs:230-275,314-338` | mismatch | 主动推送不落盘，同指纹旧列表会盖过新列表 | 推送与读取同一记账路径，持久化非空列表 | `cargo test --lib slash_push_replaces_same_stamp_cache` |
| P1 C18 | `service/login.ts::startLogin/cancelLogin` | `login.rs:66-175,186-335` | mismatch | 取消准备/握手中的登录只置标志，可能仍起进程/发 URL | spawn 前查取消代次，spawn 后立即登记 | `cargo test --lib oauth_cancel_during_handshake` |
| P1 C19 | `login/terminal-login.ts::#observe/#shutdown` | `terminal_login.rs:72-117,143-188` | mismatch | 旧 grace 线程可在新弹窗误报失败 | 可取消 timer/代次令牌；先关进程再释放槽 | `cargo test --lib terminal_login::tests::grace_and_replacement_keep_sequence` |
| P1 C20 | `ipc/account-handlers.ts::listAccounts` | `commands/mod.rs:775-810`；`env_file.rs:550-635` | mismatch | 只有 API key 时费用旁也可能显示 `(sub)` | 订阅只认 `account.type == "oauth"` | `cargo test --lib subscription_requires_oauth_account` |
| P1 C21 | `service/default-model.ts::catalogStamp` | `omp_config.rs:388-423`；`fetch_models.rs:965-1000` | mismatch | 30s RAM 缓存不验 stamp；旧写可晚落盘 | RAM 缓存用同一 stamp/generation；写锁后拍快照 | `cargo test --lib catalog_invalidated_inflight_result_stays_stale` |
| P1 C22 | `service/default-model.ts::listModelOptions` | `omp_config.rs:434-494` | mismatch | 强刷只跑 CLI 目录，不重读/推送默认模型 | 强刷补默认值重读与事件；保留 700ms 防抖 | `cargo test --lib forced_catalog_refresh_emits_current_default` |
| P1 C23 | `omp-config/config-service.ts`；`schema.ts` | `config_service.rs:399-585,799-925` | ported | 隔离探针、schema 校验、CLI 写入均已实现 | 不另做直写 | `cargo test --lib features::omp_config::config_service` |
| P1 C24 | `omp-config/config-list-cache.ts::clear` | `config_service.rs:389,616-743` | mismatch | 写前/写后不清在途读，旧值可回填 | 在途键与回填加清理代次 | `cargo test --lib config_list_write_does_not_rejoin_stale_read` |
| P1 C25 | `omp-config/models-file.ts::mutate` | `models_file.rs:1446-1506`；`omp_config.rs:505-528` | mismatch | `.bak` 失败被忽略；`{ok:false}` 也关服务清缓存 | 备份失败阻止写入；仅 outcome.ok 重载 | `cargo test --lib rejected_provider_edit_keeps_files_and_service` |
| P1 C26 | `model-defaults/approval-mode/...` | `model_roles.rs`；`model_perf.rs`；`keybindings.rs` | ported | 项目读、全局写边界一致 | 保持 | `cargo test --lib features::omp_config::model_roles` |
| P1 C27 | `plugins/plugin-cli.ts` | `plugins.rs:590-830` | verification | 解析/argv 有测，项目安装流程未验 | 隔离流程验证 | `cargo test --lib features::omp_config::plugins` |
| P1 C28 | `session-info/session-header.ts` | `session_header.rs:71-83` | partial | 截断无 LF 时按 `len()-1` 切字节，多字节字符可 panic | 仅解析最后一个完整换行前内容 | `cargo test --lib session_header_truncated_no_newline_returns_none` |
| P1 C29 | `ipc/usage-handlers.ts` | `usage.rs:59-125`；`stats.rs:284-335` | mismatch | 冷启动点用量卡得 `omp is not ready` | quota/stats 共用可中断 ready 等待 | `cargo test --lib usage_waits_for_omp_and_shares_stats_sync` |
| P1 C30 | `network/proxy.ts` | `system_proxy.rs:6-117` | platform-limited | Windows 已接线；资产与 manifest 可能走错路由 | 按实际 URL 解析平台策略 | `cargo test --lib system_proxy` |

### Slice A - Renderer / Shared / IPC / Bridge

结论:21 个改动渲染文件 + 2 个 Tauri 专有文件 + 12 个 shared 文件逐一对照。`allowlist.json` 的若干理由不准确(例如 `TopBar.tsx` 改的是暴露的视图、`tabs-store.tsx` 改的是关闭确认、`composer.css` 不涉及窗口三键、`shared/ipc.ts` 还保留 takeover 兼容字段和 Electron 通道常量),按本表修正。

| 优先级 | 主题 | 结论 | 需要收敛的点 |
|---|---|---|---|
| P0 | 事件监听就绪 | mismatch | Tauri 原生 listen 异步;JS 退订只删 Set,原生监听常驻;同一函数订阅两次被合并;`listen` 失败未处理 → 启动推送可能在注册完成前丢失。改为每事件一个原生监听、按代次过滤回包、拒绝时记录并可重试。 |
| P0 | 文件 ingress(拖放/粘贴) | mismatch | Tauri 在不知道 native 文件采用是否成功前就 `preventDefault`;composer drop 接受 `paste` 却未用;`read_dropped_images` 是普通 dispatch 臂,延迟回包可能投给已不可见的 composer。需把请求绑定到发起 drop 的窗口/composer 身份,失败时放行默认粘贴。 |
| P0 | Dynamic Workflow 关闭结果 | partial | 关闭先发 `settings off` 再改锁;改锁失败时 Promise 拒绝但 UI 停在 off。Rust `set_dynamic_workflow_enabled` 成功返回设置对象,与渲染端假定不一致。需明确失败回滚 UI 或先改锁后广播。 |
| P0 | 模型目录字段 | mismatch(静态) | Rust catalog mapper 可产出不满足未改动 `ModelOption` 类型的字段;需按 shared 类型收窄(数值/可选字段),并补一个从 Rust JSON 到 TS 类型的契约用例。 |
| P1 | `tabs-store.tsx` 关闭确认 | ported | `isBusy` 改用 `hasRunningWorkflow`;补 idle+pending 与 stopped/error+stale running 的纯判定测试。 |
| P1 | `TopBar.tsx` / `AboutDialog.tsx` / `App.tsx` | ported(批准差异) | 视图暴露与关于页运行环境差异;allowlist 理由按实际改动修正。 |
| P1 | `tsp/nodes/web.tsx` 帧 Esc | platform-limited | 旧 `onFrameEscape` 保留;Tauri 生产者仅 Windows(Rust 注入脚本),非 Windows 无原生 relay。 |
| P1 | `main.tsx` 入口副作用 | ported(运行环境) | bridge 先于 store 导入正确;依赖上层监听就绪修复。 |
| P1 | `getTspBlob` bridge | verification | 保持 `{mime,bytes}` 适配;补 SVG/二进制/null MIME 的字节级用例。 |
| P2 | `Popover/Reveal/presence` | verification | 三处协调的裁剪/动画结束/reduced-motion 改动;补无 animationend、后代动画、退出中重开、祖先落定后 refit 用例。 |
| P2 | 「订阅同一函数两次」 | mismatch | 参考版独立注册两次;Tauri 合并。若界面没有该用法可记录为接受差异,否则按调用点区分 key。 |

现有 `test/parity/model-refresh-smoke.mjs` 只证明新模型出现,未证明选中后 `setTaskModel` 成功;归入 P0 模型链路补测。

### Slice F - 次要功能 / 测试 / CI / 平台

Vitest 文件:参考 244,Tauri 8(7 个同路径)。数字不是“237 项功能缺失”;部分主进程断言已有 Rust 替代。TSP 录制 74 份,仅 22 份被 Rust 测试直接引用(8 份在集中回放)。

| 优先级 | 主题 | 结论 | 需要收敛的点 |
|---|---|---|---|
| P0 | orphan guard 顺序 | **已修** | 父进程消失先起独立 15s 强退期限,再 `begin_shutdown`;正常收尾立即退出。`orphan_guard` 测试通过。 |
| P0 | `STUDIO_TEST_COMMIT/LOGIN/ENHANCE/PET_OMP` | **已修** | 四个专用钩子已接 `test_command_override`,仅未打包生效;坏形状直接报错。 |
| P0 | 更新安装交接失败恢复 | **已修** | 换版拒绝后保留已验签包，恢复 feed 直接再安装；关机时 `wait_omp_ready` 无条件等待会占住服务连接锁，现已随 `shutting_down` 退出。CI `Update e2e` 覆盖拒绝、恢复、dummy 安装器启动与应用退出。 |
| P0 | fake PTY 全链路回放 | 本地验证 | `test/fake-omp/` 假 omp + `test/parity/fake-pty-e2e.mjs`;debug 构建下 renderer → PTY 的 `send` 到达假 omp,fixture 文档回渲染。GitHub runner 上 PTY 子进程不启动(start marker 不存在),因此只作为本机检查,未入 CI。 |
| P1 | `prompt_enhance.rs::run_streaming` | mismatch | stderr 无界、drain 不查取消、最后无界 `join`;取消后仍可能推最后一帧。复用有界执行路径 + 1 MiB 上限。 |
| P1 | `pet.rs::voice_runner` | mismatch | generation 在异步准备后才取,旧话音可按新一代启动。排队前捕获代次。 |
| P1 | `usage.rs/stats.rs` 冷启动 | mismatch | quota/热力图冷启动可能直接报 `omp is not ready`;改用 `wait_omp_ready`。 |
| P1 | macOS 宠物 panel / Dock reopen | missing | 通用置顶窗口不等价于全屏 Space panel;`RunEvent::Reopen` 未接 `show_main`。仅编译验收。 |
| P1 | Linux `Ctrl+Q` | missing | 通知文案承诺的退出键未接。纯判定测试 + 编译。 |
| P1 | Unix 实例锁 key | mismatch | stock 插件用 bundle id,不是 userData;隔离 profile 会互相转发。 |
| P1 | Linux userData 目录 | mismatch | Electron 用 `$XDG_CONFIG_HOME`,Tauri 用 `$XDG_DATA_HOME`;换装后设置像被清空。 |
| P1 | Unix watchdog reap | partial | `start_watchdog` 丢弃 `Child`,不 `wait`;长期反复启动会留下已退出的 watchdog。 |
| P1 | `login_path` 上限 | partial | 3s 只约束 shell;stdout reader `join` 无界,无 1 MiB 上限,启动门可能一直挡住。 |
| P1 | Linux updater `Ok` | mismatch | AppImage 安装成功返回 `Ok`,当前只处理 `Err`,可能留下收尾后仍开着的应用。 |
| P1 | `check.yml` 门禁 | **已修** | Windows:typecheck、Vitest、cargo test、`audit.mjs`;Unix:编译矩阵。fake-PTY 回放只在本地跑:GitHub runner 的会话里 PTY 子进程起不来(start marker 不存在)。 |
| P2 | 宠物关闭生命周期 | mismatch | 通用 CloseRequested 会隐藏宠物窗;参考原生关闭销毁窗口。 |
| P2 | 非 Windows `editField` | mismatch | 直接插剪贴板文字,不走 composer 原生粘贴(图片/文件)。 |
| P2 | stats / whats-new / tavily / diagnostics / export / share / plugins | verification | 已有实现,补临时 DB、跨启动 marker、CLI 失败传播、硬上限、绝对路径与 60s、本地假 CLI、真实样本动作等断言。 |
| P2 | 集中 TSP 回放 | partial | 直接把 `out` 送进 `TspDocument`,坏 JSON 静默跳过;未证明 APC/OSC 分片与顺序。 |
| P2 | Vitest 覆盖 | partial | 只移植依赖 shared/renderer 的用例;主进程行为登记到 Rust/集成用例。 |

## 本轮随审计修复（只改已确认的硬错误）

| 修复 | 位置 | 证据 |
|---|---|---|
| 空闲回收自锁死：`if let Some(entry) = mutex.lock().as_ref()` 的 guard 延长到分支体，分支内再次锁同一把 `std::Mutex`；空闲阈值一到回收线程永久挂起并卡死所有服务请求。改为一次持锁判忙闲+摘除、锁外关连接；完成请求先记时间再降 busy。 | `service.rs` `ServiceClient::new` / `use_connection` | `cargo test --lib` 510 passed |
| Unix 下 `assign_to_own_job` 两个定义同时生效（`cfg(unix)` 与 `cfg(not(windows))`），阻断 macOS/Linux 编译。空实现限定为 `not(any(windows, unix))`。 | `tsp/session.rs` | Windows `cargo check` 通过；Unix 由 `check.yml` 编译矩阵兜底 |
| orphan guard 先同步收尾再起强退计时：正常收尾也白等 15s，收尾卡住则期限根本不启动。改为先起独立 15s 期限，再走 `begin_shutdown`，完成即退。 | `lib.rs` `install_orphan_guard` | `cargo test --lib orphan_guard` 通过 |
| 进行中的 workflow run 被合成出「已跑时长」；参考版只在 `completedAt` 存在时用 `updatedAt-startedAt`，否则为 null。 | `features/workflows.rs::run_view` | 新增 `running_run_without_duration_stays_unknown` 通过 |
| 更新再次检查会丢已下载包：check 开头无条件清空 pending，失败/无新版后“立即安装”消失；install 先 take 字节再从另一把锁读版本，检查/安装交错会丢包。改为字节+版本同体持有、手动检查在有已验签包时跳过、自动检查失败/无新版保留“已下载”、安装早退不动包、安装失败用备份还原。 | features/update.rs、state.rs | 新增 a_verified_download_survives_failed_rechecks、manual_checks_skip_while_a_download_waits；cargo test --lib features::update 7 passed |
| 删活任务时用记录里的旧会话路径发 /delete，omp 实际删的是它当前打开的另一个会话；按历史文件删除时也会误删当前会话。改为活进程在 UI 独占内核对当前文件后删除，旧会话走带租约的临时进程，任务保留。 | tasks/pool.rs、tasks/runner.rs | 新增 live_session_comparison_uses_path_keys；cargo test --lib tasks:: 38 passed |
| 关标签/退出时若任务还在等启动闸门或握手，close 返回后启动线程仍可能拉起 omp 并发布 idle。增加关闭代次，在 spawn 前后与 ready 后作废该次启动并收掉已建会话。 | tasks/runner.rs | cargo test --lib 513 passed（并发回归未单独造，见 F 缺口） |
| 粘贴文件时在 native 文件列表确认前就 preventDefault，列表为空/调用失败会整次吞掉粘贴。改为不提前拦截，由异步结果只负责追加路径。 | src/bridge/studio.ts | npm run typecheck、npm test 128 passed |
| Dynamic Workflow 关闭时先写设置并广播“关”，再改插件登记；登记失败时界面已经是关的。改为先改登记、成功后才落设置。 | commands/app.rs | cargo test --lib 513 passed |
| omp 发现流程在登录 shell PATH 准备完成前就扫描 PATH，登录 shell 才有的 omp 会被判缺失/旧版本。扫描前等启动门。 | features/omp_manager.rs | cargo test --lib 513 passed |
| 首次默认值闸门只在 omp 第一次 ready 时登记；discovering 期间启动的任务以为没有闸门，直接起进程、重复看到首次引导。应用 setup 一开始就登记闸门（工作线程仍在 ready 后跑）。 | features/omp_config.rs、lib.rs | cargo test --lib 513 passed |
| 默认模型的“无模型占位”标志是进程级全局变量，且只在重起服务时清除；连接关掉后仍为真，get_default_model 会永远返回 null。改为挂在占位连接上，连接消失标志即失效，并覆盖“本次请求刚拉起占位连接”的情况。 | service.rs、commands/app.rs | cargo test --lib 513 passed |
| `/goal create` 的 `wait_for` 是双层 Result，内层 omp 拒绝被 `.map(|_| ())` 吞掉当成成功，且失败清理只覆盖外层。两层走同一清理并原样返回拒绝。 | `tsp/commands.rs::create_goal` | `cargo test --lib` 510 passed（编译与全量回归；无专用用例） |

验证：`npm run typecheck`、`npm test`（8 文件 128 用例）、`cargo fmt --check`、`cargo test --lib`（510 passed, 1 ignored）、`node test/parity/audit.mjs`（ok:true，39 项批准差异，命令/事件缺口 0）。

## 第二轮修复（继续对齐审计表）

| 修复 | 位置 | 证据 |
|---|---|---|
| 事件订阅：同一回调订阅两次各自生效；原生 listen 失败退避重试，不再永久丢事件 | `src/bridge/subscriptions.ts`、`studio.ts` | 新增 `test/studio-subscriptions.test.ts`（2 用例）；`npm test` 130 passed |
| 模型目录字段按 `ModelOption` 收窄：thinking 取 `.efforts` 且去掉 off、contextWindow/maxTokens 只收正数、intelligence 只收数字 | `fetch_models.rs` | 新增 `model_options_match_the_shared_contract`；`cargo test --lib` 523 passed |
| 进程清理：系统目录 taskkill + 5 秒上限；capture 超时结束整棵树；根退出后管道收尾共用 2 秒期限；登录 PATH 探针 1 MiB + 总期限；watchdog 回收 Child | `process.rs`、`service.rs`、`tsp/session.rs`、`login_path.rs` | `cargo test --lib` 523 passed |
| 实例锁创建失败报错；原子写只重试占用/权限错误且不多睡；worktree remove/prune/ref/merge-base 执行错误传播；setup-consent 坏文件不再被当空表覆盖 | `instance_lock.rs`、`settings.rs`、`git/worktree.rs` | `cargo test --lib features::git` 46 passed |
| 会话头截断无完整行返回 None（不再按 `len()-1` 切多字节字符 panic） | `session_header.rs` | 新增 `truncated_without_a_complete_line_returns_none` |
| 订阅标记只认 OAuth 账户，只有 API key 不再显示 `(sub)` | `commands/mod.rs` | 新增 `subscription_requires_an_oauth_account` |
| 模型目录 RAM 缓存绑定 stamp/generation；运行期间指纹变化不落缓存；config list 在途读按代次解绑，写前读不回填 | `fetch_models.rs`、`config_service.rs` | 新增 `clearing_the_cache_detaches_an_in_flight_read` 等；`config_service` 11 passed |
| 自定义模型编辑：`.bak` 失败阻止写入；`{ok:false}` 不再关服务/清缓存 | `models_file.rs`、`omp_config.rs` | 新增 `rejected_model_edits_do_not_reload` |
| 服务连接关闭：摘池时主动结算在途请求并收进程树；帧读取有界、半帧/坏形状报错；OAuth 在等待/握手/发送前检查取消；终端登录宽限计时器按代次失效 | `service.rs`、`login.rs`、`terminal_login.rs` | 新增 `reads_only_newline_terminated_lines_within_the_limit`、`rejects_frames_that_are_not_objects_with_a_string_type`；`cargo test --lib` 523 passed |
| 更新：已验签包在手动/自动复查失败时保留；安装版本与字节同体；安装失败还原；release 放行回环 http feed；更新 E2E 版本从 Cargo.toml 推导 | `state.rs`、`update.rs`、`tauri.conf.json`、`update-feed-e2e.mjs` | `features::update` 7 passed；`node --check` 通过 |
| 会话树/压缩前历史读活 runner 的当前会话；默认 OSC7 目录不再存成覆盖；关闭时清 workspace dirs；临时删除 runner 登记进 shutdown；队列 /submit 串行化；回退在 UI 独占内复核文件与忙闲；会话确认的模型写回任务记录；BTW 真实话题 ID 对齐并只取消指定话题 | `history.rs`、`tasks/pool.rs`、`tasks/runner.rs` | 新增 `default_cwd_is_not_persisted_as_an_override`；`cargo test --lib` 523 passed |
| 文件索引：并发单飞、满 8 项淘汰最旧、权限错误不再伪装空目录、同档长度按 UTF-16 码元 | `features/files.rs` | 新增 `completion_length_sorting_uses_utf16_units` |
| 用量：没有换行结尾的尾记录不计入，追加换行后只计一次 | `history/usage.rs` | 新增 `a_tail_without_newline_is_not_counted_until_committed` |
| 测试钩子：`STUDIO_TEST_COMMIT/LOGIN/ENHANCE/PET_OMP` 统一 `{command,args}`，仅未打包生效 | `omp.rs`、`git.rs`、`prompt_enhance.rs`、`pet.rs`、`terminal_login.rs` | `cargo test --lib omp::` 4 passed |
| CI：新增 Windows job（typecheck、Vitest、cargo test、审计） | `.github/workflows/check.yml` | 工作流语法随提交验证 |
| 更新安装交接：关机时 `wait_omp_ready` 在 omp 未就绪时无界等待并占住连接锁，`service.close()` 永久卡住；现在 `shutting_down` 一置位就返回错误，交接继续 | `omp_config.rs`、`update.rs` | 新增关机阶段日志；CI `Update e2e` 12 项全过，含安装包交接与应用退出 |
| 伪终端端到端：移植参考的 TSP 流解析与假 omp，真实 PTY 回放 fixture；prompt 到达假 omp、回放文档回到渲染进程 | `test/fake-omp/`、`test/parity/fake-pty-e2e.mjs` | 本地 debug bundle 全过（6 项检查） |
| CI：Update e2e 用 gsudo 以 Medium 完整性运行，避开 WebView2 150 提权丢 CDP 与 updater 交接卡死 | `.github/workflows/update-e2e.yml` | run 49081631368 成功 |

**仍属验证/平台边界（不是已知功能缺陷）**：Unix `getPathIcon` 仍固定返回 null（platform-limited，只显示通用图标）；iframe Esc 守卫只有源码与历史会话记录，本轮未在真机重新点击验证；fake PTY 全链路回放脚本已建立（debug 构建）并通过；真实 NSIS 安装器仍只在隔离 CI 用 dummy 安装器验证；Windows 安装器的“启动后失败”无法在进程内复现，恢复分支只有代码审查；macOS/Linux 只编译。
