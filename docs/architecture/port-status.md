# Rust + Tauri 移植状态

参考实现固定在 `../omp-studio-reference`（commit `fb33fdc0`）。这份文档只记**现在是什么、还缺什么**；逐项改动看 git。

## 已落地

| 子系统 | Rust 位置 | 验证 |
|---|---|---|
| 任务、TSP 文档、伪终端、Job Object | `src-tauri/src/tasks/`、`src-tauri/src/tsp/` | 现有任务状态机 / 文档 / 解析单测；真实 omp 任务跑过 |
| 输入框卡片派生状态（模型、思考强度、上下文、费用） | `src-tauri/src/tsp/composer.rs` | 纯函数单测；界面显示 DeepSeek V4.1 Flash |
| git 状态、diff、stage/unstage/discard、提交、push、PR、worktree | `src-tauri/src/features/git*` | 42 个单测 + 真实 git 检查；真实 omp 建 worktree、移除成功 |
| 会话列表、恢复、归档、会话树、压缩前历史、聊天图、用量 | `src-tauri/src/features/history*` | 35 个单测；真实 `~/.omp/agent/sessions` 只读冒烟 |
| 终端（pwsh / powershell / ComSpec / Git Bash / WSL / POSIX） | `src-tauri/src/features/terminal*` | 22 个纯逻辑单测；真实 pwsh 冒烟（echo 回显） |
| omp 设置、模型角色、自定义模型、MCP、Skills、SSH、插件 | `src-tauri/src/features/omp_config*` | 69 个单测；真实 omp 配置 / agent.db 探针 |
| 文件树、`@` 补全、预览、路径链接、右键菜单 | `src-tauri/src/features/files.rs`、`src-tauri/src/previews.rs` | 5 个单测；界面里读过目录和 AGENTS.md |
| 无边框窗口、三键、拖拽区、窗口位置记忆、托盘 | `src-tauri/src/window_state.rs`、`src/renderer/src/app/WindowControls.tsx`、`src-tauri/src/lib.rs` | 界面里最大化和还原过；关闭隐藏到托盘 |
| 模型目录和默认模型 | `src-tauri/src/features/omp_config/fetch_models.rs` | `omp models --json` 36 个模型；默认模型来自服务进程 `get_state`（DeepSeek V4.1 Flash，thinking max） |
| 任务级命令（切模型、思考强度、快慢模式、压缩、排队、斜杠命令、/context） | `src-tauri/src/tsp/commands.rs`、`src-tauri/src/tasks/runner.rs` | 33 个新单测；真实 omp 命令路径已接 |
| omp 服务进程：provider 列表、账号、退出、斜杠命令、API key | `src-tauri/src/service.rs`、`src-tauri/src/commands/mod.rs` | 真实 `omp --mode rpc-ui` 握手、`get_login_providers`、无效 provider 的登录失败路径验证过 |
| 会话用量脚注、回复里的 SVG 源码（从会话文件补） | `src-tauri/src/features/history.rs`、`src-tauri/src/tsp/figures.rs` | 按签名找 ```svg 围栏；2 个单测 |
| 子代理记录（只读存档 jsonl + md） | `src-tauri/src/features/history/subagent.rs` | 2 个临时目录单测；Hub 驱动有 1 个夹具查找单测，真实子代理操作没跑（要模型） |
| 路径系统图标（Windows shell HICON → PNG data URL） | `src-tauri/src/features/files.rs` | 1 个单测；真实 README.md 返回 4 KB PNG |
| MCP OAuth 登录（/mcp reauth） | `src-tauri/src/mcp_reauth.rs` | 真实 omp 对不存在的服务器返回 failed 和原文 |
| 会话请求记录（stats.db messages / tool_calls） | `src-tauri/src/features/stats.rs` | 真实 stats.db 返回 500 条请求和工具调用 |
| 用量额度和每日消耗（omp usage / stats） | `src-tauri/src/features/usage.rs` | 1 个解析单测；真实 `omp usage --json`、`omp stats --json` 返回过数据（无登录账号时 accounts 为空） |
| 终端登录（TERMINAL_LOGIN_ID 的 TSP 通道） | `src-tauri/src/terminal_login.rs`、`src-tauri/src/tsp/login_flow.rs` | 2 个流程夹具单测；真实 omp 登录窗出现、取消返回 cancelled |
| 会话树分叉与回溯（forkTask / forkSession / branchTask） | `src-tauri/src/tasks/pool.rs`、`src-tauri/src/tsp/commands.rs` | 2 个分叉点单测；真实 omp `--fork` + `/tree` 分叉、就地回溯成功 |
| 分享会话（omp share） | `src-tauri/src/features/history.rs` | 1 个输出解析单测；真实上传没跑（会外发会话） |
| 目标模式（/goal 创建、暂停、恢复、放弃、状态） | `src-tauri/src/tsp/goal.rs`、`src-tauri/src/tsp/commands.rs` | 5 个单测（含 goal 夹具回放）；真实 omp 没发目标请求 |
| 内置命令（/tools /session /changelog /memory /mcp） | `src-tauri/src/features/builtin.rs` | 3 个单测；真实服务进程跑通 `/tools` |
| 导出 HTML、在文件夹中显示 | `src-tauri/src/features/export.rs` | 2 个单测；`omp --export` 真实导出过一份会话 |
| 会话删除和标签 | `src-tauri/src/features/history/mutations.rs` | 7 个临时目录单测（回收站、标签追加、半行拒绝） |
| 宠物窗口和 `window.pet` | `src-tauri/src/pet.rs`、`src/bridge/pet.ts` | 13 个单测；release 里宠物页加载、改名和摸一摸成功 |
| 工作流面板：可用性、Web 控制台、触发设置 | `src-tauri/src/features/workflows.rs` | 4 个单测（插件登记、项目 key、设置合并和补丁） |
| worktree 创建、setup 脚本、丢弃、孤儿清理 | `src-tauri/src/features/git/worktree.rs`、`src-tauri/src/tasks/pool.rs` | 真实 omp 建/删 worktree；3 个单测覆盖清理、脏 worktree 保留、引用保留 |
| PR 打开（标题 `· #N` → remote 地址） | `src-tauri/src/tasks/runner.rs`、`src-tauri/src/features/git/pull_request_url.rs` | 标题解析和 remote 地址单测；没打开过真实 PR |
| `/btw` 旁路提问（弹窗/便签读取、提问、追问、取消、磁盘历史） | `src-tauri/src/tsp/btw.rs`、`src-tauri/src/tsp/btw_history.rs`、`src-tauri/src/tasks/runner.rs` | 弹窗/便签夹具、历史目录、状态词 4 个单测；真实 omp 发过普通 prompt 和 /btw（DeepSeek） |
| Tavily 备用 key 存储和用量查询 | `src-tauri/src/features/tavily.rs` | 回复解析单测；扩展部署不在这个移植里 |
| omp 自管安装、接管、检查更新、PATH、`omp update` | `src-tauri/src/features/omp_manager.rs` | 真实构建服务 JSON；版本切换/裁剪单测；没跑 220 MB 下载 |
| 提示词增强（风格、自定义要求、输出清洗、取消、流式预览） | `src-tauri/src/features/prompt_enhance.rs` | 2 个纯逻辑单测；没发真实模型请求 |
| 内置浏览器面板（原生子 WebView、地址栏、前进后退刷新停止、AI 的 CDP 控制） | `src-tauri/src/features/browser.rs`、`browser_cdp.rs` | 地址/帧解析单测；真实 omp 19.4.8 + Puppeteer 打开 example.com、截图 |
| 应用更新（GitHub latest.json、签名、下载、安装） | `src-tauri/src/features/update.rs`、`.github/workflows/release.yml` | 状态单测；真实 v0.13.4 检查到 v0.13.5 并下载 14.8 MB 签名包；安装未点（会替换本机应用） |
| 客户端账号扩展部署 | `src-tauri/src/features/client_accounts.rs`、`resources/studio-accounts/` | 临时目录单测（递归文件、清单删除）；release 启动后 `~/.omp/extensions/studio-accounts/` 文件齐全，`omp -p` 加载无扩展错误 |
| 任务删除（带会话文件） | `src-tauri/src/tsp/commands.rs`、`tasks/pool.rs` | 真实 omp 发 prompt 产生会话文件，`/delete` 后文件不存在、任务移除 |
| 诊断导出、窗口主题 | `src-tauri/src/features/diagnostics.rs`、`commands/app.rs` | 编译和界面调用路径；文件内容未人工检查 |

## 2026-12-11 逐项审计

对照 Electron 版固定 worktree 逐模块审计后修掉的偏差（不是“逐行等价”的证明，只是已知偏差）：

- 字号设置真正缩放 WebView（原先只存设置）；原生 Ctrl+滚轮事件后把缩放拉回设置档位。
- 客户端账号扩展部署到 `<agent 目录>/extensions/studio-accounts`，不再写到 `~/.omp/extensions`。
- sendPrompt 处理 fileIds、whenBusy、图片（图片走 omp 的 edit + 括号粘贴 + action submit）；sendReviewComments 同样处理 whenBusy。
- stopTask 返回 RestoredQueue，取回 omp 中断时写回输入框的排队消息。
- 起进程前检查 worktree / 会话文件 / 会话租约 / cwd；会话文件被删后发消息会清掉记录重新开新会话。
- 任务状态从文档推导待办、模式、扩展状态、自动压缩、composerPrefill 和 workflow runs。
- 归档 / 删除 / 丢弃 worktree 前关闭任务终端；终端登录补 Tern 环境。
- 删除历史会话时，挂在任务上的走任务池的 omp `/delete`；会话列表重扫时对账缺失文件。
- 分支 / 分叉支持 include 语义和 AI Output 节点。
- 浏览器面板关闭只隐藏不销毁页面；CDP 连接期间页面保留；前进/后退可用性走 WebView2 原生状态。
- 设置写盘合并期间不丢最后一次修改；日志写入前脱敏；PATH 按平台分隔符解析。
- 启动时写 goal 自动推进 / 关闭首次引导的默认（用户明确设过就不碰）。
- 用量刷新参数、登录/退出/key 之后刷新服务进程和模型目录。

仍未接 / 未验证：

- 第三方 provider 的真实 OAuth 登录流程；登录进程仍用独立 rpc-ui + 占位模型，没有完全复用服务进程。
- 宠物对任务状态/通知的生长、情绪和 one-shot omp 语音。
- prompt enhance 的 includeHistory / includeGit 上下文和 fallback 模型选择。
- 代理只注入了 omp 子进程环境；安装器 / 模型目录 / Tavily / 应用更新等 ureq/curl 路径还没统一走设置里的代理。
- 未挂任务的会话删除仍直接移进回收站，没有临时 omp `/delete` + 租约检查。
- 图片发送、原生 zoom/frame、自动更新安装、macOS / Linux 没有真实端到端验证。

## 还没接

只剩平台验证和少量后台 RPC：

1. **macOS / Linux**：Windows 上编译、真实 omp 和界面冒烟通过；macOS / Linux 的 cfg 分支已保留，但没有真机验证。原生 CDP 目前只有 Windows WebView2 实现。
2. **omp 服务进程的扩展 UI**：provider、账号、退出、斜杠命令、API key、OAuth、默认模型、命令列表推送已接；扩展的 notify / setStatus / setWidget 只写日志，select / confirm / input 这类后台 UI 请求没有界面可答。
3. **自动更新安装**：v0.13.4 检查并下载了 v0.13.5 签名包；没有在本机点安装（会替换当前应用）。

## 测试和成本

- 默认模型选 `local/deepseek-v4.1-flash`，任何真实 omp 冒烟都只发 DeepSeek 的小请求；不要用别的模型跑长文本。
- `cargo test --lib`：303 个测试；`npm run typecheck`、`npm run build` 通过。
- 视觉检查：开发窗口 + WebView2 CDP 截图；文件树、预览、终端、模型胶囊、窗口三键都实际操作过。
