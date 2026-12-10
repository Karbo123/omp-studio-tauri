# 桌面宠物

桌面上的一只像素宠物。它跟着任务状态换表情，会随使用成长、进化，偶尔说一句话。做法参照 Claude Code 的 `/buddy`：骨按种子确定性生成，魂交给 LLM 写一次。

仓库所有者定的事（2026-11-11）：

- 放在桌面上，可以拖到任何位置，不固定在 studio 窗口里。
- 宠物在原地动，不会自己在屏幕上走。
- 说话不发任务和对话内容（2026-11-19 起只在被摸、升级、进化时说，任务事件不说）。
- 显示和说话两个开关都默认开。
- 进化的每个阶段都画一套新的像素图（2026-11-19 起：48×48，7 个阶段，成年分两条路线，18 个物种）。
- 不按历史用量补算经验，所有宠物都从蛋开始。
- 保留"重新孵化"，执行前要二次确认。
- 提供 `/pet` 命令。
- 不做"喊名字由宠物回答"。

界面见 spec §4.32。这份文档写 Rust + Tauri 版**现在是什么**；Electron 版的实现细节留在 `omp-studio-reference` 的同一份文档里。

## 代码

| 位置 | 作用 |
|---|---|
| `src/shared/pet/model.ts` | 物种表和属性（元素）、阶段、路线、表情，`PetView`、`PetReaction` 等类型（两边共用，不改） |
| `src/shared/pet/bones.ts` | `rollBones(seed)`：FNV-1a 加 Mulberry32，按固定顺序抽出稀有度、物种、（空抽一次）、帽子、闪光、属性（渲染进程 / Electron 主进程用；Rust 版在 `pet.rs` 里有一份等价实现） |
| `src/shared/pet/growth.ts` | 经验规则、每日上限、连续签到、等级、阶段、属性成长（Electron 主进程用；Rust 版在 `pet.rs` 里移植了同一套规则） |
| `src/shared/pet/mood.ts` | `summarizeMood` 和 `PetTaskTracker`（Electron 主进程用；Rust 版只移植了表情汇总，事件跟踪还没接） |
| `src/shared/pet/pet-ipc.ts` | 宠物窗口的 `PetApi` 和通道名 |
| `src/renderer/src/pet/` | 宠物页面：18 个物种 × 10 张 48×48 PNG、`sprite-meta.ts`、表情、气泡、属性卡、确认框、`pet.css` |
| `src/renderer/pet.html` | 第二个 HTML 入口（Vite `rollupOptions.input.pet`） |
| `src/bridge/pet.ts` | 宠物窗口的 `window.pet`：把 `PetApi` 换成 `pet_invoke` 命令和 `pet:event:*` 事件 |
| `src-tauri/src/pet.rs` | 窗口的创建 / 摆放 / 拖动 / 鼠标穿透、`pet.json`、骨和成长、表情、右键菜单、`pet_invoke` |
| `src-tauri/src/state.rs` | `AppState.pet`：`PetService`（`userData/pet.json`） |
| `src/renderer/src/features/pet/pet-slash.ts` | `/pet`（走主窗口的 `studio` 命令，见「入口」） |

## 窗口

- 运行时创建 `WebviewWindow`，label `pet`：透明、无边框、置顶、不进任务栏、不可聚焦、不可调大小、无阴影。页面是 `WebviewUrl::App("pet.html")`：开发时 `http://localhost:1420/pet.html`，打包后 `http://tauri.localhost/pet.html`。
- 大小固定 260×470 DIP（`pet.rs` 的 `WINDOW_W` / `WINDOW_H` 和 `pet.css` 的 `--pet-w` / `--pet-h` 要一致）。宠物 180×186，平时画在窗口底部正中，上方留给气泡和属性卡。
- 位置存 `pet.json` 的 `position`，是"宠物在底部正中时窗口的左上角"，按 DIP 存（和 Electron 版同一个文件）。没摆过时放在主屏工作区底部正中；`arrange` 保证窗口整个留在工作区里：宠物上方放得下浮层时宠物在窗口底边，贴近屏幕上边时窗口改成宠物在顶边、浮层在下面（`PetLayout.below`）；贴近左右边时窗口夹在屏幕里，宠物偏到窗口一侧。宠物在窗口里的位置（`PetLayout`）由主进程算好，页面用 `getLayout` / `layout` 事件拿。
- 拖动：按下调 `dragStart`，Rust 每 10ms 按 `cursor_position()` 用 `set_position` 挪窗口；松开调 `dragEnd`，夹回屏幕、写 `pet.json`。按下后移动不到 4px 算单击（页面判定），单击延迟 260ms 生效，以便和双击区分开。
- 鼠标穿透：窗口默认 `set_ignore_cursor_events(true)`。Tauri 没有 Electron 的 `{ forward: true }`，穿透时页面收不到 mousemove，所以由 Rust 每 100ms 轮询光标：指针进了宠物框（矩形）就关掉穿透，页面再按 `[data-pet-hit]` 的精确命中区决定浮层上的穿透；指针离开窗口时恢复穿透。代价是宠物框里的透明像素也会被矩形接住（Electron 版是逐像素）。
- 眼睛跟光标：同一个轮询线程每 100ms 读一次光标，方向（-1 / 0 / 1）变了才推 `gaze` 事件。
- 改名、重新孵化确认框打开时页面调 `setEditing(true)`，窗口临时 `set_focusable(true)` 并 `set_focus()`；关掉后还回去。
- 关窗口（Alt+F4 等）只隐藏，不销毁；`petEnabled` 关掉时也隐藏，再打开时 `show()`。宠物窗口不写 `window-state.json`（那是主窗口的位置记忆），`lib.rs` 的窗口事件按 label 跳过它。
- 主窗口第一次淡入后才启动宠物（Electron 版的 `afterFirstReveal`）在 Rust 版没有对应钩子：`pet.rs` 在 setup 末尾启动，可能和主窗口首帧抢一点资源。
- 窗口是运行时创建的，`tauri.conf.json` 不需要 pet 条目；`capabilities/default.json` 的 `windows` 已经包含 `pet`，权限用 `core:default`（事件监听）。
- 没做的：Windows 上用 `SetWinEventHook` 把宠物提回置顶窗口最上层（需要 Win32 消息钩子，当前 `windows` crate 的 feature 没开）；macOS 的 NSPanel / 全 Space 可见；拔显示器 / 改分辨率后的重新夹回屏幕（没有监听 `display-removed` / `display-metrics-changed`）。

## 安全

- 宠物页面只加载 `pet.html`；Tauri 的窗口各自一个 WebView，页面缩放按 webview 记，不需要 Electron 版"不同源"的处理。
- 页面上没有 `window.studio`：`pet.html` 只 import `src/bridge/pet.ts`，主窗口的 `src/bridge/studio.ts` 不在这里加载。
- 宠物窗口只能调 `pet_invoke` 一个命令；命令第一件事是校验调用窗口的 label 是 `pet`，别的窗口调返回"发送方不是宠物窗口"。改名参数在主进程校验（1–24 个字）。
- 导航和新开窗口由 Tauri 的默认行为管；CSP 仍是 `tauri.conf.json` 的 `csp: null`（和主窗口一致）。

## 状态

- 表情（`mood`）：扫 `TaskPool::list_tasks()` 的 `status`：有 `needs_you` → `waiting`；否则有 `error` → `error`；否则有 `running` / `starting` → `running`；否则 `idle`。`done`（跑完一轮 4 秒）和 `sleeping`（10 分钟没动静）还没接。
- 成长：Rust 版移植了 `growth.ts` 的规则、每日上限、连续签到、等级（`20 × (level − 1)²`）、阶段（Lv1 蛋、5 幼年、12 少年、25 青年、45 成年、70 完全体、85 觉醒）、成年路线（混乱 / 毒舌严格高于调试 / 耐心 / 智慧走捣蛋，否则稳健）。
- 现在只有"摸一下"会产生成长事件（经验 2、每天 10 次、每 5 次毒舌 +1），外加每天第一次事件签到（`70 + 12 × 连续天数`，封顶 11 天）。任务事件（turn / gate / recovered / error / output / todoPhase / goal / pr）还没接任务状态流，规则留在 `src/shared/pet/growth.ts`。
- 属性 = 出生值 + 成长值，上限 100；出生值按种子现算，不存盘。
- 成年时按属性定路线并存进 `pet.json`；读到已经过了成年、还没定路线的老文件时启动补定。
- 升级 / 进化时推 `levelUp` / `evolve` 动作，页面冒提示；摸一下推 `hearts`。

## 存储

- `userData/pet.json`：`seed`、`species`、`branch`、`soul`（名字、性格、孵化时间）、`growth`（`xp`、`totals`、`day`、`today`、`streak`、`statGrowth`、`achieved`）、`position`、`spend`。字段名和 Electron 版一致，两边可以接续使用；骨不存，每次从种子现算。
- 读取逐字段容错：没有文件或种子不是小写 UUID = 新孵化一只（位置和花费保留）；没有 `species` 的老文件按最早的 7 种重抽（抽回原来那只）；成长字段坏了按 0；名字 / 性格超长或类型不对就当没有魂。
- 只有主进程写，每次改动整份原子写（`settings::write_json_atomic`）。第一次启动（或种子坏了）时立刻写下新种子。
- 重新孵化：右键"重新孵化…" → 页面弹 studio 样式确认框（`confirmRehatch` 动作）→ 确认后 `rehatch`：换新种子、按完整物种表抽物种，清空路线、魂和成长，位置和花费保留。

## 说话 / 孵化

- **没移植**：Electron 版用一次性的 `omp -p`（`@tiny` / `@smol` 角色）起名和说话，`pet-voice.ts` / `one-shot-omp.ts` 在 Rust 版还没有对应实现。现在 `soul` 是 `null`，属性卡名字位置显示"孵化中…"；用户可以在属性卡里改名（`rename`），这时魂只有名字、性格留空。气泡不会出现（没有 `say` 动作），说话开关仍然保存和推送。
- 花费（`spend`）只解析和保留，不会被写（没有调模型的调用）；设置页的 `getPetSpend` 见「入口」。

## 入口

- 设置 → 通用 → 桌面宠物：显示（`setPetEnabled`）、说话（`setPetTalk`）两个开关已经能用（`commands/app.rs` 写设置并发 `settings` 事件；`pet.rs` 监听事件开关窗口）。花费两行还没接。
- 右键菜单（Rust 原生菜单）：摸摸、属性卡、说话（勾选项）、重新孵化…、打开 omp-studio、隐藏宠物。
- 双击宠物：打开 studio；有任务在等你时推 `focusTask`。
- `/pet`、设置页的 `petAction` / `renamePet` / `getPetSpend`：逻辑在 `pet.rs` 的 `dispatch()` 里，但 `commands/mod.rs` 还没接线，现在会返回 `unknown command`（`getPetSpend` 仍是原来的 `null`）。接线只需要在 `commands::dispatch` 的 match 前加一行：
  `if let Some(result) = crate::pet::dispatch(app, state, name, args) { return result; }`

## 验证

- `src-tauri/src/pet.rs` 的单测：骨的确定性、帽子不越级、存下的物种优先、等级 / 阶段 / 路线、签到和每日上限、连签断签、`pet.json` 容错（坏种子保留位置和花费、老文件补物种、成长字段容错）、读写往返、`arrange` / `clamp`。
- 没在真机上看过的：透明窗口的实际穿透手感（矩形判定 vs 逐像素）、拖动、置顶顺序、眼睛跟随；这些要开 `npm run tauri:dev` 手动看。
- 没测的：和 Electron 版交替使用同一份 `pet.json`（字段对齐但没做双端来回跑）。
