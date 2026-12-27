# 侧栏整理与多选（路径 / 语义 / 标签 / 最近 / 归档、展平、多选）

仓库所有者要求（2026-12-15）：左侧任务面板支持多选批量操作，以及更多分类方式。这份文档写**现在是什么、为什么这样**，改动经过看 git。

## 现在是什么

- **视图**：列表头部由旧的分段（项目 / 对话）换成「视图」按钮下拉（`SidebarViewHead` + `ui/Menu.tsx`）：
  - 路径（`path`，默认）：真实文件夹分组。默认文件夹（`chatsDir`）固定排第一、标记 `data-default`、不可拖动 / 键盘移动、不写进 `folderOrder`；其余文件夹按用户拖动顺序（新文件夹记在最前），同名文件夹用父目录名区分。文件夹本身用 pointer 事件拖头部重排（WebView2 拦截 HTML5 DnD，不再用 `draggable`），默认文件夹拒接拖动 / 落点。只按最内层目录名显示，不嵌套文件夹。
  - 路径视图的置顶 / 更早（所有者定，2026-12-18）：文件夹头右键菜单沿用现有 `ui/Menu.tsx` 组件，最上面是 `sidebar.pinFolder` / `sidebar.unpinFolder`（只对非默认路径文件夹）；纯历史文件夹只有置顶一项，studio 项目下面再接打开位置、清理工作树、从列表移除。置顶文件夹排最上面、名字后画图钉（`sidebar-folder-pinned`）、置顶段下面一条分隔线；置顶段有自己的顺序（`ShellState.pinnedFolders`，同 `folderOrder` 的文件夹 key；拖动 / `Alt+↑↓` 只在段内挪），移出列表的项目也留着，取消置顶回到中间原位置。超过 `OLDER_FOLDER_DAYS`（14）天没有活动（文件夹里各行最近活动的最新值）、没有在跑 / 等你确认的任务、也不含选中任务的非空文件夹收进底部默认收起的「更早」头（`sidebar-older`，`sidebar.olderFolders`，只在内存展开，文件夹按 `folderOrder` 的原位置排）；空文件夹留在中间；搜索时不分「更早」；语义 / 标签视图不参与这套分段，保留原有手工排序。折叠的文件夹里有任务在跑时，头部显示和任务行同样的转动弧（`sidebar.runningHere`）。
  - 语义（`semantic`）：自建的嵌套文件夹树（`userData/sidebar-organize.json`），最多 200 个文件夹、5 层（根深度 0，最深 4）；同级不可重名（大小写不敏感）、名称 1–40 字符。新建 / 重命名就地输入，删除走确认框并级联删除子文件夹；会话归属一个文件夹或「未分类」。文件夹本身也可整体拖拽（pointer 事件）：拖到其他文件夹头的上 / 下边缘 = 插到该文件夹同级的前 / 后（移到根级文件夹头的边缘即跨到 root 层级）；拖到文件夹头中间或该文件夹的空白 / 行区 = 移入该文件夹成为子文件夹（追加到子文件夹末尾，收起的落点成功后展开）；整棵子树跟着移动。校验不允许移进自己 / 后代、超过 5 层或目标同级重名（前端提前不显示落点，主进程 `moveSemanticFolder` 再兜底校验并一次写盘）；文件夹拖拽在搜索 / 多选 / 重命名输入时不启用。每个文件夹头右侧始终显示内部会话数（含 0，父文件夹递归计入全部子文件夹；悬停露出 ＋ 和 ⋯ 时计数让位）。「未分类」平时始终显示（包括 0，空时显示「空文件夹」），搜索时只在有匹配行时显示。每个文件夹内按展平开关决定是否合并分叉缩进。
  - 标签（`tags`）：标签筛选条 + 列表。标签字典全局最多 200 个、显示名最多 32 字符；单会话最多 20 个标签。点标签按交集筛选（未选 = 全部），可清除筛选；删掉最后一个引用后标签从字典、标签片和筛选里消失。筛选标签片和行内标签都显示成带描边的彩色标签片：左侧是 10×20 的尖角，右侧是圆角矩形主体；五处转角（尖角、上下两个交界、右侧两角）统一 4px 圆角，内层 `.sb-tag-fill` 用同一组圆心、半径 3px 的内轮廓和右侧 3px 圆角，斜边按法线内缩 1px，和外层 `.sb-tag-outline` 的 4px 圆角 / `--tag-border` 组成四周等宽的 1px 描边；描边颜色深色主题提亮、浅色主题压暗（悬停 / 选中继续提高对比），内层用不透明的行/弹层表面底再叠 `--tag-fill` 淡染，避免描边透出来染亮整片。小圆点（`.sb-tag-dot`）绝对定位压在尖角与主体交界处（`left: 10px`、4px 实心圆、无外晕；标签片左内边距 13px，圆点到尖角最左端约 8.3px、到文字 3px，不占主体布局，可跨过交界线）。不显示 `#`。色相是「当前主题强调色相 + 标签内容哈希偏移」：`src/renderer/src/ui/theme-hue.ts` 在启动 / 切换主题时读取 `--accent` 的色相写入根元素 `--theme-hue`，`tagHueOffset` 把规范化标签名的 FNV-1a 哈希稳定映射到 ±60°（`--tag-offset`），CSS 里 `--tag-hue = calc(var(--theme-hue) + var(--tag-offset))` 再按 `light-dark()` 算颜色；所以同一标签在同一主题下稳定、换主题时所有标签整体落在该主题的邻近色范围里，跟主题风格一致。交互选择器里的字母头像也用同一 `--theme-hue` + 自身 ±90° 哈希偏移，不再有脱离主题的随机色相。任务 / 历史会话行带标签时在标题行下面自动换行画全部标签片（单条太长时省略），标签筛选条最多显示约 3 行、超出滚动，没有标签的行保持单行。
  - 最近（`recent`）：全部任务 / 历史会话按置顶优先、最近活动从新到旧平铺，无缩进；展平开关禁用。
  - 归档（`archived`，不持久化）：只在 `listSessions` 里有归档会话时出现在视图菜单里；重开应用回到平常列表；切走即离开。
  - 语义视图的新建根文件夹入口不在列表里单独占一行，而是「语义」视图下拉按钮左侧的 Studio `IconButton` ＋ 按钮（`sidebar-semantic-new`，悬停提示「新建文件夹」，仅语义视图显示，多选头替换时不显示）；点击后仍在列表顶部就地输入名称。
- **展平**（`ShellState.sidebarFlatten`）：有分叉的视图里关闭分叉缩进 / 父子嵌套，全部回到顶层；最近、归档视图禁用。在窗口换个壳状态里持久化。
- **刷新**：视图下拉和展平按钮之间是刷新图标按钮（`SidebarViewHead` 的 `sidebar-refresh`，`RefreshIcon`，旋转表示正在刷新）；点击并行重取 `listSessions`、`listProjects` 与 `sidebar-organize`，不必等窗口失焦再回来才能看到终端里新建 / 删除的会话和项目。会话文件已被移动或删除时点击过期会话行，恢复失败后也会自动刷新列表并移除失效行。
- **多选**：Ctrl / ⌘ + 点击切换单行并进入多选，Shift + 点击从锚点做当前可见行范围选择（先按 Shift 点击一行建立锚点）；多选模式最左显示圆圈（选中 = 实心 accent 点 + 浅 accent 行底），隐藏行尾「⋯」和分叉箭头。头部换成「已选 n 项」+ 置顶 / 归档 / 删除 + 退出；右键已选行弹批量菜单，只提供置顶 / 取消置顶、归档、删除会话…。Esc 退出多选；Delete 弹批量删除确认；搜索词变化、切视图、点标签胶囊等退出多选。折叠 / 收起分叉 / 显示更多让已选行不可见时，自动从选择集合裁掉。
- **批量动作**：归档走统一 8 秒撤销 toast（任务和历史会话共用，撤销恢复整批，到点逐项提交）；删除逐项执行、只弹一条汇总错误；置顶逐项调 `/pin`，纯历史会话先恢复成任务，只有所选任务都已有会话 id 时可用。
- **标签继承**：分叉（会话树 `forkTask` / `forkEntry`、会话分叉）和回溯换新会话文件（`is_rewind_switch`）时，源会话的标签复制给新会话一次；目标已有条目（包括空列表）不覆盖，之后两边各自独立修改。`pool.runners` 的 `persist_session_file_locked` 与 `history` 的 fork 路径都接同一份 `inherit_tags`。
- **手动行顺序**（`itemOrder`，`SidebarOrganize.itemOrder`）：路径文件夹（`path:<文件夹 key>`）、语义文件夹（`semantic:<文件夹 id>` 和 `semantic:__uncategorized`）、标签视图（`tags:all`）里，按住行拖动可在同一分组、同一父行下互换兄弟顺序（搜索 / 多选 / 重命名时不启用；跨父行不接）。语义视图另外允许跨文件夹自由拖拽：拖到另一个文件夹的会话行上 = 改归属并插到该行前 / 后（`moveSemanticSession` 一次写盘，旧分组里的这条 key 一起清掉）；拖到任意文件夹头或该文件夹空白处 = 改归属并排到目标文件夹最前，收起的文件夹落点成功后自动展开；目标可以是嵌套子文件夹、父文件夹或空的「未分类」（行还没有会话 id 的任务不能跨文件夹改归属）。路径视图仍不允许跨真实文件夹拖拽。拖拽用 pointer 事件实现（行主体按下 → 移动超过 5px 进入拖拽 → 松手提交，数据行设 `draggable={false}`），因为 Windows WebView2 上 Tauri 的 drag-drop 处理器会拦截页面 HTML5 DnD；拖拽后 180ms 内抑制点击以免顺带打开会话。拖拽源 / 目标用行 key（有会话是 `sid:<会话 id>`，还没有会话的任务是 `tid:<任务 id>`；会话 id 不随任务 / 历史行变化）。落盘走 `setSidebarItemOrder(groupKey, order)`，返回完整快照；行顺序存在 `itemOrder` 里，没有记录的组照旧按置顶 + 最近活动，新出现且未记录的行排在最前。最高 500 个分组、每组 5000 项，主进程校验 / 去重 / 坏记录丢弃；删除语义文件夹会清掉对应分组顺序。
- **清理**：`listSessions` 扫描会话目录后调 `SidebarOrganizeStore::prune_sessions`，删掉不存在会话的归属 / 标签、字典里不再被引用的标签，以及 `itemOrder` 里指向不存在会话的 `sid:` key（文件没变化不写盘）。
- **持久化**：`userData/sidebar-organize.json`，`version: 1`，字段 `folders[{id,name,parentId}]`、`sessionFolders`、`tags`、`sessionTags`、`itemOrder`。写入先在快照副本上改，原子写盘成功后才替换内存；失败回滚并报错。坏文件拒绝加载，不覆盖（严格模式）。
- **外壳状态持久化**：`folderOrder` / `pinnedFolders` 存在 `userData/window-state.json` 的 `shell` 字段（`ShellState`）；`setShellState` 和读取各校验一次：数组、每项非空且不超过 `limits.folderKeyMaxChars`（4096）、不重复、最多 `limits.folderOrderMax`（500）个；旧文件没有 `pinnedFolders` 按空列表读，不影响 `folderOrder`。
- **Electron 兼容**：`ShellState.historyOrder` 字段保留（旧版读写兼容），界面不再更改它；侧栏视图 / 展平写入新的 `sidebarView` / `sidebarFlatten`。

## 为什么这样

- 元数据放 studio 自己的 `userData`，不写 `~/.omp`：不破坏与终端 omp 共用目录的边界。
- 标签继承只发生在任务生命周期里的分叉 / 回溯换文件这两个「同一工作产生新会话文件」的点，避免每次保存会话文件重复覆盖目标标签。
- 标签编辑对话框里输入框尚未回车的名字在点「保存」时也一起提交（`organize-dialogs.tsx` 的 `save` 合并 draft 并做同样的长度 / 数量校验）：只按 Enter 才加入会让输入后直接点保存的用户以为设置没成功。
- 文件夹 / 标签上限与校验在主进程（`src-tauri/src/features/sidebar_organize.rs`）和共享模型 / 界面各做一层：主进程是不可信输入的最后防线，界面层提前给出就地校验。
- 默认文件夹固定第一且不进 `folderOrder`，老用户的 `folderOrder` 不需要迁移；默认文件夹也不参与置顶 / 更早。
- 置顶 / 更早只按文件夹活动和任务状态分段，`moveFolder` 把同一段的新顺序填回各 key 在存储里原来的位置，别的段和隐藏项目原地不动，避免一次活动把用户拖过的顺序洗掉。

## 代码位置

- 契约：`src/shared/ipc.ts`（`SidebarOrganize`、`SemanticFolder`、`SidebarView`、9 个侧栏整理命令、`ShellState.sidebarView/sidebarFlatten/folderOrder/pinnedFolders`）。
- 纯逻辑：`src/shared/ui/sidebar-model.ts`（`buildPathFolders`、`buildSemanticFolders`、`buildTagsItems`、`buildRecentItems`、`buildArchived`、`moveFolder`、`sectionFolders`、`togglePinnedFolder`、`normalizeTag`、`tagKey`、`orderKeyOfItem`、`moveKeyInOrder`、`rangeKeys`、`toggleKey`、`pinTarget`、`canPinItems` 等）。
- Rust：`src-tauri/src/features/sidebar_organize.rs`、`shell_state.rs`、`commands/app.rs` 校验、`tasks/pool.rs` / `tasks/runner.rs` 标签继承、`features/history.rs` prune。
- 界面：`src/renderer/src/features/sidebar/`（`Sidebar.tsx`、`HistorySection.tsx`、`FolderGroup.tsx`、`use-sidebar-menus.tsx`、`StatusDot.tsx`、`SemanticFolders.tsx`、`TagBar.tsx`、`TagChips.tsx`、`TaskRow.tsx`、`ItemRow.tsx`、`organize-dialogs.tsx`、`batch-actions.ts`、`archive-store.ts`、`delete-session.tsx`、`sidebar.css`）。

## 测试

- Rust：`cd src-tauri && cargo test sidebar_organize`、`cargo test shell_state`、`cargo test shell_state_validates_pinned_folders`、`pool` / `runner` / `history` 相关单测（标签继承、回溯换文件、prune）。
- 前端：`npm test`（`test/sidebar-model.test.ts` 的置顶 / 更早分段与 `moveFolder`、`test/sidebar-organize-model.test.ts` 等模型纯函数、组件 / store 测试）。
- 真实界面：`test/parity/sidebar-organize-smoke.mjs`（隔离 userData / agent 目录的合成会话，经 CDP 驱动真实 Tauri 界面：视图切换 / 路径文件夹整体 pointer 拖拽排序与默认固定 / 语义文件夹 CRUD 与归属 / 语义文件夹整体 pointer 拖拽（根级排序、移入子文件夹、嵌套兄弟排序、嵌套拖到根级）/ 语义文件夹计数（含 0 与嵌套递归）/ 语义文件夹行真实鼠标 pointer 拖拽排序（含跨文件夹：行上插入、文件夹头移入、嵌套与父文件夹、空的未分类）/ 标签编辑筛选与多行彩色哈希标签片 / 展平 / 多选 Ctrl+Shift / 批量菜单 / 归档撤销 / 归档视图 / 重启持久化）。
- 对照审计：`node test/parity/audit.mjs`（新增文件和 9 个命令已登记在 `test/parity/allowlist.json`）。

## 未验证 / 限制

- 标签没有全局重命名。文件夹拖拽与行拖拽排序在搜索、多选模式和重命名输入时不启用；同一文件夹内跨分叉父行不互换（跨文件夹拖拽不受原父行限制）；尚未会话化的任务行不能跨文件夹改归属。
- 真实 omp 分叉 / 回溯换会话文件路径由 Rust 单测覆盖；真实 omp 冒烟只验证发 prompt 事件流与标签继承挂点，不跑完整对话树交互。
