# 提问、审批和一次性提示

所有任务都是 TSP（交互式 omp 跑在伪终端里，见 [tsp-migration.md](tsp-migration.md)）：omp 的提问（`ask` 工具）和工具审批都由 omp 画成节点，studio 渲染节点、把点击和按键变成 TSP 事件写回去。主进程没有自己的"门"请求表，也没有应答校验：能不能答、答什么由 omp 判断。

## 门在哪里

- **节点**：提问是 dock 里的 `col role=omp.editor.ask`（omp 19 起是 main 里的 `omp.ask.card`）；审批 omp 18 是 `col role=omp.editor.ask.approval`（插在输入框卡片前面，不换掉它），omp 19.8.2 起是 `dock/composer/approval`（`omp.dock.dialog`）里的 `omp.approval`（同样不换掉输入框）。实测依据和逐帧结构见 [tsp-migration.md](tsp-migration.md) §10.1、§10.6（提问）、§10.7（审批），录制 `fixtures/tsp/{ask,ask-multi,approval,ask-19,approval-19,ask-booldeck}.jsonl`、`button-ask.jsonl`、`button-approval.jsonl`（omp 18.18.6）。
- **按钮的两种形状**：studio 在 hello 里声明了 `button`，omp ≥18.14.2 把门里的按钮发成 `button` 节点（role 仍是 `omp.btn`，文字、`keys`、`variant`、`actions.click` 在 props 里，没有子节点；审批 Details 点开后文字变 `Less`），更早的 omp 发 `row omp.btn`（子节点是文字和 `kbd`）。实测 omp 18.18.6：审批卡 `t.actions/expand|deny|approve`、提问底栏 `t.actions/hide|cancel|submit`、`/context` 的 Close 都是 `button`。`gate.ts`、`btw.ts`、`context-report.ts` 只看 role 和 `actions.click`，两种都认（`test/tsp-gate.test.ts`、`test/context-report.test.ts` 用新录制钉住）。
- **渲染**：`features/tsp/interactive/AskGate.tsx`（提问，含多题 / 多选 / Review 页）；按钮由 `interactive/Button.tsx` 画成真 `<button>`（两种形状同一个组件，点 = 节点自己的 `actions.click`，`disabled` / `busy` 不发，不抢焦点）；键盘由对话框根节点接，按键编码后写进伪终端（`keys.ts`）。纯函数在 `src/shared/tsp/ask-gate.ts`、`gate.ts`。
- **输入框的行为**（`shared/tsp/gate.ts` 的 `findMessageTarget`）：提问在等时输入框不能发送（placeholder 提示先回答）；审批在等时输入框里写的字 = 拒绝并说明理由，omp 把这条消息当插话交给模型（omp 18.12.5 实测，[tsp-real-omp-probes.md](tsp-real-omp-probes.md) §14）；Ctrl+Enter 批准，Ctrl+O 看详情（19.8 没有 Details 时 Ctrl+O 找不到按钮）；焦点在门里时 Esc 写给 omp（由 omp 决定），焦点在输入框时 Esc 走 spec §5.2（停止）。18 的审批卡底栏 Deny / Approve 和选项重复、继续不画；19.8.2 `omp.approval` 的选项里只剩"本会话都批准"这类授权，批准一次/拒绝只有底栏 Deny / Approve，照画（`isApprovalDuplicateButton` 只认 18 门）。
- **omp 19 的提问**（实测 19.2.1，2026-11-26，录制 `fixtures/tsp/ask-19.jsonl`：单选 / 多选 / 文字三题；`ask-19-other.jsonl`：选 Other… 后打字）：提问不再换掉 dock 里的输入框，改成 main 里的一张卡 `col role=omp.ask.card`。打开的一题是 `omp.ask.open`（`omp.ask.legend` / `omp.ask.label` + `list` 或文字 `input`），其余折成 `omp.ask.fold`（点 = `action open:<i>`，里面的 `omp.ask.pill` 直接答），底栏 `omp.btn` 的 cancel / note / submit，没有 Review 页。单选点一项只选中、不跳题（选中项带 `tone:"accent"`，studio 的单选圈看它，`askItemChecked`），Enter 选中并跳到下一题；多选照旧 `select` 切换勾选。卡片根节点接键盘（surface 的 `focus` 一直是 null）。任务状态和输入框都按提问门处理（`findAskCard`：`deriveTaskStatus` 给 `needs_you` + 第一题做标题，`findMessageTarget` 给 `ask`），所以 studio 的输入框在提问时不能发送、不提供 omp 的"打字跳过"。单选不跳题是照 omp 19 的行为（所有者定，2026-11-26）。

## omp 的问题上报征求同意（Auto-QA）

omp 自带的 `report_issue` 工具（设置项 `autoQaEnabled`，默认开）在第一次上报前弹一次征求同意：omp 19 把它发成 `picker`（`showCollabAwareSelector(…, { kind: "permission" })`，19.4.8 实测）。`title` = 随机挑的搞笑话第一行（"Your agent drafted a strongly worded letter…" 等十条），`subtitle` = 其余行：问题行、空行、`Tool: <工具> (<来源>)` + 模型写的问题描述 + `Model: <模型> · omp <版本>`、空行、固定尾注 "Yes also sends later reports without asking; review them with `omp grievances`."；选项 Yes / No，底栏 Select / Close。

studio 的 md picker 默认只把 subtitle 当悬停提示（`Picker.tsx` 的 `.sub` 只在 size ≠ md 时画），所以这个门本来只显示一行搞笑话，用户看不出意义（owner 反馈）。渲染进程现在用 `shared/tsp/auto-qa-consent.ts`（尾注当指纹）认出它，在选项上方画一块说明：这是什么、将发送什么（原样显示 Tool / 描述 / Model 一段）、Yes/No 各做什么、之后用 `omp grievances` 查看或删除；文案在 `tspi.autoQa*`（中英两份）。omp 18 的旧提问卡（`omp.editor.ask`）不经过 picker，没有这块说明。

发送行为本身在 omp 里：先在本地 `autoqa.db` 的 `grievances` 表落一条（`model` / `version` / `tool` / `report` / `source`），再推到默认 `https://qa.omp.sh/v1/grievances`（`PI_AUTO_QA_PUSH*` 环境变量可改；服务器拒绝会把该条标记 `pushed = -1`）。studio 不代答、不改这个门，只把信息画清楚。

## 任务状态里的"门"

主进程从文档推导任务状态（`shared/tsp/task-status.ts`）：dock 里有 role 以 `omp.editor.ask` 开头的节点 = `needs_you`。`TspRunner` 据此给 `TaskState.dialogs` 放一个**合成**的 `DialogRequest`（`kind: "confirm"`，id 固定为 `tsp-ask` 或 `tsp-approval`，`title` 取问题 / 审批标题，`receivedAt` 是收到的时间），门消失时移除。它不显示成对话框，只为让 `needs_you` 的任务有内容可写：

- 侧栏的"等你确认"点、托盘提示；
- `GateNotifier`（`src/main/tasks/gate-notifier.ts`）的系统通知：任务进入 `needs_you`、窗口没有焦点、设置里开着时发一条，正文是 `dialogSummary`（标题第一行，如 `Allow tool: bash`）；同一次等待只通知一次；窗口隐藏在托盘或最小化时，任务跑完 / 出错也发一条；点击通知聚焦窗口并选中任务。

状态机见 [task-model.md](task-model.md)：有 `dialogs` 一定是 `needs_you`，`dialog_close` 清空后按 `working` 回到 `running` / `idle`。

## 一次性提示（`NoticeLayer`）

`src/renderer/src/features/dialogs/`：

- **toast**：主区面板上沿正中的气泡，同类合并；`pushToast` 是各功能共用的入口。
- **`TaskNotice`**（主进程 → 渲染进程，不进对话）只有一种 `goal_complete`：目标完成（目标条消失且会话文件里最后一条目标记录是 complete）时弹一条 info toast。
- **别的任务进入"等你确认"**：渲染进程比较任务状态，当前任务之外的任务从别的状态进入 `needs_you` 时弹一条 warning toast（带"查看"按钮选中该任务）。

omp 自己的回话（18.x 的 `omp.toast.status`、19.x 的 `omp.notice.info` 行，如 "Session-only model: …" 或命令结果）不弹层，而是作为对话里的一行留下（[tsp-migration.md](tsp-migration.md) §10.1 "状态行"）；命令层统一经 `shared/tsp/command-reply.ts` / Rust `tsp/command_reply.rs` 读取。

## 审批模式

omp 的 `tools.approvalMode`（`always-ask` / `always-ask-cached` / `write` / `yolo`，默认 `yolo` 不出现审批）由输入框的审批胶囊读写，写的是 omp 的全局配置；项目 `.omp/config.yml` 盖过全局时胶囊只读。详见 [omp-settings.md](omp-settings.md)「审批模式」。studio 启动 omp 时从不传 `--approval-mode`。

审批的识别靠节点 role：18 的 `omp.editor.ask.approval`、19.8.2 的 `omp.approval`（`deriveTaskStatus().ask.approval`；Rust 同名推导在 `src-tauri/src/tsp/task_status.rs`）。role 是 omp 自己的命名，不在 TSP 规范里：omp 改名这条规则就失效，所以判断集中在 `shared/tsp/` 和对应的 Rust 模块，由 `test/omp19-compat.test.ts`、`test/tsp-19-8.test.ts` 和 `cargo test --lib tsp::task_status` 用录制的帧固定。

## 弹窗关闭与 Esc 手抖

- 模态弹窗（`modal: true`）右上角有 studio 画的 ×（`overlay.tsx`；终端弹窗 `omp.overlay.console` 除外，它的 Esc 要交给里面的程序）；只看不填的弹窗（jobs / report / usage / sessionInfo / hotkeys / spotlight / autoresearch / tape）点卡片外面也关（`overlay-esc.ts` 的 `hasCloseButton` / `closesOnOutsideClick`）。×、点外面和 Esc 都是发一次 Esc 给 omp。
- 刚用一下 Esc 关掉一层之后 500ms 内的下一下 Esc 不足以停任务、也不写给 omp（按住不放的重复直接忽略）；`shared/ui/esc-guard.ts` 的 `EscGuard` 判定，渲染进程所有写给 omp 的按键只经 `renderer/src/ui/esc-guard.ts` 的 `sendOmpKeys`，`main.tsx` 在捕获阶段装 `installEscGuard`。

## 测试

`test/tsp-task-status.test.ts`、`test/tsp-gate.test.ts`、`test/tsp-ask-gate.test.ts`（纯函数，逐帧重放录制）、`test/auto-qa-consent.test.ts`（上报征求同意的识别与解析）、`test/task-gate-notifier.test.ts`（通知规则）、`test/task-machine.test.ts`、`test/task-tsp.test.ts`（合成的 `dialogs`）；e2e `test/e2e/tsp.e2e.ts` 的"审批"、"提问"、"多题提问"，以及 omp 18.18.6 `button` 节点的"提问(omp 18.18.6 录制…)"、"审批(omp 18.18.6 录制…)"。
