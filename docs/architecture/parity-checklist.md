# 逐路径对照清单（对齐 d735985f）

本文件是"哪些路径对照过、结论是什么、还差哪条验收"的索引。改动本身的经过看 git；实装行为看各子系统文档。

## 基线

| 项 | 值 |
|---|---|
| Electron 参考 | `../omp-studio-reference`，detached 在 `d735985ffc89525e828022989fa4089783ecf785`（工作区干净） |
| Tauri 基线 | `e9723ff51e6958e4d1cfedb3f7bc587ae1e1bce1`（工作区干净） |
| 对照方法 | 逐路径 `diff -rq --strip-trailing-cr`（两边行尾不同，比较前统一）；IPC 名字用 `invokeNames` / `eventNames` 集合对 Rust 的 `match` 臂和 `events::emit` 字面量；渲染进程使用点用 `.name(` 反查 |

## 前端与共享代码

| 范围 | Electron 路径数 | Tauri | 结论 |
|---|---|---|---|
| `src/renderer/` | 884 | 884 + `app/WindowControls.tsx` | 871 个文件逐字节相同；13 个不同（见下） |
| `src/shared/` | 230 | 230 | 225 个相同；5 个不同（见下） |
| `docs/design/` | 48 | 48 | 全部相同 |
| `fixtures/` | 105 | 105 | 全部相同 |

渲染层 13 个差异的处理：

| 文件 | 差异 | 处理 |
|---|---|---|
| `features/sidebar/{Sidebar,TaskRow,use-sidebar-menus}.tsx` | 参考版新增历史会话完整菜单（⋯/右键 → `resumeSession` → 完整任务菜单、Chat Graph） | **已原样对齐**（第四轮） |
| `main.tsx`、`pet/main.tsx` | 入口注入 Tauri bridge | 保留（运行环境差异） |
| `app/{TopBar,app.css,App}.tsx`、`AboutDialog.tsx` | 无边框三键、拖拽区、`backdropUrl` 的 Tauri 地址、运行时信息（Tauri/WebView2/Rust） | 保留（运行环境差异） |
| `features/omp-setup/{OmpSetupView.tsx,omp-setup.css}` | 可执行自装 omp 直接用，只对脚本形式问安装 | 保留（所有者要求） |
| `features/tabs/tabs-store.tsx` | `isBusy` 把在跑的 workflow 计入 | 保留（所有者要求的后台运行状态） |
| `features/browser/browser-store.ts` | 打开浏览器面板时关掉 Workflow 面板 | 保留；并排/切换按 `docs/design/spec.md` 验收 |

共享层 5 个差异：`ipc.ts`（`runtime` 字段、`OmpStatus.ask_takeover` 注释、分叉说明、`previewUrl`/`backdropUrl` 的 Tauri 地址）、两份 `i18n/*/omp.ts`（自装 omp 文案）、`ui/sidebar-model.ts`、`workflows.ts`（后台运行判断）。命令名与事件名两边完全一致（231 / 24）。

侧栏三文件（`Sidebar.tsx`、`TaskRow.tsx`、`use-sidebar-menus.tsx`）逐字节一致（比较时统一行尾）；历史会话行的完整菜单就是参考版实现。`test/sidebar-model.test.ts` 已恢复参考仓库的完整 559 行用例（项目标签、等待队列、文件夹/对话分组、归档、分叉收起、显示更多），并保留 Tauri 版"在跑的 workflow 打运行点"的 3 个扩展用例；`npm test` 121 个用例通过。

## IPC

- `invokeNames` 231 个、`eventNames` 24 个：Tauri 与参考逐项相同。
- Rust：231 个命令在 `commands/mod.rs` 与各 `features/*::dispatch` 的 `match` 里都有同名臂；24 个事件都能在 `src-tauri/src` 里找到发射点（`taskRemoved` 在 `tasks/pool.rs::emit_task_removed`，`tspBatch` 在 `tasks/feed.rs`）。
- 渲染进程使用点（`.name(` 反查）：除 git 按行/hunk 的 7 个命令（`stageGitHunk` / `stageGitLines` / `unstageGitHunk` / `unstageGitLines` / `discardGitLines`，以及 `openTaskFile` / `revealTaskFile` 由菜单组件间接调用）外都有直接调用点；这些命令由 git 面板的按行组件使用，仍需在按行操作场景里验收。
- 参数校验以 `commands/arg.rs` + 各 `features::*::dispatch` 为准；与 Electron `ipc/validate.ts` 的极限值（数量、长度、UTF-16 边界）尚未逐项对表，属于 P1 剩余项。

## 主进程路径映射

| Electron | Tauri | 状态 |
|---|---|---|
| `src/main/tasks/task-registry.ts` | `src-tauri/src/tasks/registry.rs` | 严格加载、写保护、词法路径键已对齐；单测覆盖 |
| `src/main/tasks/input-history-store.ts` | `input_history.rs` | 串行写、坏文件报错、载入裁剪已对齐 |
| `src/main/ipc/draft-handlers.ts` | `drafts.rs` | 串行写、坏文件报错、`forgetDraft` 接 `taskRemoved` |
| `src/main/tasks/tsp-feed.ts` | `tasks/feed.rs` | 镜像登记、隐藏压批、空批次重同步、blob 只带 id |
| `src/main/tasks/tsp-session.ts`（退出边界） | `tsp/session.rs`、`tasks/runner.rs` | 最终帧一次交付 + 进程代数 |
| `src/main/tasks/task-pool.ts::resume` | `tasks/pool.rs::resume_session` | 保持原项目归属、`stat(cwd)` 在建设置前 |
| `src/main/history/mutations.ts`（删除） | `features/history/mutations.rs` | 删除走 `omp /delete`；不再改 pin、不再追加 JSONL 标签 |
| `src/main/tasks/metrics` / `tray` | `lib.rs`（托盘、退出）、`window_state.rs` | 菜单签名只记成功、并行收尾、更新失败重建 |
| `src/main/workflows/workflow-settings.ts` | `features/workflows.rs` | 嵌套块顶层替换、时长回退、会话头前缀读取 |
| `src/main/omp-manager/*` | `features/omp_manager.rs` | PATH 缺失时用自管副本；其余按 `omp-install.md` 验收 |
| `src/main/git/exec.ts` | `features/git/exec.rs` | 输出管道 2s 收尾上限；worktree 丢弃前 `close_under` |

## 剩余验收

- 真机：安装版 / 便携版在隔离数据目录启动，× 只隐藏、托盘"退出"结束测试应用及子孙进程（本文件写就时还没做原生点击自动化）。
- 真机：历史/归档行点击后使用恢复返回的任务 ID 的完整菜单；恢复失败可重试、重复点击、原选中任务与 worktree 不变。
  - 已用 CDP 直接调 IPC 验证恢复合同（同一任务 id、项目 / 创建时间 / 会话文件不变、只有一条记录、两次恢复一致）；界面点击仍待真实 WebView2 操作。
- 真实 WebView2：PNG/SVG 预览与登录终端取图、隐藏后重开不丢末帧。
- 真实 omp：隔离 `STUDIO_USER_DATA` 发一条 `local/deepseek-v4.1-flash` 短 prompt，看到事件流完成（`/btw` 单独报告）。—— 已完成一轮（见 `port-status.md`「本轮实测」）。
- 逐项对表 `ipc/validate.ts` 的极限值；按行 git 操作；OAuth / 自动更新安装 / macOS / Linux / 通知激活按实测条件记录。
