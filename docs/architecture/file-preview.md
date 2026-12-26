# 文件预览与右键菜单

侧栏文件区、预览面板、对话中的文件链接和本地图片共用主进程的文件分类、大小限制与实际路径校验；界面见 [spec 4.27](../design/spec/4.27-file-preview-pane.md)。

## Tauri 移植

Rust 实现：`src-tauri/src/features/files.rs`（命令）、`src-tauri/src/previews.rs`（自定义协议和图片/网页登记）、`src-tauri/src/window_state.rs`（窗口位置，不属于文件预览）。

自定义协议地址按平台不同：Windows 是 `http://studio-preview.localhost/<token>/` 和 `http://app.localhost/@backdrop/<name>`，其它平台是 `studio-preview://localhost/<token>/` 和 `app://localhost/@backdrop/<name>`。渲染进程用 `previewUrl(token)` / `backdropUrl(name)`（`src/shared/ipc.ts`）拼地址，不自己写 scheme。协议 handler 同时认 Electron 版的 `studio-preview://<token>/`。

文件右键菜单用 Tauri 原生菜单（复制路径 / 在文件管理器中打开），点击事件由 `lib.rs` 的 `on_menu_event` 转给 `features/files.rs`。`getPathIcon` 暂时返回 null：Tauri 没有 Electron 的 `app.getFileIcon`，对话路径链接会退回内置图标。

## 工作区读取

`files.rs` 按 `ProjectFilesTarget` 查任务、项目或默认文件夹。相对路径和明确指定的额外根只在当前根内解析。任务文件的绝对链接未指定额外根时，在任务目录和已加入的工作区目录中匹配；返回的 `PreviewFile.root` 供后续打开、定位使用。

自动匹配额外根后，界面保留原绝对路径用于打开和定位。`openTaskFile` / `revealTaskFile` 也按同一规则解析：相对路径按 `root` 下标取任务根；绝对路径在任务目录和所有已加入工作区根里找归属根，再经 `resolve_inside` + `canonicalize` 检查，目录移除、下标重用时不能打开另一目录的同名文件。此前两个命令只接受相对路径，导致从对话链接打开的内部文件（返回绝对路径）点“用默认应用打开 / 在文件夹中显示”报错。

图片读取不返回内容：位图给主进程登记的 `previewUrl(token)` 地址，`<img>` 从协议按流读文件；svg 给 data URL。协议只认登记过的 token，取图时再核对实际路径和大小，见 [security.md](security.md)「文件预览的位图」。

## 内置 PDF 阅读器

`PreviewFile.kind = "pdf"`：`files.rs` 对 `.pdf` 不再按二进制拒绝，上限 100 MB（`PREVIEW_PDF_MAX_BYTES`）；`preview_at` 把实际路径登记进 `previews.rs` 的文档表（最多 64 条，同样只存路径），返回 `pdfUrl` 和 `modifiedAt`（Unix 毫秒）。协议每次请求现读现关、不持有文件句柄，所以阅读器开着时覆盖 / 重命名文件不会被锁；取文件时重新核对路径、普通文件和大小。PDF 响应带 `Content-Type: application/pdf`、`Cache-Control: no-store`、`X-Content-Type-Options: nosniff`，并且只对应用来源回 CORS（含 `OPTIONS`），见 [security.md](security.md)「文件预览的 PDF」。

渲染进程的阅读器是 `features/file-preview/PdfViewer.tsx`，由 `PreviewPage` 用 `React.lazy` 动态引入（pdf.js、worker、样式和 `cmaps` / `standard_fonts` 只在打开 PDF 时加载；`vite.config.ts` 的 `pdfjsAssets` 插件在开发时从 node_modules 提供这些静态文件、构建时拷贝到 `dist/pdfjs-assets/`）。底层用 pdf.js 的 `PDFViewer` 负责连续滚动、文本层、标注外链和全文搜索；Studio 自己的 UI 包括：工具栏（侧栏开关、页码跳转、缩放 / 适应宽度 / 适应整页 / 旋转、搜索）、缩略图与目录侧栏、密码输入、Ctrl+滚轮缩放、`←/→` 翻页和 `Ctrl+F` 搜索。PDF 里的外链拦截后交 `openExternal`，不让 WebView 导航。

**新版检测**：`previewFileVersion(target, path, fromLink)` 只读磁盘元数据（大小 + 修改时间），不读内容、不分配 token；它按打开时的同一目标 / 根 / 链接规则解析路径（目录外链接按任务 ID 校验后检查该绝对路径）。阅读器在新 `pdfUrl` 加载完成后每 1.2 秒（以及窗口重新聚焦 / 页面可见时）检查一次；大小或修改时间变化时在正文上方显示「PDF 有更新版本」，文件被移走则显示缺失提示，用户点「重新加载」后 `PreviewPage` 重新走 `readPreviewFile` / `readLinkedPreviewFile` 拿到新 `pdfUrl`（新 token）与新基线，阅读器保留当前页码、缩放和旋转。不自动刷新，避免打断阅读；加载失败或密码错误在浮层里提示（密码用 `onPassword` 回调，错误重试）。

**头部与展开查看**：PDF 页面不画第二条文件名栏（`PreviewPage` 的 `.file-preview-bar` 对 PDF 隐藏，文件名只在顶部预览标签页里；加载中同样不先闪一条栏）。「用默认应用打开」「在资源管理器中显示」两个按钮移到 PDF 工具栏最右端（与之前相同的 IPC 和可见条件），旁边新增展开按钮：

- 停靠右栏时按展开：`expanded-preview-store.ts` 记下当前预览面板键和当前预览标签 id，`App` 把右侧预览面板收起，主区域渲染 `ExpandedPreview`（复用同一份 `PreviewPage` / PDF 阅读器代码；TSPView 设为 parked，保留对话 DOM 与滚动位置）。
- 顶栏 `TaskTabs` 在任务标签旁增加一个同级的 PDF 标签（文件图标 + 文件名 + 收起 ×，激活态使用和任务标签相同的选中描边）；点会话标签、草稿标签、切换任务、进设置、关闭预览标签或按 `Ctrl+W` 都会自动收起回右侧预览。
- 再按展开按钮（或顶栏 PDF 标签的 ×、Esc）回落为右栏停靠视图。切换时 `PdfViewer` 按预览标签 id 在内存里记住页码、缩放、旋转、侧栏状态（最多 40 个），回来时恢复；文件内容仍重新通过 IPC 读取（元数据）并由协议按需拉取字节。
- 工具栏紧凑布局（按钮 24px、分组间距收紧，旋转状态改由旋转按钮高亮与提示表示）保证默认右栏宽度下所有按钮保持一行。

## 文件链接直接预览

主窗口的显式文件预览入口调用 `readLinkedPreviewFile(taskId, path)`，直接预览链接指向的本机文件，包括任务工作区以外的文件；不显示授权或文件选择框（所有者定，2026-11-16）。这个接口允许主窗口请求读取目录外的单个本机文件，主进程不把渲染进程的调用视为可验证的用户点击。

- 任务必须存在；相对路径按任务目录解析。词法上落在任务目录或已加入的工作区里就走工作区读取（符号链接越界照常拒绝），否则按父目录和文件名只读这一个文件。
- **会话内部路径 `local://`**：omp 的每个会话在 `<会话文件去掉 .jsonl>/local/` 有自己的挂载目录（例如 “Approve and execute” 开的构建会话把计划书复制到这里，`mode_change.data.approvedPlanFilePath = local://<文件>`）。`resolvePathLinks`（`src/shared/path-links.ts` 识别、`files.rs` 解析）只用**当前任务的当前会话文件**定位这个 `local/` 根，不跨会话共享；`local://<相对路径>` 会先 URL 解码、拒绝绝对路径 / 盘符 / `..` / NUL，并校验解析后的真实路径仍在 `local/` 根内，越界或缺失返回 `missing`。解析出的绝对路径走 `readLinkedPreviewFile` 的目录外单文件预览（只读、不进工作区）；`openHref` 对 `local://` 链接先调 `resolvePathLinks`，再打开预览。
- 原路径读出来是"文件不在"时按路径尾段找（`matchPathSuffix`，`main/files/project-files.ts`）：模型常写别的克隆、旧 worktree 的绝对路径，或起点不对的相对路径。在任务目录和已加入的工作区的 `@` 补全索引里，从最长尾段往短试，第一档有命中时恰好 1 个就预览它（返回它的真实路径），多个不猜；至少对上两段，链接只有文件名时才按文件名找。索引只含 git 跟踪和未忽略的文件、不含带空白的路径（同 `@` 补全），这些文件找不到时照常是"文件不在"。只在原路径不在时才找，不会把存在的文件换成别的。Windows 上 `/C:/x` 按 `C:/x` 读。
- 请求路径和解析后的实际路径均拒绝网络、设备、盘符相对路径和 NUL。文件读取沿用实际路径检查、分类和大小限制。
- 返回路径始终是解析后的绝对路径；已加入的根保留 `root`，目录外内容标记 `external: true`、`canOpen: false`。不加入工作区、不枚举父目录、不保存授权缓存，预览工具栏不提供目录外文件的系统默认打开和定位。切换文件或关闭面板时忽略旧的异步结果。
- 原 `readPreviewFile`、`listDirectory` 和自动本地图片读取仍限制在工作区内。显式预览允许读取目录外单文件，不给 agent 新增工作区，也不自动读取兄弟文件或邻近资源。
- HTML 继续使用原有隔离协议与 sandbox，Markdown/HTML 不能借预览读取旁边的资源。
- **回答里的本地网页用系统浏览器打开**：`openLinkedHtml(taskId, path)` 复用 `readLinkedPreviewFile` 的路径规则（相对路径按任务目录解析、拒绝网络 / 设备 / 盘符相对路径和 NUL），`canonicalize` 后再查一次本机路径，只接受扩展名为 `.html` / `.htm` 的普通文件，交 `open::that` 给系统默认浏览器；其它类型拒绝。只在用户点 web 卡片上的浏览器按钮时调用；不读内容、不加入工作区。Rust 单测 `linked_requested_path_rejects_network_and_drive_relative_paths` 守着链接路径校验。

文件树缓存按任务和根下标保存；普通界面移除目录或 `/remove-dir` 会重置所选根。若 omp 独立重排目录、但根下标未变，文件树可能需要手动刷新。

## 文件右键菜单

文件树中的文件/目录，以及对话中的本地文件链接使用同一个原生菜单，仅包含“复制路径”和“在文件管理器中打开”（所有者定，2026-11-16）。

`showFileContextMenu` 按目标目录解析本机路径。右键本身不读取内容；用户选菜单项后，复制完整路径，或用 `showItemInFolder` 在系统文件管理器中定位文件/目录，不执行默认关联程序，也不枚举或预览目录内容。菜单路径同时接受链接解出来的绝对路径（如 Markdown 里的 `file:///D:/…`）：先按任务根转成相对路径，再走原有的越界校验；根外路径仍拒绝。

验证覆盖 `test/file-preview-actions.test.ts`、`test/workspace-dirs-roots.test.ts`、`test/task-file-path.test.ts` 和文件面板/预览的 e2e。原生菜单弹出及 Explorer 在 e2e 中替换为受控实现，保留真实 IPC、文件读取、菜单回调和剪贴板。PDF 阅读器的真实应用验收在 `test/parity/pdf-viewer-smoke.mjs`（隔离 userData、release exe、CDP：渲染 / 去掉 PDF 文件名栏并把打开与显示文件夹按钮移进工具栏 / 缩略图 / 目录 / 搜索 / 旋转 / 展开到主区域与顶栏 PDF 标签 / 收回并保留页码 / 点会话标签退出展开 / 不锁文件覆盖 / 新版提示与重新加载 / 移走与移回提示）。
