<div align="center">
  <img src="src-tauri/icons/icon.png" width="112" height="112" alt="omp-studio icon">
  <h1>omp-studio</h1>
  <p><strong>omp 的桌面客户端，主进程用 Rust + Tauri 2 重写。</strong></p>
  <p>每个任务在真实 PTY 里运行官方、未修改的 omp；界面按 TSP 节点树渲染，登录、设置和会话留在 <code>~/.omp</code>，与终端版共用。</p>
  <p>
    <a href="https://github.com/Karbo123/omp-studio-tauri/releases/latest"><strong>下载</strong></a> ·
    <a href="CHANGELOG.md">更新日志</a> ·
    <a href="docs/architecture/port-status.md">移植状态</a> ·
    <a href="README.en.md">English</a>
  </p>
  <p>
    <a href="https://github.com/Karbo123/omp-studio-tauri/releases/latest"><img src="https://img.shields.io/github/v/release/Karbo123/omp-studio-tauri?display_name=tag&sort=semver&style=flat-square" alt="Release"></a>
    <img src="https://img.shields.io/badge/Windows-10%2F11%20x64-0078D4?logo=windows&logoColor=white&style=flat-square" alt="Windows 10/11 x64">
    <img src="https://img.shields.io/badge/Tauri-2-24C8DB?logo=tauri&logoColor=white&style=flat-square" alt="Tauri 2">
    <img src="https://img.shields.io/badge/Rust-stable-B7410E?logo=rust&logoColor=white&style=flat-square" alt="Rust">
    <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-green?style=flat-square" alt="MIT"></a>
  </p>
</div>

> [!IMPORTANT]
> **移植基线是官方 omp-studio [`v0.13.4`](https://github.com/DawnJson/omp-studio/releases/tag/v0.13.4)（`f679973a370`，2026-12-08）。**
> 以官方 `d735985f`（v0.13.4 之后 36 个提交，v0.13.5 之前的快照）为基线；本移植版的界面和契约增量登记在 `test/parity/allowlist.json`。
> 本仓库的 `0.13.33` 是独立发版序列，不是官方版本号；官方仓库目前最新为 `0.15.8`（截至 2026-12-26），这些后续版本尚未同步。

omp-studio 是 [oh-my-pi（omp）](https://github.com/can1357/oh-my-pi) 的桌面端。每个任务启动一个真正的 omp 进程，窗口只负责按 TSP 协议画它发来的节点树；登录、设置、会话文件沿用 `~/.omp` 和官方桌面版的 userData 格式。这个仓库保留同一套 React 界面和 `window.studio` 契约，把主进程从 Electron/Node 换成 Rust + Tauri 2 + WebView2。

## 演示

<div align="center">
  <img src="docs/demo/demo-story.gif" width="1080" alt="omp-studio 演示（夜樱主题）：置顶文件夹与更早分组、语义文件夹与彩色标签、会话多选批量操作、上下文面板、带模型品牌 logo 的模型胶囊与模型选择器、带模型署名的核心对话、Dynamic Workflow 与子代理、工作流发送确认与等待队列、中文高级设置与多主题（樱粉 / Tokyo Night / 夜樱）、多标签页、浏览器面板和内置 PDF 阅读器">
</div>

一段连续演示（约 155 秒，GIF 自动循环播放，主演示主题为夜樱）：

- **工作区与侧栏整理**：打开就是一个真实工作区——路径视图按真实文件夹分组，`design-notes` 置顶在最上方，展开「更早」能看到 25 天前的旧文件夹；彩色标签贴在会话行上；切到语义视图，现场新建「本周迭代」文件夹，把「看板交互稿」跨文件夹拖进去，再右键给它加一个「视觉走查」标签；接着在标签视图里按新标签筛选；最近视图里用 Ctrl 点选两条会话，顶部切换为多选批量操作（置顶 / 归档 / 删除），再退出多选。
- **上下文与核心对话**：打开上下文面板查看用量、分项和自动压缩阈值；模型胶囊和模型选择器显示模型品牌 logo，再问「下一步的三步计划」，omp 用真实模型流式回答，回答带模型与思考档位署名。
- **Dynamic Workflow 与子代理**：一句「用 workflow 的 multi-perspective 模式做个轻量评审」拉起五个节点的并行执行图，面板里实时看进度和每个子代理的转录；工作流还在后台运行时发送一条新消息会弹出确认框，选「否」把消息放进待发送队列（卡片上保留当时的模型与思考档位）；切走之后它在后台继续跑，回来时已经完成并给出四视角结论。
- **设置与主题**：打开设置查看模型角色与思考档位，切到高级设置浏览中文分类和小节，再到通用外观依次切换樱粉（浅色）→ Tokyo Night → 夜樱——整个窗口、侧栏和对话背景一起换肤，最终以夜樱作为主演示主题，后续浏览器预览页也采用同套配色。
- **多标签页与浏览器面板**：顶栏同时开着多个任务标签；切到「看板交互稿」让它用 Studio 的浏览器面板打开本地看板预览，右栏直接显示真实页面并能滚动查看三列任务；顺手切过「接口文档校对」「回归测试清单」，再回到主会话验收已完成的 workflow。
- **内置 PDF 阅读器**：打开演示项目里的 `board-review.pdf`，翻看缩略图、全文搜索与旋转，再展开成顶栏同级的 PDF 标签全幅阅读，随后收回右侧预览——全程不锁文件，检测到磁盘更新时可直接重新加载。

## 为什么用这个版本

- **不背 Node 运行时。** Electron 主进程换成 Rust + Tauri 2；Windows 上提供单文件 portable exe，装好 WebView2 就能直接运行。
- **界面不重新发明。** React 渲染进程、CSS、TSP 节点组件和设计规格从官方版移植；`src/bridge/` 只做 Tauri 运行环境适配，命令名、事件名和错误形状与 Electron preload 一致。
- **数据可以接续。** `settings.json`、`tasks.json`、`window-state.json`、`drafts.json`、`input-history.json` 的格式和路径不变；`~/.omp` 仍与终端版共用。在同一台 Windows 上，两个桌面版可以读同一份数据。
- **进程收得干净。** Windows 上 omp、终端和 git 子进程进 Job Object，主进程退出或崩溃时不会留下孤儿进程。
- **移植有据可查。** `test/parity/audit.mjs` 可重复比对渲染层、共享契约、事件和 Rust 分发；当前快照没有“官方有、这里没有”的命令或事件。

## 基于哪个版本，新增了什么

### 版本关系

| 项目 | 内容 |
|---|---|
| 移植基线 | 官方 omp-studio **v0.13.4**，commit `f679973a370`（2026-12-08） |
| 当前对照快照 | 官方 `d735985f`（v0.13.4 后 36 个提交，2026-12-12；v0.13.5 之前） |
| 官方当前版本 | `0.15.8`（截至 2026-12-26，未同步） |
| 本仓库版本 | `0.13.33`（独立发版序列） |
| 运行时 | Rust + Tauri 2 + WebView2（官方为 Electron + Node） |
| 发布物 | NSIS 安装包 + portable exe + 签名自动更新 feed |

### 相对官方 v0.13.4 的增量

| 类型 | 内容 |
|---|---|
| **官方上游新增（已同步，不是本仓库发明）** | 会话图改版（共享前缀、分支、改名、自动布局）、上下文详情全文与复制、压缩前历史默认保留、文件预览行号、工作流触发编辑、路径链接、子代理/工作流转录样式、项目级会话图等。 |
| **本移植版新增** | Rust/Tauri 原生宿主和单文件 portable；**Dynamic Workflow 插件随应用打包并默认启用**（可在设置里关闭；官方版需要另行安装插件）；**plan → build 的新会话在会话图上连回 plan 分支**；**会话图画布编辑**：框选多选、精确删除选中分支记录（有剩余分支时保留同文件其他内容，没有剩余线条时删除整个会话文件；确认框列出会话标题）、合并分支、按 omp 全部压缩方式压缩成摘要节点，压缩和合并默认保留源会话并保留消息标签；正交电路风格的 Dynamic Workflow 执行图与主题自适应标签配色；上下文详情高度固定、按子类显示比例；每个会话独立的自动压缩阈值（5%–100% / 不压缩 / 跟随全局）；侧栏路径 / 语义 / 标签 / 最近分类、展平、多选批量操作、列表刷新与行拖序、哈希彩色多行标签片；**设置 → 会话管理**：按用途盘点全局会话、孤立附属目录与附属记录，支持恢复隐藏项目 / 回溯旧版本、经 omp 删除会话和把孤立附属目录移入回收站；omp 的 `:::` 提示卡 / 折叠 / 标签页 / 分栏 / 步骤 / 统计 / 树块按 Studio 组件渲染；用户消息图片占位缩略图卡片；后台任务与子代理完成收据（本地化状态、任务 ID、用途 / 结果和可用的查看输出 / 查看子代理 / 重新运行动作）；多标签 Studio 风格内置终端；自然语言 Studio 命令（只认用户明确指令，支持口语化模型与推理强度说法）；队列消息序号 / 移除 / 拖拽重排 / 立即发送与折叠溢出；任务标签中键关闭与菜单图标统一；过程区可点击引导线折叠、展开动画、wait 卡片收起和动态思考图标；每个子代理独立的模型 / 思考档位与工作流图节点标注、工作流中断自动 / 手动恢复、待发送消息的模型与思考档位快照；输入框 Git 菜单支持搜索 / 切换 / 新建分支并保护未提交改动；侧栏路径视图置顶文件夹与「更早」分段；高级设置中文分类及界面 / 对话 / 输入框独立字号；模型选择器可读模型名与右键复制模型 ID；Markdown 提示框、`<details>` 折叠、`<iframe>` 链接与内嵌网页卡片、超长会话分块渲染；兼容 omp 19.6.1 / 19.8.2。 |
| **本移植版修复** | 模型选择器实时刷新、BTW 追问发送、子代理完成后等待卡片及时更新，以及逐项 parity 审计中确认的移植缺口（如事件订阅、文件拖放、进程收尾、更新交接等）；用户消息操作按钮常显与重复编辑按钮、提示卡 / 标签片 / Git 状态样式、过程区竖线对齐和实时思考小点；同名模型切换、上下文窗口热同步、历史图片重试、绝对路径文件链接与压缩前历史操作、扩展面板终端样式及滚动溢出修复、内置终端 / 代码块内嵌 Nerd Fonts Symbols Mono 回退（未装系统 Nerd Font 时 omp / CLI 图标不再变方框）；omp 19.6.1 / 19.8.2 命令回话、模型预设、审批卡片和弹窗关闭兼容（连按 Esc 不再误停任务）；部分 WebView2 环境尺寸 / 渲染回退；侧栏收起分叉时正在启动任务被藏与滑动卡片残留拖动状态；部分机器模型目录探测的子进程占住输出管道导致新会话一直停在「启动中…」；没有 Tern 的 Windows 机器上系统 ConPTY 会吞掉 TSP 消息并卡住会话启动、报 `omp did not start the TSP handshake`（应用改为自带新版 ConPTY 并回应启动光标查询）。完整清单和仍未验证的平台边界见 [`parity-audit-d985.md`](docs/architecture/parity-audit-d985.md)。 |

> “上游新增”是官方在 v0.13.4 之后、v0.13.5 之前已经合入的功能，随快照一起移植；它们不列为本仓库的原创功能。

## 功能

| 领域 | 能力 |
|---|---|
| 任务与 TSP | 多任务、真实 PTY、TSP 节点树、omp `:::` 结构块（提示卡 / 折叠 / 标签页 / 分栏 / 步骤 / 统计 / 树）、暂停/继续、计划/构建、fork/branch、目标、BTW、队列消息（序号 / 类型 / 模型与思考档位胶囊 / 移除 / 拖拽重排 / 立即发送 / 记住按下发送键时的模型与思考档位）、工作流运行中发送确认与等待队列（否：等工作流和前面的工作都结束后自动逐条发送；支持立即 / 编辑 / 移除 / 拖拽重排）、会话级自动压缩阈值、过程区折叠动画与可点击引导线、wait 卡片可收起、动态思考图标、后台任务完成收据、自然语言 Studio 命令（只认用户明确指令）、新任务草稿文件夹选择菜单（已打开文件夹 / 打开文件夹，Git 仓库分支独立胶囊） |
| 会话 | 历史搜索、每次模型调用的模型 / 思考署名（悬停看完整模型 ID）、过程区图片缩略图与点击放大、超过 256MB 的会话流式读取压缩前历史 / 用量 / 每轮脚注、会话图画布编辑（框选 / 精确删除分支或整会话 / 合并 / 压缩成摘要）、上下文详情、压缩前历史（含链接与操作按钮；超大历史按接近视口懒加载，压缩保留段开头的 AI 回复完整保留，且仍可从大纲 / 对话线 / 会话图定位跳转）、草稿、导出与分享、用户图片缩略图卡片与分叉附件恢复、对话大纲图片缩略图与悬停预览、历史图片持久保存、侧栏按路径/语义/标签/最近分类与展平、路径视图置顶文件夹与「更早」分段、多选批量操作、列表刷新与拖序、哈希彩色标签片、设置 → 会话管理（全局会话 / 隐藏项目 / 回溯旧版本 / 孤立附属目录 / 附属记录） |
| 模型 | 模型选择器（可读模型名 + provider/id，右键复制模型 ID）、模型胶囊 / 模型选择器 / 自定义 Provider 模型列表显示模型品牌 logo、模型名与思考档位 / 全自动胶囊随内容自适应、provider 登录、自定义模型、思考档位即时切换（长流式输出期间先显示、可交互时补切）、运行中切模型 / 思考档位先暂存并点模型旁「立即应用」按钮生效（任务结束不自动应用）、上下文窗口热同步、用量与额度 |
| 扩展 | 子代理、Dynamic Workflow（正交执行图、每子代理独立模型与思考档位、中断恢复、CJK 触发词与语义触发判断）、待办、技能、MCP、插件；子代理与工作流过程记录复用主对话的工具卡样式与连续工具分组 |
| 工具 | 多标签 Studio 风格内置终端（内嵌 Nerd Font 图标回退，omp / CLI 图标不缺字）、浏览器面板、文件预览（内置 PDF 阅读器：连续滚动 / 缩略图 / 目录 / 搜索 / 旋转 / 密码 / 展开到顶栏标签 / 不锁文件 / 新版本提示与重载）、Git/worktree（菜单可搜索 / 切换 / 新建分支）、评审评论 |
| 交互 | 菜单图标统一、任务标签中键关闭、对话线与右侧滚动条覆盖整块主区（延伸至输入框底部）、对话线过密时把旧历史按天 / 周 / 月缩并为圆角矩形（最新一天保留为短横线）、悬停大纲按块 / 连续区间取范围并跟随鼠标、用户消息操作按钮常显、Git 状态可读文字、高级设置中文分类与独立界面 / 对话 / 输入框字号、Markdown 提示框 / `<details>` 折叠 / `<iframe>` 卡片与超长会话分块渲染、提示卡与标签片按 Studio 组件样式、输入框滚动同步、扩展面板终端样式、侧栏与右栏开合收紧到 180ms 且开合期间不逐帧重排对话区、切换任务不重播对话淡入并保留缓存滚动位置、输入框模型 / 思考 / 全自动胶囊与工具行间距统一为 6px 内边距 / 4px 间距 |
| 桌面 | 托盘、通知、窗口状态、主题/背景/玻璃、宠物、自动更新 |

## 快速开始

### 下载

到 [最新 Release](https://github.com/Karbo123/omp-studio-tauri/releases/latest) 下载：

- `omp-studio_<version>_x64_portable.exe`：免安装，双击运行。
- `omp-studio_<version>_x64-setup.exe`：NSIS 安装包，参与自动更新。

需要 Windows 10/11 x64。Windows 11 通常自带 WebView2；Windows 10 如果缺失，安装 Microsoft Edge WebView2 Runtime。portable exe 不参与自动更新，升级时重新下载即可。

### 从源码运行

需要 Node.js 24+、Rust stable、MSVC 2022 和 WebView2。

```powershell
git clone https://github.com/Karbo123/omp-studio-tauri.git
cd omp-studio-tauri
npm ci
npm run tauri:dev
```

### 构建

```powershell
npm run tauri:build
```

产物：

- 免安装：`src-tauri/target/release/omp-studio.exe`
- 安装包：`src-tauri/target/release/bundle/nsis/`

推 `v*` tag 会触发 GitHub Actions，构建并上传 NSIS 安装包、portable exe、签名和 `latest.json`；自动更新只走 NSIS 安装包。

### 数据

桌面版自己的 `settings.json`、`tasks.json`、`window-state.json`、`drafts.json`、`input-history.json` 在 Tauri 的 userData 目录，格式与 Electron 版一致。`~/.omp` 由终端版 omp 和桌面版共用；除 omp 自己的命令外，本应用默认只读。升级或换回官方版之前，建议先备份这两个目录。

## 架构

```mermaid
flowchart LR
  UI[React 渲染进程<br/>src/renderer] -->|window.studio| BR[桥<br/>src/bridge]
  BR -->|invoke studio_invoke| CMD[Rust 命令分发<br/>src-tauri/src/commands]
  CMD --> TASKS[任务 / TSP / PTY]
  CMD --> OMP[omp 发现与启动]
  CMD --> GIT[git / worktree]
  CMD --> FILES[文件 / 预览 / 终端]
  CMD --> CFG[设置 / omp 配置 / 历史]
  TASKS -->|ConPTY| OMPPROC[omp 进程]
  OMPPROC -->|TSP APC / OSC| TASKS
  TASKS -->|studio:event:taskState / tspBatch| UI
```

- `src/shared/`：与官方版同源的契约、TSP wire 类型和纯逻辑。
- `src/renderer/`：React 界面，按 TSP 节点渲染对话、工具卡、门、待办、子代理和工作流。
- `src/bridge/`：`StudioApi` 的 Tauri 实现，负责命令、事件、拖放和文件通道适配。
- `src-tauri/`：Rust 主进程，包含 omp 发现、PTY/TSP、任务池、git、文件、设置、窗口、托盘和更新。
- `test/parity/`：可重复的官方版对照脚本和批准清单。

## 开发与验证

```powershell
npm ci
npm run typecheck
npm test

cd src-tauri
cargo fmt --check
cargo check
cargo test --lib
cd ..

node test/parity/audit.mjs
```

- 前端单测用 Vitest；Rust 单测覆盖任务运行时、TSP 解析、git、更新、设置和平台分支。
- `test/parity/audit.mjs` 比对两边的渲染/共享文件、`invokeNames`、`eventNames`、Rust 分发和事件 emit；退出码非零表示有未批准差异。
- CI 在 `.github/workflows/check.yml` 跑 Windows 的类型检查、Vitest、`cargo test` 和 parity 审计，并对 macOS/Linux 做编译检查。
- 真实 omp 冒烟只用 DeepSeek 小请求；测试钩子只在未打包构建生效。

## 已知限制

- **Windows 优先。** macOS/Linux 目前只做编译和平台代码审查，运行时、安装器和系统集成未在真机验证；具体剩余项见审计文档。
- **同步快照较旧。** 当前对齐官方 `d735985f`（v0.13.5 之前）；官方 0.13.5–0.15.8 的功能尚未合并。
- **浏览器面板的帧内 Esc/CDP 注入目前是 Windows 实现**，非 Windows 没有等价的原生 relay。
- **portable exe 不参与自动更新。**
- 第三方 OAuth、生产环境 NSIS 安装和真实模型请求只在有限环境验证；完整证据和平台边界见 [`parity-audit-d985.md`](docs/architecture/parity-audit-d985.md)。
- 版本号 `0.13.33` 是本仓库自己的发版序列，不代表官方 omp-studio 的版本。

## 文档

- [移植状态与验证记录](docs/architecture/port-status.md)
- [d735985f 全量对照审计](docs/architecture/parity-audit-d985.md)
- [界面规格](docs/design/spec.md)
- [更新日志](CHANGELOG.md)
- [开发约定](AGENTS.md)

## 致谢

- [oh-my-pi](https://github.com/can1357/oh-my-pi)：omp 本身；RPC/TSP wire 类型来自它的仓库（MIT，见 `src/shared/oh-my-pi-LICENSE.txt`）
- [omp-studio](https://github.com/DawnJson/omp-studio)：产品、界面规格和主进程行为的事实来源（MIT）
- [Tern](https://docs.stencil.so/tern/protocol/)：TSP 协议
- [Tauri](https://tauri.app/) / [WebView2](https://learn.microsoft.com/microsoft-edge/webview2/)
- [portable-pty](https://github.com/wez/wezterm/tree/main/pty)：伪终端
- [node-pty](https://github.com/microsoft/node-pty) / [Windows Terminal](https://github.com/microsoft/terminal)：Windows 版内置的 ConPTY（MIT，见 `src-tauri/resources/conpty/THIRD_PARTY_NOTICES.txt`）
- [xterm.js](https://xtermjs.org/)：内置终端
- [markdown-it](https://github.com/markdown-it/markdown-it)、[KaTeX](https://katex.org/)、[Shiki](https://shiki.style/)：Markdown、公式和代码高亮
- [Geist](https://vercel.com/font)：界面字体（SIL OFL 1.1）
- [Nerd Fonts Symbols Mono](https://github.com/ryanoasis/nerd-fonts)：终端 / 代码块的内嵌图标回退字体（MIT，见 `src/renderer/styles/fonts/NerdFontsSymbols-LICENSE.txt`）
- 主题调色板：Dracula、Tokyo Night、Catppuccin、Nord、Rosé Pine（MIT，见 `src/renderer/styles/themes-LICENSE.txt`）

## 许可

[MIT](LICENSE)。omp-studio-tauri 是第三方独立开发，与 omp 和 omp-studio 的维护者没有隶属关系。
