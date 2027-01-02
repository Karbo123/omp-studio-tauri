<div align="center">
  <img src="src-tauri/icons/icon.png" width="112" height="112" alt="omp-studio icon">
  <h1>omp-studio</h1>
  <p><strong>The desktop client for omp, with its main process rewritten in Rust + Tauri 2.</strong></p>
  <p>Every task runs the official, unmodified omp in a real PTY; the window renders the TSP node tree it emits. Logins, settings and sessions stay in <code>~/.omp</code>, shared with the terminal app.</p>
  <p>
    <a href="https://github.com/Karbo123/omp-studio-tauri/releases/latest"><strong>Download</strong></a> ·
    <a href="CHANGELOG.en.md">Changelog</a> ·
    <a href="docs/architecture/port-status.md">Port status</a> ·
    <a href="README.md">简体中文</a>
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
> **Ported from official omp-studio [`v0.13.4`](https://github.com/DawnJson/omp-studio/releases/tag/v0.13.4) (`f679973a370`, 2026-12-08).**
> Based on official `d735985f` (36 commits after v0.13.4, the snapshot just before v0.13.5); renderer and contract additions made by this port are recorded in `test/parity/allowlist.json`.
> This repository's `0.13.33` is its own release sequence, not an official version number. Official is at `0.15.8` (as of 2026-12-26); those later releases are not synced yet.

omp-studio is the desktop app for [oh-my-pi (omp)](https://github.com/can1357/oh-my-pi). Each task launches a real omp process; the window only renders the node tree it emits over TSP. Logins, settings and session files keep using `~/.omp` and the official desktop app's userData formats. This repository keeps the same React UI and `window.studio` contract, and replaces the Electron/Node main process with Rust + Tauri 2 + WebView2.

## Demo

<div align="center">
  <img src="docs/demo/demo-story.gif" width="1080" alt="omp-studio demo (Night Sakura theme): pinned folders and Older section, semantic folders and colorful tags, multi-select batch actions, context panel, model chip and model picker with brand logos, core conversation with model attribution, Dynamic Workflow and subagents, running-workflow send confirmation and waiting queue, localized advanced settings and multiple themes (Sakura / Tokyo Night / Night Sakura), multi-tabs, browser panel and built-in PDF reader">
</div>

One continuous take (about 155 seconds; the GIF plays in a loop automatically; Night Sakura is the main demo theme):

- **Workspace and sidebar organization**: opens straight into a real workspace — the Path view groups sessions by real folders with `design-notes` pinned at the top, and expanding Older reveals the 25-day-old folder; colorful tag chips sit on session rows. Switch to Semantic, create a “本周迭代” folder on the spot, drag “看板交互稿” into it from another folder, then right-click to add a “视觉走查” tag; filter by that new tag in the Tags view. In Recent, Ctrl-click two sessions to enter multi-select batch mode (pin / archive / delete at the top) and exit again.
- **Context and core conversation**: open the context panel to inspect usage, breakdown and the auto-compact threshold; the model chip and model picker show model brand logos, then ask for “the next three-step plan” and watch the real model stream its answer with model and thinking-level attribution.
- **Dynamic Workflow and subagents**: one sentence — run workflow's multi-perspective mode for a lightweight review — starts a five-node parallel execution graph; the panel shows live progress and every subagent's transcript. Sending a new message while the workflow runs in the background opens the confirmation dialog; choosing No puts it into the queued-messages area (the card keeps the model and thinking level selected at send time). Leave it running in the background and come back to find it completed with a four-perspective conclusion.
- **Settings and themes**: open Settings to inspect model roles and thinking level, browse the Chinese-categorized Advanced settings, then cycle General → Appearance through Sakura (light) → Tokyo Night → Night Sakura — the whole window, sidebar and conversation backdrop re-skin together, settling on Night Sakura as the main theme; the later browser preview page matches that palette.
- **Multi-tabs and browser panel**: several task tabs stay open in the top bar; switch to “看板交互稿” and let it open the local kanban preview in Studio's browser panel — the real page renders in the right column and scrolls through its three columns; hop past “接口文档校对” and “回归测试清单”, then return to the main session to accept the finished workflow.
- **Built-in PDF reader**: open `board-review.pdf` in the demo project, browse thumbnails, run full-text search and rotate, then expand it into a full-width top-level PDF tab and collapse it back into the right preview — with no file lock and an update banner when the file changes on disk.

## Why this port

- **No Node runtime in the box.** The Electron main process is now Rust + Tauri 2. On Windows you can also use a single portable exe; WebView2 is the only runtime prerequisite.
- **The UI is not reinvented.** The React renderer, CSS, TSP node components and design spec are ported from the official app. `src/bridge/` only adapts Tauri's runtime: command names, event names and error shapes stay identical to the Electron preload.
- **Your data carries over.** `settings.json`, `tasks.json`, `window-state.json`, `drafts.json` and `input-history.json` keep their formats and locations; `~/.omp` stays shared with the terminal app. On the same Windows machine, the two desktop apps can read the same data.
- **Child processes are contained.** On Windows, omp, terminal and git children run inside a Job Object, so quitting or crashing the app never leaves orphans behind.
- **The port is auditable.** `test/parity/audit.mjs` reproducibly compares renderer/shared files, contracts, events and Rust dispatch. The current snapshot has no command or event that exists upstream but is missing here.

## Baseline and what changed

### Version relationship

| Item | Value |
|---|---|
| Port baseline | Official omp-studio **v0.13.4**, commit `f679973a370` (2026-12-08) |
| Current reference snapshot | Official `d735985f` (36 commits after v0.13.4, 2026-12-12; just before v0.13.5) |
| Official current release | `0.15.8` (as of 2026-12-26, not synced) |
| This repository | `0.13.33` (independent release sequence) |
| Runtime | Rust + Tauri 2 + WebView2 (official: Electron + Node) |
| Artifacts | NSIS installer + portable exe + signed updater feed |

### Changes relative to official v0.13.4

| Kind | Content |
|---|---|
| **Upstream additions already synced (not invented here)** | The session-graph rewrite (shared prefixes, branches, rename, auto-layout), full context details and copy, pre-compaction history by default, file-preview line numbers, workflow trigger editing, path links, subagent/workflow transcript styling, project-level session graph, and more. |
| **Added by this port** | The native Rust/Tauri host and portable exe; **Dynamic Workflow bundled with the app and enabled by default** (can be turned off in Settings; official requires installing the plugin separately); **a plan → build session is connected back to its plan branch in the session graph**; **session-graph canvas editing**: marquee multi-select, precise branch deletion (keeps other branches in the same file; deletes the whole session file only when no lines remain; confirmation lists session titles), merge branches, compress into a Summary node with every omp compaction method, keeping source sessions by default and preserving message labels; an orthogonal circuit-style Dynamic Workflow graph and theme-adaptive tag colors; fixed-height context details with per-subtype proportions; per-session auto-compact thresholds (5%–100% / off / follow global); sidebar path/semantic/tag/recent grouping, flattening, multi-select batches, list refresh and row dragging, hashed colorful multi-line tag shapes; **Settings → Sessions management**: global inventory of sessions by purpose, orphaned auxiliary folders and auxiliary records, restore hidden projects / rewind-old-version sessions, delete sessions through omp and move orphaned auxiliary folders to the Recycle Bin; omp `:::` callouts, folds, tabs, columns, steps, stats and trees rendered as Studio components; user-message image chips with thumbnails; localized background command / subagent completion receipts with job ID, purpose / result and working output / subagent / re-run actions; multi-tab Studio-styled built-in terminal; natural-language Studio commands (user-explicit instructions only, including conversational model and reasoning-effort phrasing); queued-message numbering, removal, drag reordering, send now and compact collapse overflow; middle-click tab close and unified menu icons; clickable process fold rails, unfold animation, collapsible wait cards and an animated thinking icon; per-subagent model and thinking level shown on workflow graph nodes, automatic / manual resume of interrupted workflows, and model / thinking snapshots on queued messages; Git menu branch switching (search / switch / create, with dirty-worktree protection); pinned folders and an Older section in the Path view; Chinese-categorized Advanced settings and independent UI / conversation / composer font sizes; readable model names and Copy model ID in the model picker; Markdown callouts, `<details>` folds, `<iframe>` links and embedded web cards, and chunked rendering for very long sessions; omp 19.6.1 / 19.8.2 compatibility. |
| **Fixed by this port** | The model picker now refreshes live; BTW follow-ups send correctly; subagent wait cards update to completed when jobs finish; and parity-audit gaps such as event subscriptions, file drag-and-drop, process cleanup and update hand-off are closed; always-visible user-message actions with no duplicate edit button, Studio callout / tag / Git status styling, aligned process rails and no live-thinking stray dot; same-name model switching, live context-window sync, historical image retry, absolute file links and pre-compaction history actions, extension terminal styling and scroll-overflow fixes, bundled Nerd Fonts Symbols Mono fallback for the built-in terminal / code blocks (omp / CLI icons no longer render as boxes without a system Nerd Font); omp 19.6.1 / 19.8.2 command replies, model presets, approval cards and overlay closing (double Esc no longer stops a running task); UI sizing / rendering fallbacks on some WebView2 environments; a starting task hidden when its sidebar fork collapses and swipe cards retaining a drag state; model-catalog probe descendants holding output pipes and leaving new sessions stuck on “Starting…” on some machines; on Windows machines without Tern, the system ConPTY swallowed TSP frames and blocked session startup with `omp did not start the TSP handshake` (the app now ships its own ConPTY and answers its startup cursor query). The full list and remaining platform boundaries are in [`parity-audit-d985.md`](docs/architecture/parity-audit-d985.md). |

> "Upstream additions" are features official merged after v0.13.4 and before v0.13.5. They came over with the snapshot and are not claimed as original work of this port.

## Features

| Area | Capabilities |
|---|---|
| Tasks & TSP | Multiple tasks, real PTY, TSP node tree, omp `:::` blocks (callouts / folds / tabs / columns / steps / stats / tree), pause/resume, plan/build, fork/branch, goals, BTW, queued messages (numbering / kind / model and thinking pill / removal / drag reorder / send now / remembered model and thinking level at send time), running-workflow send confirmation and waiting queue (No: send one by one after the workflow and prior work finish; send now / edit / remove / drag reorder), per-session auto-compact threshold, fold rails with unfold animation, collapsible wait cards, animated thinking icon, background task completion receipts, natural-language Studio commands (user-explicit instructions only), new-task draft folder picker (open folders / Open folder; branch chip stays separate on Git repos) |
| Sessions | History search, per-call model and thinking attribution with full model ID on hover, process-area image thumbnails with click-to-zoom, streaming pre-compaction history / usage / per-turn footnotes for sessions larger than 256 MB, session graph canvas editing (marquee / precise branch or whole-session delete / merge / compress to summary), context details, pre-compaction history (with links and message actions; lazy-loaded near the viewport for very long histories, retained AI replies before the first kept user restored, and still reachable from outline / rail / chat-graph jumps), drafts, export and share, user-message image chips and fork attachment restoration, conversation-outline image thumbnails with hover previews, persistent historical images, sidebar path/semantic/tag/recent grouping and flattening, pinned folders and an Older section in the Path view, multi-select batches, list refresh and drag reorder, hashed colorful tag shapes, Settings → Sessions (global sessions / hidden projects / rewind old versions / orphaned auxiliary folders / auxiliary records) |
| Models | Model picker (readable model names + provider/id, right-click Copy model ID), model brand logos in the composer chip / model picker / custom-provider model list, content-adaptive model name, thinking level and Full-auto chips, provider login, custom models, instant thinking-effort switching (shown immediately during long streaming output, applied when omp can accept it), staged model / thinking changes while running with the "Apply now" button next to the model chip (never auto-applied on idle), live context-window sync, usage and quotas |
| Extensions | Subagents, Dynamic Workflow (orthogonal graph, per-subagent model and thinking level, interrupted-run resume, CJK trigger words and semantic trigger judgment), todos, skills, MCP, plugins; subagent and workflow transcripts reuse the main conversation's tool cards and collapsible tool groups |
| Tools | Multi-tab Studio-styled built-in terminal (embedded Nerd Font icon fallback so omp / CLI icons never turn into boxes), browser panel, file preview (built-in PDF reader: continuous scroll / thumbnails / outline / search / rotate / password / expand to a top tab / no file lock / update notice and reload), Git/worktree (menu with branch search / switch / create), review comments |
| Interaction | Unified menu icons, middle-click tab close, full-height conversation rail and right scrollbar reaching the composer bottom, dense conversation rails grouping old history by day / week / month into rounded blocks while keeping the newest day as ticks, pointer-following outline scoped to blocks / contiguous tick runs, always-visible user-message actions, readable Git status labels, Chinese-categorized Advanced settings with independent UI / conversation / composer font sizes, Markdown callouts / `<details>` folds / `<iframe>` cards and chunked rendering for very long sessions, Studio-styled callouts and tag shapes, synchronized composer scrolling, terminal-styled extension panels, 180ms sidebar / right-panel open-close without per-frame relayout of the conversation, task switches keep cached scroll position and skip the conversation fade-in, unified 6px padding / 4px spacing for the composer model / thinking / Full-auto chips and toolbar |
| Desktop | Tray, notifications, window state, themes/backdrop/glass, pet, auto-update |

## Quick start

### Download

Get the latest [Release](https://github.com/Karbo123/omp-studio-tauri/releases/latest):

- `omp-studio_<version>_x64_portable.exe`: standalone, run it directly.
- `omp-studio_<version>_x64-setup.exe`: NSIS installer, participates in auto-update.

Windows 10/11 x64 is required. Windows 11 normally ships WebView2; on Windows 10 install the Microsoft Edge WebView2 Runtime if it is missing. The portable exe does not auto-update; download a new one to upgrade.

### Run from source

Requires Node.js 24+, Rust stable, MSVC 2022 and WebView2.

```powershell
git clone https://github.com/Karbo123/omp-studio-tauri.git
cd omp-studio-tauri
npm ci
npm run tauri:dev
```

### Build

```powershell
npm run tauri:build
```

Artifacts:

- Standalone: `src-tauri/target/release/omp-studio.exe`
- Installer: `src-tauri/target/release/bundle/nsis/`

Pushing a `v*` tag triggers GitHub Actions to build and upload the NSIS installer, portable exe, signature and `latest.json`; auto-update only uses the NSIS installer.

### Data

The app's own `settings.json`, `tasks.json`, `window-state.json`, `drafts.json` and `input-history.json` live in Tauri's userData directory, with the same formats as the Electron app. `~/.omp` is shared with the terminal omp; apart from omp's own commands, this app treats it as read-only by default. Back up both directories before upgrading or switching back to the official app.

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

- `src/shared/`: contract, TSP wire types and pure logic shared with the official app.
- `src/renderer/`: React UI; renders conversations, tool cards, gates, todos, subagents and workflows from the TSP node tree.
- `src/bridge/`: Tauri implementation of `StudioApi`, adapting commands, events, drag-and-drop and file channels.
- `src-tauri/`: Rust main process: omp discovery, PTY/TSP, task pool, git, files, settings, windows, tray and updates.
- `test/parity/`: reproducible comparison script and approval list against the official app.

## Development and verification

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

- Renderer unit tests use Vitest; Rust unit tests cover the task runtime, TSP parsing, git, updates, settings and platform branches.
- `test/parity/audit.mjs` compares renderer/shared files, `invokeNames`, `eventNames`, Rust dispatch and emitted events; a non-zero exit means an unapproved difference.
- `.github/workflows/check.yml` runs typecheck, Vitest, `cargo test` and the parity audit on Windows, and compile checks for macOS/Linux.
- Real-omp smoke tests use a small DeepSeek request; test hooks only exist in unpackaged builds.

## Known limitations

- **Windows first.** macOS/Linux currently get compile checks and platform-code review only; runtime, installers and system integration are not verified on real machines. Remaining items are tracked in the audit document.
- **The synced snapshot is older than official.** This port matches official `d735985f` (before v0.13.5); official 0.13.5–0.15.8 is not merged yet.
- **The browser panel's in-frame Esc/CDP injection is Windows-only**; other platforms have no equivalent native relay.
- **The portable exe does not auto-update.**
- Third-party OAuth, production NSIS installation and real model requests have only been verified in limited environments; see [`parity-audit-d985.md`](docs/architecture/parity-audit-d985.md) for evidence and platform boundaries.
- `0.13.33` is this repository's own release sequence, not the official omp-studio version.

## Documentation

- [Port status and verification log](docs/architecture/port-status.md)
- [Full d735985f parity audit](docs/architecture/parity-audit-d985.md)
- [UI specification](docs/design/spec.md)
- [Changelog](CHANGELOG.en.md)
- [Development conventions](AGENTS.md)

## Credits

- [oh-my-pi](https://github.com/can1357/oh-my-pi): omp itself; RPC/TSP wire types come from its repository (MIT, see `src/shared/oh-my-pi-LICENSE.txt`)
- [omp-studio](https://github.com/DawnJson/omp-studio): source of truth for the product, UI spec and main-process behavior (MIT)
- [Tern](https://docs.stencil.so/tern/protocol/): TSP protocol
- [Tauri](https://tauri.app/) / [WebView2](https://learn.microsoft.com/microsoft-edge/webview2/)
- [portable-pty](https://github.com/wez/wezterm/tree/main/pty): pseudo-terminals
- [node-pty](https://github.com/microsoft/node-pty) / [Windows Terminal](https://github.com/microsoft/terminal): the bundled ConPTY on Windows (MIT, see `src-tauri/resources/conpty/THIRD_PARTY_NOTICES.txt`)
- [xterm.js](https://xtermjs.org/): built-in terminal
- [markdown-it](https://github.com/markdown-it/markdown-it), [KaTeX](https://katex.org/), [Shiki](https://shiki.style/): Markdown, math and syntax highlighting
- [Geist](https://vercel.com/font): UI font (SIL OFL 1.1)
- [Nerd Fonts Symbols Mono](https://github.com/ryanoasis/nerd-fonts): bundled icon fallback for the terminal / code blocks (MIT, see `src/renderer/styles/fonts/NerdFontsSymbols-LICENSE.txt`)
- Theme palettes: Dracula, Tokyo Night, Catppuccin, Nord, Rosé Pine (MIT, see `src/renderer/styles/themes-LICENSE.txt`)

## License

[MIT](LICENSE). omp-studio-tauri is an independent third-party port and is not affiliated with the maintainers of omp or omp-studio.
