# omp 的边界

omp-studio 和终端版 omp、别人装的 omp 共用一台机器和一份 `~/.omp`。这里写 studio 能碰什么、不能碰什么，以及子进程怎么管。根文件 `AGENTS.md` 只留红线，细节在这里。

## exe 和安装

- **只用 omp 官方原版 exe，不 fork，不打补丁**，exe 不进 git、不打进安装包。缺的能力先写 omp 插件，补不了再给官方提 PR（提 PR 先问仓库所有者）。
- **PATH 上别人的 omp 只读**（Tern、install.ps1、bun、npm、brew 装的都算）：不改它的目录、不换 exe、不改 `manager.json`；唯一会对它执行的是用户点升级按钮时的 `omp update`。开发机装着 Tern，调试时也不能碰 `%LOCALAPPDATA%\Tern\omp\`。
- **接管别人的 omp 之前必须问用户**。自管的 exe 只由 omp-studio 请求构建服务更新，从不对它执行 `omp update`（它只认 PATH 上那个 omp 的 `manager.json`，找不到时会走 bun 往用户全局目录装一份）。做法见 [omp-install.md](omp-install.md)。
- 要给所有者看 Tern 里 omp 的表现时，另起一套隔离的 Tern，不连他正在用的那个，做法见 [tsp-real-omp-probes.md](tsp-real-omp-probes.md)「Tern 隔离实例」。

## `~/.omp`

- **和终端版共用**，只读可以；修改只经 omp 的命令（RPC、`omp config set`），不自己写配置或会话文件，否则两边互相写坏。改全局设置不另存副本、不用 `--config` 覆盖。**进程级临时覆盖不改 `~/.omp`**：浏览器 CDP 和会话级自动压缩阈值写在 Studio 自己的 `userData/*-overlays/` 文件，用 `--config` 只作用于对应任务进程，不属于配置修改；见 [browser.md](browser.md)、[compaction-threshold.md](compaction-threshold.md)。
- **会话和终端版共用，同一时刻只该有一个 omp 写它**：omp 按会话 id 持有租约，别的进程占着时后写的那个第一次写盘就悄悄分叉到新的兄弟文件（`omp://session.md`「Persistence Guarantees and Failure Model」）。studio 起 `--resume` 前和删除会话前都先问 `omp session lease`（只观察、不占用），被占着就不动；终端要接着用 studio 开着的会话时，用户先在 studio 关掉这个任务的标签页（结束它的 omp）。见 [task-model.md](task-model.md)「恢复前看租约」「进程的生命周期」（issue #11）。
- **自动写入只有两处**，都是未设置时经 `omp config set` 写一次、用户设过就不碰：
  - `goal.continuationModes` 加上 `rpc`（`omp-config/goal-default.ts`）；
  - `startup.setupWizard` 设为 `false`，免得 omp 的首次运行引导占满第一个 TSP 任务（`omp-config/setup-wizard-default.ts`，仓库所有者 2026-10-21 批准）。
- **omp 已经算好的值直接用 RPC 给的**（模型的智能分 `int`、速度 `tps` 等，`get_available_models`），不自己读 omp 的库重算：omp 查库前会按 provider 的各种写法归一，studio 原样查时中转站和改过写法的 provider 大多查不到。
- 让 omp 多出一种能力（provider、模型）时，先确认终端版 omp 和 `omp commit` 这类子命令也看得到；做法见 [client-accounts.md](client-accounts.md)「0. 结论」。

## 自己写 omp 配置的例外（只有这七处）

新增第八处之前先问仓库所有者。

1. **agent 目录 `models.yml` 的 `providers.<id>`**（`src-tauri/src/features/omp_config/models_file.rs`）：只改这一层，不手拼文本；可用的 `serde_yaml` 没有文档 / 注释 API，写回时按 YAML 重新序列化：键、顺序、未知字段保留，注释和原有缩进 / 引号写法会丢失；原子写，写前留 `.bak`；只有旧 `models.json` 时不写；key 只进不出，日志不记 key；界面写不进以 `!` 开头的 key（那是 omp 的"命令取 key"）。写某个键之前读 `omp://models.md` 里这类 provider 的全部字段说明，见 [custom-models.md](custom-models.md)。
2. **agent 目录 `.env`**（`src-tauri/src/features/omp_config/env_file.rs`，仓库所有者 2026-10-24 批准）：自定义 provider 的 `apiKey` 引用的那个变量；以及内置 provider 的 key 变量已经写在 `.env` 里时，"设置 API key"改那一行（omp 优先用 `.env`，`setEnvKey`，同日批准；变量不在 `.env` 里就存凭据库，不新增行）。只改这一个变量的行，注释、`export`、CRLF、BOM 和别的变量原样保留；改完重新解析核对别的变量一个没变，对不上就不写；原子写，写前留 `.env.bak`；没人再引用、也不是内置 provider 认的变量名时才删那一行；key 只进不出。
3. **omp 自己的 MCP 配置文件**（`src-tauri/src/features/omp_config/mcp_file.rs`；agent 目录 `mcp.json`、项目 `.omp/mcp.json`）里 `mcpServers.<name>` 这一项（编辑 MCP 服务器，仓库所有者 2026-10-24 批准）：只改表单管的字段，这一项的别的字段、别的服务器、键的顺序和缩进、换行、BOM 原样保留；JSON 解析不了就不写；原子写，写前留 `.bak`；别的工具的配置（`.claude/`、`.cursor/` 等）只读；token 只进不出。
4. **skill 文件夹**（`src-tauri/src/features/omp_config/skills.rs`，仓库所有者 2026-10-24 批准）：添加 = 把用户选的、带合法 `SKILL.md` 的文件夹复制进 `~/.agents/skills/<name>`（各家 agent 共用）或 agent 目录 `skills/<name>`（只有 omp 找得到），项目范围对应项目的 `.agents/skills/`、`.omp/skills/`；同名拒绝，不覆盖。删除 = 按 `omp skill list --json` 给的 `baseDir` 把整个文件夹移进回收站（`trash` crate），不直接删；插件带的 skill 不能删。停用只经 `omp config set disabledExtensions`。
5. **内置账号插件的扩展目录** agent 目录 `extensions/studio-accounts/`（`src-tauri/src/features/client_accounts.rs`，源文件在 `src-tauri/resources/studio-accounts/`，由 `build.rs` 打成确定性的 zstd 包随 exe 嵌入；仓库所有者 2026-10-26 批准；终端版 omp 和 `omp commit` 也要看到这些 provider）：只写这一个目录，不碰 `extensions/` 下别的东西；内容没变的文件不重写，变了的先写临时文件再换名；按 `.studio-files.json` 清单删旧文件，清单指向目录外的路径忽略，插件自己的缓存不动。卸载不删这个目录（Tauri NSIS 没有自定义卸载钩子）。

6. **分叉 / Chat Graph 派生会话文件**（`src-tauri/src/features/history/session_tree.rs` 的 `prune_session_for_fork` / `fork_session_file_path` + `src-tauri/src/tasks/pool.rs` 的 `fork_task`，仓库所有者 2026-12-10 批准；Chat Graph 合并 / 压缩沿用同一规则，仓库所有者 2026-12-16 要求；同日要求 Chat Graph 支持彻底删除源会话文件）：`omp --fork` 整份复制父会话文件，会把父会话里已放弃的分支一起带进新会话，新会话的会话树 / 会话图里都是废弃分支。studio 改为自己写这份**新**文件：只保留 `root → 分叉点` 的父链（旁支、继承来的废弃分支一条不留），原子写到原父文件同目录、按 omp 命名 `<时间戳>_<id>.jsonl`，再用 `--resume` 起进程。**分叉只创建新文件，原父会话文件一个字节不碰**；标题槽按原行宽补齐（255 字节 + 换行），会话头的 `parentSession` / `forkTrigger` / `forkedAt` / `branchOf` / `providerPromptCacheKey` 照 omp 自己的消息级分叉格式写（omp 19.4.8 实测）。落在保留历史上的 `label` 条目也保留：不在 `root → 分叉点` 链上的最终标签重接到链尾，新文件仍是闭合单链。Chat Graph 的**合并 / 压缩**也在同一目录写新的线性派生会话（`src-tauri/src/features/history/chat_graph_edit.rs`）：合并按顺序拼接选中的线并去掉共享前缀；压缩对派生文件用临时 omp 进程执行 `/compact [soft|remote|snapcompact]` 或 `/handoff`，由 omp 自己写压缩条目。Studio 不直接修改已有会话文件。Chat Graph 的彻底删除必须同时满足：选中线条覆盖每个涉及会话在完整图里的全部节点（无未选分支、折叠分支、画布隐藏分支；全部选中才可勾选），且在确认框显式勾选；否则只把选中线条写进 Studio 本地隐藏集，绝不调用 `deleteSession`。完整选中并显式勾选时，删除线条对涉及的会话调用任务池的 `deleteSession`（omp 自己的 `/delete`，活任务走其进程、历史 / 归档会话走带租约的临时 omp 进程），合并 / 压缩在派生会话成功生成后对源会话调用同一路径删除（同一个源会话的其他分支也一起删除，活任务被关闭移除）；部分选中或未勾选时保留源会话文件，合并 / 压缩成功后只隐藏选中的源线。见 [session-tree.md](session-tree.md)「分叉」「项目会话图（Chat Graph）」。

7. **内嵌 Dynamic Workflow 插件**（`src-tauri/src/features/dynamic_workflow.rs`，仓库所有者 2026-12-12 批准；2026-12-27 起默认启用）：设置里的开关默认开启，首次启动或设置里没有该字段时 `ensure_if_enabled` 会把 exe 里 `build.rs` 打成 zstd 包的插件解包到 `<HOME>/<PI_CONFIG_DIR>/plugins/node_modules/omp-dynamic-workflows`，在 `<HOME>/<PI_CONFIG_DIR>/plugins/package.json` 的 `dependencies` 登记 `omp-dynamic-workflows`（保留已有依赖版本和其他字段），并更新同目录 `omp-plugins.lock.json` 的 `plugins.omp-dynamic-workflows.enabled`。已存在的插件目录（用户自己安装、开发副本、项目插件）一律不覆盖；Studio 自己安装且未被改动的副本按 `.omp-studio-bundle.json` 文件指纹（以及 0.13.18 及更早无 marker 副本的旧版 `src/omp-lazy.js` 指纹）原子升级到当前内嵌版本，用户改过或来源不明的目录保持原样；目录不完整时拒绝而不是删除；关闭只写 `enabled=false`，不删文件、不删 `package.json` 依赖。安装不联网，来源是 `src-tauri/resources/omp-dynamic-workflows`；设置默认开启。其他插件操作仍只经 `omp plugin …`。

"先写临时文件再换名"一律用 `src-tauri/src/settings.rs` 的 `write_text_atomic`（Windows 上 rename 覆盖被占用时有限次重试）。

**Chat Graph 精确删除例外（仓库所有者 2026-12-16 要求）**：删除画布上选中的分支时，studio 可以在**独立于 omp 进程**的情况下原子重写已有会话文件：只保留未选中线条的父链和共享前缀，移除选中线条独占的条目；没有剩余线条时仍经 omp `/delete` 删除整份文件。若该会话正被空闲任务进程打开，先通过 `pool.pause_session_file_owner_for_rewrite` 关闭进程、写完后 `restart_task` 重新加载；运行中 / 等待确认 / 执行工作流则拒绝精确裁剪。写入前必须校验选中/保留 leaf 都在文件中、保留结构引用不指向被删条目；任何不确定情况返回错误且不写盘。

**设置 → 会话管理 · 孤立附属目录清理例外（仓库所有者 2026-12-17 要求）**：只有和主会话文件同名、但主会话文件已经不存在（旁边没有 `<stem>.jsonl`）的附属目录，才允许由 Studio 移到系统回收站（`trash` crate，`src-tauri/src/features/session_management.rs`）。渲染进程只传快照里的 `<bucket>/<目录>` key；后端校验两个分量都不含路径分隔符 / 盘符 / `..`、目录存在且旁边没有同名 `.jsonl`，否则拒绝。现有主会话的附属目录不直接删改；删除主会话仍经 omp `/delete` 由 omp 一并清理。原因：这些孤立目录没有任何会话 / 任务 / Chat Graph 引用，却会占用大量磁盘（实测 18 个目录约 368 MB）；移到回收站可还原。

## 协议

- **协议类型不手写**：`npm run omp:update-wire -- <omp 版本>` 从官方 tag 拷贝 RPC 和 TSP 的类型，不装 `@oh-my-pi/pi-coding-agent` npm 包（oxlint 拦这个 import）。生成类型：`src/shared/omp-wire/rpc-wire.generated.ts`、`src/shared/tsp/tsp.generated.ts`（连同它引用的 `shell-viz.generated.ts`、`shell-trace.generated.ts`、`rich-text.generated.ts`），当前对应 omp 19.4.4。新拷一个文件时同时加进 `.prettierignore` 和 `.oxlintrc.json` 的 `ignorePatterns`（原样保留，方便和上游比对）。换了 TSP 类型要看 `tsp-session.ts` 的 `UNSUPPORTED_KINDS`：新种类默认进 hello 的 `kinds`，omp 就会改发它，没写组件前要排除。
- 不用 wire schema / TSP 规范里没有的命令、事件或 role；要用先问仓库所有者。
- **任务只有一种引擎：TSP**（伪终端里的交互式 omp），不做经典 rpc 任务引擎（仓库所有者 2026-10-21 批准），见 [tsp-migration.md](tsp-migration.md) §11。
- **rpc-ui 后台进程**（`serviceOmp`、`service/project-omp.ts`；登录、模型列表、斜杠命令列表、内置命令，不跑任务对话）：启动参数用 `--mode rpc-ui`（`--rpc` 会退回 TUI、往 stdout 输出 ANSI）；先 `negotiate_protocol` 协商 v2，处理 `rpc_chunk` 分块，不假设一行就是一个完整事件。见 [omp-rpc.md](omp-rpc.md)。
- **TSP 任务**：用 node-pty 自带的 ConPTY（`useConptyDll: true`），系统 ConPTY 会吞掉 APC。节点 `role`（如 `omp.editor.ask*`）不是公开契约，按 role 判断的逻辑集中在 `src/shared/tsp/` 的纯函数里，用录制的帧测。
- 给 omp 的命令统一加参数前，对每个会走到的子命令真跑一次：各子命令有自己的 flag 表（`-e` 的教训见 [client-accounts.md](client-accounts.md)「加载」）。

## 进程

- **不能留孤儿进程。** 会话和 stdin 绑定；所有退出路径（托盘退出、菜单退出、安装更新、系统注销）都要明确关掉 omp 子进程。新增退出入口必须经过 `window/shutdown.ts`（`app.quit()` 或 `finishShutdown()`），否则会被窗口的 close 处理器拦成"只隐藏"。窗口 × 只隐藏窗口，任务继续跑。
- 主进程被强杀时 omp 的孙进程会留下，所以 omp 子进程放进 Job Object（`KILL_ON_JOB_CLOSE`）兜底。内置终端和 TSP 的 pty 各用自己的 Job（`assignToOwnJob`），结束时先 `taskkill /T /F` 再 `pty.kill()`，spawn 和 kill 都在 `withPtyLock` 里；归档任务、丢弃 worktree 前也要这样结束，否则目录被占着删不掉。细节见 [task-model.md](task-model.md)「进程树兜底」。
- macOS 没有 Job Object：同一个入口（`assignToAppJob` / `assignToOwnJob`）在 darwin 上起 `sh` 看门狗（`platform/posix/watchdog.ts`），杀进程树用 `platform/posix/process-tree.ts`（`ps` 列表 + SIGKILL），不另写一套。mac 分支没有真机验证，改动时在 [mac.md](mac.md) 记下哪些没实测。
- 启动子进程不用 `shell: true`，不把用户输入拼进命令字符串，参数一律用数组（`scripts/check.ts` 的 `shell-true`）。
- 原生调用用 koffi，只在 `src/main/platform/win32/ffi.ts` 里 `koffi.load`（oxlint 拦别处的 import）。
