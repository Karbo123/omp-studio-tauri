# 用户自然语言 Studio 命令

用户可以在输入框里用一句**明确的祈使句**直接改 Studio / omp 的设置，而不用点 GUI。实现入口在渲染进程的输入框发送路径，**不是**模型可调用的工具，也不经过任何模型输出或 TSP 节点。

## 安全边界（为什么模型不能滥用）

- 只从用户提交整条输入框消息时调用：`features/composer/actions.ts`（任务）和 `DraftComposer.tsx`（草稿页）。带附件（图片 / 文件）的消息不解析；斜杠命令先由 Studio 接管，不落到这里。
- 解析器 `natural-command.ts` 只认**整句**命令（`^…$`）；问句（`?/？`、`吗/呢/好吗…`）、含后续请求（`然后/帮我/继续/为什么/how/what…`）、多行消息一律返回 `null`，原文照常发给 omp。普通聊天和模型输出不会触发命令。
- 不注册成 omp 工具 / RPC / 系统提示，模型无法主动调用；也不去读 omp 的 assistant / thinking / tool 消息。
- 结果只有封闭的 `NaturalCommand` kind；执行层 `natural-command-runner.ts` 只走已有类型化 IPC，不拼接自由命令文本给 omp（会话开关 / 模式用已有的 `TaskCommand`）。
- omp / Studio 已有的敏感确认照旧：切到 `yolo` 审批需要确认（未确认时）、开启电脑操作需要确认；确认框在 App 根部（`command-confirm.tsx`），只能由用户点击 / Esc，模型无法触发。
- 失败 / 取消不发送消息：草稿放回输入框（`restoreDraft`），错误弹 toast。
- 执行成功后**不写入 omp 会话**（不是一条用户消息）；只有模式 / 会话开关这类通过 `TaskCommand` 发给 omp 的命令才会出现在 omp 状态里。

## 支持的命令

| 类别 | 例子（中英文均可，整句、无附件） | 行为 |
|---|---|---|
| 模型 | `把模型切换为 deepseek-v4.1-flash`、`请你把我们的模型修改为1017后缀的DeepSeek模型`、`切换模型到 openai/gpt-5.2:high`、`switch model to gpt-5.2`、`使用模型 deepseek-v4.1-flash` | 任务：`listTaskModels` + 选择器同一套 `groupModels` 解析；唯一匹配直接 `setTaskModel`，`:档位` 同时 `setTaskThinkingLevel`。直接 id / 名称子串优先；整串没命中时把口语描述拆词（`1017后缀的DeepSeek` → `1017` + `deepseek`，顺序不限）兜底匹配。草稿页：写草稿的模型选择；任务无模型时回退到项目默认。多个匹配 / `@角色` / 只有选择器词时打开模型选择器并提示；无匹配报错。 |
| 思考强度 | `把思考强度设置为 high`、`把模型的推理强度改为高`、`思考强度设为最高`、`把我们的思考档位设置为最高`、`set our model's reasoning effort to high`、`effort high`、`thinking effort = extra high` | 解析别名（`最高`/`最高档`→max、`超高`→xhigh 等），按当前任务 / 草稿的可用档位校验后设置；不支持 / 无档位报错并列出可用档位。短形式只认已知别名，不吞普通句子。允许 `我们的` / `当前会话的` / `模型的` 等所有格前缀和 `推理档位` 等说法。 |
| 模式 | `进入 plan 模式`、`切换到计划模式`、`退出 plan 模式`、`切回 build 模式`、`enter plan mode`、`exit plan mode` | 任务里经 `runTaskCommand({kind:"plan"})` 等已有命令进入 / 退出；退出 active plan 需要两次（先暂停、再退出），带等待推进。Goal 模式下进入 Plan 报错（同 GUI 限制）；草稿页提示先在任务对话里用。 |
| 审批模式 | `权限切换为 yolo`、`审批模式改为自动写入`、`permission to always-ask`、`审批模式 自动写入` | 读当前 `getApprovalMode(projectId)`；已是目标则提示。经 `setOmpConfig("tools.approvalMode", JSON.stringify(mode))` 写入，刷新配置快照并核对；项目 `.omp/config.yml` 锁定 / 被环境变量覆盖时提示来源；`yolo` 未确认时先弹确认框。 |
| Dynamic Workflow | `关闭动态工作流`、`打开 Dynamic Workflow 插件`、`enable dynamic workflow`、`turn dynamic workflow off` | 调 `setDynamicWorkflowEnabled`（和设置页同一个命令）；提示重开会话 / 重启 Studio 让插件加载。 |
| 会话开关 | `开启 skillful`、`关闭扩展上下文`、`打开顾问`、`开启电脑操作`、`enable computer use`、`turn off extended context` | 任务里经 `runTaskCommand({kind:"toggle", name, on})`；`extendedContext` 写 omp 配置，刷新配置快照；`computer` 开启前需确认。草稿页提示先在任务里用。 |

不接很长 / 很模糊的自由改设置；只做上面的封闭操作。GUI 原有入口和斜杠命令不改。

## 执行细节

- 解析：`src/renderer/src/features/composer/natural-command.ts`（纯函数，`test/natural-command.test.ts`）。
- 执行：`natural-command-runner.ts`：`executeNaturalCommand(command, target, t)`；target 是 `{kind:"task", taskId}` 或 `{kind:"draft", key, projectId}`。push toast 用 `notice-store`；模型解析复用 `slash-args.ts` 的 `resolveModelCommand`、模型分组 `model-groups.ts`、思考档位 `thinking-levels.ts`。
- 确认框：`command-confirm.tsx`（`StudioCommandConfirmHost`）挂在 `App.tsx` 根部；Promise 用 `Promise.withResolvers`。
- i18n：`src/shared/i18n/{zh-CN,en}/natural.ts`。
- 草稿页只对非空文本且无附件的整句生效；草稿模型选择通过 `draft-model-choice.ts` 的非 React getter 读取 / `chooseDraftModel` 写入。

## 验证

- `test/natural-command.test.ts`：解析器整句 / 问句 / 混句 / 别名边界。
- `test/parity/natural-command-smoke.mjs`（新增）：隔离 userData / agent + 本地假 provider + 真实 omp + release exe + CDP，覆盖任务里模型 / 强度 / 模式 / 审批 / 会话开关、草稿页模型、确认框取消恢复草稿、模型输出不会触发、草稿放回、未知值报错等。
