<div align="center">
  <img src="src-tauri/icons/icon.png" width="128" height="128" alt="omp-studio icon">
  <h1>omp-studio-tauri</h1>
  <p><a href="https://github.com/can1357/oh-my-pi">oh-my-pi</a>（omp）桌面端 <a href="../omp-studio">omp-studio</a> 的 Rust + Tauri 2 移植版。</p>
  <p><b>简体中文</b> · <a href="README.en.md">English</a></p>
  <p>
    <img src="https://img.shields.io/badge/Windows-x64-0078D4?logo=windows&logoColor=white" alt="Windows x64">
    <img src="https://img.shields.io/badge/Tauri-2-24C8DB?logo=tauri&logoColor=white" alt="Tauri 2">
    <img src="https://img.shields.io/badge/Rust-stable-B7410E?logo=rust&logoColor=white" alt="Rust">
    <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-green" alt="MIT"></a>
  </p>
</div>

omp-studio 是 omp 的桌面端：每个任务在伪终端里跑官方、未修改的 omp，窗口按 TSP 协议画它发来的节点树；登录、设置、会话留在 `~/.omp`，和终端版共用。这个仓库把它的主进程从 Electron / Node 重写成 Rust，窗口换成 Tauri 2 + WebView2，界面沿用同一套 React 代码，视觉和交互按 `docs/design/spec.md` 对齐；参考实现固定在 `../omp-studio-reference`（commit fb33fdc0）。

## 为什么是 Rust + Tauri

- **一个 exe，没有 Node 运行时**：安装包和进程模型都更小；omp 子进程仍由同一个 Job Object 兜底，不会在应用退出后留下。
- **界面不变**：渲染进程原样移植，`window.studio` 由 `src/bridge/` 适配到 Tauri 命令；同一份 CSS、同一套 TSP 节点组件。
- **数据不变**：`settings.json`、`tasks.json`、`window-state.json`、`drafts.json`、`input-history.json` 的格式和路径与 Electron 版一致；`~/.omp` 的读写边界一致。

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

- `src/shared/`：契约与纯逻辑，和 Electron 版同源。
- `src/renderer/`：React 界面，按 TSP 节点渲染对话、工具卡、门、待办、子代理等。
- `src/bridge/`：`StudioApi` 的 Tauri 实现（255 个命令、24 个事件、拖放适配）。
- `src-tauri/`：主进程；模块划分见 `AGENTS.md`。

## 开发

需要 Node.js 24+、Rust stable、MSVC 2022（Windows）和 WebView2。

```powershell
npm install
npm run tauri:dev      # 开发（Vite + Tauri）
npm run typecheck      # TypeScript
npm test               # 前端单测
cd src-tauri; cargo test
npm run tauri:build    # 出 NSIS 安装包和免安装 exe
```

产物：

- 免安装：`src-tauri/target/release/omp-studio.exe`
- 安装包：`src-tauri/target/release/bundle/nsis/`

发版（推送 `v*` tag）会在 GitHub Release 同时上传安装版 `omp-studio_<version>_x64-setup.exe` 和免安装版 `omp-studio_<version>_x64_portable.exe`；免安装版不参与自动更新。

## 状态

移植按功能分片推进：应用外壳、设置、omp 发现、任务运行时（PTY + TSP）、会话历史、评审 / git、文件预览、终端、登录与模型、浏览器面板、宠物、更新。已经完成的部分和验证方式见 `docs/architecture/` 与 git 历史；没有实现的命令会明确报错，不会用假数据让界面看起来正常。

## 致谢

- [oh-my-pi](https://github.com/can1357/oh-my-pi)：omp 本身；RPC / TSP wire 类型来自它的仓库（MIT，见 `src/shared/oh-my-pi-LICENSE.txt`）
- [omp-studio](https://github.com/DawnJson/omp-studio)：产品、界面规格和主进程行为的事实来源（MIT）
- [Tern](https://docs.stencil.so/tern/protocol/)：TSP 协议
- [Tauri](https://tauri.app/) / [WebView2](https://learn.microsoft.com/microsoft-edge/webview2/)
- [portable-pty](https://github.com/wez/wezterm/tree/main/pty)：伪终端
- [xterm.js](https://xtermjs.org/)：内置终端
- [markdown-it](https://github.com/markdown-it/markdown-it)、[KaTeX](https://katex.org/)、[Shiki](https://shiki.style/)：Markdown、公式和代码高亮
- [Geist](https://vercel.com/font)：界面字体（SIL OFL 1.1）
- 主题调色板：Dracula、Tokyo Night、Catppuccin、Nord、Rosé Pine（MIT，见 `src/renderer/styles/themes-LICENSE.txt`）

## 许可

[MIT](LICENSE)。omp-studio-tauri 是第三方独立开发，与 omp 和 omp-studio 的维护者没有隶属关系。
