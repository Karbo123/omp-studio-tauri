# Electron 主进程逐路径对照矩阵

参考：`../omp-studio-reference`，固定 `d735985ffc89525e828022989fa4089783ecf785` 的 `src/main/**`（260 个文件）。
Tauri：`src-tauri/src/**`。本表按 `find`/`rg` 的实际文件清单生成；映射以模块职责为准，同名 Rust 文件不一定逐行等价。

状态：

- **ported**：有对应实现，主要路径已接线；剩余验收项见 `parity-checklist.md` / `port-status.md`。
- **partial**：有实现但已知缺口（或只有部分入口）。
- **missing**：当前 `src-tauri/src` 没有对应模块。
- **needs review**：找不到明确对应物，或职责散落在多个模块、无法仅凭源码断言。

## browser/

| Electron 文件 | Rust 模块 | 状态 | 备注 |
|---|---|---|---|
| `address.ts` | `features/browser.rs` | ported | 地址栏 / 历史解析 |
| `browser-manager.ts` | `features/browser.rs` | ported | 面板生命周期 |
| `cdp-bridge.ts` | `features/browser_cdp.rs` | ported | 每条 WebSocket 命令独立线程；等页面事件时仍可收命令 |
| `cdp-server.ts` | `features/browser_cdp.rs` | ported | Origin 拒绝、单页脚本、sessionId 回显 |
| `runtime.ts` | `features/browser.rs` | ported | 原生子 WebView 运行时 |
| `websocket.ts` | `features/browser_cdp.rs` | ported | 分片、Ping、二进制帧和写串行 |

## client-accounts/

| Electron 文件 | Rust 模块 | 状态 | 备注 |
|---|---|---|---|
| `deploy.ts` | `features/client_accounts.rs` | ported | 扩展文件部署单元测试在 |
| `prepare.ts` | `features/client_accounts.rs` | needs review | 预处理入口未见独立函数 |
| `extension/NOTICE.md`、`adapter.mjs`、`models-cache.mjs`、`shim.mjs`、`studio-accounts.mjs`、`studio-browser.mjs`、`tavily-keys.mjs` | `src-tauri/resources/studio-accounts/` | ported | 运行时资源逐字复制 |
| `extension/*.d.mts`（adapter / models-cache / tavily-keys） | `src-tauri/resources/studio-accounts/` | n/a | 仅 TypeScript 类型声明，运行时不部署 |
| `extension/vendor/**`（autoclaw、codearts、commandcode、joycode、kiro、mimo、minimax、nous、opendesign、qoder、raccoon、trae、workbuddy、zcode、zed、zen-free，含 LICENSE / models / oauth / prompt / stream 等文件） | `src-tauri/resources/studio-accounts/vendor/**` | ported | 逐字资源 |

## files/

| Electron 文件 | Rust 模块 | 状态 | 备注 |
|---|---|---|---|
| `composer-files.ts` | `composer_files.rs` | ported | 附件 / 图片暂存路径 |
| `list-directory.ts` | `features/files.rs` | ported | 文件树与 @ 补全 |
| `path-links.ts` | `features/files.rs`、`previews.rs` | ported | 路径链接严格匹配 |
| `preview-file.ts` | `previews.rs` | ported | 文本预览与只探 8 KiB |
| `preview-image.ts` | `previews.rs` | ported | PNG / SVG data URL |
| `project-files.ts` | `features/files.rs` | ported | 项目文件选择器 |
| `task-roots.ts` | `features/files.rs`、`tasks/pool.rs` | partial | 多 workspace 根映射集中在 files/pool；计划列了路径后缀选择器验收 |

## git/

| Electron 文件 | Rust 模块 | 状态 | 备注 |
|---|---|---|---|
| `commit-message.ts` | `features/git/commit_message.rs` | ported | |
| `diff.ts` | `features/git/diff.rs` | ported | |
| `exec.ts` | `features/git/exec.rs` | ported | 输出管道 2s 收尾上限 |
| `numstat.ts` | `features/git/numstat.rs` | ported | |
| `pull-request-url.ts` | `features/git/pull_request_url.rs` | ported | |
| `remote.ts` | `features/git/remote.rs` | ported | |
| `repo.ts` | `features/git.rs`、`features/git/worktree.rs` | ported | 仓库根查找与 worktree |
| `review.ts` | `features/git/review.rs`、`review_comments.rs` | ported | |
| `setup-consent.ts` | `features/git/worktree.rs`、`features/git.rs` | needs review | 没有独立 consent 模块，逻辑散在 setup 调用 |
| `status.ts` | `features/git/status.rs` | ported | |
| `worktree.ts` | `features/git/worktree.rs` | ported | `branch -D` 失败已处理 |

## history/

| Electron 文件 | Rust 模块 | 状态 | 备注 |
|---|---|---|---|
| `project-chat-graph.ts` | `features/history/chat_graph.rs` | ported | |
| `session-index-instance.ts` | `features/history/index.rs` | ported | 索引只在内存（计划 P1） |
| `session-index.ts` | `features/history/index.rs` | ported | 同上 |
| `session-lease.ts` | `features/history/mutations.rs`、`tasks/pool.rs` | ported | 删除 / 标签前查 `omp session lease` |
| `session-summaries.ts` | `features/history/summaries.rs` | ported | |
| `session-usage.ts` | `features/history/usage.rs` | ported | 每次重读 JSONL，参考版有缓存（P1） |

## integrations/

| Electron 文件 | Rust 模块 | 状态 | 备注 |
|---|---|---|---|
| `mcp-file.ts` | `features/omp_config/mcp_file.rs` | ported | |
| `mcp-reauth-instance.ts` | `mcp_reauth.rs` | ported | Job Object + 6 分钟超时 |
| `mcp-reauth.ts` | `mcp_reauth.rs` | ported | v2 协商见计划 P1 |
| `skills.ts` | `features/omp_config/skills.rs` | ported | |
| `ssh.ts` | `features/omp_config/ssh.rs` | ported | |

## ipc/

| Electron 文件 | Rust 模块 | 状态 | 备注 |
|---|---|---|---|
| `account-handlers.ts` | `features/client_accounts.rs`、`commands/mod.rs` | ported | |
| `agents-handlers.ts` | `tsp/agent_hub.rs`、`tasks/runner.rs` | ported | |
| `app-handlers.ts` | `commands/app.rs` | ported | `editField` 走 SendInput 的 Ctrl 组合键，右键粘贴是原生 paste 事件 |
| `browser-handlers.ts` | `features/browser.rs` | ported | |
| `btw-handlers.ts` | `tsp/btw.rs` | ported | |
| `command-handlers.ts` | `tsp/commands.rs` | ported | |
| `composer-files-handlers.ts` | `composer_files.rs` | ported | |
| `custom-model-handlers.ts` | `features/omp_config/models_file.rs` | ported | |
| `draft-handlers.ts` | `drafts.rs` | ported | |
| `drop-folder.ts` | `features/files.rs`、`features/native_input.rs` | ported | |
| `events.ts` | `events.rs` | ported | 24 个事件名一致 |
| `file-handlers.ts` | `features/files.rs` | ported | |
| `git-handlers.ts` | `features/git.rs` | ported | |
| `history-handlers.ts` | `features/history.rs` | ported | |
| `input-history-handlers.ts` | `input_history.rs` | ported | |
| `integrations-handlers.ts` | `features/omp_config.rs` | ported | |
| `mcp-handlers.ts` | `features/omp_config/mcp_file.rs`、`mcp_reauth.rs` | ported | |
| `omp-handlers.ts` | `omp.rs`、`features/omp_manager.rs` | ported | |
| `path-link-handlers.ts` | `features/files.rs` | ported | |
| `pet-handlers.ts` | `pet.rs` | ported | |
| `plugin-handlers.ts` | `features/omp_config/plugins.rs` | ported | |
| `preview-handlers.ts` | `previews.rs` | ported | |
| `prompt-enhance-handlers.ts` | `features/prompt_enhance.rs` | ported | |
| `register.ts` | `commands/mod.rs`、`lib.rs` | ported | 231 个命令分发 |
| `session-info-handlers.ts` | `features/history.rs` | ported | |
| `task-file-path.ts` | `tasks/pool.rs`、`commands/mod.rs` | ported | |
| `task-handlers.ts` | `tasks/pool.rs`、`tasks/runner.rs` | ported | |
| `terminal-handlers.ts` | `features/terminal.rs` | ported | |
| `update-handlers.ts` | `features/update.rs` | ported | 安装未在本机点过 |
| `usage-handlers.ts` | `features/usage.rs` | ported | |
| `validate.ts` | `commands/arg.rs`、`commands/mod.rs` | ported | 命令入口按 UTF-16 / bytes 边界和参考错误文本校验 |
| `workspace-dirs-handlers.ts` | `tasks/pool.rs`、`features/files.rs` | needs review | 没有独立 workspace-dirs 模块 |

## log/

| Electron 文件 | Rust 模块 | 状态 | 备注 |
|---|---|---|---|
| `diagnostics.ts` | `features/diagnostics.rs` | ported | 脱敏单测在 |
| `instance.ts` | `logging.rs` | ported | |
| `log.ts` | `logging.rs` | ported | |

## login/

| Electron 文件 | Rust 模块 | 状态 | 备注 |
|---|---|---|---|
| `api-key.ts` | `login.rs` | ported | |
| `terminal-login-instance.ts` | `terminal_login.rs` | ported | |
| `terminal-login.ts` | `terminal_login.rs`、`tsp/login_flow.rs` | ported | 取消 / seq 竞态见计划 P1 |

## network/

| Electron 文件 | Rust 模块 | 状态 | 备注 |
|---|---|---|---|
| `proxy.ts` | `system_proxy.rs`、`features/omp_manager.rs`、`omp_config/fetch_models.rs`、`features/update.rs` | ported | 显式 / 系统 / PAC 按目标 URL 解析；各网络调用点共用 |

## omp-config/

| Electron 文件 | Rust 模块 | 状态 | 备注 |
|---|---|---|---|
| `approval-mode.ts` | `features/omp_config.rs` | ported | |
| `config-list-cache.ts` | `features/omp_config/config_service.rs` | ported | 缓存 / 失效 |
| `config-service.ts` | `features/omp_config/config_service.rs` | ported | |
| `env-file.ts` | `features/omp_config/env_file.rs` | ported | 写队列 |
| `fetch-models.ts` | `features/omp_config/fetch_models.rs` | ported | |
| `goal-default.ts` | `features/omp_config.rs` | ported | |
| `keybindings.ts` | `features/omp_config/keybindings.rs` | ported | |
| `model-catalog.ts` | `startup_cache.rs`、`features/omp_config/fetch_models.rs` | ported | 指纹缓存 |
| `model-defaults.ts` | `features/omp_config/config_service.rs`、`model_roles.rs` | ported | |
| `model-insights.ts` | `features/omp_config/model_perf.rs` | needs review | 无同名模块，读失败降级散在 model_perf |
| `model-perf.ts` | `features/omp_config/model_perf.rs` | ported | 手写 SQLite reader（计划 P1） |
| `models-file.ts` | `features/omp_config/models_file.rs` | ported | |
| `notify-settings.ts` | `features/omp_config.rs`、`settings.rs` | needs review | 设置读取散在两处 |
| `schema.ts` | `features/omp_config.rs` | ported | 探针环境未 `env_clear`（P1） |
| `setup-wizard-default.ts` | `features/omp_config.rs` | ported | |
| `startup-defaults.ts` | `features/omp_config.rs` | ported | 15s 启动门 |

## omp-manager/

| Electron 文件 | Rust 模块 | 状态 | 备注 |
|---|---|---|---|
| `build-service.ts` | `features/omp_manager.rs` | ported | |
| `hpatch.ts` | `features/omp_manager.rs` | partial | zstd 补丁回退整包（P1） |
| `index.ts` | `features/omp_manager.rs` | ported | |
| `installer.ts` | `features/omp_manager.rs` | ported | |
| `manager.ts` | `features/omp_manager.rs` | ported | |
| `resolve.ts` | `features/omp_manager.rs`、`omp.rs` | ported | PATH 缺失时用自管副本 |
| `takeover-state.ts` | `features/omp_manager.rs` | ported | |
| `version.ts` | `features/omp_manager.rs`、`omp.rs` | ported | 版本按文件元数据缓存 |

## omp/

| Electron 文件 | Rust 模块 | 状态 | 备注 |
|---|---|---|---|
| `discover.ts` | `omp.rs`、`features/omp_manager.rs` | ported | |
| `export-session.ts` | `features/export.rs` | ported | |
| `extension-ui.ts` | `service.rs` | partial | 后台扩展 UI 只写日志，无界面应答 |
| `frame-decoder.ts` | `tsp/parser.rs` | ported | APC / OSC / DA1 |
| `launch-args.ts` | `omp.rs`、`service.rs`、`features/omp_manager.rs` | ported | `--allow-home` 已补 |
| `launch.ts` | `service.rs`、`features/omp_manager.rs` | ported | |
| `omp-connection.ts` | `service.rs` | ported | protocol v2 / rpc_chunk |
| `status.ts` | `omp.rs`、`startup_cache.rs` | ported | |

## pet/

| Electron 文件 | Rust 模块 | 状态 | 备注 |
|---|---|---|---|
| `pet-service.ts` | `pet.rs`、`src/bridge/pet.ts` | ported | |
| `pet-store.ts` | `pet.rs`、`settings.rs` | ported | |
| `pet-voice.ts` | `pet.rs` | ported | |
| `pet-window.ts` | `pet.rs`、`lib.rs` | ported | |

## platform/

| Electron 文件 | Rust 模块 | 状态 | 备注 |
|---|---|---|---|
| `batch-timer.ts` | `features/terminal/batcher.rs`、`tasks/feed.rs` | needs review | 无同名通用批处理模块 |
| `darwin/login-path.ts` | `omp.rs`、`features/terminal/shell.rs` | needs review | macOS PATH 未真机验证 |
| `posix/process-tree.ts` | `features/git/exec.rs`、`process.rs` | partial | Unix 进程树已在 git；其他子进程未统一 |
| `posix/watchdog.ts` | `tasks/runner.rs`、`process.rs` | needs review | 无同名 watchdog |
| `process-tree.ts` | `process.rs`、`tasks/runner.rs` | partial | Windows Job Object 为主 |
| `pty-lock.ts` | `features/terminal.rs` | needs review | 并发 open 持锁，无独立模块 |
| `spawn-gate.ts` | — | missing | 没有 spawn gate；git 缺 PATH 修复见清单 |
| `wait-with-timeout.ts` | `process.rs`、`tasks/runner.rs`、`service.rs` | ported | 各调用点各自实现超时 |
| `win32/ffi.ts` | `process.rs`、`lib.rs` | ported | windows crate 替代 FFI |
| `win32/job-object.ts` | `process.rs`、`tasks/pool.rs`、`features/terminal.rs` | ported | KILL_ON_JOB_CLOSE |
| `win32/process-tree.ts` | `process.rs`、`tasks/runner.rs` | ported | |
| `win32/user-path.ts` | `features/omp_manager.rs` | ported | 只在同意安装后写 |

## plugins/

| Electron 文件 | Rust 模块 | 状态 | 备注 |
|---|---|---|---|
| `plugin-cli.ts` | `features/omp_config/plugins.rs` | partial | 列插件 / 输出解析；安装流程未完整移植 |

## prompt-enhance/

| Electron 文件 | Rust 模块 | 状态 | 备注 |
|---|---|---|---|
| `context.ts` | `features/prompt_enhance.rs` | ported | |
| `enhance.ts` | `features/prompt_enhance.rs` | ported | 流式 / 取消 |
| `one-shot-omp.ts` | `features/prompt_enhance.rs` | ported | 一次性 omp 未进 Job（P1） |

## service/

| Electron 文件 | Rust 模块 | 状态 | 备注 |
|---|---|---|---|
| `builtin-command.ts` | `features/builtin.rs` | ported | |
| `default-model.ts` | `startup_cache.rs`、`commands/app.rs` | ported | |
| `idle-omp.ts` | `service.rs` | needs review | 空闲回收逻辑散在 service，无同名模块 |
| `input-stamp.ts` | `startup_cache.rs` | ported | 模型 / 默认模型指纹 |
| `login.ts` | `login.rs` | ported | |
| `project-omp-instance.ts` | `service.rs` | ported | 按目录小连接池 |
| `project-omp.ts` | `service.rs` | ported | |
| `service-omp.ts` | `service.rs` | ported | |
| `slash-commands-instance.ts` | `startup_cache.rs` | ported | 斜杠命令持久化 |
| `slash-commands.ts` | `startup_cache.rs` | ported | |
| `startup-cache-instance.ts` | `startup_cache.rs` | ported | |
| `startup-cache.ts` | `startup_cache.rs` | ported | |

## session-info/

| Electron 文件 | Rust 模块 | 状态 | 备注 |
|---|---|---|---|
| `session-header.ts` | `features/history/session_header.rs` | ported | |
| `session-pins.ts` | `features/history/pins.rs` | ported | 有损解码 |
| `session-stats.ts` | `features/history/usage.rs`、`features/stats.rs` | ported | |
| `share.ts` | `features/history.rs` | ported | 真实上传未跑 |

## settings/

| Electron 文件 | Rust 模块 | 状态 | 备注 |
|---|---|---|---|
| `backdrop-image.ts` | `backdrop.rs` | ported | |
| `json-file.ts` | `settings.rs` | ported | 共用文件锁 |
| `settings-store.ts` | `settings.rs` | ported | |

## tasks/

| Electron 文件 | Rust 模块 | 状态 | 备注 |
|---|---|---|---|
| `atomic-write.ts` | `tasks/registry.rs`、`tasks/pool.rs` | ported | 原子串行写 |
| `chats-dir.ts` | `tasks/pool.rs` | ported | |
| `convert.ts` | `tasks/runner.rs` | ported | |
| `export-name.ts` | `features/export.rs` | ported | |
| `export-record.ts` | `features/export.rs`、`tasks/pool.rs` | ported | 任务移除时回收 |
| `gate-notifier.ts` | `tasks/gate_notifier.rs` | ported | |
| `input-history-store.ts` | `input_history.rs` | ported | |
| `left-session-files.ts` | `tasks/pool.rs` | ported | |
| `runtime.ts` | `tasks/mod.rs`、`tasks/runner.rs` | ported | |
| `session-file-missing.ts` | `features/history/session_file.rs` | ported | |
| `session-tree.ts` | `features/history/session_tree.rs` | ported | |
| `staged-images.ts` | `tsp/image_paste.rs` | ported | |
| `task-machine.ts` | `tasks/machine.rs` | ported | |
| `task-pool.ts` | `tasks/pool.rs` | ported | 并行 dispose 上限 8s |
| `task-registry.ts` | `tasks/registry.rs` | ported | 严格加载 |
| `tsp-btw.ts` | `tsp/btw.rs` | ported | |
| `tsp-commands.ts` | `tsp/commands.rs` | ported | |
| `tsp-composer-facts.ts` | `tsp/facts.rs` | ported | |
| `tsp-composer-observer.ts` | `tsp/composer.rs`、`tsp/facts.rs` | ported | |
| `tsp-doc-scans.ts` | `tsp/document.rs` | ported | |
| `tsp-feed-instance.ts` | `tasks/feed.rs` | ported | |
| `tsp-feed.ts` | `tasks/feed.rs` | ported | 隐藏压批 / 空批次重同步 |
| `tsp-goal.ts` | `tsp/goal.rs` | ported | |
| `tsp-hub-driver.ts` | `tsp/agent_hub.rs` | ported | |
| `tsp-runner.ts` | `tasks/runner.rs` | ported | |
| `tsp-session-tree.ts` | `tsp/commands.rs`、`features/history/session_tree.rs` | ported | |
| `workspace-dirs.ts` | `tasks/pool.rs`、`features/files.rs` | needs review | 无独立模块 |

## tavily/

| Electron 文件 | Rust 模块 | 状态 | 备注 |
|---|---|---|---|
| `backup-keys.ts` | `features/tavily.rs` | ported | |
| `key-usage.ts` | `features/tavily.rs` | ported | 并发按 key 查询 |

## terminal/

| Electron 文件 | Rust 模块 | 状态 | 备注 |
|---|---|---|---|
| `active.ts` | `features/terminal.rs` | ported | |
| `backlog.ts` | `features/terminal/backlog.rs` | ported | |
| `input.ts` | `features/terminal/input.rs` | ported | |
| `output-batcher.ts` | `features/terminal/batcher.rs` | ported | 首批立即发；连续输出 16ms 限速；达到上限立刻发 |
| `runtime.ts` | `features/terminal.rs` | ported | |
| `shell.ts` | `features/terminal/shell.rs` | ported | pwsh / ComSpec / Git Bash / WSL |
| `terminal-manager.ts` | `features/terminal.rs` | ported | rekey / close 并发屏障（P1 核对） |

## tsp/

| Electron 文件 | Rust 模块 | 状态 | 备注 |
|---|---|---|---|
| `btw-history.ts` | `tsp/btw_history.rs` | ported | |
| `session-extras.ts` | `tsp/session_files.rs` | ported | |
| `session-figures.ts` | `tsp/figures.rs` | ported | |
| `session-file-reader.ts` | `tsp/session_files.rs` | ported | 每次全量重读（P1 缓存） |
| `session-files.ts` | `tsp/session_files.rs` | ported | |
| `session-tree-file.ts` | `tsp/session_files.rs`、`features/history/session_tree.rs` | ported | |
| `stream.ts` | `tsp/parser.rs` | ported | |
| `subagent-file.ts` | `tsp/session_files.rs`、`features/history/subagent.rs` | ported | |
| `subagent-revival-watch.ts` | `tsp/subagent_revival.rs` | ported | |
| `tsp-session.ts` | `tsp/session.rs` | ported | 退出边界一次交付 + 进程代数 |

## update/

| Electron 文件 | Rust 模块 | 状态 | 备注 |
|---|---|---|---|
| `instance.ts` | `features/update.rs` | ported | |
| `local-feed.ts` | `features/update.rs` | ported | |
| `service.ts` | `features/update.rs` | ported | 安装未本机点过 |

## usage/

| Electron 文件 | Rust 模块 | 状态 | 备注 |
|---|---|---|---|
| `db-worker-client.ts` | `features/stats.rs` | ported | stats.db 单飞 |
| `db-worker.ts` | `features/stats.rs` | ported | |
| `heatmap.ts` | `features/usage.rs` | ported | 365 天热力图 |
| `stats-schema.ts` | `features/stats.rs`、`features/usage.rs` | ported | |
| `usage-service.ts` | `features/usage.rs` | ported | |

## window/

| Electron 文件 | Rust 模块 | 状态 | 备注 |
|---|---|---|---|
| `app-protocol.ts` | `lib.rs`、`previews.rs` | ported | `tauri://localhost` |
| `hide-on-close.ts` | `lib.rs` | ported | × 只隐藏 |
| `main-window.ts` | `lib.rs`、`window_state.rs` | ported | |
| `orphan-guard.ts` | `process.rs`、`tasks/pool.rs` | needs review | 无同名 guard |
| `preview-protocol.ts` | `previews.rs` | ported | iframe 帧级导航守卫未接（P1） |
| `security.ts` | `lib.rs` | ported | 权限回调全 Deny |
| `show-window.ts` | `lib.rs`、`commands/app.rs` | ported | |
| `shutdown.ts` | `lib.rs`、`process.rs` | ported | 幂等退出链 |
| `taskbar-progress.ts` | `lib.rs`、`window_state.rs` | ported | 只按 running |
| `tray-model.ts` | `lib.rs`、`window_state.rs` | ported | 动态菜单签名 |
| `tray.ts` | `lib.rs`、`window_state.rs` | ported | 原生点击已人工验证 |
| `web-frames.ts` | `previews.rs`、`lib.rs` | ported | 顶层导航 + 子框架导航守卫;每个文档注入 Esc 转发,web 节点按焦点退出交互 |
| `window-state.ts` | `window_state.rs` | ported | 共用文件锁 |

## workflows/

| Electron 文件 | Rust 模块 | 状态 | 备注 |
|---|---|---|---|
| `plugin-status.ts` | `features/workflows.rs` | ported | 活跃状态 watch |
| `workflow-settings.ts` | `features/workflows.rs` | ported | |
| `workflow-watch.ts` | `features/workflows.rs` | ported | 每秒轮询 run 记录 |
| `workflow-web-console.ts` | `features/workflows.rs` | ported | |

## 顶层

| Electron 文件 | Rust 模块 | 状态 | 备注 |
|---|---|---|---|
| `index.ts` | `main.rs`、`lib.rs`、`instance_lock.rs` | ported | 应用入口 / 按 userData 的单实例 / 初始化 |
| `vite-raw.d.ts` | — | n/a | TypeScript 构建类型声明 |

## 本轮（fixture 回放）新增覆盖

`src-tauri/src/tsp/parity_fixtures.rs` 新增参考版逐帧回放测试：

| 夹具 | 对照参考用例 | 覆盖 |
|---|---|---|
| `task.jsonl` | `tsp-task-status.test.ts` | 144 条文档消息；idle → running → idle 分段；`hasRunningWork` |
| `ask.jsonl` | `tsp-task-status.test.ts`、`tsp-gate.test.ts` | needs_you 分段、问题标题、`findMessageTarget = Ask` |
| `ask-multi.jsonl` | `tsp-ask-gate.test.ts` | 提问门出现 / 提交后恢复可发送 |
| `approval.jsonl` | `tsp-task-status.test.ts`、`tsp-gate.test.ts` | 审批分段、`Allow tool: bash`、审批期间 Ready(approval) |
| `queue-esc.jsonl` | `tsp-queue-restore.test.ts` | 排队区存在期间输入框为空；Esc 后恢复原文 |
| `image-attach.jsonl` | `tsp-image-paste.test.ts` | 待发送图片 0 → 1 → 0 |
| `composer-modes.jsonl` | `tsp-composer-facts.test.ts` | plan / vibe / loop（iterations、duration）模式序列 |
| `composer-loop.jsonl` | `tsp-composer-facts.test.ts` | loop 状态与扩展状态序列 |

仍未回放：`tsp-render` / `doc` 系列与 `tsp-*` 其余夹具（btw、goal、picker、session-tree、context-report 等）在
各自模块单测里已有覆盖；参考版还有 `tsp-user-messages`、`tsp-tool-runs`、`tsp-todos`、`tsp-last-answer`、
`tsp-subagent-file` 等渲染侧用例，主进程只覆盖派生输入，不在本表范围内。
