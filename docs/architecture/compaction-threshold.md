# 会话级自动压缩阈值

上下文构成浮层（`ContextCompact`）里的「自动压缩」控件允许每个会话单独覆盖全局的自动压缩阈值，默认跟随全局。不改 `~/.omp/config.yml` 或项目 `.omp/config.yml`，也不影响终端版 omp。

## 取值

`TaskState.autoCompactThreshold` / `tasks.json` 的 `autoCompactThreshold`：

| 值 | 含义 | 覆盖层内容 |
|---|---|---|
| `null` / 缺省 | 跟随全局（每次启动/修改时重写空覆盖层，清除本会话旧设置） | `{}` |
| `0` | 本会话不压缩 | `compaction.enabled: false`、`compaction.idleEnabled: false` |
| `5..100`，5 的倍数 | 本会话百分比阈值 | `compaction.enabled: true`、`thresholdPercent: P`、`thresholdTokens: -1`、`modelThresholdsEnabled: false`、`idleEnabled: false` |

- 滑块范围 `5%–100%`，步长 `5%`；`100%` 是合法输入。omp 接受 `compaction.thresholdPercent: 100`，计算触发点时和全局设置一样夹到 `99%`（`Math.min(99, …)`），UI 仍按用户选的 `100%` 显示。
- 自定义百分比时把 `thresholdTokens` 设为 `-1`、关掉 `modelThresholdsEnabled`，否则全局固定 token 阈值或按模型阈值会盖过滑块；同时关掉 omp 的独立 idle compaction（`compaction.idleEnabled`，按 200K token + 闲置计时触发），否则闲置时会早于所选阈值压缩。
- 「不压缩」关的是 omp 的 `compaction.enabled` 和 `idleEnabled`，不会改动全局配置。

## 数据流与实时生效

- 每个任务启动时（`pool.rs::build_launch`）先把 `userData/compaction-overlays/<taskId>.yml` 按记录的阈值写好，再传 `--config <file>` 给该任务的 omp 进程（和浏览器的 `browser-overlays/<taskId>.yml` 并列，键不重叠）。
- 改阈值：`setTaskAutoCompactThreshold(taskId, threshold)` → 校验（`0` 或 `5–100` 的 5 的倍数 / `null`）→ 原子重写该任务的覆盖层 → 写回 `tasks.json` → 更新 `TspRunner` 记录并发布 `TaskState`。写记录失败时恢复旧覆盖层。
- 运行中的 omp 在交互式 TUI 模式启动 `settings-file-watcher`，会轮询 `--config` 文件（500ms + 200ms 防抖）；覆盖层一变就重读配置，会话的自动压缩判定（`SessionMaintenance.#compactionSettings` 每次现读 `resolveModelCompactionSettings`）按新阈值即时生效，不需要重启 omp。实测可看 omp `/context` 里的 `Auto-Compact Buffer` 行：改 50%→90% 后预留从约 50% 窗口变成约 10% 窗口，关掉变成 0。
- omp 19.6.1 的输入框卡片 mark 有个缓存：`status-line.ts` 的 `#boundaries` computed 只追踪 `#sessionFacts().autoCompact` 和 `#contextWindow`，不追踪 `compaction.thresholdPercent`；运行中只改百分比时，omp 自己的 `TaskState.contextCompaction` 会停在旧值，直到下一次会话事件（如发一轮消息）或 `compaction.enabled` 切换才重算。实际自动压缩判定不受影响。
- 任务关闭/归档/删除时清掉覆盖层文件；下次启动按 `tasks.json` 里的 `autoCompactThreshold` 重写，所以设置跨应用重启保留。
- 界面 `UsageMeter` 的上下文刻度优先用 `autoCompactThreshold`（覆盖 0 时无刻度）；跟随全局时用 `getModelInsights` 读到的全局/项目 `compaction.*` 生效值按当前模型算（`compaction-trigger.ts`），避免误用 omp 卡片的旧缓存；设置还没读到时才退回 `TaskState.contextCompaction`。`ContextCompact` 状态文字同源（`useInheritedAutoCompact`）。

## 界面

`ContextCompact` 顶部控制块：

- 标题「自动压缩」+ 状态：`跟随全局 · 50%` / `跟随全局 · 不压缩` / `本会话 · 90%` / `本会话 · 不压缩`。
- 滑杆：`input[type=range]`，`min=5 max=100 step=5`；自定义时强调色轨道和滑块，跟随全局时中性灰，已关闭时禁用变淡；左右端标 `5%` / `100%`。拖动时显示即时预览，停止/松手后提交。
- 「不压缩」开关：打开写入 `0`；关闭时恢复上次自定义百分比（没有就恢复跟随全局）。
- 覆盖激活时出现「跟随全局」quiet 按钮（`Reset` 图标），清除本会话覆盖。
- 下面保留「立即压缩」「交接」和摘要状态；不压缩时不显示摘要行。

新增 IPC 是 Studio 自己的扩展（Electron 版没有）：`setTaskAutoCompactThreshold`；`shared/ipc.ts` 的 `TaskState.autoCompactThreshold` 也是新增字段。对照审计的 `allowlist.json` 已登记。

## 代码与测试

- `src-tauri/src/tasks/auto_compact.rs`：取值校验、YAML 生成、覆盖层路径 / 写 / 清理；单测覆盖边界值、YAML 内容和原子写。
- `src-tauri/src/tasks/registry.rs`：`TaskRecord.auto_compact_threshold`；`sanitize_task` 校验坏值；旧记录缺字段为 `None`。
- `src-tauri/src/tasks/pool.rs`：启动写覆盖层 + `--config`、清理、`set_task_auto_compact_threshold`。
- `src-tauri/src/tasks/runner.rs`：`TaskState.autoCompactThreshold`、`apply_record`。
- `src-tauri/src/commands/mod.rs`：`setTaskAutoCompactThreshold` 分发。
- `src/renderer/src/features/composer/ContextCompact.tsx`、`UsageMeter.tsx`、`composer.css`、`shared/i18n/{zh-CN,en}/board.ts`、`shared/ipc.ts`。
- 实测回归：`test/parity/context-auto-smoke.mjs`（真实 omp + 假本地 provider + 隔离 userData）验证滑块步长、跟随全局 / 自定义 / 不压缩、覆盖层实时重读（`readTspContext` 的 `Auto-Compact Buffer` 行随 50/90/100/关闭/75 变化）、100% 被 omp 夹到 99%、omp mark 的切换/追平以及重启后保留。
- `src/renderer/src/features/composer/compaction-settings.ts` 抽出 `getModelInsights` 的压缩设置缓存/`useCompaction`；`inherited-compaction.ts` 的 `useInheritedAutoCompact` 供 `ContextCompact` 与 `UsageMeter` 共用。
