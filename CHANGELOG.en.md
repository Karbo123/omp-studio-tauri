# Changelog

What changed in each omp-studio release, written for users. Versions follow [SemVer](https://semver.org/): bug fixes bump the patch number, new features bump the minor number.

How to write it:

- This is the English twin of `CHANGELOG.md`. Every entry goes into both files under "Unreleased", grouped as Added / Fixed / Changed, one sentence each about what users see, no implementation details.
- The release script (`npm run release -- <version>`) turns "Unreleased" in both files into `[<version>] - <date>` and refuses to release when either one is empty. The GitHub Release shows this file's section first, then the Chinese one; the in-app changelog follows the UI language.
- Releases before 0.4.55 are only in `CHANGELOG.md` (Chinese); the English UI shows those in Chinese.

## [0.13.33] - 2027-01-02

### Added

- The composer's model chip, model picker and custom-provider model list in Settings now show model brand logos (Claude, OpenAI, DeepSeek, Qwen, GLM, Kimi, Hunyuan, Baidu, ByteDance, Mistral and more; unknown brands fall back to the model's initial). Model name, thinking level and Full-auto chips size to their content with unified 6px padding and 4px gaps; only very long model names truncate, with the full name on hover.
- Switching models or thinking levels while a conversation is running now stages the target first; click the paper-plane "Apply now" button next to the model chip to apply it. While staged, the chip shows the target without interrupting the current turn, and nothing auto-applies without clicking — even after the task becomes idle. The model picker, Alt M / Alt T, `/model`, `/effort` and natural-language commands all use the same staging rules; after clicking, the model and level update optimistically and roll back with a toast on failure.
- The conversation and process area show a quiet model name and thinking-level attribution for every model call (assistant answers, thinking blocks, tool-run headers, subagent details and pre-compaction history), with the full model ID on hover; images in the process area show thumbnails capped at 240×160 and still zoom to the original on click.

### Fixed

- Fixed sessions larger than 256 MB missing their full history: pre-compaction history, model usage, per-turn footnotes and call attributions are now streamed line by line, so the old 256 MB limit no longer silently empties them; a real 273 MB session shows its pre-compaction messages and usage again.
- Fixed failed tool cards showing both an exit-code pill and a failure cross in the header; the exit code now appears only at the end of the command output, and the tool-run header no longer repeats the same failure mark.
- Fixed queued-message cards for a running task's placeholder model showing the same model name twice when there is no provider prefix.

### Changed

- Removed the running-model switch confirmation dialog and the "Next turn" badge on the chip; model or thinking changes during a run no longer apply automatically on the next turn or when the task becomes idle. You must click "Apply now" (choosing the session's current settings again clears the staged target).
- Queued messages sent while a task runs no longer carry a staged model / thinking target that has not been applied; they use the session's actual current model and level when sent.

## [0.13.32] - 2026-12-31

### Added

- You can now switch models from the composer's bottom-left chip while a conversation is running: choosing a different model asks for confirmation (default "No"). "Yes" applies it to the current conversation immediately; "No" keeps the running turn on its current model, applies the new model from the next turn and shows a "Next turn" badge on the chip. When the target model's context window is smaller than the current context, the dialog warns that applying now compacts first.
- Queued messages now share one card style (number, clock, kind badge, model / thinking pill, single-line text and send now / edit / remove actions). Messages queued with Ctrl+Enter while a task is running keep the model and thinking level selected when sent and switch to that target before delivery; long model names truncate with a full model and thinking tooltip on hover.

### Fixed

- Fixed clicking the thinking-effort bars while a task is streaming failing after five seconds with "Operation did not complete" and reverting to the old level: the new level now shows immediately and stays selected, and is applied in the background as soon as omp can accept it, at latest on the next turn.
- Fixed switching from "Auto" to "Off" looking like nothing happened: both states now show Auto / Off text labels with distinct colors.
- Fixed model or effort changes during a running task waiting for the omp round trip (sometimes over a second) before updating the composer: the chip now shows the chosen model and level immediately and rolls back with a toast on failure.

### Changed

- Opening the model picker no longer waits synchronously for `omp models --json` every time (about 1.6 seconds warm and over ten seconds cold); it shows the cached catalog immediately and refreshes in the background, pushing updates to the task when ready.
- Stopping a running task no longer auto-sends messages in the Studio waiting queue; pressing Enter in the empty composer sends the first queued message.

## [0.13.31] - 2026-12-30

### Fixed

- Fixed retained AI replies disappearing after a `/handoff` or mid-turn compaction: when `firstKeptEntryId` points at an assistant message, the AI text between it and the first kept user message is now restored to pre-compaction history (for example, the full answer to a slicing question no longer vanishes).
- Fixed conversation-line ticks, outline rows and chat-graph “open and locate” sometimes not jumping after pre-compaction history became lazy-loaded: the target history chunk is force-mounted and scrolled to the target user message, then the landing highlight plays.
- Fixed the conversation rail collapsing the newest day into rounded bars: it now keeps the whole newest day as ticks when possible, or at least keeps the newest message as a tick; in a real 157-message session the old layout grouped 12/29 and 12/30 into bars, while the new one shows rounded bars for old history and ticks for the latest day.

## [0.13.30] - 2026-12-29

### Added

- The folder chip below the new-task composer is now a folder picker: it lists opened folders in sidebar Path order (Default folder first, pinned folders ahead, the current one marked “Current”), switches the draft folder in place, and offers “Open folder” at the bottom; on Git repos the branch / worktree menu stays as a separate chip.

### Fixed

- Tool calls in subagent and workflow transcripts now use the same cards as the main conversation: file chips, diffs, code, terminal output, thinking sections and fold rails match, and consecutive tool calls group into collapsible runs according to the setting.
- Fixed live thinking in omp 19.8 rendering the sparkle icon and the “Thinking…” status row on separate lines when `p.head` is omitted.
- Fixed tab switches stalling for over a second on sessions with very long history (lots of pre-compaction history, math and path links): pre-compaction history now loads only near the viewport, path links resolve in batches with caching, and the sidebar selection catches up after the conversation; switching back to an 88MB session drops from seconds to about 0.1 seconds. The first open of a huge task that is not running still waits for omp to load its session file.
- Fixed other UI operations stalling when switching to a task that is still starting (the app no longer waits for the same start twice).

### Changed

- Sidebar and right-panel open/close feels snappier: the animation is tightened from 500ms to 180ms, and the conversation is no longer re-laid out or the backdrop re-rasterized every frame while the pane animates.
- Switching tasks no longer replays the conversation fade-in animation, cached views keep their scroll position, and the active tab scrolls into view after paint.

## [0.13.29] - 2026-12-28

### Fixed

- The built-in terminal and code blocks now embed a WOFF2 subset of Nerd Fonts Symbols Mono v3.4.0 (Nerd Font icon / Powerline codepoint ranges only, loaded through unicode-range). omp TUI and CLI Nerd Font icons render on Windows without a system Nerd Font install instead of appearing as empty boxes; the license ships with the font.
- The README demo animation was re-recorded as a 1280×854 / 12fps high-color GIF using a 256-color global palette with Sierra dithering. Night Sakura is now the main theme, the settings tour cycles through Sakura, Tokyo Night and Night Sakura, sidebar multi-select batch actions are demonstrated, and the browser preview page matches the theme.

## [0.13.28] - 2026-12-27

### Fixed

- Paths inside tool calls are now recognized and clickable: `~/.../file.ts:raw` and `~/.../file.ts:490-610:raw` in Read file chips, plus `C:/...` paths inside Bash commands / shell pieces render as path links (only when the file exists, with the same click behavior as prose paths).
- The Git status-bar menu under the composer now opens upward at the mouse click position (clamped inside the window near the right edge) instead of always hugging the left edge of the wide chip.
- Every gap between adjacent conversation-rail marks (ticks and rounded blocks alike) is now a uniform 10px; hovering highlights the conversation under the pointer, and the outline panel follows the pointer and expands toward the side with more content instead of staying centered or collapsing to two or three rows.
- Historical images in user messages now live in the app data directory: quitting, closing a tab or archiving no longer deletes them, images still present in the old temp folder are migrated on startup, old session paths fall back to the durable copy, and clicking a missing image explains that the file is gone instead of failing generically.
- The conversation outline renders message images as 20px thumbnails with a left-side hover preview instead of exposing raw `<IMG>` tags, tofu glyphs or bare `#N` references; thumbnails are vertically centered in their rows.
- A tag typed in the tag editor is now saved together with the selected tags when you click Save without pressing Enter first.

### Added

- The conversation rail now lays out within a centered 75% display range: all turns stay as ticks when they fit; otherwise the oldest history is compressed first (day → week → month), rounded blocks share the remaining height proportionally and are at least 10px tall, hovering a block scopes the outline to its turns while hovering a tick scopes to its contiguous tick run, and new messages refresh it immediately.
- Dynamic Workflow is now enabled by default: the bundled plugin is installed and enabled automatically on a fresh install (or when the setting is absent), while an explicit previous opt-out is preserved; it can still be toggled in Settings → General.

## [0.13.27] - 2026-12-26

### Added

- The conversation rail now groups dense turns by time: day, week, then month blocks, with proportionally sized rounded rectangles that fall back to short ticks when thin; the hover outline still lists every turn, and clicking a block jumps to the matching turn within it.

### Fixed

- Fixed new sessions hanging on "Starting…" with `omp did not start the TSP handshake` on Windows machines without Tern (no newer ConPTY on PATH): the app now ships its own ConPTY and answers its startup cursor query.

## [0.13.26] - 2026-12-26

### Added

- The Git menu below the input box can switch branches: search local and remote branches, or type a new name to create one from the current commit; if uncommitted changes would be overwritten, it doesn't switch and says why.
- The sidebar's folder view supports pinned folders and an Older section: right-click a folder to pin or unpin it, with independent drag order for each section; folders inactive for 14 days fold into Older by default, and collapsed folders still mark running, waiting or unread tasks inside.
- Advanced settings are grouped into user-facing categories and sections with Chinese labels and descriptions (covering advanced omp 19.6.1 options); UI, conversation and composer font sizes can now be set independently.
- The model picker shows readable model names alongside `provider/id` and offers Copy model ID in its context menu; answers render Markdown callouts, `<details>` folds, standalone `<iframe>` links and embedded web cards, and very long sessions render in chunks for smoother scrolling.

### Fixed

- Compatible with omp 19.6.1 / 19.8.2 command replies, model presets, approval cards and overlay closing; pressing Esc twice quickly no longer stops a running task by accident.
- Fixed UI sizing and rendering glitches in some WebView2 environments.
- Fixed a starting task disappearing when its sidebar fork is collapsed, and swipe cards occasionally retaining a drag state.
- Fixed sessions getting stuck on “Starting…” on some machines when the model-catalog probe (`omp models --json`) left a descendant holding its output pipes; the model catalog and new-task defaults now load concurrently in the background instead of blocking session startup.

### Changed

- The Git summary below the input box now uses readable text (changed / untracked / ahead counts) instead of `*N ?N ↑N` symbols.

## [0.13.25] - 2026-12-25

### Added

- Queued messages remember the model and thinking level selected when they were queued, show a compact summary in the waiting area, and apply those settings when the message is actually sent; queued messages during a workflow now share the same visual style.
- Dynamic Workflow supports setting the model and thinking level per subagent and shows them on each workflow graph node; interrupted workflows resume automatically from completed steps, and the right panel adds a Resume button.

### Fixed

- Pre-compaction history restores clickable file / local links, images, and copy / edit / fork actions matching live messages.
- Fixed absolute local file links (`file:///…`) not opening or revealing in an answer and showing “Action failed” without a menu on right-click; the file context menu now accepts absolute paths inside the task directory by converting them to relative paths before the existing containment check.
- Prompt sends and queued auto-sends are serialized and confirmed, restoring drafts if omp drops a send; internal model switches no longer flash omp's own model picker; steering a subagent confirms delivery.
- Workflow journals saved in the older format (before thinking level was added) replay from cache instead of restarting at the first step; installing an update while a workflow is running now asks for confirmation first.
- Extension panels such as `/workflows` use the built-in terminal styling, with contiguous ANSI color rows.
- Fixed composer text and highlight backdrop scrolling out of sync, and clamped long messages leaving a large blank area at the bottom of the scroller.
- Fixed historical images sometimes staying on the loading placeholder forever after reopening a session or while the task is busy: the main process now waits as long for image bytes as for a snapshot, and the renderer keeps the blob and retries with backoff instead of treating a transient miss as permanently missing.
- Fixed model context-window changes in provider settings not reaching already-open sessions in the context panel (old maximum, percentage and free space); saving now updates task state, the context meter and the breakdown immediately for existing sessions without creating a new session or reopening the task.
- Fixed switching to a model with the same display name as the current one (for example the `local` and `google` Gemini 4 models) or choosing "Use for this task" on the current model again waiting 5 seconds and reporting a failed switch while the UI kept showing the old model; the switch now succeeds as soon as the model picker closes without an error.
- Fixed forked sessions from a session with a running Dynamic Workflow incorrectly appearing responsible for that workflow without showing its status: ownership stays with the session that started it, transfers automatically to the inheriting session when the owner is deleted, archived or switched by rewind (so the status line continues there), and finished workflow history is inherited read-only.

## [0.13.24] - 2026-12-20

### Added

- File preview now includes a built-in PDF reader (up to 100 MB): continuous scroll, thumbnails, outline, full-text search, zoom / fit width / fit page / rotate, page jump and password entry; Open with Default App and Reveal in Explorer moved into the PDF toolbar, and the reader can expand into a full-width top-level tab while preserving page, zoom and rotation when collapsed back.
- The PDF reader holds no file lock, so overwriting or renaming the file while it is open does not conflict; when a newer version appears on disk or the file disappears, a banner above the page appears and Reload loads the new version.
- Sending a message while a workflow is running now asks first: the default Yes sends immediately; No queues the message to be sent in order after the workflow and all earlier work finish. The waiting queue supports numbering, send now, edit (including images), remove and drag reordering.

### Changed

- The single README demo GIF was re-recorded to add the built-in PDF reader and the running-workflow send confirmation / waiting queue scenes while keeping the sidebar organization, core conversation, Dynamic Workflow, multi-tab and browser-panel story.

## [0.13.23] - 2026-12-17

### Fixed

- Browser panel child pages now reuse the main window's WebView2 environment, fixing child-page creation when WebView2 remote debugging is enabled (automated recording / debugging) and avoiding duplicate browser processes and profile usage.

### Changed

- The single README demo GIF was re-recorded as one continuous ~99-second story (no title cards or scene transitions): Path / Semantic / Tags / Recent views, creating a semantic folder on the spot and dragging a session across folders, tagging a session, the context panel, a real streamed model answer, Dynamic Workflow and subagents finishing in the background, model settings and the Tokyo Night theme switch, multi-tabs, and a local kanban preview actually rendered and scrolling inside the browser panel; failure sessions, unrelated management pages and command-line noise are gone.

## [0.13.22] - 2026-12-17

### Added

- Settings now has a Sessions page: a single inventory of global session storage that groups main sessions by purpose (task, history, archived, hidden project, rewind old version, empty-shell) and lists orphaned auxiliary folders plus six kinds of auxiliary records (subagent, file changes, Local, blob cache, BTW history, other), each with an explanation and a storage total.
- From the Sessions page you can restore a hidden project to the sidebar, restore a rewind-old-version session as history, delete a session through omp (busy or referenced sessions are refused), and move orphaned auxiliary folders to the system Recycle Bin (recoverable), each with confirmation.

### Changed

- The single README demo GIF was re-recorded (about 135 seconds): fixed the demo session file headers so demo sessions no longer show failure crosses, added a live fork from a tick with a recognizable parent/child pair, showed the new Sessions page, and kept sidebar organization, core conversation, Dynamic Workflow and session graph editing.

## [0.13.21] - 2026-12-16

### Added

- Session-graph deletion is now precise: selecting some branches permanently removes only those branches’ message records while keeping the shared prefix, other branches in the same session file and their labels; the whole session file is deleted only when no lines remain. The delete confirmation lists the session titles and how many selected lines belong to each session.
- The right-hand scrollbar on conversation pages now extends to the bottom of the main panel, level with the area below the composer.
- Hovering sparse merged / compressed session-graph curves now finds the nearest tick; when zoomed out the summary pill fades smoothly and avoids the title, and each session shows only one title.

### Fixed

- Fixed deleting unactivated dashed branches from a shared session file also removing the unselected solid line and active conversation; partial selections now only trim the selected branch records, whole-file deletion requires no remaining lines, and collapsed / hidden / stale graphs and busy tasks are safely rejected.
- Merge / compress keep source session files by default and delete them only when the whole session is selected and permanent deletion is explicitly checked, re-validating the latest graph first.
- Dynamic Workflow now requires workflows to declare `meta.graph`; scripts missing the graph declaration or with mismatched node bindings fail loudly instead of running without a graph, and built-in / example workflows now declare it.

### Changed

- The single README demo GIF was re-recorded to show precise session-graph deletion and session titles in the confirmation dialog while keeping the sidebar organization, core conversation and Dynamic Workflow scenes.

## [0.13.20] - 2026-12-16

### Added

- The session graph now supports canvas editing: drag with the left mouse button to marquee-select multiple lines (Shift / Ctrl adds, Ctrl+A selects all, Esc clears), then right-click to delete, merge or compress the selected lines; those menu actions are disabled when nothing is selected.
- Merging joins the selected branches in order into one new conversation (a shared prefix is kept once and message labels are preserved); compressing to a summary supports omp's auto, Soft, Remote, Snapcompact and Handoff methods, and the result appears on the graph as a Summary node and card (method, tokens before / after); failed lines stay visible with the reason.
- Deleting lines hides them only from this project's graph canvas; they can be restored from the toolbar or the empty state in one click, and no existing session file is modified. The hidden set is saved per project.
- The Dynamic Workflow execution graph now uses orthogonal, circuit-style routing with shared buses, solid junction dots, and gaps at crossings, and picks horizontal or vertical orientation from the canvas dimensions; workflow and sidebar tag / picker hues follow the active theme accent.

### Fixed

- Natural-language control now handles more conversational phrasing, such as “请你把我们的模型修改为…” / “把模型的推理强度改为高”, as well as spoken model descriptions such as “the DeepSeek with suffix 1017”.
- Workflow trigger words now match when adjacent to CJK characters (for example “用 workflow 分析”), while still excluding slash commands, paths and ASCII identifier fragments; the semantic trigger description is stricter and no longer fires on simple logic or tasks without parallel branches or delegation.
- Background task receipts now distinguish a background command from a subagent: they show localized status, elapsed time, exit code and job ID, label the line as Purpose / Result, scroll to and expand the original command output card, open the right-hand subagent panel, or ask the main session to re-run a failed command, with feedback on every click.
- The `/jobs` overlay and Picker / Prefs panels now use Studio icon buttons and localized labels; keyboard shortcut hints no longer sit inside button text, and cancelling a job uses a stop icon.
- The queued-message tray is more compact: 32px rows, smaller image chips and action buttons, docked directly above the composer, showing at most three messages by default with an expand / collapse footer; dragging only applies to visible rows of the same kind.

### Changed

- In the sidebar's Semantic view, New folder moved to the left of the view dropdown and is shown only in that view.
- The single README demo GIF was re-recorded at about 101 seconds, adding sidebar multi-select batch actions and session-graph marquee / context editing / compression-method menu / delete-restore while keeping the sidebar and tabs, core conversation, Dynamic Workflow and session graph scenes.

## [0.13.19] - 2026-12-15

### Fixed

- The bundled Dynamic Workflow plugin now loads and runs correctly on omp 19.6: the plugin registration is written into `package.json` dependencies, and the workflow helpers no longer depend on the removed `@oh-my-pi/*` subpaths; once a workflow starts, the right panel shows live progress and results even before the first reply is written to the session file.
- Private-use icon glyphs before status text such as `Soft compacting...` no longer render as crossed-square tofu boxes.
- Queued pending messages containing images now show Studio image cards (a `#1` thumbnail with hover preview / click-to-enlarge) instead of raw `<IMG>` text.

### Changed

- Background workflow polling and session-index scans no longer block each other or repeatedly re-read other sessions' run records, keeping multiple tasks responsive when they run together.
- The portable exe is smaller: unused font formats and redundant embedded content are removed without changing the UI or features.

## [0.13.18] - 2026-12-15

### Added

- Each session can override its auto-compact threshold in the context panel: a 5%–100% slider in 5% steps, an Off switch and a reset to follow the global setting; it affects only that session, leaves the global omp configuration untouched, takes effect live and survives restarts.
- Queued messages now have a Now button left of Edit: it interrupts the current turn and sends that message immediately while the rest stay queued in their original order.
- omp image placeholders and `#N` image references in user messages now render as Studio image cards with a thumbnail, number and dimensions (click to enlarge); plain-text surfaces such as the session tree, session graph and sidebar titles show `#N`, and fork / rewind drafts restore them as image attachments.
- Background task / subagent completion receipts now use a Studio quiet status strip showing the task state, name and elapsed time with localized “Show output” and “Run again” actions; showing output expands and scrolls to the matching tool card.
- Process content can be collapsed by clicking the rail on the left of long thinking / tool output or a whole consecutive tool run, with a top-down unfold animation; run members are indented with a continuous guide line, and card tools, inline tools and thinking sections align their rails on their own icon axis.
- Wait cards start expanded to show the background job tiles / details; clicking the card head or the left fold rail collapses the whole body, and clicking again expands it.
- Active thinking is shown by a gentle breathing / rotating sparkle icon on the left instead of a tiny red dot beside it.

### Fixed

- Copy / rewind / edit / fork buttons under user messages are now always visible instead of appearing on hover; actions sit before the timestamp, omp 19.6's duplicate edit button is removed, and copy / rewind tooltips use the current language.
- `:::` callouts now use Studio Notice cards with unified dividers and spacing for columns / cards / stats, without the AI-style left stripe.
- Tag shapes have stronger outline contrast, a uniform 4px corner radius in all five corners, and balanced dot position and padding in both dark and light themes.
- The Git status capsule uses readable labels for changed / untracked / ahead counts (for example “2 changed”, “1 untracked”, “1 ahead”) instead of `*N ?N ↑N` symbols.
- Session auto-compact readouts and context panel refreshes no longer drop the latest state while adjusting or compacting quickly.

### Changed

- The single README demo GIF was re-recorded at about 75 seconds to match the current UI: tool / thinking folding, wait cards, user message actions and the per-session auto-compact slider in the context panel, while keeping the sidebar / tabs, Dynamic Workflow and session graph scenes.

## [0.13.17] - 2026-12-15

### Added

- Conversations render omp system-prompt `:::` blocks as Studio UI: `:::insight` / `:::note` / `:::warning` callouts, `details` folds, `tabs`, `columns` / `cards` grids, `steps`, `stats` and `tree` now use Studio cards, tabs and theme colors (with KaTeX math in titles) instead of showing raw `:::` text.
- Folders themselves can be dragged in both the Path and Semantic sidebar views: Path reorders real folder groups (the default folder stays pinned first); Semantic reorders siblings, drags a whole subtree into any parent/child folder or out to the root, and rejects depth > 5 levels, duplicate sibling names and dropping into itself/descendants.
- Conversation rows in the Semantic view can be dragged freely across folders: dropping on any folder header or empty area (including nested subfolders, parent folders and an empty “Uncategorized”) moves the conversation there at the top, while dropping on a row in another folder inserts before/after it; every folder header (including empty, nested and “Uncategorized”) always shows its conversation count, with parent folders summing all descendants.

### Fixed

- Tag shapes now use one continuous outline and fill layer across the pointed tip and rounded body, with the color dot sitting on the seam and balanced padding and stroke thickness on all sides.
- After all subagents finish, their wait card no longer stays in the running state and updates to completed in time.
- Closing a task, service, or terminal no longer tears down omp's shared background daemon, fixing intermittent `Session persistence failed: Session lease daemon connection was lost` errors in other open conversations.

### Changed

- The single README demo GIF was re-recorded at about 72 seconds, adding the sidebar path / semantic / tags views, multiple real folders, colorful tag filtering and multi-tab switching while keeping the core conversation, Dynamic Workflow and session graph.

## [0.13.16] - 2026-12-15

### Added

- A refresh button now sits between the sidebar view dropdown and the flatten button: one click re-fetches sessions and projects; opening a session whose file was moved or deleted now reports the error and automatically refreshes the list to drop the stale row.
- Session rows in the sidebar's path, semantic and tags views can be dragged to reorder siblings in the same group, and the order is kept across restarts.
- Tags now render as outlined colorful tag shapes (rounded pointed left tip, rounded body and a dot beside the tip), colored deterministically from a hash of the tag text, without a leading `#`, and wrap across lines; the tag filter bar shows about three rows before scrolling.

### Fixed

- Queued pending messages showed a draggable cursor but a real mouse drag did not change their order; dragging now reorders them reliably, with the other rows shifting continuously during the drag and the target order held until omp finishes re-queuing, so the list no longer shrinks and pops items back in.

## [0.13.15] - 2026-12-15

### Added

- The left task panel has four views — path, semantic, tags, recent — plus a flatten switch: path groups sessions by real folder, semantic folders form an editable nested tree, tags assign multiple labels and filter by intersection, and recent lists pinned and recently active sessions together; semantic folders can be created, renamed and deleted inline, and session tags added or removed.
- The left task panel supports Ctrl / Shift multi-select: selected rows show a filled circle, and the header and right-click menu batch-pin / unpin, archive or delete sessions; Esc exits multi-select.
- Whole-sentence natural-language commands in the composer can switch the model, thinking effort, plan / build mode, approval mode, Dynamic Workflow and session toggles; only an explicit full-sentence instruction you send is parsed, model thinking or replies never trigger it, sensitive permission changes still ask for confirmation, and a failed command restores the draft.
- The built-in terminal supports multiple tabs per task: each tab keeps its shell running in the background, and tabs can be switched, closed and added; the panel now uses Studio-matching theme colors, tab header and card styling.
- Queued pending messages show #1, #2… numbers, can be removed with a × at the end and reordered by dragging; editing preserves images and no longer shows the internal `=> ` prefix.
- After a plan is approved, the conversation shows an "Approved plan" entry that opens the plan file directly; relative paths, full file paths and `local://` internal paths in the conversation are recognized as clickable links.
- Middle-clicking a task tab in the top tab bar closes it.
- The conversation rail on the right now spans the entire main panel (including the composer), so taller windows can use the full range.
- Menus across the app (sidebar, task path dropdown, composer settings, settings pages, session / tag right-click menus, model picker, command palette and more) show an icon before action items.

### Fixed

- Path detection in conversations and tool output now matches a complete path with its file name first; relative paths resolve against the current project folder instead of stopping at the folder.
- The session graph connects an automatically created plan → build session back to the plan branch, and no longer drops sessions that have no formal question/answer messages; sidebar and session graph counts now match.
- Editing a queued message no longer injects internal markers or loses images; the queued row and edit control were restyled to match Studio components.

### Changed

- The three README demo GIFs are merged into one roughly 55-second continuous demo (core loop, Dynamic Workflow, session graph), with updated Chinese and English descriptions.
- Menu action icons, middle-click tab closing and multi-tab terminal behavior are recorded in the parity audit approval list.

## [0.13.14] - 2026-12-14

### Added

- A new "Open tabs" button sits right of the sidebar toggle in the top bar: it lists every open task tab (one row each, long titles truncated) with a × per row that closes that tab — the list stays open so you can close several in a row; clicking a row switches to it. The list closes only on Esc or a click outside.

### Fixed

- The open-tabs list now uses the same look and keyboard behavior as every other menu in the app (row height, icon column, hover background, a "Current" marker on the active tab, arrow-key navigation).
- The /btw panel's model picker moved below the input row like the main composer's, the thinking-level bars are square again, and the × next to the chip (easy to read as "close", yet it looked like nothing happened) is gone — to follow the session model, pick the session's model in the picker.

## [0.13.13] - 2026-12-14

### Added

- Side questions (/btw) can pick the model and thinking level for that question: the session switches to it while answering and switches back when the answer finishes or is cancelled; without a choice it follows the session model.
- The AI can now close pages it opened itself in the browser panel; pages you opened yourself are left alone.

### Fixed

- Right-click menus open from the cursor (bottom-right first, then top-right, bottom-left, top-left, scrolling when none fits); the web page context menu that could still appear right after an embedded browser page was created is now blocked from the moment it is created.
- After an embedded browser page had been opened, the conversation view could stop updating and the file context menu could stop opening; fixed.
- The conversation view could get stuck on old content under heavy output or long gaps (spinners stuck, new messages missing); it now retries and resyncs.
- A second side question (especially the same question again) could fail to open the panel or show the previous answer; fixed.

### Changed

- In the Chat Graph and the session tree, rewind (changes the current conversation) and "View in conversation" (read-only) no longer share the word "jump"; the fork button got an icon so it reads differently from rewind.

## [0.13.12] - 2026-12-13

### Fixed

- History sessions whose project folder no longer exists now open a session menu (archive, copy session ID, delete session) when you click ⋯ or right-click them, with the reason the full task menu is unavailable on the first row; previously they only raised an error toast that looked like nothing happened.

## [0.13.11] - 2026-12-13

### Fixed

- Disabled the default web context menu: right-clicking in the app window, embedded browser or pet window no longer shows the browser's Back / Reload / Save as / Inspect menu; the input edit menu and page-owned context menus still work.

## [0.13.10] - 2026-12-13

### Fixed

- Fixed the missing thinking-effort control on existing tasks: newer omp lists model efforts as an array, while Studio read the old object shape, so the model chip lost its thinking-strength bars; they return after restarting the app or opening the model picker once.

## [0.13.9] - 2026-12-13

### Added

- Dynamic Workflow is now bundled with Studio: enabling it in Settings installs and enables the plugin automatically, with no separate installation; disabling it hides the top-bar entry immediately.

### Fixed

- `/btw` follow-ups: after the first answer, a second question now sends and stays in the same topic.
- Session graph: a build session started by approving a plan now appears as a branch of the plan session instead of an independent curve.
- Opening the context details no longer stretches the popover, so the right-hand breakdown has no blank area below it; subtypes use a proportional bar and an aligned legend, and zero-token subtypes are hidden.
- Windows system proxy now evaluates PAC (AutoConfigURL) scripts, falling back to the static proxy or direct access if the script fails.
- Editing a custom model provider now preserves whole-line and trailing comments inside that provider block.
- Restoring a window on mixed-DPI displays now uses the scale of the monitor containing the saved bounds instead of the primary monitor scale.
- The input context menu now uses native Ctrl+V, so Paste carries images/files and triggers the composer attachment handling just like the keyboard shortcut; Undo, Cut, Copy, and Select All also use native shortcuts.
- Pressing Esc in an embedded web page in an answer now leaves interactive mode and returns focus to the message.
- The first terminal output after idle no longer waits an extra 16ms, so keystroke echo and startup output appear sooner; continuous output is still capped at 16ms.
- The top bar keeps the task tool icons in Settings, right-aligned next to the Windows caption buttons; the caption buttons stay at the right edge.
- The omp setup prompt now reads "omp is required (latest: x)" and says older versions work too; "Download and install" now says "Download and install the latest version".

### Changed

- The single-instance lock is scoped by STUDIO_USER_DATA: different data roots can run together, while one data root still allows only one instance.
- OMP's "managed by omp-studio" wording is now "install a separate copy", making clear that it is a separate copy in Studio's own directory and does not replace the omp already installed on the system; the omp you installed remains the default.

## [0.13.8] - 2026-12-12

### Added
- The session graph (formerly Chat Graph): "Show all" is now a toggle button and a new "Auto layout" button clears manual drags and re-packs the graph; the Chinese UI now calls it 会话图.
- Context details show the full text that the terminal truncated, and clicking an entry copies it with a "Copied" toast.
- Context details have a fixed height and keep only one category expanded, so the usage panel no longer stretches into empty space.
- Context details now have Categories / Order tabs; the Order view lists every raw type (system prompt, tools, messages, thinking, tool results) in the order it appears.
- Pre-compaction history is on by default: the user messages and replies that were compacted away appear above the compaction point, and the conversation line can jump to them.
- Slash-command completion is ordered by how often and how recently you used each command (prefix matches still win).
- File previews have a line gutter; links with a line range (e.g. `workflow.ts:1-120`) scroll to the first line and highlight the whole range softly.
- The workflow panel lets you change the trigger mode (keyword / heuristic / semantic / hybrid) and the trigger words; changes apply to the current session immediately.
- Subagent and workflow transcripts now match the main chat: user bubbles, thinking, tool cards, Markdown and path links.
- The workflow panel's graph switches between vertical and horizontal layouts, and a Web console button next to the timing stats opens the plugin's console.
- File paths in conversations copy on click, open with Ctrl (⌘ on mac) + click, and offer Studio or the system default app on right-click; a full file path now wins over its parent folder.
- A project-level Chat Graph opens from any project folder, task or history session row: sessions in the same folder share one cross-session fork graph, and a right-click can fork after any answer.

### Fixed
- The session tree and session graph dialogs share one 24px alignment baseline, with no nested scrollbars.
- The session graph no longer crushes ticks together or loses titles on branches with a large vertical drop.
- The workflow button in the top bar is hidden when omp-dynamic-workflows is not installed.
- The selected task tab now uses an accent rounded outline instead of a barely visible background shade.
- The session tree can now return to a message in the middle of an older branch after a rewind, instead of failing with a generic error.
- Background subagents that are still running no longer appear finished: the task card closes when omp's tool call returns, but the progress ring, elapsed time and "Running" state stay visible; waiting subagents use a grey hollow dot.
- Task lists written by the old Electron build no longer fail to start when timestamps contain fractional milliseconds.
- The workflow Web console link is hidden after its task exits or its PID is reused.

### Changed
- Context detail prefixes are shortened to leave more room for the content.
- The selected task tab and sidebar task outline is a 40% accent outline.

## [0.13.4] - 2026-12-08

### Fixed

- Copying an answer that contains formulas now pastes them as LaTeX source (`$y_h$`, `$$…$$`) instead of letters split onto separate lines and repeated twice.
- Custom views that extensions open (lists, navigators) now receive keys: arrows, typing, Enter and Esc go to the extension without clicking it first; while one is open the input box asks you to press Esc to close it.

## [0.13.3] - 2026-12-05

### Added

- Press `Ctrl F` in a task to find text in the conversation: matches are highlighted, Enter / Shift Enter jump between them, Esc closes.
- The subagents panel has a new Timeline tab: one row per subagent showing when it was thinking, which tools it called, which step failed and where it is now; click a row to jump to that subagent.

### Fixed

- Closing a task's tab while it is still starting now ends its omp process instead of leaving it running in the background.
- Stopping a task whose process exits at the same moment no longer causes an error.
- Sending a message with images while switching models or rewinding no longer pastes the images into the open picker; image temp files that were not sent are deleted right away, and ones left behind by a crash are cleaned up on the next launch.
- When the shell in the built-in terminal exits on its own, its resources are released; quitting the app while a terminal is opening no longer leaves a process behind.
- Deleting a task with a worktree now recognizes that another task still uses that worktree even when the path differs in letter case or slashes, and keeps it.

### Changed

- In a task, focusing the sidebar search is now `Ctrl Shift F` (`Ctrl F` went to find in conversation); on the new-task page `Ctrl F` still focuses the sidebar search.

## [0.13.2] - 2026-12-05

### Added

- Settings → General → Network has a proxy field (http or socks5): checking for updates and downloading omp go through it, so you don't have to turn on the system proxy; leave it empty to keep following the system proxy. (#30)
- The usage dialog (click the cost in the input box) has a "By model" section: what each model cost and how many tokens it used today, over 7 days, 30 days or the year, biggest spend first; click a day on the heatmap to see just that day.
- With models billed in AI credits (such as Copilot), the cost in the input box also shows the credits this session used (like `1.25 cr`), as the terminal does.
- Signing out of a provider now warns you when the provider didn't confirm revoking the sign-in, so you know to revoke it from the provider's account page.

### Fixed

- With models billed in AI credits (such as Copilot), the cost no longer shows the credit count as dollars.
- Providers new in omp 19.4 that sign in with an API key (Google Gemini, Chutes, Scaleway and others) now show "Set API key" in Settings, and `otari` signs in through the in-app login.

### Changed

- Chinese text in code blocks, tool output and the built-in terminal now uses the monospaced Maple Mono CN: each character is exactly two Latin characters wide, so tables and comments with Chinese stay aligned.
- The usage card on the new-task page no longer has a "Models" tab; per-model usage now lives in the usage dialog.

## [0.13.1] - 2026-12-02

### Added

- The usage card on the new-task page has a "Models" tab: how many tokens each model used today and what it cost, biggest first.
- Click an image attachment in the input box to view it full size; ←/→ switch between this message's images. Works on the draft page too.

### Fixed

- Typing `/` after a space when the input box already has text now opens the skill picker too; picking one replaces only that word.
- When a file link in the conversation has the wrong path (another clone, an old worktree, or a `/C:/…` path), the file is found in the task folder by the end of its path and opened; if more than one matches, it isn't guessed.
- While a task is running, Esc on a full-size image now only closes the image instead of also stopping the task.

### Changed

- Shiny pets no longer cycle through rainbow colors; the stats card still says "Shiny".

## [0.13.0] - 2026-11-27

### Added

- Upgraded prompt enhancement: hover or right-click the ✦ button to choose between "Polish", "Structured spec", "Debug", "Concise", and "Custom", and optionally include "Recent conversation" or "Changed git files"; supports streaming preview, single-step Ctrl+Z undo, attachment preservation, the `Alt+E` shortcut, and a Command Palette entry.

### Changed

- Prompt enhancement skips LSP and MCP startup for faster responses and strips thinking tags from the output.
- Polished UI motion and controls across the app: smooth sliding indicators on segmented controls, tabs, and preview tabs; directional popovers and tooltips; unified enter/exit motion and frosted surfaces for dialogs, toasts, and jump-to-latest; removed shaded dialog footer bands in favor of a subtle top hairline.
- Aligned background jobs (`/jobs`), overlays, pickers, jobs hover cards, conversation outline, approval gates, and setup cards with studio's radius, typography, and spacing rhythm.
- Redesigned the subagents side panel layout: independent scrolling for the list and detail panes, a two-tier detail header with top-right actions, an unshaded single-row metric strip with a dedicated context meter, a pinned-filter two-line activity stream, and a compact single-row steer box.
- Updated Session Info usage to a single-row metric strip and aligned `/trace` numbers right with recessed detail cards; merged `/btw` topic tabs into the header with a compact pill input; added indent guide lines and compaction dividers to `/tree`.
- Unified the selected-row highlight across the task sidebar, file tree, subagent list, and review tree to a neutral surface, and added dynamic scroll-edge fades across main scrollable panels.

## [0.12.1] - 2026-11-26

### Fixed

- The macOS and Linux packages for 0.12.0 were not built; this release provides them, with the same content as 0.12.0.

## [0.12.0] - 2026-11-26

### Added

- Plan review from omp 19: the plan body is shown as Markdown, selected text can get comments (editable and removable), and double-clicking the body edits the Markdown source in place; the menu next to Approve offers "Approve and execute" and more.
- The model switcher has a thinking-level slider: drag or click a step to switch; it is greyed out with the reason when the model doesn't support it.
- After omp rewinds, the status line shows an "Undo" button that goes back to the session before the rewind.
- A reply line that is just an `<iframe>` now shows the page inside the conversation: click once to use it, Esc or click outside to leave; scrolled out of view it becomes a card with title, address and an open button.
- PageUp / PageDown page through omp's report popups.

### Fixed

- Running subagents in the subagent list no longer show 0 seconds; the time matches the details on the right.
- Files under folders whose names start with `..` (such as `..cache`) open from the task folder instead of being refused as outside it.
- omp 19 question cards: the task shows as waiting for your answer, clicking a single-choice option only selects it (Enter moves to the next question), and the chosen option is checked.
- With omp 19: todos omp marks as blocked show as pending; prompt enhancement and the pet's voice can use models from account extensions again; in auto mode the default thinking level shows as auto.
- After a rewind moves to a new session file, the sidebar no longer shows an extra row for the old session.

### Changed

- Token counts everywhere use one format: 12.3K / 1.2M / 1.5B.
- Image previews are read straight from the file instead of being turned into text for the window, so large images open faster and use less memory.
- The files panel refreshes faster when many files changed, and long conversations update with less work.

## [0.11.1] - 2026-11-25

### Added

- Slash menu rows for commands studio handles itself end with ↗, setting them apart from omp's own commands.
- Settings → Integrations → MCP: servers that need OAuth show "Sign-in needed" after a connection test, with a sign-in button that authorizes in the browser; HTTP / SSE servers can also sign in again from the ⋯ menu.
- With the sidebar collapsed, resting the mouse on the window's left edge slides the sidebar out over the main area so you can switch tasks; it tucks away again when the mouse leaves.

### Fixed

- In a task, `/mcp`, `/ssh`, `/tools`, `/memory`, `/changelog`, `/plugins` and `/marketplace` with arguments now go to omp (for example `/mcp reauth <name>`) instead of being refused; without arguments they still open the settings page.
- Diagrams drawn in answers now use studio's theme colors and follow light/dark switches; before, they could show light text on a light background.
- Clicking the ⋯ button of a sidebar task or folder again now closes its menu instead of immediately reopening it; in a short window a menu that fits neither above nor below now scrolls on one side instead of covering the ⋯ button.
- The desktop pet now only catches the mouse in a small margin around its body; clicks on the transparent space next to it reach the window underneath.

### Changed

- Collapsing / expanding the sidebar and opening / closing the right panel slide more smoothly: the main area widens and narrows along with them, opening and closing share one fast-then-settle curve, and the motion now takes half a second.
- The goal bar stands out more: a target icon in front, a background and left stripe colored by status (theme accent while active, amber when paused, red when the budget runs out), and the time the goal has been running.
- The run timer, goal time and usage, todo count, context percentage and the new-task page's weekly usage now animate only the part that changed: digits roll one by one, other text crossfades.
- When a task's title changes (it gets a title, or you rename it), the new title wipes in from the left in the sidebar and the tab.
- Menus, dropdowns, the popovers above the input box and the command palette are now frosted glass: what's behind shows through blurred, with a thin highlight along the top edge.
- The main area and the right panel now have thinner hairline edges; when the right panel opens it joins the main area into one sheet with a single divider between them.
- Hovering a drag-to-resize divider now draws its line out from the middle; just passing over it no longer flashes.
- The new-task page has a faint glow in the theme color at the top.
- Large titles and headings in answers are set slightly tighter; hover tooltips have rounder corners and a softer two-layer shadow.

## [0.11.0] - 2026-11-25

### Added

- Files in the file tree show an `@` button on hover (or press `@` in the tree) that inserts `@path` at the cursor in the prompt (#27).
- The preview panel can hold several files at once: one tab per file, up to 5, closing the one you looked at longest ago when full (#27).
- Task tabs replace the title in the middle of the top bar: each opened task gets a tab; click to switch, drag to reorder, `Ctrl Tab` / `Ctrl Shift Tab` to cycle, `Ctrl W` or × to close, and hover the current tab to restart its session. Open tabs come back after a restart.
- Right-click a task tab to rename it, give the task a color (a stripe on the left of its tab and sidebar row), or close other tabs, tabs to the right, or all tabs.

### Changed

- The file tree moved to the lower half of the sidebar, expanded by default, with a draggable divider above it; click its header or press `Ctrl Shift E` to collapse or expand it. The top-bar files button is gone, and the right panel only shows previews (#27).
- A task with an open tab keeps running; closing its tab stops it (with a confirmation while it is busy). "Keep running", "Close session" and the "Close idle tasks after" / "Max running tasks" settings are gone, and "Restart session" is now on the current tab and in the sidebar task menu.
- The task menu ⋯ in the top-right corner is gone; it was the same as the sidebar task row's right-click menu.
- A status line under the prompt: folder and branch on the left (click for the Git menu), and context usage bar (purple, with the part past the auto-compaction point striped), output speed (live while running; when idle, omp's measured average for the model), cache hit rate and whole-session tokens (including before compaction) on the right. The top-bar branch button and the toolbar's folder and context ring moved here, and the context popover no longer repeats the output speed.
- When the right panel opens or closes, the conversation and the panel move sideways together like two pages: the conversation gives up exactly as much as the panel takes, with no leftover ghost or jump.
- The top-bar "Open review" button moved into the Git menu on the status line's branch, as its first item; `Ctrl Shift D` still works.

## [0.10.6] - 2026-11-23

### Fixed

- The desktop pet no longer disappears after you change the font size: its window no longer zooms along with the main window.
- Settings → Providers: signing in to Antigravity CLI no longer fails right after the browser opens. It now runs in the in-app sign-in window: accept the risk notice, sign in in the browser, then paste the authorization code back (#24).

## [0.10.5] - 2026-11-21

### Changed

- Scrolling up in the conversation now shows "Jump to latest" right away instead of only after new content arrives; it goes away when you scroll back to the bottom or click it.
- The folder below the input box shows only the parent and current folder (e.g. `code\omp-studio`); hover to see the full path.

### Fixed

- With omp 19, side questions (`/btw`) no longer fail after about 8 seconds with "omp did not open the side question"; asking, following up and cancelling work again, and omp's side-question notes no longer show in the conversation next to the panel.
- In a narrow settings window with large text, settings with many choices (such as `personality`) no longer squeeze their name into one letter per line: the choices move below the name.
- With omp 19, Settings → Available tools shows the device entries of `ast_edit`, `debug` and `lsp` as `xd://…` again, with their hover explanation, instead of looking like duplicates of the tools.

## [0.10.4] - 2026-11-20

### Fixed

- When the main agent gives a finished subagent a new task, its row in the subagent panel shows Running and the 👥 count above the input box includes it, instead of staying Done; while it runs the session can't be restarted and isn't closed when idle (#23).

## [0.10.3] - 2026-11-19

### Fixed

- A long line from the pet no longer pushes its speech bubble past the window's left edge; when the pet sits at the top of the screen, the bubble no longer covers the level-up badge and the hearts no longer float out of the window; clicking a bubble next to the pet's head dismisses it instead of petting the pet behind it.

### Changed

- The desktop pet's hats are redrawn at the pet's own pixel size, with outlines and shading, so they no longer look like blown-up stickers.
- The pet's stats card and re-hatch confirmation now sit right by its head, so they no longer float far above an egg or baby; the card shows the name and the rarity on separate lines.

## [0.10.2] - 2026-11-19

### Changed

- While a task runs, the desktop pet shows three dots lighting up in turn instead of a sweat drop; its speech bubble, hearts, level-up badge and head marks now sit right by its head, so they no longer float far above an egg or baby.

## [0.10.1] - 2026-11-19

### Added

- Two new desktop pet species: Ember Dragon and Mecha. Newly hatched (or re-hatched) pets can roll them.

### Changed

- The desktop pet levels up faster: every event gives about 2.35× the XP, so regular daily use reaches max level in about a year. Existing pets keep their level and grow faster from now on.
- The desktop pet now only talks when petted, on level-up and on evolving; it no longer comments on finished turns, errors or approval requests.
- The pet's lines no longer start with its own name.

## [0.10.0] - 2026-11-19

### Changed

- Desktop pet redrawn: 16 species (new: fox, sprout, moth, penguin, hamster, turtle, mushroom, capybara, drake), each with 7 stages (egg → baby → child → teen → adult → final → awakened), and at adulthood the pet takes a steady or mischief path based on its stats, with different forms. Pets that already hatched keep their species.
- The desktop pet feels more alive: its eyes follow the mouse, it smiles when petted, squints > < while dragged and falls asleep after a long quiet spell; every 5 levels adds a little more element sparkle, later a glow; evolving plays a flashing transformation. The pet no longer bobs up and down.

### Fixed

- Settings → Model roles: when search, image and speech models are slow to load, Tiny, Memory and Judge can be set to chat models right away instead of waiting for the list or an error.
- Settings → Model roles: on machines where omp doesn't exit after listing search, image and speech models, those models now show up right away instead of failing with "timed out" after a minute.
- The first image referenced in a message (#1) is now highlighted like the later ones (#2…).
- Long pet names or stats at 100 no longer overflow the pet's stats card.
- Near a screen edge, the pet's speech bubble and stats card no longer go off screen.

## [0.9.5] - 2026-11-18

### Fixed

- Custom providers: with newer omp, models omp doesn't recognize are again prefilled from the public model catalog (thinking, image input, context); models the catalog lists as non-thinking are explicitly set to unsupported instead of being treated as thinking models by omp.

## [0.9.4] - 2026-11-18

### Added

- A standalone `<img src="…">` line in an answer now shows as an image (like `![](…)`) instead of the raw tag.

### Changed

- In side questions, your questions and follow-ups now appear as bubbles on the right, like in the main conversation, so they stand apart from the answers on the left.

### Fixed

- Settings → Model roles: when search, image and speech models can't be loaded, Tiny, Memory and Judge can still be set to chat models, and the notice shows why loading failed.
- Long options in a question now wrap and show in full instead of being cut off with an ellipsis.

## [0.9.3] - 2026-11-16

### Added

- While a task is running with queued messages, pressing Enter again in an empty input interrupts the current turn and processes the queue right away, as in the terminal.
- Context menus for file-tree entries and conversation file links can copy full paths or reveal files and folders in the file manager.

### Fixed

- File links directly preview local files, including files outside the workspace, without asking you to select them again; links still automatically match added workspace folders.

## [0.9.2] - 2026-11-14

### Fixed

- Copying content with an image in the input box now copies the image too: pasting back into an input box brings the image along, and other apps get the image as well.
- After clicking a sidebar folder, the + on its header no longer stays visible once the pointer moves away.
- Model picker: long thinking level names such as Medium and XHigh no longer stick out of the selected segment.

### Changed

- Sidebar: a collapsed folder's item count now sits at the far right instead of leaving a gap; it turns into + when you hover. The "waiting for you" diamond and "new result" dot move next to the folder name's arrow, so they stay visible while the pointer is on the header.
- Destructive buttons such as Cancel job and Discard now have a light red background and red border, so they stand out from ordinary buttons.
- The X-High thinking level is now written XHigh, without the hyphen.
- Settings: settings that fit in one column (such as the pet's spending today and in total) no longer take a whole row; theme cards fill the row and line up with the controls below; untitled settings get spacing from the block above.

## [0.9.1] - 2026-11-14

### Changed

- Settings: toggles, dropdowns and segmented controls sit on the right again, so their right edges line up down each column like the shortcut keys; the "Default thinking level" dropdown lines up with each role's thinking level below it.

## [0.9.0] - 2026-11-14

### Fixed

- Notifications at the top no longer cover menus that reach the top of the window, such as the task menu and session toggles; while such a menu is open they move to the bottom.
- When the default model in your config names only the model (no provider), new tasks recognize it and the model picker checks it.
- The model picker no longer says "No models available" when every provider group is collapsed.
- Truncated session titles now end with "…".
- Windows: when viewing an image full size, its close button is no longer hidden behind the window's own close button.
- In narrow windows, short Chinese words in answer tables no longer wrap one character per line.
- Very long messages in `Ctrl+R` history search no longer stretch past the popup and get cut off on the right; they end with "…".

### Changed

- The omp studio logo no longer sits at the top of every conversation; your message comes first.
- Grouped tool-call headers now show which files were read or written and what ran, not just icons and counts.
- Tool cards, todos and background jobs no longer have a filled background and line up with the answer text; your message bubble is neutral gray; running cards no longer use purple, and shimmering status text now pulses instead.
- The background jobs dialog (`/jobs`) no longer fills the job list, progress and chart with color or purple; only the command and output have a background. Red buttons such as Cancel job and Discard no longer have a red border.
- The row under the input box (model, approval mode, folder, usage) uses one text size with more spacing, and the folder path is no longer monospace; the subagent / background job pill above the input box loses its trough; the card shown when hovering a job no longer has fills or dividers.
- Model picker: model names stand out, number columns are small muted text, and missing values ("–") are fainter; the sidebar and role marks no longer have a filled background.
- Settings: theme thumbnails are small cards instead of filling half the screen; toggles and dropdowns sit right after their labels instead of at the far right; sections and provider / plugin cards no longer have fills or borders and are separated by space; section titles and setting labels use body text size.
- Command palette: shortcuts are plain muted text instead of boxed keycaps (tooltips too); the current row no longer has a purple bar; rows are shorter, so more fit on screen.
- Slash menu command names stand out more; the ＋ and ⋯ buttons on sidebar folder headers stay hidden until you hover.
- Review view: text uses body size; hunks and comment cards no longer have borders and `@@` lines no longer have a fill; branch name, status letters and +/− counts are no longer monospace; with no comments, "Send to agent" shows as a faint disabled button.
- Context popover and usage dialog: numbers use small interface text instead of monospace; the four stats at the top of the usage dialog no longer have a fill or dividers; this week's usage on the new-task page no longer sits in a card.
- Tables in answers: short file names and code such as `calc.py` or `3-5=-2` no longer break across two lines in narrow columns; in narrow windows a tool-group header only shortens the long command description, so `4/4` and `README.md` are no longer cut off.
- The branch button in the top bar no longer has a border or monospace text, matching the buttons next to it; small tags such as `+err` and `↓ last 5` in command output and the todo progress ring are no longer purple.
- Items in the todo popup use body text size.

## [0.8.6] - 2026-11-13

### Fixed

- When a resumed session used one of several same-named models, the identified provider was occasionally not saved with the task, so reopening it could start with another provider's model of the same name.

## [0.8.5] - 2026-11-13

### Fixed

- macOS: with the desktop pet on, the app no longer disappears from the Dock, the menu bar and the Force Quit list, and the pet now also floats above other apps' full-screen windows.
- Windows: the desktop pet is no longer covered by other always-on-top windows.
- Text fields in question forms delete only one character per Backspace or Delete, arrow keys move one character at a time, and typed text or digits are no longer duplicated; pressing Enter on a link in a question only opens the link instead of also sending Enter to omp.

### Changed

- In Settings → Integrations & plugins, the "Scope" label in the page header is now an icon: a globe for user scope, a folder for a project; hover shows "Scope".
- In Settings → Integrations & plugins, Add, Test connection, Upgrade, Details, Browse, Update catalog, Install, and the diagnostics Run and Fix are now icon buttons, and a lone Delete, Remove, or Uninstall at the end of a row is a trash icon; hovering shows the original text.

## [0.8.4] - 2026-11-12

### Fixed

- Quitting while a session is being deleted now also ends the temporary omp process used for the deletion instead of leaving it running.
- Plan Review adapts to the window width with a narrower contents list; both panes scroll independently, table columns remain readable, and actions stay reachable in short windows.

### Changed

- omp 18.14.1 is now the minimum version: older omp can't delete sessions that aren't running, and Settings and the input box ask you to update.

## [0.8.3] - 2026-11-12

### Fixed

- After reopening a session that used subagents, "Close session" and "Restart session" are no longer stuck greyed out, and the session closes on its own when idle again.

## [0.8.2] - 2026-11-12

### Added

- "Close session" in the task menu (sidebar right-click, ⋯, top bar ⋯) and the command palette: ends the task's omp process but keeps the conversation; opening the task or sending a message picks the same session back up. Close it here before continuing the session in a terminal, so the terminal doesn't fork an identical copy of it.

### Fixed

- In a long conversation, the side question panel (`/btw`) and the terminal are no longer squeezed into a thin strip with their text cut off; in a very short window only the answer area shrinks, and the header and input row stay whole.
- Opening a session that an omp in a terminal has open no longer silently forks a new session; it says "This session is open in another omp. Quit it there, then send again."
- Typing `/prewalk` in the composer turns Prewalk on directly, like in the terminal; `/prewalk status` still opens the model picker.
- Session toggle slash commands (`/skillful on`, `/browser headless`, `/prewalk` and others) now show omp's reply instead of giving no feedback.

## [0.8.1] - 2026-11-11

### Added

- The pet now has achievements: finishing a phase of the todo list, completing a goal or opening a pull request makes it throw confetti, say something and earn a big chunk of experience.
- The pet keeps growing after its final form: from Lv40 it gains a decoration every 10 levels (a flower, a mushroom, a butterfly, grass, a star), a gold outline at Lv90 and a rainbow outline at the Lv99 cap, with a ★ before its name on the stats card. The stats card also shows how many days you've been together and your check-in streak.

### Fixed

- The pet's speech bubble and stats card no longer cast a large grey shadow that looked like leftover background over the desktop and other windows.

### Changed

- The pet's "Hatch a new pet" confirmation now looks like the rest of omp-studio's confirmations and opens right above the pet instead of as a system dialog.
- The pet now gains experience in real time from what your tasks actually write (output tokens): more writing means more experience, with diminishing returns; simply finishing a turn no longer gives experience.
- The pet no longer wobbles side to side: every animation moves only up and down, it slumps on errors, and the egg follows its mood too.

## [0.8.0] - 2026-11-11

### Added

- Desktop pet: a small pixel pet lives on your desktop. It stays wherever you drag it, always on top and out of the taskbar. Its face follows your tasks: it sweats while one runs, raises a hand when one waits for you, gets dizzy on errors and cheers when a turn finishes. Click to pet it, double-click to open omp-studio (jumping to the task that needs you), right-click for its stats card, talk toggle, hatching a new one, or hiding it.
- Each machine gets its own pet: species (7, including π), rarity, hat and stats are drawn from a local seed, and a small model (omp's tiny role, or smol when tiny isn't set) names it and writes its personality the first time it appears. You can rename it from the stats card.
- The pet grows: finished turns, answered approvals, tasks fixed after an error and a daily check-in give experience. It hatches at Lv 5, grows up at Lv 15 and reaches its final form at Lv 30, looking different at each stage, and its stats slowly rise with how you work.
- The pet talks: a speech bubble when a task finishes, fails or waits for you, when you pet it, and when it levels up. Each line is one small-model call on your own account that only gets the task status and title, never the conversation. Turn it off in Settings -> General -> Desktop pet or from the right-click menu; the same place shows how many calls, tokens and dollars it has spent today and in total. The `/pet` command can also pet it, open the stats card, toggle talking or showing, and rename it.

## [0.7.9] - 2026-11-11

### Fixed

- The Files, Subagents and Browser panels on the right now slide back out when you close them instead of vanishing at once. Hover tips, the jobs card above the input box, sidebar status dots and the green dots on the tabs fade out too, matching how they appear.

## [0.7.8] - 2026-11-11

### Changed

- Connected cards in Settings -> Providers now use icon buttons like the custom provider cards: a key to set or replace the key, a door arrow to sign out or clear the key, a person with a plus to add an account, each explained on hover; the buttons sit on the right and names are no longer cut short by them.
- Cards no longer show the internal ids omp gives accounts (a UUID, `OAuth credential #9`, `API key #6` and the like), only the status badge; emails and user names still show.

## [0.7.7] - 2026-11-11

### Added

- The Projects and Chats tabs in the sidebar also get the small green dot: a tab lights up when it holds a task that finished in the background and you haven't opened yet.

### Fixed

- With the frosted-glass effect on, the sidebar's Tasks header (with the Projects / Chats / Archive tabs) scrolled away with the list; it now stays put while you scroll.

### Changed

- Past sessions and the Archive tab show up sooner after launch: the session index is kept on disk, so unchanged sessions aren't read again after a restart (from about 2 seconds to a few milliseconds with a few hundred sessions).
- Opening Settings is faster: omp settings aren't read again when they haven't changed.
- The model picker shows the model list it last read right away and swaps in the fresh list when it arrives, instead of placeholder rows first.

## [0.7.6] - 2026-11-10

### Added

- Files in the file panel, the preview title and composer attachments now show a colored icon for their type (ts, py, pdf, images and so on are easy to tell apart), and common folders such as src, docs and test have their own icons.
- In the sidebar, a task that finished in the background and you haven't opened yet gets a small green dot and a brighter title; a collapsed folder shows the dot on its header too. Opening the task clears it.

### Fixed

- "Copy session ID" and "Copy session file path" in the task menu now show a "Copied" toast.

### Changed

- Custom provider cards in Settings now show three lines: name, endpoint, and model tags (extras fold into +N, hover to see all); the icon shows which company the models come from (OpenAI, Claude, Gemini, Grok, ...); edit and delete are a pencil and a trash icon, and delete asks first.
- Copy buttons now turn into a check mark after copying and then back (side question, todo board, copy command on tool cards, restored copy-answer, login dialog link) instead of showing a "Copied" toast; tool and bash cards turn their spinner into ✓ / × when they finish, and the approval chip and the API key show/hide button (now an eye icon) morph their icon too.
- The three omp notification settings (asks waiting for you, task finished, task failed) are now switches instead of On / Off segments, matching the other switches in that group.
- The add / edit custom provider dialog now fits its content, so there's no big empty area before any models are added; its top stays put and it only grows downward.
- Confirmation dialogs (delete, discard, ...) no longer have a × in the corner; close them with Cancel or Esc.
- All controls have a cleaner look (modeled on shadcn/ui): buttons, inputs and dropdowns have slightly rounder corners, secondary buttons and inputs sit on a white surface with a light shadow; checked switches and checkboxes use the black/white primary color instead of purple; focused inputs get a light gray border and ring, and the keyboard focus ring is thicker; menus and popovers have a thin border; tooltips are dark with light text; badges are solid small tags that stay readable in every theme. Hand-made buttons and tags in the conversation, sidebar and Settings now follow the same style.

## [0.7.5] - 2026-11-10

### Fixed

- Local images referenced in an answer no longer show up as a single word: images inside the task folder are shown inline and open in the side panel when clicked; images elsewhere appear as a link with an image icon, with the path on hover.

## [0.7.4] - 2026-11-10

### Fixed

- A table in an answer with a long file name or path no longer squeezes the other columns to one word per line and cuts them off on the right: file names now wrap at _, / and `.`.

### Changed

- You now decide the order of sidebar folders: drag a folder to move it (or press Alt+↑ / Alt+↓ on its header), and a finished task no longer moves its folder to the top; new folders appear at the top.
- The sidebar list is split into "Projects | Chats | Archive": Projects holds your folders, Chats holds tasks that don't belong to a project (where new tasks start), and Archive holds archived sessions; the old "Time" view is gone. Selecting a task in the other view switches the sidebar to it.

## [0.7.3] - 2026-11-10

### Fixed

- Tasks set to "Keep running" now show a bolt icon after their title in the sidebar.

## [0.7.2] - 2026-11-10

### Added

- HTML, SVG, Mermaid and Markdown code blocks in answers can be previewed in the right file panel ("Preview in side panel" in the block header).
- HTML previews now run inline scripts when "Run scripts" is on; pages load in an isolated sandbox with no network access and no access to the app.

### Changed

- The tool-call group head now shows each tool's icon with its call count and the group's total time; hover lists every call.

### Fixed

- Your message bubbles no longer have a doubled inner padding; each side is back to the designed width.
- Pressing Ctrl+Shift+↑ at the bottom of a conversation to go back one message no longer occasionally skips one.
- In conversations whose context was compacted, the hover tip on each answer's usage line now shows the cache hit rate and finish time too (they used to disappear after any compaction).
- After you've dragged the input box's height, it grows with its content again (the dragged height is the minimum, up to 60% of the main area); it used to stay at a fixed height forever after one drag.
- Diagrams in ask forms (and other SVG images omp sends) no longer render as solid black blocks; their colours follow the current theme.
- In the subagent panel, two running subagents no longer keep swapping places in the list, and the details below no longer flicker between them.

## [0.7.1] - 2026-11-10

### Added

- The hover tip on each answer's usage line and the per-model session usage in the composer's bottom-right now show the cache hit rate.
- Conversations can now be deleted for real: "Delete conversation…" in the task menu (sidebar right-click, ⋯, or the top bar ⋯) and in archived conversations' menus deletes the session file through omp after a confirmation; it refuses while another omp has the conversation open.

### Changed

- Usage and quota dialog: when there are many accounts or the window is short, only the subscription-quota section scrolls; the summary strip at the top and the heatmap at the bottom stay fixed.
- With "Discover models automatically" on, a custom provider's model table is the full list the service offers, with no grey read-only rows: every model's reasoning, image input, context window and max output can be set, and models the service drops disappear after a model refresh. "Fetch models" and the "not listed" controls are hidden while it's on.

### Fixed

- Typing English with an input method in English mode no longer doubles every letter in the ask dialog's custom answer box (and other omp input boxes and picker search boxes).
- Tasks whose conversation was deleted in omp no longer stay in the sidebar: they're removed at startup and when the window regains focus (deleting one side of a fork no longer leaves two same-named conversations that both open).
- Hover tips no longer sometimes turn into the native Windows style: scrolling, pressing a key, or clicking while a tip is showing no longer makes a native tip pop up when the pointer moves, and the tick marks on ring charts in the conversation use the app's own tips too.

## [0.7.0] - 2026-11-10

### Added

- Conversations can be pinned: choose "Pin to top" in the task menu (sidebar right-click, ⋯, or the top bar ⋯) and the conversation moves to the top of its folder, the folder moves up (after the default folder), and the row shows a pin. Pins are shared with terminal omp's resume list. "Keep running" now uses a bolt icon.

### Changed

- The file preview tree's arrows now rotate when a folder opens instead of swapping icons.

### Fixed

- Built-in client accounts no longer vanish when an agent inside a task runs `omp usage`, `omp models`, `omp commit` and similar commands; a studio launched from a task's terminal now shows their quotas in the usage dialog.
- The usage dialog now shows a full quota card for accounts whose windows are all at 0%, instead of folding them into a final "Untouched" line that listed only provider names.

## [0.6.0] - 2026-11-09

### Added

- The command area of bash cards follows omp's readable view: indentation, colours, a × before failed commands, the rest dimmed while running, and folded long chunks that open on click; the right end of the first line switches between Pseudo and Raw (the original command).
- Buttons in omp's dialogs, questions and approvals render as real buttons, and segmented tabs (such as in `/git`) as a segmented control.

### Changed

- In a task, the input box and the elapsed-time / todo line above it sit directly on the background with no band behind them; the conversation fades out above that line instead of being cut off.
- Settings pages fit as many columns as the window allows; each setting takes one or more columns by its content and rows fill up in order with no gaps, and small groups that take a single row (such as "Idle tasks" and "Terminal") sit side by side. Text fields always stay on the same line as their name.
- The send ↔ stop, copy → check, prompt-enhance ✦ ↔ ×, browser reload ↔ stop and sidebar-toggle icons now morph smoothly instead of swapping instantly; with reduced motion they switch at once.

### Fixed

- The "Retry turn" item in the answer menu shows its icon again (omp 18.18.6).
- Session usage now includes the usage omp records separately (background jobs, task completion, title generation, cache warm-ups) and no longer counts spend from before a `/clear`; on real sessions it matches omp's own numbers exactly.
- Works with omp 18.18.5: code blocks with non-contiguous lines (grep, ranged reads, LSP results) show the real line numbers with a `…` row where lines are skipped, and match marks land on the right lines (they used to count 1, 2, 3…).
- Works with the omp 18.15+ background jobs list: jobs started by the model no longer drop out, failed or cancelled jobs are no longer recorded as completed, and eval jobs are no longer labelled bash.
- Rows in the subagent panel no longer flicker: between two tool calls the second line keeps showing the last tool instead of jumping back to the task description, and the elapsed time no longer shifts sideways when "Running" turns into the progress ring.
- Hovering the copy and fork icons under an answer no longer also pops up a Windows-style tooltip (the usage text of the row around them); every hover tip now looks the same.
- In short windows or at large font sizes, tooltips, dropdowns, right-click menus, the slash / @ file / history search menus, the background-jobs card and the model picker no longer extend past the window and scroll when needed, and the input box stays visible with both the side question panel and the terminal open.

## [0.5.2] - 2026-11-09

### Added

- The task menu (the ⋯ in the top bar and on sidebar task rows, or right-click) now has "Session tree", to open the session tree and go back to an earlier message or fork from it.

### Changed

- "Edit" on a user message now only puts the message in the input box for you to change and send; it no longer goes back to before that message, so the message and the replies after it stay in the conversation.

## [0.5.1] - 2026-11-09

### Fixed

- A question with many options no longer gets its lower options and buttons cut off: the question area scrolls when it is taller than the conversation area, and moving to an option out of view with the arrow keys scrolls to it.

## [0.5.0] - 2026-11-09

### Added

- Subagent panel: the details show the subagent's thinking level after its model name (such as `· High`).
- Thinking level can be set to "Auto" (omp picks per turn for the model) for new sessions, in a conversation, and for the default and per-role levels in Settings -> Models; Alt T cycles to it too.
- Hovering a user message shows a fork button: it starts a new task from before that message. Forked sessions are indented under the original in the sidebar, the original's row has an arrow to collapse its forks, and their title no longer gets " (fork)".
- The usage line under an answer has two more buttons, "Copy plain text" and "Fork from here": the forked task keeps the conversation up to that answer. Right-clicking an answer's copy button also offers "Copy Markdown" or "Copy plain text".
- Consecutive tool calls are grouped: once done they collapse into one row (tool icons, "N tool calls", ✓); open it to see each card, Ctrl+O expands all; it can be turned off in Settings -> General.
- The tooltip of the usage line under an answer now shows when the answer finished.
- Sessions in the sidebar (past sessions not attached to a task) can be archived too; the session list has an "Archived" view where opening one restores it.
- Custom providers: after fetching models, tick the ones to add in the list that pops up (search, then select all); each row in the model table has an × to remove it; models the server no longer lists are marked "Not listed" and can be removed in one click (models you add by hand in that dialog aren't marked).
- Session info usage now shows the cache hit rate (cache reads as a share of all prompt tokens); it is hidden when there is no cache data.
- Code blocks in answers have a "Quote in message" button that adds the code, fenced with its language, to the end of your message draft.
- Hovering a user message shows an "Edit" button: it goes back to before that message and puts its text in the composer so you can change it and resend.
- An "Enhance prompt" button left of Send rewrites your draft more clearly with omp's small model and replaces the draft; Ctrl+Z brings the original back. Only the draft is sent and nothing is added to the conversation; Esc cancels it without stopping the task. Without a small or default model configured, the task's own model is used.
- The conversation column can be resized: drag its right edge (or ← / → on the keyboard); the width is kept as a share of the window across restarts, and double-click resets it.
- Hovering the conversation line on the right opens an outline with one row per user message; click a row to jump to that turn. Ctrl+Shift+↑ / ↓ jumps to the previous / next turn (in a text field that has text, these keys still select text).
- Settings -> General -> Terminal picks the shell for the built-in terminal: one found on this machine (PowerShell, cmd, Git Bash, WSL and so on) or an executable you choose; the default is automatic.
- Large pastes also get a card at the top of the composer (line count and first line); open it to preview the text or "Expand into text" to put it back in the draft.
- User messages longer than 12 lines are collapsed in the conversation; click "N more lines" to see all of it.
- omp's questions show a number before each option; press the digit to pick that option (omp itself ignores digit keys).

### Fixed

- Task titles saved before 0.4.55 that were terminal titles (`Administrator: C:\Windows\system32\cmd.exe`, `Windows PowerShell` and the like) are replaced with omp's session title at startup.
- After Ctrl+T / Ctrl+O, omp's status line in the conversation ("Thinking blocks: …", "Tool output expansion: …") updates instead of keeping the first result.
- In resumed sessions every answer has its copy button again (before, only turns that had just run did).
- Picking a thinking level that omp doesn't offer for the model now corrects the level list to what omp actually offers, instead of keeping levels that can't be picked.

### Changed

- Subagent panel: the elapsed time moved from the stats in the details to each row of the list, left of the progress percentage.
- "Remove from list" in the folder menu no longer asks you to archive tasks first: it just hides the folder from the sidebar, tasks are not archived and running ones keep running; opening the folder again brings it back.
- With "Show tool calls as titles only" on, collapsed tool cards show the command's first line or the call's description in the title row, not just "Bash".
- A finished tool card keeps its ✓ in the title row instead of fading it out.
- The tooltip of "Restart session" in the top bar says it reloads the conversation from the session file (use it after editing the session in another omp).
- Custom providers: fetched models no longer all land in the table to be removed by unticking; with "Discover models automatically" on, discovered models show greyed out and read-only in the table, and the tooltip says they can't be removed one by one.
- Archived tasks no longer come back to the session list; open them from the list's "Archived" view to restore.
- The sidebar no longer shows a green check on finished tasks and sessions; only running, waiting, error and interrupted states get an icon.

## [0.4.58] - 2026-11-06

### Added

- Usage and quota: when a provider has several signed-in accounts, the one the current task is using is marked "In use".

### Changed

- Usage and quota: "Syncing…" during a refresh now sits in the title row, left of the update time, aligned with it and the refresh button.
- Output speed (tok/s) moved out of the input box toolbar into "Session usage" in the context ring popover, where the last reply's speed shows even when nothing is generating.

## [0.4.57] - 2026-11-06

### Fixed

- The "Fallback" badge after the model name now goes away once omp switches back to the original model after the cooldown (it used to stay even while Opus was answering).

## [0.4.56] - 2026-11-06

### Added

- Settings → Providers: a signed-in provider's card (such as Anthropic) now has "Add account" in its ⋯ menu; sign in with another account in the browser to add it, and omp switches to another account when one runs out of quota.
- When omp hits an error and switches to a fallback model, a "Fallback" badge appears after the model name in the input box (hover to see which model), and in the subagent details too; the switch notice in the conversation is drawn as a visible warning bar.
- Settings → Model roles: a new "Fallback chains" row shows chains set by model or provider (such as `anthropic/*`); before, only chains keyed by a role were shown.

### Fixed

- With a theme illustration as the background, moving the mouse over the sidebar task list no longer lags a frame on every move: the illustration is no longer redrawn with every repaint of the sidebar or the input box.

### Changed

- omp status lines in the conversation show at most two lines: with many MCP tools, the startup notice listing every mounted tool no longer fills the screen; click "more lines" to see all of it.
- Settings → About → Changelog follows the UI language: the English UI shows English notes (releases before 0.4.55 are in Chinese only); release notes on GitHub list English first, then Chinese.

## [0.4.55] - 2026-11-05

### Added

- Settings → General has a new "Show tool calls as titles only" switch: collapsed tool cards show just their title line, with no output preview; click one or press Ctrl+O to see everything (#8).

### Fixed

- In Settings → About, the result of checking for omp updates ("You're up to date") now sits to the left of the "Check for updates" button, like omp-studio's own, instead of on a separate line below.
- Task titles no longer turn into terminal titles such as `C:\WINDOWS\system32\cmd.exe` or `Windows PowerShell`; omp-studio now uses the session title omp records (#8).
- Opening a session you deleted in omp now explains that the session file was deleted, and sending a message starts a new session in the same task; before, the task only showed a red dot and nothing worked (#8).
- Sessions of archived tasks show up again in the sidebar's session history, and opening one restores the original task; before, archived sessions could not be found again (#8).
- The sidebar's session history refreshes when the window comes back to the foreground, so sessions created or deleted in a terminal appear without restarting (#8).
- A task you just archived (while it can still be undone) no longer blocks "Remove from list" on its folder (#8).
- Tool cards you opened can be collapsed again with Ctrl+O.
- Settings → Integrations → MCP: a successful connection test shows just "Connected, N tools", with the tool names in the tooltip; before, every tool name was listed on the card, making it very tall when a server had many tools.
