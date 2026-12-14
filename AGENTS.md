# AGENTS.md

omp-studio-tauri：oh-my-pi（omp）桌面端 omp-studio 的 **Rust + Tauri 2** 移植版。产品、界面和交互与 Electron 版逐项对齐；主进程用 Rust 重写，渲染进程沿用同一套 React 代码，经 `src/bridge/` 的 Tauri 适配层调用 Rust 命令。代码由 agent 写，产品和设计由仓库所有者定；用户当前这句话优先于本文件。

## 参考仓库（只读，固定 commit）

Electron 版在 `C:\Users\Karbo\dev-omp-studio-dynamic-workflows\omp-studio-reference`，是一个 detach 的 git worktree，固定在 commit `d735985ffc89525e828022989fa4089783ecf785`（2026-12-12）。所有者可能同时在 `omp-studio` 主工作区开发，那里的文件会变；**读参考代码、对照行为一律从这个 worktree 读**，不要读 `omp-studio`。worktree 里的文件只读，不改、不提交。

## 仓库结构

| 路径 | 职责 |
|---|---|
| `src/shared/` | 渲染进程和主进程共用的契约、纯逻辑（从 Electron 版原样移植，改动要两边语义一致） |
| `src/renderer/` | React 界面（从 Electron 版移植，视觉与交互不改；只允许为 Tauri 运行环境做最小适配） |
| `src/bridge/` | `window.studio` / `window.pet` 的 Tauri 适配层：命令名、事件名、错误形状与 Electron preload 一致 |
| `src-tauri/` | Rust 主进程：omp 发现与启动、PTY/TSP、任务池、git、文件、设置、窗口、托盘、更新 |
| `docs/architecture/` | 子系统文档（来自 Electron 版，Rust 实现落地时同步改写） |
| `docs/design/` | 界面规格（产品事实来源，不改） |
| `fixtures/` | omp 的录制（TSP / RPC / 会话文件），测试回放用 |
| `test/` | Rust 集成测试与前端单测 |

## 命令

环境：Node 24+、Rust stable（`D:\Rust\cargo\bin` 在 PATH 上）、MSVC 2022、WebView2。

- 开发界面（Vite，端口 1420）：`npm run dev`
- 开发整个应用：`npm run tauri:dev`（等价 `cargo tauri dev`）
- 前端构建：`npm run build`（输出 `dist/`）
- 类型检查：`npm run typecheck`（`tsc -b tsconfig.json`）
- 前端单测：`npm test`（Vitest）
- 对照审计：`node test/parity/audit.mjs`（渲染 / shared / design / fixtures 与参考的差异 + IPC 命令 / 事件差集；所有者批准的运行环境差异记在 `test/parity/allowlist.json`，其余视为回归，退出码非 0）
- Rust 检查：`cd src-tauri && cargo check`
- Rust 单测：`cd src-tauri && cargo test`
- Rust 格式 / lint：`cargo fmt --check`、`cargo clippy --all-targets -- -D warnings`
- 出 exe：`npm run tauri:build`（NSIS 安装包在 `src-tauri/target/release/bundle/`；免安装 exe 是 `src-tauri/target/release/omp-studio.exe`）

收工前至少：`npm run typecheck` + `cargo check` + 改动模块的测试。改了协议 / 任务运行时，必须用真实 omp 发一次 prompt 看到事件流跑完。

## 移植规则

1. **契约不动**：`src/shared/ipc.ts` 的函数名、事件名、参数顺序、返回类型、错误文案是 Electron 版和 Rust 版的共同契约。Rust 命令按 `studio_invoke` 的名字分发，事件名是 `studio:event:<name>`。
2. **行为对齐**：状态机、持久化文件格式（`settings.json`、`tasks.json`、`window-state.json`、`drafts.json`、`input-history.json`）和 `~/.omp` 的读写边界与 Electron 版一致；同一份 userData 两边可接续使用。
3. **界面默认不改**：渲染进程从 `../omp-studio` 移植，除 Tauri 运行环境差异（拖放、窗口三键、文件协议）外不重排、不改文案；视觉以 `docs/design/spec.md` 为准。所有者明确要求的界面差异可以改，但必须登记到 `test/parity/allowlist.json` 并写明原因，保证 `node test/parity/audit.mjs` 退出码为 0。
4. **不留桩**：没有实现的命令返回明确的 `unknown command` / 错误，不返回假数据让界面看起来正常。每接入一个功能，同时接上它的测试。
5. **一个功能一条路径**：渲染进程 → bridge → `studio_invoke` → Rust 模块；不要为单个功能另开一套 IPC 或事件。
6. **删旧留新**：替换 Electron 实现时整段删除，不留兼容 shim；同一逻辑只有一份。

## 红线

- `~/.omp` 与终端版 omp 共用：默认只读；写入只经 omp 自己的命令（例外见 `docs/architecture/omp-boundaries.md`）。
- PATH 上别人的 omp（Tern、install.ps1、npm）只读：不改目录、不换 exe。
- 不碰装好的 omp-studio、所有者正在用的终端和全局 Node。
- 不留孤儿进程：所有退出路径关掉 omp、终端、git 子进程；Windows 上任务进程进 Job Object。
- 仓库公开：被跟踪的文件和提交信息里没有私人信息、密钥。
- 多代理共用工作区时谁都不跑 `git checkout` / `restore` / `stash` / `reset` / `clean`；提交用 `commit` 工具，只提交自己改的行。

## 构建与发布

### 本地交付（每次收工）

- **每次完成改动（代码或界面）收工前，必须编译免安装（portable）exe 交付**：`npm run tauri:build -- --no-bundle`，产物 `src-tauri/target/release/omp-studio.exe`；再复制一份带版本号的 `src-tauri/target/release/omp-studio-<package.json 里的版本>.exe`。交付说明里给出绝对路径（和哈希）。
- 只做本地交付时按所有者要求提交到本地：不升版本号、不打 tag、不 push、不跑 GitHub Release；交付说明里写清"未 push、未发版"。

### push 与 GitHub Actions 发布（仅所有者明确要求时）

只有所有者明确说"push / 发版 / 编译一个新版本"时，才执行整条流程。push 前必须先回读 README，确保视频和文字与当前界面一致；这是必检项，不能跳过。

1. **回读 README**：重新完整读 `README.md` 和 `README.en.md`，对照上次发布以来的改动，逐项检查视频、文字、版本号、限制、命令和链接。
2. **更新视频（需要时）**：如果改动涉及演示覆盖的 UI，或新增 / 改动了值得展示的界面，就重新生成单文件 `docs/demo/demo.gif`；如果 UI 范围没有变化，可保留现有视频，但要确认它与当前界面一致。README 只内嵌这一个居中大视频，不拆成多个视频或并排表格。视频要有审美：统一画幅与帧率、节奏流畅、转场自然、文字清晰、文件大小可控。
3. **更新文字**：同步更新 README 的功能、界面、版本号、限制、命令和演示说明，中英文两版保持一致；确认没有过时的链接或媒体引用。功能或行为变化同时写入 `CHANGELOG.md` / `CHANGELOG.en.md`，并按需同步 `docs/architecture/`。
4. **升版本**：同时更新 `package.json`、`src-tauri/tauri.conf.json`、`src-tauri/Cargo.toml` 的版本号；`src-tauri/Cargo.lock` 随构建更新。不升版本号时不要打发布 tag。
5. **提交、打 tag、push**：把本次改动、README / 视频 / CHANGELOG 和版本号作为一个发布提交；打 `v<版本>` tag；push `main` 与 tag，触发 GitHub Actions。
6. **核对产物**：在 GitHub Actions 等待并检查 Release workflow 产物——NSIS 安装包、portable exe、签名与 `latest.json`。失败时修复、提交并重新走受影响的步骤。

## 怎么干活

- 先读对应 `docs/architecture/<功能>.md`；移植状态和未接功能见 `docs/architecture/port-status.md`；改界面先读 `docs/design/spec.md` 索引里那一节。
- 先判断大小：小改直接做；跨模块、改协议或数据格式、改界面结构先写计划。
- 沿整条路径查：渲染进程 → bridge → Rust 命令 → omp → 界面。
- 回归测试要撤掉修复跑一次，确认会失败；只读代码不算验证。
- 交付带证据：跑了什么、结果、没试什么。真实 omp 冒烟只用 DeepSeek 的小请求（默认模型 `local/deepseek-v4.1-flash`），不要用别的模型跑长文本，节省费用。
- 改完同步更新对应的 `docs/architecture/<功能>.md`；写"现在是什么、为什么这样"，改动经过留给 git。改动用户可见的功能或界面时，同时检查 README 与演示视频（流程见"构建与发布"）。
- 提交：`feat(scope): …` / `fix(scope): …` / `docs:` / `test:` / `chore:`，一次提交只做一件事。

## 代码看不出来的事

- Windows 上 Tauri 自定义协议地址是 `http://<scheme>.localhost/…`，不是 `scheme://…`；预览协议和背景图地址要按这个拼。
- WebView2 的拖放由 Tauri 接管（`onDragDropEvent`），页面里的 HTML5 `drop` 事件收不到路径；bridge 合成 DOM 事件只为视觉，路径经 Rust 校验。
- Tauri 的命令参数按 camelCase → snake_case 自动转换；我们的分发器只收 `{ name, args }` 两个参数，不受影响。
- Rust 的 `Error` 到渲染进程是字符串；bridge 统一包成 `Error`，保持 `instanceof Error` 和 `error.message` 的用法。
- 关窗口默认只隐藏（托盘常驻）；真正退出要设 `shutting_down` 并关掉所有子进程。
