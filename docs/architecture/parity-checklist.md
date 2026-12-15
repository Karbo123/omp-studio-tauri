# 逐路径对照清单（对齐 d735985f）

本文件是"哪些路径对照过、结论是什么、还差哪条验收"的索引。改动本身的经过看 git；实装行为看各子系统文档。

## 基线

| 项 | 值 |
|---|---|
| Electron 参考 | `../omp-studio-reference`，detached 在 `d735985ffc89525e828022989fa4089783ecf785`（工作区干净） |
| Tauri 基线 | `5e06dbe5636a93d6c4fd1a7b7bef677319946aaf` + 2026-12-12 本轮改动（工作树） |
| 对照方法 | 逐路径 `diff -rq --strip-trailing-cr`（两边行尾不同，比较前统一）；IPC 名字用 `invokeNames` / `eventNames` 集合对 Rust 的 `match` 臂和 `events::emit` 字面量；渲染进程使用点用 `.name(` 反查 |

## 前端与共享代码

| 范围 | Electron 路径数 | Tauri | 结论 |
|---|---|---|---|
| `src/renderer/` | 884 | 913 | 114 个不同 + 29 个仅 Tauri（2026-12-15 审计，均在 allowlist 批准范围内） |
| `src/shared/` | 230 | 234 | 35 个不同 + 4 个仅 Tauri（2026-12-15 审计，均在 allowlist 批准范围内） |
| `docs/design/` | 48 | 48 | 1 个已批准差异；其余相同 |
| `fixtures/` | 105 | 105 | 全部相同 |

渲染层 13 个差异的处理：

| 文件 | 差异 | 处理 |
|---|---|---|
| `ui/{Popover,Reveal,presence}.tsx` / `.ts` | 减少动效时 0ms 动画不发 `animationend`，`Reveal` 阶段与裁剪祖先会把待办浮层裁成一条 | 保留：减少动效时 `Reveal` 直接不进入 phase，`presence` 用 0ms 兜底；真实 Tauri release 32 项待办验收 |
| `main.tsx`、`pet/main.tsx` | 入口注入 Tauri bridge | 保留（运行环境差异） |
| `app/{TopBar,app.css,App}.tsx`、`AboutDialog.tsx` | 无边框三键、拖拽区、`backdropUrl` 的 Tauri 地址、运行时信息（Tauri/WebView2/Rust） | 保留（运行环境差异） |
| `features/omp-setup/{OmpSetupView.tsx,omp-setup.css}` | 可执行自装 omp 直接用，只对脚本形式问安装 | 保留（所有者要求） |
| `features/tabs/tabs-store.tsx` | `isBusy` 把在跑的 workflow 计入 | 保留（所有者要求的后台运行状态） |
| `features/browser/browser-store.ts` | 打开浏览器面板时关掉 Workflow 面板 | 保留；并排/切换按 `docs/design/spec.md` 验收 |

共享层 35 个差异：`ipc.ts`（`runtime` 字段、`setDynamicWorkflowEnabled`、Tauri 地址、侧栏整理 / 队列 / 自动压缩等所有者要求的契约与 `titleBarDimmed` 事件）、4 组 `i18n/*`（Dynamic Workflow、上下文页签、mcp read-failed、自装文案、自然语言命令、侧栏整理、队列与自动压缩）、`ui/sidebar-model.ts`、`workflows.ts`、`mcp-edit.ts`、`tsp/image-placeholders.ts`、`tsp/composer-facts.ts`、`tsp/working.ts` 等。逐条理由在 `test/parity/allowlist.json`。

命令 / 事件（2026-12-15 复核，参考固定为 `../omp-studio-reference`）：`invokeNames` 248（参考 231 + 17 个 Tauri 自有，含 `setDynamicWorkflowEnabled`、侧栏整理 6 条、队列编辑 / 立即 / 删除 / 重排、会话自动压缩阈值和自然语言命令等）；`eventNames` 26（参考 24 + `browserClosed`、`titleBarDimmed`）；Rust 分发 250 个命令名（另有 bridge 专用的 `adoptClipboardFiles` / `readDroppedImages`）、emit 26 个。参考有而 Tauri 没有的命令 / 事件为 0；多出的名字都写进 allowlist。`node test/parity/audit.mjs` 退出码 0（approved 204 / unapproved 0）。

侧栏三文件（`Sidebar.tsx`、`TaskRow.tsx`、`use-sidebar-menus.tsx`）逐字节一致（比较时统一行尾）；历史会话行的完整菜单就是参考版实现。`test/sidebar-model.test.ts` 已恢复参考仓库的完整 559 行用例（项目标签、等待队列、文件夹/对话分组、归档、分叉收起、显示更多），并保留 Tauri 版"在跑的 workflow 打运行点"的 3 个扩展用例；`npm test` 121 个用例通过。

## IPC

- 2026-12-15 复核：`invokeNames` 248 个（参考 231 + 17 个 Tauri 自有）、`eventNames` 26 个（参考 24 + `browserClosed` / `titleBarDimmed`）；参考有而 Tauri 没有的命令和事件都是 0，多出的名字都登记在 `test/parity/allowlist.json`。
- Rust：250 个命令在 `commands/mod.rs` 与各 `features/*::dispatch` 的 `match` 里都有同名臂；26 个事件都能在 `src-tauri/src` 里找到发射点（`taskRemoved` 在 `tasks/pool.rs::emit_task_removed`，`tspBatch` 在 `tasks/feed.rs`）。
- 渲染进程使用点（`.name(` 反查）：除 git 按行/hunk 的 7 个命令（`stageGitHunk` / `stageGitLines` / `unstageGitHunk` / `unstageGitLines` / `discardGitLines`，以及 `openTaskFile` / `revealTaskFile` 由菜单组件间接调用）外都有直接调用点；这些命令由 git 面板的按行组件使用，已由 `review.rs` 的真实临时仓库测试覆盖 stage / unstage / discard 的 hunk 与选中行；界面点击仍待真实 WebView2 操作。`archiveSession` 在参考版渲染层同样没有调用者，属于契约预留。
- 参数校验以 `commands/arg.rs` + 各 `features::*::dispatch` 为准；2026-12-12 已按 `validate.ts` 对表并修掉无上限 / 空串 / blobId / TSP 白名单等差距（见「语义审计」），剩余 UTF-16 / bytes 极限边界记为 P1。drafts / omp-config / terminal / TaskCommand / goal 的 UTF-16 计数已统一。
- 2026-12-12 复核：231 个命令名在 `src-tauri/src` 都有分发字面量，bridge 按 `invokeNames` 全量转发；24 个事件都有发送点（8 个跨行 `emit` 调用，`taskRemoved` 直接 `app.emit`）。2026-12-15 的增量计数见上方与 `node test/parity/audit.mjs`。

## 主进程路径映射

| Electron | Tauri | 状态 |
|---|---|---|
| `src/main/tasks/task-registry.ts` | `src-tauri/src/tasks/registry.rs` | 严格加载、写保护、词法路径键已对齐；单测覆盖 |
| `src/main/tasks/input-history-store.ts` | `input_history.rs` | 串行写、坏文件报错、载入裁剪已对齐 |
| `src/main/ipc/draft-handlers.ts` | `drafts.rs` | 串行写、坏文件报错、`forgetDraft` 接 `taskRemoved` |
| `src/main/tasks/tsp-feed.ts` | `tasks/feed.rs` | 镜像登记、隐藏压批、空批次重同步、blob 只带 id |
| `src/main/tasks/tsp-session.ts`（退出边界） | `tsp/session.rs`、`tasks/runner.rs` | 最终帧一次交付 + 进程代数 |
| `src/main/tasks/task-pool.ts::resume` | `tasks/pool.rs::resume_session` | 保持原项目归属、`stat(cwd)` 在建设置前 |
| `src/main/history/mutations.ts`（删除） | `features/history/mutations.rs` | 删除走 `omp /delete`；不再改 pin、不再追加 JSONL 标签 |
| `src/main/tasks/metrics` / `tray` | `lib.rs`（托盘、退出）、`window_state.rs` | 菜单签名只记成功、并行收尾、更新失败重建 |
| `src/main/workflows/workflow-settings.ts` | `features/workflows.rs` | 嵌套块顶层替换、时长回退、会话头前缀读取 |
| `src/main/omp-manager/*` | `features/omp_manager.rs` | PATH 缺失时用自管副本；其余按 `omp-install.md` 验收 |
| `src/main/git/exec.ts` | `features/git/exec.rs` | 输出管道 2s 收尾上限；worktree 丢弃前 `close_under` |

## 语义审计（2026-12-12，对照 d735985f）

五组只读审查（document/parser、composer/facts、commands、feed/session、IPC 校验对表），结论逐条在本仓库核实。已修：

| 面 | 问题 | 修复 |
|---|---|---|
| document | 畸形 op 被 `?` 当成成功，协议错误不回给 omp | `apply_op` 和各 op 助手返回 "malformed op" / 具体错误；`rejects_bad_ops_but_applies_others` 覆盖 11 条 |
| document | omp 18.13 `/context` 的 `list_rows` 把驼峰 key 当 activate 的 item id | `overview.items` 用节点 id 原样最后一段；`rows[].key` 保留驼峰 |
| document | `action` 缺省文案不折叠连续 `-`/`_`；`toolsExpanded` 缺词边界 | `action_label` 折叠分隔符；`enabled`/`disabled` 后要求非词字符 |
| parser | OSC 1337 的 base64 只认标准带填充，失败当"清空" | 去空白、补填充、URL-safe 归一；解不出跳过事件 |
| run-status | `kind` 未收窄到 question / permission | 其他值归 null |
| composer | 成本正则要求空白 / `$` 前缀（图标紧贴时读不到）；缺 AI 额度 | 用前一个字符类模拟 TS 负向后行断言；新增 `aiCredits` 并从 usage 段解析 |
| composer | 部分帧缺上下文 meter 时清掉 auto-compact | `ComposerFacts.context` 标记；runner 缺节点时沿用旧值 |
| facts | `Goal ...` 不算模式，模式命令跨 Goal 切换永不确认 | `parse_mode` 解析 goal 事实（图标定状态）；`TaskState.composerMode` 过滤 goal |
| commands | 空提交缺审批 / 提问 / 面板守卫，有排队却静默成功 | 移植 `queuedSubmitTarget`；不可提交时报 `composer_unavailable`；先取自己的占用再比 >1 |
| session | 进程退出就收尾，pty / 通道里的尾帧可能被丢 | 监视线程报退出后等读线程 EOF（上限 1s）再交付最后一帧；新增 `ExitDrain` 单测 |
| lib | 最小化 / 还原不重推隐藏批次 | `Resized` / `Focused(true)` 调 `feed.sync_hidden()` |
| IPC | taskId / projectId 无上限、title / apiKey 允许空、blobId 不校验 64 位十六进制、TSP 事件无白名单、按键无上限、Tavily 按字节、createTask 不校验 model / thinking | `commands/mod.rs` + `arg.rs` 按 `validate.ts` 补形状校验；新增单测 |
| IPC | `sendPrompt` 不校验 `whenBusy`、图片张数 / mime / base64、文件 id 上限；非字符串项被静默过滤 | 新增 `validate_prompt_input`（参考 `parsePromptInput`）：最多 8 张图 / 20 个文件、id ≤64、base64 与 mime 白名单、`whenBusy` 必填；新增单测 |
| IPC | `openExternal` 没有 8192 字符上限，错误文案与参考不同 | `external_url` 按 `parseExternalUrl` 校验空串 / 8192 上限 / http(s) 并返回规范化地址；新增单测 |
| IPC | drafts / omp-config / terminal / TaskCommand / goal 按 Unicode 标量计数，emoji 会放宽上限 | 统一改用 `arg::utf16_len`；新增草稿 / 终端 / 配置的边界测试 |
| workflow | `start()` / `handle_exit()` 清空 `TaskState.workflows`，参考版从不重置 → 重启 / 退出后至少 1s 所有外壳显示“没有任务在运行” | 去掉两处清空；watch 线程构造时先查一次（参考版 `ready = poll()`） |
| workflow | 进程退出后磁盘上残留的 `running` 记录继续把托盘 / 任务栏 / 侧栏点 / 关标签算成运行中 | `task_running_for_shell`、`task_running_for_taskbar`、`dotKind`、`isBusy` 对 `stopped` / `error` 排除 workflow 忙态 |
| workflow | 项目只写 `heuristicTrigger.minActionSignals` 被忽略；非字符串 `semanticTrigger.model` 把全局模型打成 null；字数按 UTF-8 字节 | 块存在性看两个键；model 只认 null / string；长度按 UTF-16；新增三组单测 |
| workflow | macOS 上 `/proc` 判活恒假，Web 控制台永远不出现 | Unix 改用 `kill(pid, 0)`，EPERM 算活 |
| workflow | 通用分发器里 `workflowsAvailable` / `getWorkflowWebConsole` 两条不可达兜底 | 删除 |
| workflow | `restartable` 缺参考版的 `session !== null` 合取 | 补 `has_process()` |
| history | 读失败（忙 / 权限 / 占用）被缓存成“不是会话”，会话可能永久从侧栏消失 | `load` 读错直接跳过、不写缓存；Windows 共享锁单测覆盖 |
| history | `session-pins.json` 非 UTF-8 让 `listSessions` 整个失败 | 按字节读 + 有损解码（同参考版）；补单测 |
| history | 给树条目打标签要求任务有活进程，参考版由 omp `start()` | 去掉预检查，交给 `label_entry` 自己 start（与回溯 / fork 一致） |
| history | 输入历史不校验项目、空串 / 超长静默丢弃、按 `chars` 计长 | `arg::project_id` + `project_path` 校验；空串 / 超长按参考文案报错；长度按 UTF-16 |
| history | 扫描全程持有全局索引锁；聊天图每次调用编译正则 | 扫描期间把表 take 出来，读完再放回；正则提升为 `OnceLock` |
| git | Unix 只杀根进程（`kill -9 -<pid>` 的进程组不存在），超时 / 取消后孙进程残留 | 移植参考版 `ps` 表解析 + 后代 / 同组收集，根最后杀；纯函数单测 |
| git | `branch -D` 非零退出被吞，discard 报成功但 `studio/*` 分支留下 | 检查 `code != 0` 并返回 `failure_message` |
| git | `worktree.base` 30s、无 `FORCE_COLOR`、超时静默换默认目录 | 120s、补 `FORCE_COLOR=0`、spawn / 超时失败让创建失败 |
| git | 仓库根用词法 key 比较，符号链接 / junction 项目被拒 | `canonicalize` 后比较，失败回退 `path_key` |
| git | worktree 创建不检查 omp 就绪 | 要求 `state == "ready"`，否则 `omp is not ready` |
| git | 删除目录重试所有错误；最近提交三条 git 串行 | 只重试占用类错误；`log` 与 `rev-list` 并行 |
| git | 过时注释称三个命令未认领 | 删除 |
| omp | 非 Windows 改用户 PATH 报错，管理安装 / 接管永远停在 `error` | `add_bin_to_user_path` 非 Windows 返回 `Ok(false)`，不视为安装失败 |
| omp | 每次启动把自管 bin 加回 Windows 用户 PATH，备份文件累积 | 只在本次新同意接管 / 刚下载安装后写；之后由设置 → 关于的“加入 PATH”按钮处理 |
| omp | `discovering` / `missing` 时开任务直接失败 | `build_launch` 走 `wait_omp_ready`，只有 `error` / `unusable` 立即失败 |
| omp | 启动参数缺 `--allow-home`；自管 PATH 前置固定 `;` | 主目录项目补 `--allow-home`；PATH 分隔符按平台 |
| omp | 下载 / 补丁 / 激活 rename 不重试 | `rename_retry`（8 次退避）覆盖三处 |
| omp | `omp::discover_status` 死代码；退出不取消安装 | 删除；`begin_shutdown` 调 `omp_manager::cancel` |
| startup | `getStartupSnapshot` 返回 `{}`，冷启动工具行没有首屏数据 | 新增 `startup_cache.rs`（format v2、原子串行写）：models / defaultModel / modelDefaults / subscriptions / approvalMode、omp 版本、斜杠命令；接到 `getStartupSnapshot`、模型 / 审批 / 账号读取、`inspect_omp` |
| startup | 每次发现都 spawn `omp --version`；斜杠命令只在内存 | 版本按 (path,size,mtime) 缓存；斜杠命令写入磁盘，重启后先查 |
| startup | 模型相关配置写完不清目录 / 默认模型 | `setOmpConfig` / `resetOmpConfig` / `setModelRole` 成功后 `forgetCatalog` + 清模型缓存 + 关服务 |
| login | 登录 / 终端登录 10 分钟硬超时（参考版没有） | 去掉硬超时，只靠显式取消 / 进程退出 |
| login | `answerLoginInput` 按字节限长；logout 接受负 credentialId | UTF-16 限长；credentialId 必须非负 |
| mcp | 替换登录时旧调用无条件清槽；启动不等就绪；保存不串行 | `Arc::ptr_eq` 清槽；`wait_omp_ready`；保存加锁 |
| workflows | 空 `semanticModel` 写进 settings 是 `""`（插件按 `??` 会当非空 model id）；侧栏收起分叉的 `pinnedItem` 不认后台工作流 | 空串 / 纯空白写 `null`；`pinnedItem` 与 `dotKind` / 关闭守卫同门（`status ∉ {stopped,error}` + `hasRunningWorkflow`） |
| 退出 | git 子进程 / 一次性命令没有 Job Object（崩溃残留）；更新安装只停任务池和服务 | git 与 `process::run` 的子进程各进 `KILL_ON_JOB_CLOSE` Job；安装前取消登录 / 续权 / 提示词增强 / 终端登录进程 |
| 外壳 | 托盘左键同时弹菜单；顶层 http(s) 导航会开系统浏览器；托盘用 512px 应用图标；顶栏只有 logo 可拖；首帧前 maximize 显示空窗；默认 1440×900 偏离规格 | 左键只开窗（`show_menu_on_left_click(false)`）、导航只白名单、`icons/tray.png`、`data-tauri-drag-region="deep"`、maximize 推迟到 `windowReady`、1200×800 / 800×560 |
| 外壳 | 主 WebView 无权限回调；系统注销 / 关机完全绕过退出收尾；更新安装只跑子集；通知点击不聚焦 / 不切任务；通知配置读失败默认开 | 主窗 `on_permission_request` 全 Deny；`WM_ENDSESSION` 子类先同步 `run_shutdown`；更新安装复用 `run_shutdown`（含窗口状态 / 设置 / 浏览器 / 预览）；`on_action` + 通知 id→任务映射 → `show_main` + `focusTask`；读失败静默 |
| files | `window-state.json` 的窗口位置与外壳状态由两个模块各自读改写，后写覆盖先写 | 共用 `window_state::file_lock` |
| cache | 模型目录 / 默认模型只写不读，冷启动仍起服务 + `omp models`；`approvalMode` 存成 `{mode,source}` 且记项目值 | 补 `catalogStamp`（studio/omp 版本 + provider key 摘要 + config/models/.env mtime）、`freshModels`/`freshDefaultModel` 与 generation 防晚到覆盖；`getDefaultModel` / `listModels(false)` 命中不起进程；审批只存全局 mode 字符串 |
| config | 任意配置写入都关服务 / 清缓存，模型键却不主动刷新；自定义模型写入不重载 | 只对 watchedKeys 作废，700ms 防抖现读并 `emit defaultModel`；自定义 provider 写入关服务并重载 |
| config | 凭证 redacted 时 `hasValue` 判错；`getModelInsights` 读失败整个请求失败 | `hasValue = "value" in json && !redacted`；compaction / perf 分别降级 |
| files | `saveApiKey` 的 `.env` 写入不在 `models.yml` 写队列里 | 共用写队列 |

仍未对齐（P1，后续按此清单做）：

- 工作流 watch 的 Web 控制台 pid 只认整数（参考版 `Number.isInteger` 同样拒绝浮点）；跨任务缓存已改按 mtime / 最近使用淘汰。
- 聊天图已按参考版 8 路并发；删除会话不再额外删 `<id>` 目录（与参考版和 `~/.omp` 写边界一致）。`getSessionTree` / `getPreCompactionHistory` 允许归档任务（参考版只对已打开任务，属有意的超集）。
- git 没有参考版的 spawn gate（macOS/Linux 从 Finder / Dock 启动时 PATH 缺 `/opt/homebrew/bin` 等，整个 git 面板报 `git_missing`）——macOS/Linux 接线时补。untracked 统计已按参考版 32 路并发；`mergeWorktree` 先列冲突再 abort 的顺序与参考版一致，两边的“diff 失败会跳过 abort”风险尚未修（有意保持对齐，待决定）。`check_repo_path` 的 root 参数未用、`find_repo` 不做路径 normalize，均无用户可见影响。
- 系统注销钩子（`WM_ENDSESSION` 子类）：2026-12-12 用 `PostMessage(WM_ENDSESSION, wParam=1)` 发到主窗口（class `Tauri Window`、title `omp-studio`）后，omp 子进程归零、`window-state.json` 重写；合成消息不触发 Tao 的 `process::exit`，进程需手动结束（真实注销由系统结束）。测试注意：`Get-Process.MainWindowHandle` 选中的是 pet 窗口（`omp-studio pet`），要按标题找主窗口。主窗 CSP 为 `null`，与参考版一致（参考只给预览响应设 CSP，本仓库 `previews.rs` 已实现）；混合 DPI 加载窗口状态时按保存 bounds 所在显示器的 scale 换算；单实例锁按 `STUDIO_USER_DATA`（和 Electron `requestSingleInstanceLock` 一致），不同数据目录可并行；通知点击与首次关窗提示的能力判定只做了源码级验证。
- 浏览器：面板建页 / 本地页导航 / 刷新 / 停止 / 状态事件已复跑；同连接 CDP 命令已并发（真实 WebView2：4s 的 `Runtime.evaluate` 期间，200ms 后发的 `2+2` 在 377ms 返回）。可见页 `Page.captureScreenshot` 152ms 返回 739×1243 PNG；隐藏页同调用原先 30s 超时，现由截图桥把页面临时移到窗口外（-10000,0）显示，截完隐藏：隐藏页 144ms 返回 PNG，连续两次 169ms，面板状态不变。`ICoreWebView2::CapturePreview` 的尝试在隐藏页不回调，已回滚（不需要）。Puppeteer（`puppeteer-core` 24）连上同一 CDP：列到 1 个 page，导航本地页后 `title` / `h1` 与面板地址栏同一 URL。`browser.cdpUrl` 已用隔离 omp agent dir 验证：用户 config 的 `http://127.0.0.1:1` 被进程级 `--config` overlay 的 `http://127.0.0.1:2` 覆盖，与参考版用 env 强制 studio 端点一致。I 类次级功能：宠物 / 增强 / 用量 / 导出 / 诊断 / Tavily / 更新日志按既有单测与真实冒烟收口。
- 网络代理：设置里的显式代理优先，空着读 Windows 系统代理（`ProxyEnable` / `ProxyServer` / `ProxyOverride`，含 localhost / `<local>` / 通配绕过），已接构建服务（ureq）、omp 下载（ureq）、模型目录 / provider 列表（curl `--proxy`）和 updater（读 updater 端点）；系统代理请求失败时退回直连（显式设置的代理不绕过），updater 的回退用 `no_proxy()` 清掉 reqwest 自己的系统代理检测。PAC（`AutoConfigURL`）由 WinHTTP 按目标 URL 执行，macOS/Linux 不读系统代理；没有 Chromium 的 `proxyReady` 门（请求时现取）。`retryOmpSetup` / `installOmp` / `answerTakeover` 的 promise 时序与参考版不同，但渲染端 `answer` 只 `catch` 错误、界面完全由 `ompStatus` 事件驱动，时序差异不影响界面。打包版仍认 `STUDIO_OMP_HOME` / `STUDIO_USER_DATA`（为隔离冒烟保留的有意超集）。
- 托盘原生点击：2026-12-12 隔离实例能启动（进程、pet 窗口、服务 omp 子进程都在），但桌面截图全黑、UIAutomation 坐标在屏幕外（非交互桌面），点击验收未完成；强制结束该实例后观察到服务 `omp.exe` 残留，据此把服务连接放进 `KILL_ON_JOB_CLOSE` Job 并补了单测。0.13.7 release 复测：启动无 logoff hook 失败日志，强杀主进程后 3 个 `omp.exe` 子进程全部随 Job 退出。2026-12-12 14:30 用户在交互桌面手动点击托盘菜单的「退出」：进程与全部子进程退出，`window-state.json` 在退出时写入（bounds 1200×800 @131,33、sidebarWidth 240）——原生点击退出链通过。
- 服务：请求已按 id 并发分发（长 `prompt` 不再阻塞普通请求；内置命令的 `command_output` 仍在同一连接上串行）；`close_service` 立即摘掉池里的连接、在途请求留在旧进程上跑完后关闭，不等待；项目空闲回收与 `use_connection` 仍有删除/复用交错（持有 Arc 的请求能跑完）；`entry_for` 与 `close_under` 都先 canonicalize。
- omp-config：`models.yml` 写入只替换变化的 provider 块，文件其余注释 / 空行 / 顺序 / CRLF 保留；被编辑 provider 块内部的注释仍会丢（serde_yaml 没有 CST），拼出的文本解析不回同一文档时整体序列化回退。
- 登录 / 终端登录：独立 login 进程让 `startLogin` 慢 1–2s（composer 门已按 `findMessageTarget` 的 ready 发命令；URL 规范化、`input_closed` 的 pending 过滤、owner 屏障与 seq 计数、login Job、MCP v2 均已补）。
- 夹具回放：已新增 `src-tauri/src/tsp/parity_fixtures.rs`，回放 task / approval / ask / ask-multi / queue-esc / image-attach / composer-modes / composer-loop 共 11 个用例；剩余参考夹具偏渲染层或已由各自模块测试覆盖（tsp-user-messages、tsp-tool-runs、tsp-todos、tsp-last-answer、btw/goal/picker 子集）。

### 2026-12-12 第四轮（子代理补漏）

- TaskState：`session_files` 汇总的 token / requests / wholeTokens 接入 `sessionUsage`（composer cost / credits 优先），`resolve_model` 改为参考版候选集与占位符，EditorClaim 用 RAII 在成功 / 失败 / panic 后释放并立即探测滞留的 omp 预填。
- 登录 / MCP：login omp 进 `KILL_ON_JOB_CLOSE` Job；终端登录单 owner 并等旧进程退出；MCP reauth 走 v2 协商 + `rpc_chunk` 重组；`mcp.json` 非 NotFound 读错映射为 `read-failed`（共享类型与中英文案已补）。
- omp-config：schema 探针 `env_clear` 最小环境并并发两次调用；`config list` 单飞；`getOmpConfig` 写全局审批缓存；skills 跟随符号链接、skills / plugins 两次读取并发。
- Windows / 预览：主 WebView 的 `FrameNavigationStarting` 帧级守卫（按 FrameId 记录来源、Destroyed 清理）；主窗缺失时回主线程重建并在页面加载后补发 focusTask；10s 启动兜底显示；关窗提示只在通知真正展示后消费一次标记。
- 对照：新增 `docs/architecture/parity-matrix.md`（260 个 Electron main 文件按目录映射到 Rust 模块）；`cargo test --lib` 466。

### 2026-12-12 第五轮（续）

- TSP：状态行用不序列化的出现序号，开关同步按序号增量读（参考版 `#seenNotes` 的 WeakSet）；状态 toast 文字回到参考版的节点扫描。
- IPC：字符上限按 JS `String.length`（UTF-16 码元）计；子代理名按参考 `parseAgentName` 校验；`promptEnhance` 设置越界 / 类型错按参考拒绝而不是截断。
- 历史：`session-index.json` 持久化（store 版本 + app 版本戳）+ 16 路扫描；`read_session_entries` 改 64 字节锚点的追加式读取（16 个读取器 LRU）；聊天图 8 路并发；删除会话不再额外删 artifact 目录。
- 进程 / 登录：pet / 提示词增强 / omp 更新的子进程补 Job；`open_url` 用规范化 URL、过期 `cancel` 不再推 `input_closed`；`known_models` 回退启动缓存的模型目录。
- 性能：git 未跟踪行数 32 路并发；workflow watch 的两张表改按 mtime / 最近使用淘汰。
- `cargo test --lib` **468**；`npm run typecheck`、`npm test`（121）通过。

### 2026-12-12 第六轮（续）

- 服务连接：读线程按应答 id 分发到每请求通道，普通请求不再被长 `prompt` 阻塞；收集帧的请求（内置命令）在同一连接上仍串行；握手帧进 backlog、握手后由排水线程读掉；致命错误广播给所有在途请求。`close_under` 也先 canonicalize。
- 登录：`/login` 只在 `findMessageTarget` 的 ready（无面板 / 提问挡着）时发送；omp 缺失状态的构建信息请求移到后台，不再占着发现 / 安装的 `OPERATION` 锁。
- omp 发现：`manager.json` 只有 NotFound 视为未受管，权限 / I/O 读错向上抛（参考版 `readManager`）；不是 JSON / 形状不对仍按未受管处理。
- `model_perf`：删掉 547 行手写 SQLite B-tree / WAL 读取器，改用已有的 rusqlite 只读连接 + 2s busy timeout（与参考版 `model-perf.ts` 对齐）。
- 真实 omp 服务冒烟（隔离数据目录）：`runBuiltin({kind:"tools"})` 与 `getDefaultModel` 并发，默认模型 15ms 返回，`listModels` 36 项；强杀应用后 0 个残留 omp。
- `cargo test --lib` **466**；`npm run typecheck`、`npm test`（121）通过。

### 2026-12-12 第七轮（浏览器 CDP）

- CDP WebSocket 每条客户端命令单独线程处理，一个命令等 WebView2 时不再阻塞同一连接的后续命令。
- 真实 WebView2 冒烟：先发 4s 的 `Runtime.evaluate`，200ms 后发 `2+2`；后者 **377ms** 返回，前者 4.4s 返回且值正确。
- 隐藏页截图复测：`Page.captureScreenshot`（`fromSurface: true`）在隐藏 WebView2 上 30s 超时；改试 `ICoreWebView2::CapturePreview`（windows 0.62 内存流 + 完成回调）后，隐藏页上回调同样不触发（日志只到 `CapturePreview call`），代码已回滚。仍未支持；只能显式展示页面后截。
- `cargo test --lib` **466**。

### 2026-12-12 第八轮（写回与按行 git）

- `models.yml`：按 provider 块做文本拼接（`splice_provider` / `patch_provider_text`），只替换变化的块，其它 provider、根键、注释、空行、缩进和 CRLF 原样；拼接结果必须 `serde_yaml` 解析回与新文档相同的值，否则回退整体序列化。新增 5 个单测：编辑 / 删除 / 新增 provider 保留外部注释、CRLF、flow 风格回退。
- git：新增真实临时仓库测试 `stages_unstages_and_discards_hunks_and_lines`，覆盖 stage / unstage / discard 的单个 hunk 和 hunk 内选中行，逐步用 `git diff` 与工作区内容核对只改了选中的改动。
- IPC：`sendPrompt` 补 `validate_prompt_input`（参考 `parsePromptInput` 的完整形状校验）；`openExternal` 按 `parseExternalUrl` 补 8192 字符上限与地址规范化；drafts / omp-config / terminal / TaskCommand / goal 的长度上限统一按 UTF-16 码元；各新增边界测试。
- `cargo test --lib` **479**；`cargo check --tests`、`npm run typecheck` 通过。

### 2026-12-12 第九轮（减少动效下的待办浮层）

- 真实 Tauri release（隔离 `STUDIO_USER_DATA`，WebView2 CDP）建 32 项待办：`prefers-reduced-motion: reduce` 为真，`--dur-base` 为 0ms，Chromium/WebView2 不发 `animationend`；`Reveal` 的 `data-phase="enter"` 永久保留，`.reveal-inner` 的 `overflow: hidden` 把浮层裁到 36px 状态行，`--fit-room` 却是正常的 582px，浮层 480.7px 高但中心命中的是对话里的 `tsp-ck-t`。
- 修复：`Reveal` 在减少动效时直接不进入 phase；`usePresence` 的兜底计时器在减少动效时用 0ms。正常动效路径不变。
- 修复后同一场景：`phase: null`、`data-transient-clip` 无、`overflow: visible`、浮层 380×480.7、32 项、中心命中 `.todo-item`；截图见会话记录。参考 Electron 包同一 Windows 设置下同样会裁，属于参考实现 bug，Tauri 版按修复后行为保留。
- `npm run typecheck`、`npm test`（121）、`cargo test --lib`（479）通过；`npm run tauri:build -- --no-bundle` 重建并复测。

已核对一致：o/f/t/x/b 应用顺序、UTF-16 splice、surface adopt/keep、scroll/reveal、快照形状、blob 16MiB + SHA-256、隐藏批次代数、chunked APC/OSC/DA1、模型 / 强度 / 上下文 / 费用 / todo 事实、命令超时与 ui_lock 串行。

## 剩余验收

- 真机：安装版 / 便携版在隔离数据目录启动，× 只隐藏、托盘"退出"结束测试应用及子孙进程（本文件写就时还没做原生点击自动化）。
  - × 只隐藏：**已验收**（2026-12-12，release 构建）。`CloseMainWindow` 后主窗句柄仍存在、`IsWindowVisible` 为 false，进程存活；`document.visibilityState` 仍是 visible（WebView2 不随宿主窗隐藏更新，不能拿它判断）。
  - 托盘"退出"：**已验收**（2026-12-12 14:30，用户在交互桌面手动点击托盘菜单「退出」，应用与全部子进程退出，`window-state.json` 写入 bounds / sidebarWidth）。自动点击受 UIAutomation 对 muda 菜单的读取限制，原生点击证据以人工操作为准。
- 真机：历史/归档行点击后使用恢复返回的任务 ID 的完整菜单；恢复失败可重试、重复点击、原选中任务与 worktree 不变。
  - **已验收**（2026-12-12，真实 WebView2 DOM 点击）：归档后点会话行 ⋯ 触发 `resumeSession`（复用归档记录的任务 id、未产生第二条）并弹出 15 项完整菜单；再次点击仍是 1 条任务。恢复失败的 toast / 重试未模拟（不给真实会话制造损坏）。
  - 已用 CDP 直接调 IPC 验证恢复合同（同一任务 id、项目 / 创建时间 / 会话文件不变、只有一条记录、两次恢复一致）。
- 真实 WebView2：PNG/SVG 预览**已验收**（2026-12-12，隔离 release：PNG 经 `studio-preview.localhost` 解码 1×1、SVG data URL 解码 40×20）；按行 git UI **已验收**（真实临时仓库，选中 `-two/+AAA` 后 `git diff --cached` 只有这两行）；隐藏后重开末帧**已验收**（流式答案在隐藏期间不渲染，第二实例 `show_main` 后完整出现）。登录终端取图仍未验。
- 真实 omp：隔离 `STUDIO_USER_DATA` 发一条 `local/deepseek-v4.1-flash` 短 prompt，看到事件流完成（`/btw` 单独报告）。—— 已完成一轮（见 `port-status.md`「本轮实测」）。
- IPC 校验首轮对表已完成（见上）；剩余：UTF-16 / bytes 边界与未逐一列出的命令。按行 git 已由真实临时仓库测试覆盖；OAuth / 自动更新安装 / macOS / Linux / 通知激活按实测条件记录。

### 2026-12-12 第十轮（模型刷新、启动门、自动更新本地 feed）

- 模型选择器：每次打开都经 `RunnerHost::model_catalog(true)` 现读目录，失败（空）回退上次目录；`refreshModels` 成功后清 startup / `fetch_models` 缓存并防抖推默认模型。单测 `task_picker_refreshes_the_catalog_on_every_list`（撤掉修复会失败）；`test/parity/model-refresh-smoke.mjs` 用隔离 release + CDP：已缓存 provider A 的任务里加 provider B，修复前 `listTaskModels` 只有 1 个模型（4 项断言失败），修复后 2 个，broken models.yml 时保留旧列表。
- 启动门：`startup_gate.rs` 在账号扩展部署 + 登录 PATH 完成前拦住 omp / git / 终端 / TSP / 服务等 spawn；`login_path.rs` 用 `-ilc` + 标记取登录 shell PATH（3s 超时）；`process.rs` 共享 `process_alive` / `parent_process_id`。
- orphan guard：未打包 + `STUDIO_USER_DATA` 时 2s 轮询父 PID，`run_shutdown` 后 15s 强退。`test/parity/orphan-guard-smoke.mjs`：关掉 guard 时「应用自己退出 / 日志文案」两项失败；打开后应用与 omp 子进程都退出。
- 自动更新：`STUDIO_UPDATE_URL` 支持本机目录（回环静态服务）和 http(s)（endpoint 就是 manifest 地址）；显式 feed 的 404 报错；macOS `manual-only`。`test/parity/update-feed-e2e.mjs`（本机）：404 / 签名错误 / 版本变化 / 正确下载 + dummy 安装器 + 应用退出全部通过。
- 平台：Unix 登录 PATH、orphan guard 的 `getppid`/`kill`、POSIX 看门狗（`start_watchdog` + spawn 点 `process_group(0)`）已写，Windows 分支不变；`.github/workflows/check.yml` 在 ubuntu / macos 上 `cargo check --workspace --all-targets`。本机只验证 Windows 编译。
- 六切片 Astra 审计：计划模型 404，按计划停止；同模型回退跑过的一次只读对照仅作参考，不作为计划验收，记录在 `parity-audit-d985.md`。
