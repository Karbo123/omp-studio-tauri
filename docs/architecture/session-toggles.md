# 会话开关菜单与模型预设（S4）

输入框工具行的"会话开关"菜单，加模型选择器里的"预设"一节。界面规格见 spec §4.14（"会话开关菜单与模型预设"）。实测 omp 18.12.5（2026-10-21，临时 `PI_CODING_AGENT_DIR`，`deepseek/deepseek-v4-flash`）；omp 19.6.1 的状态回话、顾问缺模型提示和模型预设行为用 `fixtures/tsp/status-replies-19.jsonl` 与真实 omp 核对（2026-12-26）。

## 命令面

| 命令 | 实测（TSP 状态 toast 原文） | studio 发的命令 |
|---|---|---|
| `/skillful` | 不带参数 = **切换**："Skill listing disabled for this session."；`/skillful status` → "Skill listing: on." | `/skillful on\|off` |
| `/extended-context` | 切换："Extended context enabled."；`status` → "Extended context is off." | `/extended-context on\|off`（omp settings.md、models.md） |
| `/computer` | 切换："Computer use enabled for this session. Computer use: enabled · prelude: active · …"；`status` → "Computer use: disabled · …" | `/computer on\|off`（computer-use.md） |
| `/advisor` | 切换："Advisor enabled."；`/advisor status` 在 TSP 里开弹窗，所以只用开关命令自己的 toast | `/advisor on\|off`（advisor-watchdog.md） |
| `/browser` | "Browser mode: visible"；`/browser status` → usage 文字（不是状态查询） | `/browser visible\|headless` |
| `/prewalk` | "prewalk: Prewalk: target … already matches …; nothing to switch."；`/prewalk status` → usage 文字 | 模型选择器的 Prewalk 一行：`/prewalk`（arm）、`/prewalk restart`、`/prewalk off`；斜杠 `/prewalk` 不带参数直接 arm，`/prewalk status` 打开模型选择器 |
| `/fast` `/slow` | 不支持的模型：`/fast` → "…no service-tier control…"、`/slow` → "The current model has no slow mode: …" | 只在模型选择器里（`SpeedToggle`，`setTaskFastMode` / `setTaskSlowMode`），不在会话开关菜单 |
| `/modelpreset` | 无预设时 "No model presets saved. …"；19.6.1 改配置成功时不发回话（失败是 warning 行），18.x 成功是 `Switched to preset …` / `Saved model preset "…"` / `Deleted model preset …` toast | `/modelpreset switch\|clear\|save\|delete …`（`list` 在渲染进程打开模型选择器） |

**没有实测、按 omp 文档 / 对称措辞推断的**：各开关"关"那一半的措辞、`/browser headless` 的 toast、`/prewalk restart|off` 的 toast、`/modelpreset save|switch|delete` 的结果文字。所以 `parseToggleToast` 的动词表同时接受 `enabled|disabled|on|off`，措辞小改也能认；认不出返回 null，界面把 omp 原文弹成 toast，不吞。`fixtures/tsp/status-toggles.jsonl` 里只有 `Browser mode: headless` 是推断的，其余 toast 原文来自 `tsp-slash-overlays` / `tsp-status-subcommands` 实录；`send` 的文字改成了显式 `on/off`（录制里是不带参数的切换），帧结构照录制。

**omp 19.6.1 的回话与预设**：
- `showStatus` 默认把状态句画成 main 里一行 `row role=omp.notice.info`（每次新 id），拒绝/出错仍是 warning/error 行；部分成功命令（`/todo start`、`/goal pause`、`/fast on`、`/modelpreset switch|clear|save|delete`）什么都不回。主进程统一用 `src-tauri/src/tsp/command_reply.rs` 读 toast 和 notice 行（对应 `shared/tsp/command-reply.ts`），`run_slash`/`run_quiet_command` 再按回话原文或状态节点判成功：`/todo` 看 HUD 待办阶段变化，`/goal pause|resume` 看输入框目标事实行，`/fast` 看闪电图标；`/jobs kill` 的 info 回话原文返回给界面（不当成功吞掉）。
- 顾问没给 `advisor` 角色配模型时，omp 19.6.1 回 `Advisor setting enabled, but no model is assigned …`：那也算**开**（状态照常同步），原文另外弹提示（`toggleReplyHasCaveat`）；顾问行开关左边有选模型入口，直接打开模型选择器的 advisor 角色范围。
- `modelPreset` 是 omp 19.6.1 的生效预设指针：`omp config list --json` 给的是原始 `modelRoles` + `modelPresets` + `modelPreset`，不套预设；主进程读新任务默认值 / 角色表时套预设（`features/omp_config/model_roles.rs` 的 `effective_model_config`：预设 `modelRoles` 覆盖全局、值为 null 去掉角色、预设 `defaultThinkingLevel` 覆盖全局；指向不存在的预设忽略）。写角色仍只写原始 `modelRoles`，不把预设烤进去。
- `/modelpreset switch <name>` 写配置 `modelPreset`（新会话的默认预设）并切当前会话；`/modelpreset clear` 去掉 `modelPreset`，新会话回到 `modelRoles`；`/modelpreset save` 只写全局配置里那一项。预设应用后重读配置快照；模型选择器的预设下拉标出当前生效的预设，并提供"不用预设"（`clear`）。19.6.1 改配置成功时不发回话，所以这几种操作走 `run_quiet_command` 并观察一段时间：满足 `model_preset_done` 的 18.x 成功 toast 或 info 行返回；warning/error 行原文报错；没有回话算成功。

## 数据流

```
omp（任务进程）──toast / notice 行──▶ TspRunner::sync_session_toggles ──parse_toggle_toast──▶ TaskState.sessionToggles ──▶ SessionTogglesMenu
                                             ▲（每次文档变化，command_replies 与 seen_replies 比较 key）
菜单 / 斜杠命令 ──runTaskCommand(TaskCommand)──▶ Rust 拼 `/命令` 文本 ──▶ TspCommands::run_slash / run_quiet_command（send 事件）
```

- 状态来源是 omp 的回话（18.x 的 `omp.toast.status`、19.x 的 `omp.notice.info` 行，统一由 `command_reply.rs` 读）：用户自己敲 `/skillful` 也会同步；按回话 key 比较（notice 按节点 id、toast 按节点 id + 文字，同一个 toast 节点换文字算新回话），重复读到同一句没有副作用（合并幂等）。
- `TaskState.sessionToggles`：`{skillful, extendedContext, computer, advisor, browser, prewalk}`，`null` = 本会话没动过。新进程（任务重启、重开会话）清零。
- **哪些开关写 omp 配置**（omp 18.12.6 实测）：`/extended-context on` 往 agent 目录 `config.yml` 写 `extendedContext: true`，`/browser headless` 写 `browser.headless: true`；`/skillful`、`/computer`、`/advisor` 不写配置，重开会话后回到配置默认值（对话上下文还在）。所以界面上这两项不标"本会话"、改完重读配置快照（`SAVED_TO_CONFIG`，`shared/omp-output/toggles.ts`），说明写"写进 omp 配置"。`/slow` 的状态顺便在同一处记进 `#slowEnabled`（用户自己敲也同步）；`/fast` 的状态从输入框卡片读（`composer-state`）。
- 初始值 = 配置默认值：渲染进程用设置页同一份快照（`omp config list --json`）的 `skillful`、`extendedContext`、`computer.enabled`、`advisor.enabled`、`browser.headless`、`prewalk.enabled` 补"没动过"的开关（`toggleDefaults` / `toggleView`），和默认不同时画圆点；读不到快照时按关显示、不画圆点。不在主进程再起一个 `omp config list`：快照现成、设置页刷新时跟着更新。
- `/computer on`（菜单或斜杠）必须先确认（仓库所有者定，2026-10-21）：确认页在菜单里就地换出，取消不发命令。
- 回话怎么显示（`runToggleCommand`）：菜单和模型选择器里点的，认得出的状态 toast 只更新控件，认不出的原文弹 toast（Prewalk 一行另把回话写在按钮下面）；斜杠命令直接执行的（`/skillful on`、`/browser headless`、`/prewalk`、`/modelpreset switch …`）回话**总是**弹 toast，因为输入框里看不到任何变化，不弹就像没反应。
- `/prewalk` 不带参数直接启用，和终端一致（所有者定，2026-11-12）。

## 代码

- `src/shared/omp-output/toggles.ts`：`parseToggleToast`、`toggleReplyHasCaveat`、`applyToggleObservation`、`toggleDefaults`、`toggleView`、`listModelPresets`、`presetNameUsable`（新名字，save）、`presetRefUsable`（已有名字，switch / delete）；Rust 同规则在 `src-tauri/src/tsp/toggles.rs`（只用 `parse_toggle_toast`）。`test/command-reply.test.ts` 回放 `status-replies-19` 的回话和开关同步。
- **`/modelpreset` 名字（omp 18.12.5 实测）**：命令把参数按空白切开、再用单个空格拼回名字，所以 `switch my preset` 成功，名字里的连续空格找不到；`save` 另外校验 `^[a-zA-Z][\w-]*$`，`delete` 同 `switch` 不校验。所以 switch / delete 接受"单个空格隔开的词"，save 只收规范名字。
- `src/shared/omp-output/index.ts`：`TaskCommand` 的 `toggle` / `browserMode` / `prewalk` / `modelPreset` 成员和文本映射。
- `src-tauri/src/tsp/command_reply.rs`：toast / notice 统一解析（`command_replies` / `reply_mark` / `fresh_replies` / `is_refusal`）；`src-tauri/src/tasks/runner.rs` 的 `sync_session_toggles` 用 `seen_replies` 比较回话 key；`src-tauri/src/tsp/commands.rs` 的 `run_slash` / `run_quiet_command` / `run_todo_command` 用同一套回话和状态判据。测试：`cargo test --lib tsp::`（`command_reply`、`commands`、`toggles`、`task_status`）。
- `src/renderer/src/features/session-toggles/`：`SessionTogglesMenu`、`ToggleRow`、`PresetSection`（ModelPicker 里）、`toggle-slash.ts`（斜杠参数判定）、`toggle-actions.ts`、`toggle-bus.ts`（斜杠命令请求打开菜单）、`toggles-slash.ts`（命令表里的行）；`test/command-reply.test.ts` 覆盖预设 `clear` / `list` 文本、预设列表解析和 19 的回话。
- 界面控件：会话开关浮层用 `ui/Switch` / `ui/Segmented` / `ui/Badge`（"本会话"，testid `toggle-<name>-session`）；"电脑操作"确认是 `Popover kind="confirm"`。模型选择器里 Prewalk 一行是三个按钮（启用 / 重来 / 停用：不写"关闭"，免得和对话框"关闭"同字不同义），预设是 `ui/Select`（选一项即应用，testid `model-preset-select`；命名保存时换成 `ui/TextField` + 取消 / 保存）。
