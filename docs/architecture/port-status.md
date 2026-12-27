# Rust + Tauri 移植状态

参考实现固定在 `../omp-studio-reference`（commit `d735985f`；历史重写前是 `fb33fdc0`，对应的新基点是 `b6eecba7`，两棵树一致）。这份文档只记**现在是什么、还缺什么**；逐项改动看 git。

## 已落地

| 子系统 | Rust 位置 | 验证 |
|---|---|---|
| 任务状态机、TSP 文档、伪终端、Job Object | `src-tauri/src/tasks/`、`src-tauri/src/tsp/` | 现有状态机 / 文档 / 解析单测；真实 omp 任务跑过 |
| 输入框事实解析（循环、压缩、阶段、目标）与卡片派生状态 | `src-tauri/src/tsp/facts.rs`、`composer.rs`、`goal.rs` | 纯函数 / 夹具单测；真实 omp 会话里用过 |
| 输入框占用（editorClaims / takingEditor）与图片发送 | `src-tauri/src/tasks/runner.rs`、`tsp/composer.rs`、`tsp/image_paste.rs` | 真实图片消息发送成功；stop 取回排队消息单测 + 冒烟 |
| 会话文件增量读取、标题 / 备用模型 / 订阅账号 / 用量 / 额外信息 / 图片源码 | `src-tauri/src/tsp/session_files.rs` | 临时文件单测；真实会话文件只读冒烟 |
| 子代理唤醒监听（issue #23） | `src-tauri/src/tsp/subagent_revival.rs` | 单测 + 任务状态接线；候选会话文件与 idle 5s 退避 |
| 门通知（needs_you 系统通知 / soundOnDone） | `src-tauri/src/tasks/gate_notifier.rs` | 单测；任务池接线 |
| git 状态、diff、stage/unstage/discard、提交、push、PR、worktree | `src-tauri/src/features/git*` | 42 个单测 + 真实 git 检查；真实 omp 建 worktree、移除成功；2026-12-12 审计后补：Unix 整棵进程树、`branch -D` 失败、worktree.base 120s、真实路径比较、omp 就绪门槛、删除重试分类、最近提交并行 |
| 会话列表、恢复、归档、会话树、压缩前历史、聊天图、用量、删除 / 标签 | `src-tauri/src/features/history*`、`tsp/commands.rs` | 单测 + 真实 `~/.omp/agent/sessions` 只读冒烟；真实 `/delete` 删掉会话文件；2026-12-12 审计后补：读失败不缓存、pins 有损解码、停在标签自动 start、输入历史校验、索引锁 / 正则优化 |
| `/tree` 回溯、`forkTask` / `forkSession` / `branchTask`、leafOverride | `src-tauri/src/tsp/commands.rs`、`tasks/{runner,pool}.rs`、`history/session_tree.rs` | 分叉点单测；真实 omp 回溯到首条消息后继续对话 |
| 工作流面板：可用性、Web 控制台、触发设置、运行视图 | `src-tauri/src/features/workflows.rs` | 单测（lexical project key、run 去重 / 排序、设置合并、id 形态 parentSession、终态 5 分钟退避）；2026-12-12 审计后补：构造时立即首查、start / exit 保留快照、终止状态不计忙、minActionSignals / 非字符串 model / UTF-16 长度、Unix `kill(0)` 判活 |
| 终端（pwsh / powershell / ComSpec / Git Bash / WSL / POSIX） | `src-tauri/src/features/terminal*` | 24 个纯逻辑单测；真实 pwsh 冒烟（echo 回显）；PATH 前置自管 omp；与参考版逐项核对：`closed` / `shutting_down` 时拒新开、并发 open 持锁共用一次 spawn、rekey / 退订不动进程、`close_task_terminal` 已接 pool 的归档 / 删除 / dispose；空闲后的第一批输出立即发，连续输出按 16ms 限速，达到 64K 码元上限立刻发 |
| omp 设置、模型角色、自定义模型、MCP、Skills、SSH、插件 | `src-tauri/src/features/omp_config*` | 69 个单测；真实 omp 配置 / agent.db 探针；2026-12-12 审计后补：模型目录 / 默认模型输入指纹、watched key 防抖刷新并 emit、自定义模型重载、`.env` 写队列、insights 降级、`hasValue` 对齐 |
| 启动默认值门（startup defaults gate） | `src-tauri/src/features/omp_config.rs` | 单测；TSP 起进程前最多等 15s |
| 启动快照缓存（模型 / 默认模型 / 项目默认值 / 订阅 / 审批 / omp 版本 / 斜杠命令） | `src-tauri/src/startup_cache.rs` | 单测（持久化、斜杠 LRU、版本指纹、版本不符忽略、模型指纹与 generation）；模型 / 默认模型命中指纹时不起服务或 `omp models` |
| 文件树、`@` 补全、预览、路径链接、右键菜单 | `src-tauri/src/features/files.rs`、`src-tauri/src/previews.rs` | 单测；界面里读过目录和 AGENTS.md；预览按 `/token` 严格匹配并随导航释放；主窗口子框架导航守卫和每个文档注入的 Esc 转发已接，web 节点按焦点退出交互（合成 keydown 验证） |
| 无边框窗口、三键、拖拽区、窗口位置记忆、托盘、任务栏进度 | `src-tauri/src/window_state.rs`、`src-tauri/src/lib.rs`、`src/renderer/src/app/WindowControls.tsx` | 界面里最大化和还原过；关闭隐藏到托盘；退出链统一；更新安装前同组清理登录类进程；git / 一次性命令进 Job；托盘左键只开窗且用 64px `tray.png`；通知点击聚焦并 `focusTask`；`WM_ENDSESSION` 注销钩子；默认 1200×800 / 最小 800×560 |
| 主窗口导航 / 新窗拦截、Acrylic、具名主题同步到任务 | `src-tauri/src/lib.rs`、`commands/app.rs`、`settings.rs` | 代码路径 + 开发窗口检查；`glassSupported` 为真 |
| 模型目录和默认模型 | `src-tauri/src/features/omp_config/fetch_models.rs`、`commands/app.rs` | `omp models --json` 36 个模型；默认模型来自服务进程 `get_state`（DeepSeek V4.1 Flash，thinking max）；模型档位同时接受 CLI 的 `thinking: []` 数组和 wire 的 `{ efforts: [] }` 对象 |
| 模型选择器实时刷新 | `src-tauri/src/tasks/runner.rs`、`tasks/pool.rs`、`features/omp_config.rs` | 单测 `task_picker_refreshes_the_catalog_on_every_list`；隔离 release + CDP 冒烟（修复前 4 项断言失败，修复后新增 provider 立刻可见、现读失败保留旧列表） |
| 启动门 + 登录 shell PATH | `src-tauri/src/startup_gate.rs`、`login_path.rs` | 部署 / 登录 PATH 完成前拦住 15 处 spawn；`parse_login_path` / `merge_paths` 单测；Unix 分支只编译 |
| 测试隔离：orphan guard / `STUDIO_TEST_OMP` / `STUDIO_E2E_BACKGROUND` | `src-tauri/src/lib.rs`、`process.rs`、`omp.rs` | 单测 + 父进程被杀冒烟（应用与 omp 子进程都退出；关掉 guard 时断言失败） |
| 自动更新本地 feed 与测试构建 | `src-tauri/src/features/update.rs`、`src-tauri/tauri.test.conf.json`、`test/parity/update-feed-e2e.mjs` | 5 个单测；update e2e：404 / 签名错误 / 版本变化 / 下载 + dummy 安装器 + 应用退出；macOS manual-only 单测 |
| POSIX 进程组看门狗 | `src-tauri/src/process.rs`、`tsp/session.rs` | `start_watchdog` + spawn 点 `process_group(0)`；本机只编译，macOS/Linux CI |
| omp 服务进程：protocol v2、rpc_chunk、连接池、扩展 UI、斜杠命令缓存 | `src-tauri/src/service.rs` | 真实 `omp --mode rpc-ui` 握手、`get_login_providers`、无效 provider 的登录失败路径验证过；斜杠命令写入启动缓存，重启后先查磁盘；服务连接持 `KILL_ON_JOB_CLOSE` Job（强杀 studio 时回收，单测 `closing_the_job_kills_the_child`） |
| 登录 / 终端登录 | `src-tauri/src/login.rs`、`terminal_login.rs`、`tsp/login_flow.rs` | 2 个流程夹具单测；真实 omp 登录窗出现、取消返回 cancelled |
| 任务级命令（切模型、思考强度、快慢模式、压缩、排队、斜杠命令、/context） | `src-tauri/src/tsp/commands.rs`、`src-tauri/src/tasks/runner.rs` | 33 个新单测；真实 omp 命令路径已接 |
| 会话用量脚注、回复里的 SVG 源码（从会话文件补） | `src-tauri/src/features/history.rs`、`src-tauri/src/tsp/figures.rs` | 按签名找 ```svg 围栏；单测 |
| 子代理记录（只读存档 jsonl + md） | `src-tauri/src/features/history/subagent.rs` | 临时目录单测；候选会话文件回退（当前 → 回溯前 → fork 父会话） |
| 路径系统图标（Windows shell HICON → PNG data URL） | `src-tauri/src/features/files.rs` | 单测；真实 README.md 返回 4 KB PNG |
| MCP OAuth 登录（/mcp reauth） | `src-tauri/src/mcp_reauth.rs` | 真实 omp 对不存在的服务器返回 failed 和原文；独立 Job Object + 6 分钟超时 |
| 会话请求记录（stats.db messages / tool_calls） | `src-tauri/src/features/stats.rs` | 真实 stats.db 返回 500 条请求和工具调用；`sync_stats_db` 单飞 15 分钟 |
| 用量额度和每日消耗（omp usage / stats） | `src-tauri/src/features/usage.rs`、`stats.rs` | `omp usage --json` 解析、reset credits、365 天热力图 + 3 分钟缓存 |
| 会话树分叉与回溯（forkTask / forkSession / branchTask） | `src-tauri/src/tasks/pool.rs`、`src-tauri/src/features/history/session_tree.rs`、`tasks/runner.rs` | 分叉点 / 裁剪单测；真实 omp before-user / after-answer 裁剪分叉 + `--resume` 续写 + 就地回溯冒烟 |
| 分享会话（omp share） | `src-tauri/src/features/history.rs` | 输出解析单测；真实上传没跑（会外发会话） |
| 目标模式（/goal 创建、暂停、恢复、放弃、状态、完成通知） | `src-tauri/src/tsp/goal.rs`、`src-tauri/src/tsp/commands.rs` | 5 个单测（含 goal 夹具回放）；完成通知接任务池 |
| 内置命令（/tools /session /changelog /memory /mcp） | `src-tauri/src/features/builtin.rs` | 3 个单测；真实服务进程跑通 `/tools` |
| 导出 HTML、在文件夹中显示 | `src-tauri/src/features/export.rs` | 2 个单测；`omp --export` 真实导出过一份会话 |
| 会话删除和标签 | `src-tauri/src/features/history/mutations.rs`、`tasks/pool.rs` | 单测 + 真实 `omp /delete`；有进程走进程、没进程起临时进程并先查 `omp session lease` |
| 宠物窗口、生长 / 情绪 / 语音、`window.pet` | `src-tauri/src/pet.rs`、`src/bridge/pet.ts` | 单测；release 里宠物页加载、改名和摸一摸成功 |
| worktree 创建、setup 脚本、丢弃、孤儿清理 | `src-tauri/src/features/git/worktree.rs`、`src-tauri/src/tasks/pool.rs` | 真实 omp 建/删 worktree；3 个单测覆盖清理、脏 worktree 保留、引用保留 |
| PR 打开（标题 `· #N` → remote 地址） | `src-tauri/src/tasks/runner.rs`、`src-tauri/src/features/git/pull_request_url.rs` | 标题解析和 remote 地址单测 |
| `/btw` 旁路提问（弹窗/便签读取、提问、追问、取消、磁盘历史） | `src-tauri/src/tsp/btw.rs`、`src-tauri/src/tsp/btw_history.rs`、`src-tauri/src/tasks/runner.rs` | 弹窗/便签夹具、历史目录、状态词与磁盘合并单测；真实 omp 冒烟覆盖普通 prompt + /btw 第一问（返回磁盘真 id）+ 追问 |
| Tavily 备用 key 存储和用量查询 | `src-tauri/src/features/tavily.rs` | 回复解析单测；并发按 key 查用量，损坏文件报错 |
| omp 自管安装、接管、检查更新、PATH、`omp update` | `src-tauri/src/features/omp_manager.rs` | 真实构建服务 JSON；版本切换/裁剪单测；`resolve` 默认直接用 PATH 上可执行的自装 / 他人管理 omp，只有脚本形式问安装官方版；接管状态机 + `omp-takeover` 记录；2026-12-12 审计后补：非 Windows 不改 PATH 不报错、只在本次同意/安装后写 PATH、build_launch 等就绪、`--allow-home`、平台 PATH 分隔符、rename 重试、退出取消安装 |
| 提示词增强（风格、自定义要求、上下文、fallback 模型、流式预览、取消） | `src-tauri/src/features/prompt_enhance.rs` | 纯逻辑单测；真实 DeepSeek 一次增强 + `studio:event:promptEnhanceStream` 事件 |
| 内置浏览器面板（原生子 WebView、地址栏、前进后退刷新停止、AI 的 CDP 控制） | `src-tauri/src/features/browser.rs`、`browser_cdp.rs` | 地址/帧解析单测；真实面板导航 example.com、隐藏/重建恢复地址、CDP `/json/version` + WebSocket 协议冒烟 |
| 应用更新（GitHub latest.json、签名、下载、安装） | `src-tauri/src/features/update.rs`、`.github/workflows/release.yml` | 状态单测；真实 v0.13.4 检查到 v0.13.5 并下载 14.8 MB 签名包；安装未点（会替换本机应用） |
| 客户端账号扩展部署 | `src-tauri/src/features/client_accounts.rs`、`resources/studio-accounts/` | 临时目录单测；release 启动后 `~/.omp/extensions/studio-accounts/` 文件齐全 |
| 任务删除（带会话文件） | `src-tauri/src/tsp/commands.rs`、`tasks/pool.rs` | 真实 omp 发 prompt 产生会话文件，`/delete` 后文件不存在、任务移除 |
| 诊断导出、窗口主题、系统语言 | `src-tauri/src/features/diagnostics.rs`、`commands/app.rs`、`state.rs` | 编译和界面调用路径；`GetUserDefaultLocaleName` + 日志脱敏单测 |
| 最近更新（What's New / studioReleaseNotes） | `src-tauri/src/features/whats_new.rs`、`commands/app.rs` | 单测；仓库内嵌 CHANGELOG（0.13.4），应用版本 0.13.7，故当前版本节为 null |

## 2026-12-11 整轮对齐（第二轮）

对照固定 worktree 逐模块复查后补齐的偏差（不是“逐行等价”的证明，只是已知偏差）：

- TSP 事实解析：无 limit 的 `until:` / `while:`、带 limit 的尾巴、多单位时长、多行压缩标题、多空白阶段序号。
- 目标：`Goal` 词边界、`cleared` 记录、完成后 400ms 再确认并触发门通知。
- 输入框：选择器 / 审批卡片短暂消失时合并上一份 composer（不闪）、`percent × contextWindow` 推算、扩展自绘界面 / 全屏面板门禁。
- 图文发送：`editorClaims` / `takingEditor` 与通用回填互斥，先取走 omp 输入框再粘贴；`sendPromptImages` 加 `ui_lock`、`session_missing` 恢复、失败删暂存图。
- stop：先让 `/btw` 回到主会话，3000ms 等 omp 写回排队消息，把文字和图片一起取回。
- `whenBusy: "followUp"` 改由 runner 在 `start` 之后按 `working` 判断，发 `/queue`。
- 暂存图片改放 `userData/staged-images/<任务 id>/`（旧 `%TEMP%/omp-studio-images` 启动时迁移并作为旧会话路径回落）；退出应用 / 归档 / dispose 不删（omp 19.6 的 `<IMG path>` 历史图片还引用它），只在任务删除时清，启动清理跳过现有任务目录。
- 子代理唤醒监听、门通知、快照 LRU（10）、`agentStartedAt`、会话标题首次采纳 / OSC PR 号、`newTaskDefaults`、退出完整重置、`seq_base = final.seq + 1`。
- 会话切换：从 `leftSessionFiles` 里移除新文件，切换时清 `forkFrom`；`SessionFileTakenError` 保持类型化。
- 待删会话：不再直接进回收站；先查 `omp session lease`，再走活进程 / 临时进程的 `omp /delete`；有进程时标签走 `/tree`。
- 归档任务：`sessionFileOf` 查 registry，`taskCwd` 回退 cwd → worktree → 项目目录。
- `/tree`：`layout == "tree"` 识别、`all` + `filter` 回退、`Summarize branch?`（选 `0`）、失败必发 Esc、1500ms settle、`atFileLeaf` 跳过非消息条目。
- leafOverride：runner 记录、pool 按 pathKey 暴露，会话树 / 压缩前历史 / 聊天图 / fork 全部读取。
- git：Windows `cmd.exe /d /s /c` 双层引号；setup 输出改保留尾部；repo hash 用 SHA-1；未跟踪路径越界校验；PR URL 只剥 authority 的 `@`、拒绝 `owner//repo`、大小写不敏感 `.git/`。
- workflows：project key 改词法 `path.resolve`（去掉 `\\?\`）、runView 的 history / duration / 未知状态 / token 回退 / 图去重、半写 JSON 保留上次快照、runner 每秒轮询 run 记录（不依赖 TSP 帧）、`restartable` 排除运行中的 workflow / btw、在跑的 workflow 计入任务标签 / 侧栏状态点 / 托盘 / 任务栏进度的“运行中”、设置单复数同步、Web 控制台支持 `~/.pi` 和归档任务；2026-12-12 审计后补：构造时立即首查、start / exit 不再清空 workflows、stopped / error 不再被磁盘上的 running 记录拉回“运行中”、`restartable` 补进程检查、触发设置的 minActionSignals / 非字符串 model / UTF-16 长度、macOS 控制台改用 `kill(0)` 判活、删掉两条不可达兜底、Web 控制台在 pid 判活后再探 150ms 回环端口（PID 复用 / 服务已关时不显示旧地址）。
- 服务 / 登录：protocol v2 + rpc_chunk、普通 `success:false` 不杀进程、按目录小连接池、`serviceHasNoModel`、占槽防并发、真实超时杀进程。
- 启动默认值闸门：omp 就绪后写一次，TSP 起进程前最多等 15s；空 / 纯注释 `config.yml` 不算显式设置；`goal.continuationModes` 追加 `"rpc"`；写完发 `ompConfigChanged`。
- 代理：只给 omp_manager / fetch_models / updater，不再注入 omp 子进程。
- omp 管理器：默认使用 PATH 上可执行的自装 / 他人管理 omp（不再弹接管），只有脚本形式问安装官方版；接管状态机、取消令牌、安装锁 + `update.lock`、HDiffPatch、每小时检查、用户 PATH 备份、Unix `chmod`、旧二进制清理；2026-12-12 审计后补：非 Windows 不改 PATH 不报错、只在本次同意 / 刚安装后写用户 PATH（不再每次启动改注册表）、`build_launch` 等 `wait_omp_ready`、主目录项目加 `--allow-home`、PATH 前置按平台分隔符、下载 / 补丁 / 激活 rename 重试、退出取消安装。
- 日志 / 诊断：Bearer / Basic 前缀保留、家目录四种写法（含 encodeURI）大小写不敏感、用户名边界 + encodeURIComponent、14 天清理、诊断头补运行时 / 系统 / 语言。
- 浏览器：面板 / omp / CDP 客户端三态决定页面存活，关面板隐藏 + 收集，全空时销毁并记 `restore_url`；AI 连接建隐藏页；CDP 拒绝任何 Origin、每个回复回显 sessionId、拦截 crash / close / dispose、实现 createTarget / getTargetInfo / setDownloadBehavior。
- 文件 / 预览：CSP 加 `tauri://localhost`、`/token` 严格匹配、Windows 路径大小写不敏感、路径链接覆盖全部 workspaceDirs、`%` 解码、`@` 补全 BFS、目录 size 0、previewable 只探 8 KiB。
- 终端 / Tavily / MCP reauth：终端 PATH 前置自管 omp、Tavily 并发按 key 查用量、损坏文件报错、MCP reauth 进 Job Object + 6 分钟超时 + 退出取消。
- 窗口 / 托盘 / 退出：Esc 修饰键、Ctrl 缩放不伪造手势、最小化不覆写 bounds、work_area 裁剪、动态托盘（运行/等待计数、最多 6 个任务项、focusTask）、任务栏进度只按 `running`、首次隐藏提示一次、统一幂等退出链。
- 语言 / 主题 / 玻璃：Windows 原生 locale、缓存 `windows_build`、真实 Acrylic、具名主题解析并通知运行中的 TSP 会话（theme + reduceMotion）、`windowReady` 只在首帧生效。
- 桥：拖放区分图片 / 普通文件，粘贴 Explorer 文件走原生剪贴板列表。

## 2026-12-12 对齐 92b6971（第三轮）

参考仓重写后 HEAD 为 `92b6971`（旧基点 `fb33fdc0` 对应 `b6eecba7`，两棵树一致）；本轮移植 `5d340a4a` 的会话树 / Chat Graph / 子代理面板同步与打包优化：

- 会话树 AI Output：一个线性分支合并成一段（兄弟分支各自成段），`entryIds` 记录整轮助手消息与工具调用 / 结果；标签按时间戳 + 遍历顺序取最新，可跨合并条目生效；`onCurrentBranch` / `current` 看全部 `entryIds`。
- 分叉改为 studio 自己裁剪新会话文件：`prune_session_for_fork`（`features/history/session_tree.rs`）只保留 `root → 分叉点` 父链、按原行宽重建标题槽、写 omp 的分叉头（`parentSession` / `forkTrigger:"edit"` / `forkedAt` / `branchOf` / `providerPromptCacheKey`）、把不在链上的最终标签重接到链尾；`TaskPool.forkTask` 先原子写新文件（同目录 `<时间戳>_<id>.jsonl`）再用 `--resume` 起进程，原文件不写；`at-entry` / `before-entry` 跳过整轮工具调用停在用户消息前，用户消息不再允许“包含”。
- Chat Graph：按父会话展示节点去重共享前缀（含三级以上分叉的宿主会话查找）、无共同条目时按时间锚定、回溯到第一条消息之前时标记 `rewoundToRoot` 不再点亮末尾节点；新增会话 id → 文件解析，工作流父会话链同时认 id 与路径。
- 任务运行时：`TaskState.sessionFile` 下发当前会话文件；子代理记录 / 唤醒监听按「当前 → 回溯前 → fork 父会话」候选列表回退，revival 在长时间无增长后把轮询降到 5s；workflow watch 对终态且 5 分钟未变的 run 每 10 轮才 stat，会话丢失时清空面板；`addProject` 去掉 check-then-add 竞态。
- 渲染层原样移植上游 34 个文件（agents 面板 / 时间线 / 记录合并、Chat Graph 画布 / 卡片 / 悬浮、侧栏行与菜单、会话树面板与分叉动作、压缩前历史 store、workflow 面板、Markdown 路径 / 代码块、宠物精灵、任务 store、i18n、path-links、project-chat-graph-layout、agent-hub / agent-timeline），并补 5 组前端单测（85 例）。
- 打包：Vite `cssMinify: "esbuild"`（避免 lightningcss 合并 `animation-timeline`），随上游加入 `esbuild` 依赖；宠物精灵图按资源输出。

## 2026-12-12 对齐 d735985f（第四轮）

参考 worktree 固定在 `d735985f`，Tauri 基线 `e9723ff`。本轮按计划从 P0 数据完整性开始，逐项对照参考源码修偏差（不是逐行等价的证明）：

- **任务表严格加载**（`tasks/registry.rs`）：坏 JSON / 版本不支持 / 缺数组 / 单条记录解不出都返回错误，不再当空表；启动时弹原生对话框，任务表进入只读（写盘返回同一条错），原文件不被覆盖；老记录补 `worktree*` 默认值、丢掉 `engine`/`keepAlive`；`pathKey` 改成词法解析 + Windows Unicode 小写（不再 canonicalize，已删除的会话文件也能对上记录）。`createdAt` / `updatedAt` 按 JavaScript 的毫秒数字处理：整数或有限浮点都接受，浮点按最近整数毫秒归一化（Electron 写的 `1796975885294.2617` 不再让启动失败）。
- **草稿 / 输入历史**：写盘串行化（读-改-写不交错），坏文件报错而不是覆盖；任务移除时统一清掉草稿和导出记录（`emit_task_removed`）。
- **TSP 传输**：`getTspBlob` 在 bridge 还原 `{mime, bytes: Uint8Array}`；批次里的 blob 消息只带小写 id；窗口隐藏 / 最小时压住批次，窗口出来后按序号缺口补空批次重拉快照（`tasks/feed.rs`）；`getTspSeq` 在压着时返回压下前最后一条；退出边界由会话线程一次交付最终文档 / blob / 序号，`capture_final` 不再在退出回调里向自己的会话发命令；进程代数丢弃旧进程的批次和退出回调。
- **历史会话菜单**：`Sidebar.tsx`、`TaskRow.tsx`、`use-sidebar-menus.tsx` 与参考版一致（⋯ 和右键都经 `resumeSession` 恢复成任务后展开完整菜单）；`resumeSession` 先查已有记录并保持原项目归属，只有原项目记录没了才回退到 cwd；归档会话不再把隐藏项目显示出来。
- **会话写边界**：标签只经 omp 的 `/tree`（没有活进程就报错）；删除会话不再改 `session-pins.json`，studio 不再追加 JSONL 标签条目。
- **退出 / 托盘 / 更新**：`begin_shutdown` 同步置 `shutting_down`；任务池并行 dispose（总上限 8s）；`TspRunner::close` 限时等 `start_lock`、启动线程建好进程后复查 `disposed`；强杀时不再握着 `child` 锁等待；OAuth 登录随退出取消；更新安装失败重建 runner；托盘只缓存成功应用的菜单签名。
- **Workflow**：控制台会话 id 用会话头的前缀读取（首行是标题槽的真实会话也能拿到 id）；触发设置的嵌套块按插件语义顶层替换；时长回退用 `updatedAt - startedAt`。
- **内嵌 Dynamic Workflow**：插件源码编译产物和运行时依赖放在 `src-tauri/resources/omp-dynamic-workflows/`，由 `features/dynamic_workflow.rs` 从 `build.rs` 生成的 zstd 资源包的解压结果安装；设置 → 通用新增默认开启的开关（2026-12-27 起；显式关闭后才不安装）。启动或打开时先解包/启用，设置开关成功后才写设置并推事件；关闭时先写设置（图标和面板立即消失）再停用登记。已有插件目录不覆盖，安装失败时开关保持关闭。右上角入口同时受设置和 `workflowsAvailable` 门控，开关变化清任务可用性缓存。OMP 来源文案改成“单独管理的副本”，默认仍是用户自己安装的 omp。
- **omp 发现**：PATH 上没有 omp 但自管副本可用时直接用，不再误报"缺失"。
- **HDiffPatch zstd**：补丁数据段支持 zstd（含 `windowLogMax=31` 长窗口），解压大小和结果 sha256 都要对上；未压缩补丁路径不变，解码失败仍回退整包下载。新增手写 HDIFFSF20+zstd 补丁测试。
- **Git**：丢弃 worktree 前关掉占着目录的项目服务；父进程退出后最多等 2s 收 stdout/stderr，继承管道的孙进程不再拖住 git 命令和退出链。

## 本轮实测

- `cargo check`、`cargo test --lib`（497）、`npm run typecheck`、`npm test`（8 文件 128 例）、`npm run build` 全通过。
- 更新日志：新增单测验证当前 Cargo 版本在中文 / 英文 `CHANGELOG` 里都有非空 release notes，且当前版本摘要能数到条目。
- HDiffPatch zstd：新增 zstd 0.14 解码和手写 HDIFFSF20+zstd 补丁测试；长窗口 `windowLogMax=31`。真实 feed 19.4.8 → 19.5.1 补丁已验证并校验最终构建 sha256。
- 隔离冒烟（release exe，`STUDIO_USER_DATA` + `PI_CODING_AGENT_DIR` 指到 `%TEMP%`，WebView2 profile 跟着 userData）：
  - 日志确认归属：`starting, userData=…\Temp\omp-studio-smoke-…\user-data`，进程 PID 与其子孙可对上。
  - 主窗口可见后发 `WM_CLOSE`（= 点 ×）：窗口隐藏、进程仍活；再启动第二个实例触发 single-instance 的 `show_main`（和托盘"打开"同一条路径），窗口重新显示、第二个实例退出。
  - WebView2 `--user-data-dir` 落在隔离的 `user-data\webview2\EBWebView`（此前会共用 `%LOCALAPPDATA%` 的 profile）。
- 真实 omp prompt（同一隔离实例，CDP 驱动真实 WebView2）：`ensureChatsProject` → `createTask` → `sendPrompt("Reply with exactly: OK")`；状态 `starting/running → idle`，`lastTurn.status = completed`，收到 7 个 `tspBatch`，快照文档里能读到 `OK`，会话文件写在隔离 agent 目录。
- 历史会话恢复（同一实例）：发一轮 → `getTaskSessionInfo` 取会话 id → `archiveTask`（任务从列表消失）→ `resumeSession` 两次；两次都返回原任务 id，`projectId`、`createdAt`、`sessionFile` 不变，挂同一会话文件的记录只有 1 条，恢复后状态 `stopped`（等 `openTask` 起进程）。
  - 这一步先暴露了 `resumeSession` 的**自死锁**：`if let Some(x) = self.registry.lock().find_*()` 的临时锁活到整个分支体，分支里再 lock 同一把非重入锁；修复后重跑通过（`732fddd6`）。
- 没做：托盘图标的原生点击。当前是所有者正在使用的交互桌面，托盘里同时有 Electron 版图标，自动化点击有误退所有者应用的风险；按计划应在独立交互会话 / 测试 VM 里补。

## 仍未接 / 未验证

- **macOS / Linux**：Windows 上编译、真实 omp 和界面冒烟通过；macOS / Linux 的 cfg 分支已保留，登录 PATH、orphan guard、POSIX 看门狗已写，`.github/workflows/check.yml` 只做编译检查，没有真机验证。原生 CDP 目前只有 Windows WebView2 实现。
- **第三方 provider 的真实 OAuth 登录流程**：provider、账号、退出、斜杠命令、API key、OAuth、默认模型、命令列表推送已接；扩展的 notify / setStatus / setWidget 只写日志，select / confirm / input 这类后台 UI 请求没有界面可答。
- **自动更新安装**：本地 feed e2e 覆盖 404、签名错误、版本变化、下载、dummy 安装器启动和应用退出；真实 NSIS 安装仍未在本机点过（会替换当前应用），只在独立 VM / 测试实例验收。
- **`saveApiKey` 的畸形 `.env` 行**：按计划回退 `omp auth import`；pinned Electron 在“这一行不能安全重写”时直接报错，这是有意保留的计划差异。
- **宠物语音 / 目标完成通知 / 门通知**：代码路径和单测齐全；没有为每个弹窗做真机截图。
- **子代理面板 / revival / workflow watch 的新行为**：单测覆盖候选会话文件回退、idle 5s 退避、id 形态 `parentSession`、终态 5 分钟跳过；没有在真实 omp 里制造后台子代理和 workflow run 做端到端回放。
- **`taskCwd` 归档回退**：比 pinned Electron 多支持了归档任务（计划要求），属于有意的超集。

## 测试和成本
- 0.13.7 本地打包：`npm run tauri:build` 产出便携 exe（36.4 MB）与 NSIS（14.83 MiB）；更新签名需 CI 的 `TAURI_SIGNING_PRIVATE_KEY`，本机未设置，`.sig` 由 GitHub Actions 生成。
- v0.13.7 发布资产核对（`gh release view`，tag `e9723ff`）：`omp-studio_0.13.7_x64_portable.exe` 36,277,248 B、`omp-studio_0.13.7_x64-setup.exe` 15,499,305 B、`...setup.exe.sig` 444 B、`latest.json` 1,340 B；两个 platform 条目的 signature 相同且 URL 指向该 NSIS，版本一致。更新器对签名包的校验在上一轮真实下载 v0.13.5 安装包时通过。当前 HEAD 在 tag 之后另有修复，下一次发布需升到 0.13.8 并打新 tag（本地 0.13.7 构建不能覆盖已发布版本）。
- 2026-12-12 0.13.7 release + CDP（隔离 `STUDIO_USER_DATA`、独立 CDP 端口）：`getDefaultModel` / `listModels(false)` 走输入指纹命中，`startup-cache.json` 落 `catalogStamps`、36 个模型、默认 DeepSeek V4.1 Flash / thinking max，未再额外起 `omp models`；创建 chats 任务发一条短 prompt，`lastTurn completed`、TSP `seq 14`，随即经 omp `/delete` 删除任务；强杀实例后无子进程残留。
- 2026-12-12 历史菜单（真实 WebView2 DOM 点击，同一 release）：任务归档后切到「归档」标签，点会话行的 ⋯，实际触发 `resumeSession`（复用归档记录的任务 id，未产生第二条）并弹出 15 项完整菜单（重命名 / 置顶 / 重开会话 / 会话信息 / 会话树 / 会话图 / 请求记录 / 分享链接 / 打开工作目录 / 显示会话文件 / 复制会话 ID / 复制会话文件路径 / 导出 HTML / 归档 / 删除）；再次点击仍是 1 条任务。未模拟恢复失败的 toast / 重试（不给真实会话制造损坏）。
- 2026-12-12 托盘退出（便携 0.13.7，隔离 `STUDIO_USER_DATA`）：用户在真实交互桌面点托盘菜单「退出」，应用与全部子进程退出，`window-state.json` 在退出时写入（bounds / sidebarWidth）。此前自动点击失败是 UIAutomation 对 muda 弹出菜单读不到项，不是菜单本身不可点；更新检查在网络不可达时失败并保持应用可用（日志记录 failed to check）。
- `cargo test --lib`：**497 个测试**；`cargo check --tests`、`npm run typecheck`、`npm run build` 通过；`npm test`：**8 个文件 128 个用例**（agent-model / agents-history / context-entries / context-groups / path-links / sidebar-model / tsp-agent-hub / tsp-agent-timeline）。
- 2026-12-13 PAC：`system_proxy` 读取 `AutoConfigURL` 后通过 WinHTTP 执行 PAC，按目标 URL 返回 PROXY / DIRECT；本地 PAC 服务测试覆盖两条分支，静态 `ProxyServer` 作为脚本失败回退。
- 2026-12-13 单实例：Windows 改为按 `STUDIO_USER_DATA` 的命名互斥量 + 隐藏消息窗口；隔离 debug 实例同一数据目录第二个进程退出、不同数据目录两个进程都存活；Linux/macOS 仍用原插件。
- 2026-12-13 models.yml：替换 provider 块时按 YAML 键/锚行搬回块内整行和行尾注释，新增回归测试；无法匹配的注释保留在块尾。
- 2026-12-13 混合 DPI：加载窗口状态时先按各显示器自己的 scale 把工作区换成 DIP，再选保存 bounds 所在的显示器缩放；新增纯函数测试。
- 2026-12-13 服务连接：`entry_for` 返回前先递增 busy，关闭空闲回收在取条目和发请求之间摘掉连接；`cargo test --lib` 497。
- 2026-12-13 CDP worker：隔离 release 面板加载含 Worker 的本地页，`Target.setAutoAttach` 收到 worker 的 `Target.attachedToTarget`（child session ID），用该 session 发 `Runtime.evaluate` 返回 `2`；同源 iframe 不产生独立 target。测试实例已关，temp userData 已删。

- 2026-12-12 写回 / 按行 git / 提示词校验：`models.yml` 只替换变化的 provider 块（保留其余注释 / 空行 / 顺序 / CRLF，语义不一致回退整体序列化）；新增真实临时仓库的 hunk / 选中行 stage-unstage-discard 测试；`sendPrompt` 按参考 `parsePromptInput` 校验 `whenBusy` / 图片 / 文件 id；`openExternal` 补 8192 字符上限和 http(s) 规范化；drafts / omp-config / terminal / TaskCommand / goal 的长度上限统一按 UTF-16 码元。
- 2026-12-12 第六轮：服务连接按应答 id 并发分发（内置命令帧收集仍串行）、`manager.json` 非 NotFound 读错上抛、`model_perf` 改用 rusqlite 只读连接、`/login` 等 ready 目标、缺失状态构建信息后台取、`close_under` 先 canonicalize；真实 omp 服务冒烟内置命令与默认模型并发返回；`cargo test --lib` 466。
- 2026-12-12 浏览器 CDP：每条客户端命令单独线程处理；真实 WebView2 冒烟 4s 命令期间 200ms 后的 `2+2` 在 377ms 返回；`cargo test --lib` 466。
- 2026-12-12 注销钩子模拟：向主窗口发 `WM_ENDSESSION` 后 omp 子进程归零、`window-state.json` 重写；合成消息下进程不退出（真实注销由系统结束）。隐藏页 `Page.captureScreenshot` / `CapturePreview` 均不回调，截图仍只支持可见页面。
- 2026-12-12 系统代理（本机 `ProxyEnable=1`、`127.0.0.1:7890`）：`checkOmpUpdate` 463ms 返回 19.5.1，采样到应用进程到 `127.0.0.1:7890` 的连接；模型目录冷启动 1.0-1.5s 下载后命中缓存（`302ai/MiniMax-M1` 3ms），采样到 `curl.exe --proxy http://127.0.0.1:7890`；`cargo test --lib` 469。
- 2026-12-12 updater 代理回退：打包版启动检查先走系统代理，GitHub TLS 握手失败（5s），随后 `no_proxy()` 直连重试，0.8s 返回 up-to-date；显式设置代理时不回退。
- 2026-12-12 浏览器互操作：`puppeteer-core` 24 连接任务 CDP（`pages=1`），导航 `http://127.0.0.1:8123/` 后 `title=local-puppeteer`、`h1=local body`，面板地址栏同 URL；同一可见页截图 152ms。`browser.cdpUrl` 用隔离 agent dir 验证：用户 config 1 被 overlay 2 覆盖。
- 2026-12-12 隐藏页截图：截图桥在隐藏页临时移到窗口外显示，`Page.captureScreenshot` **144ms** 返回 PNG（连续两次 169ms），任务/面板状态不变；截图命令串行化，其它 CDP 命令不受影响。
- 2026-12-12 第五轮：状态行出现序号（WeakSet 语义）、UTF-16 IPC 上限与子代理名校验、`session-index.json` 持久化 + 16 路扫描、会话文件追加式读取（64B 锚点）、聊天图 8 路 / git untracked 32 路并发、login URL 规范化与过期 cancel、pet / 提示词增强 / omp 更新子进程进 Job；`cargo test --lib` 468。
- 语义审计（2026-12-12）：document/parser、composer/facts、commands、feed/session 与 IPC 校验对表已完成一轮；已修畸形 op 报错、18.13 `/context` 激活 id、Goal 模式、成本 / 额度解析、队列提交守卫、退出尾帧排空、最小化恢复批次与一批 IPC 形状校验。第四轮补上用量汇总、EditorClaim 释放、resolve_model；toast 出现身份核对为与参考版一致。
- 真实 omp 冒烟（DeepSeek V4.1 Flash，短文本，隔离 `STUDIO_USER_DATA`，omp 19.4.8 用户安装）：上一轮已验证普通问答 / `followUp`（`/queue`）/ 图片发送 / stop 取回排队并恢复 / 提示词增强 `promptEnhanceStream` / `/tree` 回溯 / 浏览器面板导航与隐藏重建 / 任务经 omp `/delete` 删除并移除会话文件；本轮验证 before-user / after-answer 裁剪分叉（新文件只含 `root → 分叉点` 父链、标题槽 255B、分叉头字段、原文件前缀不变）、`--resume` 后继续对话、原会话就地回溯。
- 视觉检查：开发窗口 + WebView2 CDP 截图；文件树、预览、终端、模型胶囊、窗口三键都实际操作过。
- 2026-12-12 待办浮层（真实 Tauri release + 隔离 `STUDIO_USER_DATA` + WebView2 CDP）：32 项待办，减少动效下修复前 `data-phase="enter"` 永久保留、`.reveal-inner` 裁剪到 36px（`--fit-room` 正常 582px）；`Reveal` 在减少动效时不进入 phase、`presence` 0ms 兜底后，浮层 380×480.7、32 项全在、中心命中 `.todo-item`。任务与临时会话已删，应用已关。
- 2026-12-13 编辑菜单（隔离 debug WebView2，测试 identifier）：聚焦新建任务输入框，右键菜单点 Paste 后剪贴板文本写入；直接调用 `editField('paste')` 时换成 8×8 红色位图，出现 `data-kind="image"` 附件。命令先把主窗口拉到前台再发 Ctrl 组合键，证明右键粘贴走原生 paste 事件而不是 `setRangeText`。
- 2026-12-13 PNG/SVG 预览（真实 WebView2，隔离实例，无任务）：`readPreviewFile` 返回 PNG `kind=image`，`studio-preview.localhost` 位图在页面里 `naturalWidth×Height = 1×1` 解码成功；SVG 以 `data:image/svg+xml` 解码为 40×20。
- 2026-12-12 行级 git（真实 WebView2，临时仓库）：`Ctrl+Shift+D` 打开评审，`lines.txt` 的 `-two/+AAA` 两行点选后 `lines-stage`，`git diff --cached` 只有 `-two/+AAA`，未暂存只剩 `-three/+BBB`；评审分组同步变成 staged 1 / unstaged 1。
- 2026-12-12 隐藏重开末帧（真实 Tauri release）：发送 1–50 + DONE 的流式提示后立即点关闭隐藏窗口；任务在后台完成，隐藏期间正文未渲染；用第二实例触发 `show_main` 恢复后，完整答案（含 DONE）出现，`lastTurn.status=completed`。任务/临时会话已删，应用已关。登录终端取图仍未验。

## 2026-12-12 第十轮（模型刷新、启动门、自动更新、平台分支）

- 模型选择器：`listTaskModels` 每次都经 `RunnerHost::model_catalog(true)` 现读；空结果回退上次目录。新增单测（撤掉修复会失败）与隔离 release CDP 冒烟（修复前 4 项失败）。
- 启动门 / orphan guard / 测试钩子：新增 `startup_gate.rs`、`login_path.rs`，共享 `process_alive` / `parent_process_id`；`STUDIO_TEST_OMP`、`STUDIO_E2E_BACKGROUND` 只在未打包构建生效。父进程被杀冒烟通过（关掉 guard 时断言失败）。
- 自动更新：`STUDIO_UPDATE_URL` 支持本机目录与 http(s)；显式 feed 404 报错；macOS manual-only；`tauri.test.conf.json` + `test/parity/update-feed-e2e.mjs`（本机）。
- 平台：Unix 登录 PATH、orphan guard 分支、POSIX 看门狗与 spawn 点进程组；`.github/workflows/check.yml` 在 ubuntu / macos 上只编译。
- 验证：`cargo test --lib` **509 passed, 1 ignored**；`npm run typecheck`、`npm test`（8 文件 128 用例）、`npm run build` 通过；`node test/parity/audit.mjs` 退出码 0（39 个批准差异，参考侧缺失命令/事件为 0）。
- 产物：`src-tauri/target/release/omp-studio.exe` 41,640,448 B；NSIS `omp-studio_0.13.8_x64-setup.exe` 16,751,499 B。本机没有签名私钥，0.13.8 未生成 `.sig`（由 CI 生成）。
- 真实 omp 冒烟：隔离 `STUDIO_USER_DATA` + 临时 agent 目录，模型后端为本进程内的 OpenAI 兼容 SSE 假服务（模型 id 仍是 `local/deepseek-v4.1-flash`，无真实模型请求、无费用）；createTask → listTaskModels → sendPrompt → `lastTurn=completed` → 会话文件写入 → deleteTask 全过。
- 六切片 Astra 审计：计划模型 404，按计划停止；同模型回退的只读对照仅作参考，不作为计划验收，证据在 `parity-audit-d985.md`。

## 2026-12-13 第十一轮（模型档位数组形状）

- 根因：`omp models --json` 的 `thinking` 是字符串数组，`model_option` 只读 `thinking.efforts`，导致启动缓存里所有 `thinkingEfforts` 为 null；已有任务的 `thinkingLevels` 变成空数组，模型胶囊不画思考强度。
- 修复：两种形状都解析；启动缓存版本 2 → 3 作废旧目录；`TspRunner::list_models` 目录变化时 `publish()`，模型选择器打开后胶囊立即更新。
- 验证：`cargo test --lib model_options_match_the_shared_contract`、`startup_cache`、`task_picker_refreshes_the_catalog_on_every_list`；真实 `omp models --json` 里 `local/deepseek-v4.1-flash` 映射为 `["low","high","max"]`。

## 2026-12-13 第十二轮（禁用 WebView2 默认右键菜单）

- 主窗、内嵌浏览器子 WebView、宠物窗在创建后统一 `SetAreDefaultContextMenusEnabled(false)`；页面自己的 `contextmenu`、输入框自绘编辑菜单、文件和任务菜单不受影响。
- 验证：隔离 release 启动时从日志读到设置回读 `enabled=false`；原生菜单本身是 WebView2 弹窗，合成鼠标事件不会触发，无法在自动化里做菜单出现 / 消失的 A/B。

## 2026-12-13 第十三轮（目录已不存在的历史会话菜单）

- 现象：历史会话行的 cwd 已删（如 `PAGE: Open example.com page title`，目录在 Temp 下）时，点 ⋯ / 右键先经 `resumeSession` 恢复任务，主进程按参考版语义报「会话的项目目录已不存在」；界面只弹一个错误 toast，看起来像"点了没反应"。
- 修复：`useSidebarMenus` 在恢复失败时回退为会话自己的菜单（重开会话灰显并写明原因、归档、复制会话 ID、删除会话）；⋯ 与右键走同一条路径，正常会话行仍是完整任务菜单。
- 验证（0.13.12 隔离 release + 真实 userData 副本，CDP 真实输入事件）：目录已删的会话行 ⋯ 与右键都弹回退菜单；点"归档"后 `listSessions` 返回 `archived: true`；正常会话行 ⋯ 仍弹完整任务菜单；任务行右键仍弹完整菜单。

## 2026-12-14 第十四轮（右键菜单贴鼠标）

- 右键菜单（任务 / 会话行、项目头、输入框编辑菜单等）改为左上角贴鼠标：下方放得下就原地展开；放不下就按剩余高度限高、菜单内部滚动；只有鼠标贴近窗口底部（下方不足 120px）才像 Windows 一样翻到鼠标上方、底边贴鼠标。按钮菜单（⋯、胶囊）保持贴按钮的行为不变。
- 实现：位置计算从 `Menu.tsx` 抽到纯函数 `ui/menu-place.ts`（新增单测 `test/menu-place.test.ts`）；`Menu.tsx`、`menu-place.ts` 和上一轮的 `use-sidebar-menus.tsx` 与参考版的差异登记进 `test/parity/allowlist.json`。
- 验证：`npm run typecheck`、`npm test`（10 文件 136 用例）、`node test/parity/audit.mjs`（42 批准 / 0 未批准）；隔离 release + CDP 实测：窗口中部右键 top=鼠标 y（507px 菜单限高到 447 滚动）、贴底右键底边=鼠标 y、⋯ 按钮菜单仍贴按钮下方（top=按钮底 +4）。

## 2026-12-14 第十五轮（右键菜单四方向 + 默认菜单彻底禁用）

- 右键菜单定位改为四方向优先：右下（左上角贴鼠标）→ 右上（左下角贴鼠标）→ 左下 → 左上；有方向能完整放下就整屏显示，四个方向都放不下才限高滚动，且取可用高度最大的一侧（菜单高度优先，允许滚动条）。按钮菜单（⋯、胶囊）不变。
- 默认右键菜单双保险：除 `AreDefaultContextMenusEnabled(false)` 外，再挂 `ICoreWebView2_11::ContextMenuRequested` 处理器把默认菜单在弹出前 `SetHandled(true)`；`add_child` 后 CoreWebView2 未就绪时 200ms 重试（最多 25 次）。主窗、浏览器子视图、宠物窗同一入口。
- 验证：`cargo fmt --check`、`cargo check`、`npm run typecheck`、`npm test`（136 用例）、`node test/parity/audit.mjs`（42 批准 / 0 未批准）；隔离 release 日志出现 `webview default context menu disabled (label=main)`；CDP 实测四方向：上方行右下贴鼠标（top=220 全高 507）、输入框贴底翻右上（bottom=770）、⋯ 按钮贴按钮下方（top=234+4）、窗口压到 793 高时任务菜单限高 437 贴鼠标（取下方空间更大一侧）。
