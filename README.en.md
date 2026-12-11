<div align="center">
  <img src="src-tauri/icons/icon.png" width="128" height="128" alt="omp-studio icon">
  <h1>omp-studio-tauri</h1>
  <p>A Rust + Tauri 2 port of <a href="../omp-studio">omp-studio</a>, the desktop app for <a href="https://github.com/can1357/oh-my-pi">oh-my-pi</a> (omp).</p>
  <p><a href="README.md">简体中文</a> · <b>English</b></p>
  <p>
    <img src="https://img.shields.io/badge/Windows-x64-0078D4?logo=windows&logoColor=white" alt="Windows x64">
    <img src="https://img.shields.io/badge/Tauri-2-24C8DB?logo=tauri&logoColor=white" alt="Tauri 2">
    <img src="https://img.shields.io/badge/Rust-stable-B7410E?logo=rust&logoColor=white" alt="Rust">
    <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-green" alt="MIT"></a>
  </p>
</div>

omp-studio is a desktop app for omp: every task runs the official, unmodified omp in a pseudo-terminal, and the window renders the TSP node tree it emits. Logins, settings and sessions stay in `~/.omp`, shared with the terminal version. This repository rewrites the Electron / Node main process in Rust and swaps the shell for Tauri 2 + WebView2, while reusing the same React renderer and matching the visual and interaction spec (`docs/design/spec.md`). The reference implementation is pinned at `../omp-studio-reference` (commit fb33fdc0).

## Why Rust + Tauri

- **One exe, no Node runtime**: a smaller install and process model; omp child processes still run inside a Job Object, so quitting never leaves them behind.
- **Same UI**: the renderer is ported as-is; `window.studio` is adapted to Tauri commands in `src/bridge/`. Same CSS, same TSP node components.
- **Same data**: `settings.json`, `tasks.json`, `window-state.json`, `drafts.json` and `input-history.json` keep the Electron app's format and locations; `~/.omp` read/write boundaries are unchanged.

## Architecture

```mermaid
flowchart LR
  UI[React renderer<br/>src/renderer] -->|window.studio| BR[bridge<br/>src/bridge]
  BR -->|invoke studio_invoke| CMD[Rust command dispatch<br/>src-tauri/src/commands]
  CMD --> TASKS[tasks / TSP / PTY]
  CMD --> OMP[omp discovery and launch]
  CMD --> GIT[git / worktree]
  CMD --> FILES[files / preview / terminal]
  CMD --> CFG[settings / omp config / history]
  TASKS -->|ConPTY| OMPPROC[omp process]
  OMPPROC -->|TSP APC / OSC| TASKS
  TASKS -->|studio:event:taskState / tspBatch| UI
```

- `src/shared/`: contract and pure logic, shared with the Electron version.
- `src/renderer/`: React UI; renders conversations, tool cards, gates, todos and subagents from the TSP node tree.
- `src/bridge/`: Tauri implementation of `StudioApi` (255 commands, 24 events, drag-and-drop adaptation).
- `src-tauri/`: the main process; module layout in `AGENTS.md`.

## Development

Requires Node.js 24+, Rust stable, MSVC 2022 (Windows) and WebView2.

```powershell
npm install
npm run tauri:dev      # dev (Vite + Tauri)
npm run typecheck      # TypeScript
npm test               # renderer unit tests
cd src-tauri; cargo test
npm run tauri:build    # NSIS installer and standalone exe
```

Artifacts:

- Standalone: `src-tauri/target/release/omp-studio.exe`
- Installer: `src-tauri/target/release/bundle/nsis/`

A release (any pushed `v*` tag) publishes both `omp-studio_<version>_x64-setup.exe` and the standalone `omp-studio_<version>_x64_portable.exe` to the GitHub Release; the standalone build does not participate in auto-update.

## License

[MIT](LICENSE). omp-studio-tauri is an independent third-party port; omp itself is a separate project.
