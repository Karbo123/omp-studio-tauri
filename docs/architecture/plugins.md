# 插件和市场（设置 → 集成与插件）

界面规格见 spec §4.19（`docs/design/spec/4.19-settings-page.md`）「集成与插件」。这里写数据从哪来、omp 18.12.5 实测了什么、哪里不能信文本。

## 通道

只用 omp 的 CLI：`omp plugin …`（`src/main/plugins/plugin-cli.ts`），不读写 `~/.omp` 下的任何文件（[omp-boundaries.md](omp-boundaries.md)）。**唯一例外是内嵌 Dynamic Workflow**（见下）；其余插件操作仍不走文件写入。

### 内嵌 Dynamic Workflow（Tauri）

`src-tauri/resources/omp-dynamic-workflows/` 是编译进 exe 的插件包（`build.rs` 按相对路径排序后打成确定性的 zstd 包，运行时由 `resource_pack` 解压；不联网下载；面向 Windows 打包时排除 linux/darwin 原生预编译产物和 node_modules 里的 README/CHANGELOG/map，保留 skills 文档和许可证）。设置 → 通用 → Dynamic Workflow 默认开启（owner request，2026-12-27；首次安装 / 旧设置里没有 `dynamicWorkflowEnabled` 字段时都按开启处理，显式保存为 `false` 才关闭）；启动时 `features/dynamic_workflow.rs` 的 `ensure_if_enabled` 和打开开关时都会把插件解包到 `<HOME>/<PI_CONFIG_DIR>/plugins/node_modules/omp-dynamic-workflows`，在 `<plugins>/package.json` 的 `dependencies` 里登记 `omp-dynamic-workflows`（已有版本和其他字段原样保留），再把 `omp-plugins.lock.json` 里的 `enabled` 置为 `true`，然后才发设置事件。omp 的加载器会跳过只在锁文件里、没在 `package.json` 声明的插件（`skipping stale lockfile entry not declared in package.json`），所以 `package.json` 必须同步登记。关闭时先发设置事件（右上角入口立即消失，打开的面板同时关闭），再把登记里的 `enabled` 置为 `false`，`package.json` 的依赖保留；插件文件保留，重新打开不重复下载/复制。已有插件目录（包括用户自己安装和开发副本）不覆盖；但 Studio 自己安装的目录带 `.omp-studio-bundle.json` 文件指纹，未被改动的旧副本会在启动/打开开关时原子升级到当前内嵌版本（0.13.18 及以前安装的无 marker 副本按旧版 `src/omp-lazy.js` 指纹识别），用户改过的、开发副本、符号链接和非本插件的目录仍然保留。`package.json` / 锁文件格式坏了就报错且不覆盖（两个文件都校验通过才写）；安装失败时设置保持关闭并把错误交给设置页。

**OMP 19.6 兼容**：omp 19.6 的扩展加载器不再允许插件代码里动态 `import("@oh-my-pi/…")`（会报 `Cannot find package`，并且 OMP 19 移除了 `thinking` 子路径），嵌入插件的 `src/omp-lazy.js` 因此改为本地实现：thinking 选择器解析、frontmatter（运行时用 `Bun.YAML`，测试环境退回简单 YAML 解析）、JSON Schema 校验（优先注入的 TypeBox `Type.Unsafe`，没有时用结构校验）、语言映射。这样工作流子代理在真实 omp 任务里才能启动，而不是只在加载命令时成功。
### 工作流触发设置（面板 ↔ 内嵌插件）

- 面板在第一次打开触发设置浮层时调 `getWorkflowSettings(taskId)`，改动即时（文本输入 400ms 防抖）调 `saveWorkflowSettings(taskId, patch)`。Rust 读写 `~/.omp/workflows/settings.json`，若项目已有 `~/.omp/workflows/projects/<key>/settings.json` 也同步写；字段映射：`enabled→keywordTriggerEnabled`、`mode→triggerMode`、`words→keywordTriggerWords`（并镜像 `keywordTriggerWord`）、`semanticModel/semanticThreshold→semanticTrigger.model/threshold`、`heuristicMinChars→heuristicTrigger.minChars`。插件按 `cwd` 读全局 + 项目合并后的设置，每次 `input` / `before_agent_start` 通过 mtime+size 缓存重读，所以面板保存对当前会话下一轮立即生效，不需要重启。
- 模式：`keyword` 只用触发词；`heuristic` 本地同步打分（正向意图类别 + 列表/多步连接词/多行/显式步骤等结构信号）；`semantic` 由轻量模型分类（短 system prompt、`maxTokens: 80`、关闭 reasoning、默认 4000ms 超时、默认阈值 0.65、失败/超时按不触发处理）；`hybrid` 依次 keyword → heuristic → semantic。代码里触发词在所有模式下都是显式放行通道（语义/启发式模式下命中触发词仍会直接 arm 并跳过模型分类）；`/effort` 常驻入口独立于“自动触发”开关。
- 命中后不改写用户消息：`before_agent_start` 返回 `customType: "workflow-armed"`、`display: false` 的隐藏消息，并把 `workflow` 加入本回合活动工具，`turn_end` 恢复；最终是否真调用 workflow 工具由模型结合指令自行判断（问题/闲聊/简单任务可直接回答）。
- 触发词匹配大小写不敏感、任一配置词命中即可，默认 `workflow` 同时匹配 `workflows`；斜杠命令、路径、ASCII 标识符片段不误触发（`/workflows`、`my-workflow`、`workflow_x`），中文/CJK 触发词不要求两侧有空格（「请用工作流分析这个项目」可命中）。语义模型留空时先取 `model-tiers.json` 的 `small`，没有再取当前最轻的可用模型（分类器支持 `sessionModel` 回退，但当前扩展安装点没有传它）。

工作流面板的 run 轮询在会话文件还没落盘时也会用文件名尾段的会话 id 先接上刚开始的后台 run，避免等第一条回复写入 `session.jsonl` 才显示；同项目的 run JSON 解析缓存在全局锁外读取/解析，只做瞬时快照和写回，并且不会因为当前任务的会话链不包含其他会话就删掉其他任务的缓存项（只按目录成员和容量淘汰）。历史会话索引扫描同样在进程内串行，避免并发扫描清空/覆盖共享缓存。

工作流逻辑图（`meta.graph` 的节点/边）由 `src/shared/workflow-graph-layout.ts` 计算纯几何：每个节点只有一个居中的输出/输入锚点，不再按边数拆成一排端口；同源扇出共用一条干线 + 一条横向总线再垂直落到各目标中心，同目标扇入从各源直线落到共享横向总线再汇入单干线；分叉/汇合点只在三向以上连接处画实心节点，两条线真正交叉时在干线一侧开槽。回路、回边和跨层边仍走外侧独立车道。布局方向默认由 `chooseWorkflowGraphDirection` 按实测画布尺寸比较纵向/横向布局的适配渲染面积自动选择；点面板的切换按钮后固定为该 run 的手动方向，换任务或换 run 回到自动。

连线标签（`meta.graph.edges[].label`）只放在该边自己的独占段上：扇入汇聚靠源节点出口、扇出分支靠目标节点入口，共享干线上不放标签；放不下时沿独占段向外让位并用短引线连回本线，不再退到图外的备用位置（不改变节点位置和走线）。React Flow 缩放低于 `WORKFLOW_EDGE_LABEL_MIN_ZOOM`（0.75）时收起图内标签，悬停连线显示原尺寸浮层标签、点击固定、点空白解除；放大回阈值以上恢复标签常显。

`meta.graph` 现在是硬契约：`parseWorkflowScript` 要求声明非空 nodes/edges，静态检查每个 `agent()` / 生成子代理的 helper（`verify`、`judgePanel`、`completenessCheck`）必须带 `graph: "<node-id>"` 且命中已声明节点，并拒绝声明了却没有 agent 引用的节点；无法静态判断的动态参数在运行期由 `agent()` 校验并记录实际使用的节点，结束时再核对覆盖。运行期不匹配（缺失、未知节点、动态分支里未使用的声明节点）写入共享运行的 `graphMismatch`，即使脚本 `try/catch` 吞掉抛错，整次运行仍以 `Workflow graph mismatch`（`SCRIPT_VALIDATION_ERROR`）失败；后台运行的失败消息会作为触发下一轮的用户可见消息退回给模型，同步工具调用则直接返回错误，模型据此修改脚本并重新调用 workflow。
工作流模型与思考强度：每个 `agent(prompt, { graph, model?, thinkingLevel? })` 可以单独指定模型和思考档位（`auto` / `off` / `minimal` / `low` / `medium` / `high` / `xhigh` / `max`；`thinkingLevel` 覆盖 `model` 里的 `:thinking` 后缀）。`meta.graph.nodes[]` 也可以声明可选的 `model` / `thinkingLevel` 作为该节点 agent 的默认值（优先级在 phase model 之后、implicit medium / session default 之前）；agent 调用显式给出的 `thinkingLevel` 与节点声明冲突时按 `Workflow graph mismatch` 失败。子代理实际会话创建后会把解析到的模型 id 和配置的思考档位写回 run record 的 `agents[].model` / `thinkingLevel`，图节点圆角卡片同时显示模型与思考档位胶囊（运行前用 `meta.graph` 声明，运行后以实际解析为准）。
工作流中断恢复：插件 manager 启动时 `recoverStaleRuns` 把磁盘上残留的 `running` 记录改成 `paused`，标记 `pauseReason: "interrupted"` 并累加 `interruptedResumeAttempts`；`session_start` 绑定会话后由 `scheduleInterruptedResumes` 对属于当前会话、未关闭 `autoResume`、尝试次数未超上限（3 次）的运行在 1.5s 后自动调用 `resume()`，通过 persisted journal 回放已完成 agent 的前缀（不重跑、不重复计费），只继续执行剩余部分。journal 的 call hash 现在包含 `thinkingLevel`，但旧版插件写的条目没有这个字段；回放同时接受不含 `thinkingLevel` 的旧 hash（新条目仍按含 `thinkingLevel` 校验，改档位会让缓存失效重跑），表单里显式写 `thinkingLevel` 的脚本也不会因此整份从头重跑。右侧工作流面板在 `paused` / `failed` 状态显示“恢复运行”按钮，经 IPC `resumeWorkflow(taskId, runId)` 发 `/workflows resume <id>`（只允许字母、数字和 `._-`），等插件确认 `Resumed …`；这也覆盖插件版本更新/手动暂停留下的 paused 运行。

`workflowsAvailable` 先看 `StudioSettings.dynamicWorkflowEnabled`，关闭时直接返回 `false`；再按 omp 加载器同样的规则检查 `<plugins>/package.json` 是否声明了该插件（文件不存在或解析失败时按加载器行为退回只看锁文件），避免锁文件里还留着 `enabled=true`、加载器实际跳过插件时界面误报可用。前端 `WorkflowsToggle` 也直接读设置做门控，不等 IPC；`workflows-store` 在开关变化时清掉按任务的可用性缓存并重新查询，避免“设置已关闭但图标还在”的滞后。
`ipc/plugin-handlers.ts` 用 `runOmpCommand`（和用量查询同一个，args 数组、不走 shell）跑：用户范围在 `userData/service/`，项目范围在项目目录（见下）。

IPC：`listPlugins(projectId | null)`、`discoverPlugins(marketplace)`、`getPluginConfig(plugin)`、`runPluginAction(action, projectId | null)`。
渲染进程只能发封闭联合 `PluginAction`（`src/shared/omp-output/plugins.ts`）；`parsePluginAction` 校验，`pluginActionArgs` 拼参数数组。
插件 id / 市场名 / 功能名 / 设置键走白名单正则；设置值和市场来源不能含控制字符、不能以 `-` 开头（omp 会把它们当成选项，实测 `config set … -5` 报 `Unknown option`）。
改动类动作在主进程排队串行（omp 写同一份 lockfile / registry），一个失败不会卡住后面的。
退出码非 0：抛错，message 是 omp 自己的话（去掉 `✘ ` 前缀，从 stdout 或 stderr 取），界面经 `reportError` 弹出。

工作流归属与接管：每条 run 记录只有一个 owner（run JSON 的 `sessionId`，只有插件能写）。Studio 的 watcher 按当前会话精确 id 显示活动 run（`owned: true`），祖先会话只继承已结束（`completed` / `failed` / `aborted`）历史（`owned: false`，只读、不算运行中、不提供 Resume）；fork 不会转移正在运行的 run。owner 任务被删除、归档或回溯换文件后，Studio 只读扫描项目 run 目录并向选定的继承任务进程发 `/workflows adopt <runId> <fromSessionId>`；插件在 run lease + compare-and-set 下改写 owner（同一进程回溯直接改内存中的 managed run），把残留 `running` 归一为 `paused` / `interrupted` 并按策略继续恢复。后台接管只在继承任务空闲（`restartable()`、有进程）且能立即拿到 `ui_lock` 时执行，不会占着锁等输入框；忙时 watcher 下一轮再试，避免把用户发送 / 切模型堵在后面；成功回 `Adopted …` 后 Studio 等下一轮轮询显示 `owned: true`。fork 的 `branchOf` / `parentSession` 让父文件删掉后仍能认出链路；没有父文件时从文件名推出 id，父文件恢复后重算链路。关闭标签但任务仍存在时不转移，恢复该任务时仍由它自己继续；同一进程内回退换文件（`leftSessionFiles`）把旧会话的活动 run 接给任务当前会话。`resumeWorkflow` 与插件 `resume` / `stop` / `rm` 都会拒绝不归当前会话的 run；陈旧且没有活租约的 `running` 记录在界面上按 `paused` 展示，不再拖住托盘、任务标签或发送确认。

## 项目范围（`--scope project`）

不需要 rpc-ui：在项目目录里跑同一个 CLI。渲染进程只传 `projectId`，主进程用项目记录里的目录当 cwd（项目不存在 → IpcValidationError）；`action.scope === "project"` 却没有 projectId 时拒绝，不会悄悄装到用户范围。
`PluginAction` 的 enable / disable / uninstall / upgrade(id) / install 带可选 `scope`，拼成 `--scope <scope>`；`upgrade` 不带 id（全部）时 omp 忽略 scope。

实测（omp 18.12.5，临时 `PI_CONFIG_DIR` + 临时项目目录，样本 `list-project-both-scopes.json`、`install-project.txt`、`disable-ambiguous-scope.txt`）：

- 在项目目录里 `plugin list --json` 同时返回用户和项目范围的市场插件；在别的目录里只有用户范围。同一个 id 在两个范围都装了就是**两条记录**（各带 `scope` 和自己的 `entries`），`parsePluginList` 按 id 合并成一个插件的多个 `installs`，界面一个安装一行。
- 项目范围的文件在 `<项目>/<PI_CONFIG_DIR 名>/plugins/`（默认 `.omp/plugins/`）；项目目录要有 `.git` 或 `.omp` 才被当成项目根。
- 两个范围都装了时，不带 `--scope` 的 enable / disable / uninstall 退出 1：`Plugin "x" is installed in both user and project scope. Use --scope user or --scope project …`。所以界面的每个动作都带自己那一行的 scope。

改完后设置页提示"在运行中的任务里重新加载"：对每个**空闲**任务发 `runTaskCommand(taskId, { kind: "reloadPlugins" })`（TSP 走 `/reload-plugins`），忙的任务不碰，提示数量。依据 omp 文档 `marketplace.md`：`/plugins enable|disable` 会刷新当前会话，其他市场改动只写磁盘，需要 `/reload-plugins`。

## omp 18.12.5 实测（样本在 `fixtures/omp-plugin/`，路径已脱敏）

**`PI_CODING_AGENT_DIR` 管不住插件目录**：插件、市场注册表在 `<HOME>/<PI_CONFIG_DIR>/` 下（`plugins/`、`marketplaces.json`），不在 agent 目录里。测真实 omp 一定要设 `PI_CONFIG_DIR`，用完删掉那个目录，否则会写进真实的 `~/.omp`。

`--json` 只对一部分子命令有效：

| 命令 | 输出 |
|---|---|
| `plugin list --json` | JSON：`{ npm: [{name, version, path, manifest:{features,settings,description?}, enabledFeatures, enabled}], marketplace: [{id, scope, entries:[{scope, installPath, version, installedAt, lastUpdated, enabled?}]}] }`；`enabled` 为 true 时**不出现**，只有停用时是 `false` |
| `plugin doctor --json` | JSON：`[{name, status: ok\|warning\|error, message}]` |
| `plugin features <name> [--enable f\|--disable f] --json` | JSON `{plugin, enabledFeatures: null\|[…], availableFeatures}`；带 `--enable/--disable` 时前面多一行 `✔ Updated features for …` |
| `plugin config list <name> --json` | JSON `{settings, schema}`；`config set` / `config delete`（没有 `reset`）输出 `✔ …`；类型不对退出 1：`Expected number` |
| `plugin enable\|disable <id> --json` | JSON：`{"enabled": id}` / `{"disabled": id}` |
| `plugin marketplace list` | **纯文本**（`--json` 被忽略）：`Configured Marketplaces:` 空行 `  <名称>  <来源>`；空时 `No marketplaces configured` |
| `plugin discover [<市场>]` | **纯文本**：`Available Plugins (<市场>):` 空行，每个插件 `  <名称>[@<版本>]` + 缩进 4 格的说明；空时 `No plugins available`。**不带市场名时不标出每个插件属于哪个市场**，所以界面按市场逐个 `discover <市场>` |
| `plugin install <name@market> --json` | **纯文本** `✔ Installed …`；`--dry-run --json` 才是 JSON |
| `plugin upgrade [id] --json`、`uninstall`、`marketplace add/remove/update` | **纯文本**（`✔ …` / `✘ …`）；链接插件升级退出 1（`nothing to upgrade`） |

市场插件（`name@marketplace`）没有 features / config：`plugin features|config … <id>` 退出 1 `Plugin "…" not found`，所以详情页只给 npm / link 插件显示这两项。

## 解析

`src/shared/omp-output/plugins.ts`（`parsePluginList`、`parseDiscover` 等）。纯文本格式不是 omp 的契约：认不出来就抛 `PluginOutputError`（message 带原文开头），界面显示它，不吞。空列表的两句纯文本按"空"处理，不是错误。

单测：`test/omp-plugins-output.test.ts`（样本解析、动作校验与参数）、`test/plugin-cli.test.ts`（假的 `RunOmp` 回放样本：串行、错误原话、空状态）。

## 预设市场

`PRESET_MARKETPLACES`（`src/shared/omp-output/plugins.ts`）列四个 Anthropic 市场，来源文档 https://code.claude.com/docs/en/plugins/anthropic-marketplaces 。omp 18.12.6 实测：`marketplace add <owner/repo>` 后 `marketplace list` 的来源列原样回显 `owner/repo`，**市场名取自仓库 `.claude-plugin/marketplace.json` 的 `name`，不一定等于仓库名**（如 `anthropics/claude-plugins-community` → `claude-community`）。"已添加"判断：市场名等于预设名，或来源（忽略大小写）等于预设来源。不预设 `anthropics/claude-code`（演示市场，插件与官方重复）。

## 已知限制

- npm / link 插件的 features / config 只在用户范围（omp 对它们读写用户 lockfile）。
- 不做 npm 包安装（只装市场插件）和 `plugin link`；已有的 npm / link 插件可以启停、改功能和设置、卸载。
- 安装拉仓库 / 装依赖，超时（`ipc/plugin-handlers.ts` 的 `ACTION_TIMEOUT_MS`）会杀进程并报错。
- 实测中 `install p1@nope`（不存在的市场）在 Windows 上报了 `EPERM … symlink`，不是 "not found"；原话照样显示。

## Skills（设置 → 集成与插件 → Skills：列出、停用 / 启用、删除、添加）

实测版本：omp 18.12.6（2026-10-24；临时 `PI_CODING_AGENT_DIR` + 临时 `USERPROFILE` / `HOME` + 临时项目目录）。界面规格见 `spec.md` §4.19 的 Skills 条。

**skill 从哪来**（`omp://skills.md`）：`<根>/skills/<名字>/SKILL.md`，只认一层；根包括用户 agent 目录的 `skills/`、`~/.agents/skills`、项目的 `.omp/skills` 和 `.agents/skills`、别家工具的目录、市场插件、`omp skill install` 装的包、`skills.customDirectories`、MCP 的 `skill://`。重名时高优先级的保留原名，其余变成 `<命名空间>/<名字>`。provider 分两类：用户放进 `skills/` 的文件夹（`native` / `agents` / `claude` / `codex` …）和插件类（`omp-plugins` / `claude-plugins` / `skillshare` / `omp-managed` …），后者不能删。

**读：`omp skill list --json`**（实测）：输出 `{ skills: [{ name, description, filePath, baseDir, source, hide }], warnings: [] }`，列出**所有**发现到的 skill，不只是注册表装的。`source` 是 `<provider>:<level>`，如 `native:user`、`agents:user`、`agents:project`。

**cwd 怎么选**（项目级发现会沿 cwd 往祖先目录找，所以 cwd 决定来源标注）：实测 cwd 在家目录**下面**时，`~/.agents/skills` 标 `agents:user`；cwd **就是**家目录时，`~/.codex/skills` 等被标成 `codex:project`。所以用户范围在中性目录（`serviceCwd()` = `userData/service`）里跑，项目范围在项目目录里跑（用户级 + 项目级都在，靠 `source` 后缀区分）；`level` 只按 `:project` 后缀判断，其余算用户级。

**停用 / 启用**：`disabledExtensions` 数组里放 `skill:<name>`（omp 自己的 `/extensions` 面板也改这个键；对原名和最终名都生效）。**被停用的 skill 不再出现在 `omp skill list --json` 里**（实测），所以主进程把配置里的 `skill:<name>` 补成"已停用"行（只有名字）。写：`omp config get --json disabledExtensions` 读出整个数组（这个键还装 `context-file:…`、`extension-module:…`），只加减 `skill:<name>`，别的条目按原顺序原样 `omp config set --json disabledExtensions -- '<JSON 数组>'` 写回；没变化不写。读写都在中性目录里跑。**项目层写不了**：`omp config set` 只写用户配置（没有 `--scope`），项目的 `.omp/config.yml` 能整个覆盖这个数组（数组设置被更高优先级的层替换、不合并，`omp://context-files.md`），studio 不自己改项目文件（[omp-boundaries.md](omp-boundaries.md)），所以项目层 skill 的开关禁用、悬停说明。已知限制：用户配置里停用的名字，在项目里同名的项目层 skill 也会被停用（按名字匹配）；项目的 `.omp/config.yml` 自己设了 `disabledExtensions` 时会盖过用户的，界面不知道。

**删除**：渲染进程只传 `name` + `scope`（+ projectId）。主进程重新跑 `omp skill list --json`，按名字和层级找到条目，校验：provider 不是插件类；`baseDir` 是绝对路径、形如 `…/skills/<目录>`；`baseDir/SKILL.md` 是文件。通过后 `shell.trashItem(baseDir)`（进回收站，不直接删）。列表给每行带 `removable`（同一套校验）、`folder`（脱敏路径，只用于确认框显示）、`shared`（provider 是 `agents`，确认框多一句其他 agent 工具也会失去它）。

**添加**：`pickSkillFolder`（主进程弹对话框，路径留在主进程，只给 token）：读 `SKILL.md` 的 frontmatter，必须有非空的 `name` 和 `description`；`name` 会成为目标文件夹名，所以要是合法文件夹名、且不含 `/` `\`（omp 保留给命名空间，`omp://skills.md`），规则见 `src/main/integrations/skills.ts`。`addSkill(token, target, scope, projectId)`：目标 `shared` = `.agents/skills`，`omp` = agent 目录 / 项目 `.omp` 下的 `skills/`；复制前重读一次 `SKILL.md`（名字变了就拒绝），目标已存在、或目标在被添加的文件夹里面都拒绝；复制不覆盖（`errorOnExist`）。这是 [omp-boundaries.md](omp-boundaries.md)「自己写 omp 配置的例外」第 4 项（所有者批准，2026-10-24：写进 skill 文件夹，别的不写）。

**让运行中的任务看到**：skill 在 omp 会话启动时发现，没有文件监视；`omp://marketplace.md` 说 `/reload-plugins` 会刷新 skills、斜杠命令、子代理和 MCP。添加 / 停用 / 启用 / 删除后显示插件区同一条 `plugins.reload.*` 提示（`plugins-store.ts` 的 `requestReload`）；[推测] 它也会重读 `disabledExtensions` 和 skill 文件夹，没有逐项实测；新任务一定读到最新状态。

**实现**：IPC 在 `ipc/integrations-handlers.ts`，参数校验后转调 `src/main/integrations/skills.ts`（不 import electron，回收站函数和 omp 执行器注入，单测直接用）。解析在 `shared/omp-output/skills.ts`。

**测试**：`test/omp-skills-output.test.ts`（解析、`disabledExtensions` 的加减）、`test/integrations-skills.test.ts`（真实临时目录，路径带空格和中文）；e2e `test/e2e/settings-functional.e2e.ts` 的 “Skills 分组” 和 “Skills 添加（共用 / 只有 omp）、停用与启用、删除进回收站”（`USERPROFILE` / `HOME` / `PI_CODING_AGENT_DIR` 全在临时目录，选文件夹对话框用 `app.evaluate` 打桩；删除是真的进系统回收站）。项目范围的添加 / 删除 e2e 没有覆盖，只有单测。
