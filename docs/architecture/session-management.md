# 会话管理（设置 → 会话管理）

仓库所有者 2026-12-17 要求的统一存储与隐藏数据管理入口：设置面板新增「会话管理」一节（`SettingsNav.tsx`、`SettingsView.tsx`、`SessionManagementSection.tsx`），对全局 omp 会话目录做只读盘点，并把不在侧栏显示的数据按用途说明清楚。

## 页面列出的内容

数据来自 `~/.omp/agent/sessions`（`history::index::resolve_agent_dir` 算出的 agent 目录下的 `sessions/`），主会话解析复用 `history::index::scan_sessions` 的缓存。

| 分区 | 含义 | 可用操作 |
|---|---|---|
| 存储概览 | 主会话文件、现有会话的附属记录、孤立附属目录、合计占用；以及无法识别的会话文件数 | 刷新、打开会话目录 |
| 已移出列表的项目 | 项目记录 `hidden: true`（侧栏「从列表移除」），下面任务/历史会话被侧栏隐藏；项目的任务和会话数据都还在 | 恢复到侧栏（只改 `tasks.json` 的 `hidden`，不动磁盘） |
| 回溯旧版本（旧会话文件） | 任务记录 `leftSessionFiles` 里引用的旧 `.jsonl`（omp 回溯/重试时换到新文件后留下，侧栏隐藏防重复） | 恢复为历史会话（从 `leftSessionFiles` 拿掉）、删除旧版本（经 omp `/delete`，并清掉残留引用） |
| 空壳会话 | 既无标题也无首条用户消息的会话（刚启动就退出等），`summaries` 本来就不列出 | 删除（经 omp `/delete`） |
| 孤立附属目录 | 和主会话同名的附属目录，旁边的 `<stem>.jsonl` 已经不存在（删除/回溯替换/旧版本残留）；不再被侧栏、任务或 Chat Graph 引用 | 移到系统回收站（单个/全部） |
| 侧栏可见的主会话 | `task`（当前任务会话）、`history`（未挂任务的历史会话）、`archived`（归档任务会话） | 删除（任务会话走 `delete_task`，其余经 omp `/delete`；omp 会一并清理附属目录） |
| 附属记录 | 会话旁边同名目录按类统计：子代理记录（顶层 `<name>.jsonl`/`.md`）、变更追踪（`changes.jsonl`）、Local 挂载与工具输出（`local/`）、附件与二进制缓存（`blobs/`）、旁路提问历史（`btw-history/`）、其他；另在每个主会话行显示它的附属文件数/字节 | 只读说明；删除主会话/任务时由 omp 一并清理 |

主会话的用途判定（`session_management.rs::build_snapshot`）：

1. 文件在某个任务的 `leftSessionFiles` 里且不是当前任务会话 → `left`（回溯旧版本）；
2. 无标题且无首条用户消息 → `empty`；
3. 所属项目被移出列表（项目按任务项目 id 或会话 cwd 匹配）→ `hidden-project`；
4. 挂在任务上 → `archived` 或 `task`；
5. 其他 → `history`。

## 命令与边界

`src/shared/ipc.ts` 的 6 个命令（`StudioInvokeApi` / `invokeNames`），Rust 实现在 `src-tauri/src/features/session_management.rs` 的 `dispatch`：

- `getSessionStorageSnapshot`：只读盘点；统计每个主会话的同名附属目录（递归只读 `stat`），并按「旁边缺少同名 `.jsonl`」找出孤立附属目录。
- `openSessionsFolder`：只对存在的会话目录调用系统文件管理器的打开目录；不自动建目录。
- `restoreSessionProject(projectId)`：`TaskPool::restore_project` → `TaskRegistry::set_project_hidden(false)`，只改 `userData/tasks.json`。
- `restoreLeftSession(sessionId)`：`TaskPool::forget_left_session_file` 从任务记录 `leftSessionFiles` 里拿掉该会话文件（路径按 `path_key` 比较），不动文件。
- `deleteManagedSession(sessionId)`：经 `TaskPool::delete_session`（内部走 omp 自己的 `/delete`，活任务走任务进程，其余走带租约检查的临时进程；omp 一并清理附属目录），成功后清掉 `leftSessionFiles` 残留引用。当前挂着的任务会话被删时由 `delete_session` 决定是否走 `delete_task`，不直接删 `~/.omp` 文件。
- `trashOrphanSessionArtifacts(artifactKeys)`：只收快照里的 `<bucket>/<目录>` key，拒绝绝对路径、`..`、分隔符、盘符；核对是两个安全目录分量、目录存在、且旁边没有同名 `.jsonl`（不是孤立目录则报错/失败），然后 `trash::delete` 移到系统回收站（可还原）。逐项返回失败，不因一个失败丢掉其他项。

清理策略：

- 现有主会话的附属目录**不直接删改**；它们的清理跟主会话/任务的删除一起由 omp `/delete` 完成。
- `~/.omp` 的其它写入边界见 [omp-boundaries.md](omp-boundaries.md)（新增的孤立附属目录移回收站例外也记在那里）。
- 没有自动清理：页面只展示和让用户逐个确认，避免把仍可恢复、仍被引用的数据静默删掉。

## 测试

- Rust：`session_management.rs` 里的单元测试覆盖附属目录分类统计、主会话用途分类（task/hidden-project/left/empty/history）、隐藏项目计数、孤立目录识别与合计字节、artifactKey 越界拒绝；`cargo test session_management`。
- 前端：`npm run typecheck`；设置页真实界面验收见交付记录。
