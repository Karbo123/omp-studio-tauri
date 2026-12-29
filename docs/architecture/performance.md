# 性能：怎么量、怎么比

界面层面的性能规则（只动 `transform` / `opacity`、循环动画只放 HTML 盒子、不写 `:has()`、`content-visibility`、计时器）在 `docs/design/spec.md` §2.6「性能规则」和 §5.4 第 6、8 条；对话区的 `content-visibility` 在 [conversation.md](conversation.md)；主进程合批的计时在 [tsp-migration.md](tsp-migration.md) §7「批次」。这里写怎么量。

## 已经由检查拦住的

- 按需加载的视图用 `ui/lazy-view.ts`，不用 `React.lazy` + `Suspense`（oxlint `no-restricted-imports` / `no-restricted-properties`）：Suspense 从 fallback 换成内容时要等上次显示 fallback 之后满 300ms，chunk 早就载好也一样（2026-10-27，命令面板首开 17 → 318ms）。
- 对话区、侧栏的样式表不写 `:has()`（`scripts/check.ts` 的 `css-has`，`tsp.css` 里两处在允许清单里并写了原因）。
- 根元素（`#app`）属性上挂的选择器不以 `> *` 结尾（`css-app-child-wildcard`）：`#app[data-sidebar] .sidebar-column > *` 让属性一变整页重算样式（37ms → 3ms）。
- 渲染进程整秒显示的计时不用固定 1000ms 的 `setInterval`（`interval-1000`），用 `useNow(enabled, anchor)` 对齐到计时起点。

## 量之前

- **在长对话里量**（上千个块、约 2 万个元素），不凭短对话的手感：短对话里样式重算、排版都只有几毫秒，看不出来。
- **对比要交错跑**：同一份构建、同一台机器，两组快照交错（A、B、B、A…）比较，不拿分开两批跑的数字比；结论写明场景和轮数。同一个提交分两批测，启动时间能差 22–46%；交错跑的同提交两组 150 个指标零误判（2026-10-27）。
- **每项改动在真实应用里跑一遍再决定留不留**，凭推理加的优化常常不赚：实测 `app://` 开 `codeCache` 后热启动反而慢 6%，主进程压缩对启动没有可测的影响，跨任务合并 TSP 批次让 IPC 消息少了 63% 但 CPU 没变，所以这三项都不做。

## 卡顿和空闲 CPU

- 不只看 CPU% 和帧率（多任务卡顿时 CPU 只有 2–4%、帧率 144）。用 CDP trace（`devtools.timeline` + `disabled-by-default-devtools.timeline.invalidationTracking` + `blink.animations`）数 Layout / 样式重算的次数和原因：一次 15 秒的 trace 里排版 2170 次，来源是 SVG 动画，挪到 HTML 盒子后 257 次（2026-10-25）。
- **查空闲占 CPU**：不在页面里挂 `requestAnimationFrame` 数帧，它本身就让主线程每帧都跑，会把真正逼主线程出帧的东西盖住。用 CDP `Tracing` 不加任何输入录 3 秒，数 `ProxyMain::BeginMainFrame`，再看 invalidationTracking 里每帧是谁失效（2026-10-28：设置页上每秒 400 多个主线程帧，来源是停着的对话里一个转圈的工具卡）。
- 循环动画的目标必须是 HTML 元素：SVG 里的元素和 `<svg>` 自己的 transform / opacity 动画在 Electron 44 里都交不给合成器（trace 里 `compositeFailed`），只把 transform 从 `<circle>` 挪到 `<svg>` 上没用。放在 `content-visibility: hidden` 里的循环动画同样交不给合成器。这一条没有检查脚本，评审时看。
- 例外：图标形变（`ui/MorphIcon.tsx`，morphicons）在主线程逐帧改 SVG `<path>` 的 `d`，只在状态切换后的几百毫秒里跑。所有图标共用 morphicons 模块里的一个 `requestAnimationFrame` 循环（同时在变的图标都在这一帧里写），最后一个停下就取消，空闲时不出帧。不要拿它做循环或常驻的动画。
- 交给合成器的动画也不是免费的：渲染进程只要出一帧（流式输出时每帧都出），每个在跑的 CSS 动画元素都要重算一次样式。状态行的 π（`PiWriteMark`）改成一张 canvas 按设备像素每帧重画（每格不透明度按时间算，只在帧号变化时画；减少动效时画满格静态），不再让 26 格各自做 opacity 动画；骨架占位的扫光（`ui/Skeleton` / `.ui-skeleton-list`）只扫 8 遍后停住，读失败时骨架一直留着也不持续占合成器。Electron 版 2026-12-11 实测 π 改 canvas 后短对话流式渲染进程 CPU 降约 20%、样式重算降约 60%；Tauri 版沿用同一思路。
- 单个 DOM 改动的代价：Playwright + CDP `Performance.getMetrics` 看样式 / 排版耗时，再对改动强制读一次 `offsetHeight` 计时。
- 侧栏、面板的开合不要过渡 `width`：主区每帧变宽，整段对话每帧重排（1100 宽的窗口里一次开合排版 60ms+）。当前按所有者要求主区逐帧变宽变窄时，开合期间用 `ui/pane-motion.ts` 占住：对话区 Observer（吸底、滚动条、`Clamp`、状态条、表格、对话线、布局过渡）只在结束后量一次；背景图 `.panel-backdrop` 冻结成固定像素尺寸（见 themes.md），否则整张插图每帧重栅格化。
- 切任务缓存视图：不活跃的 `TspView` 用 `data-inactive`（`display:none`），不要给它挂 `data-parked`——`data-parked` 的 `visibility:hidden` 是继承属性，摘掉会让上千节点整棵重算样式（实测 20ms+）；隐藏视图的 `useColumns` / `useStickToBottom` 按 `inactive` 停掉，切回时恢复保存的滚动位置。输入框不播 `view-in`，当前标签滚进视野用 `requestAnimationFrame` 挪到绘制后。
- 主进程限速、合批或逐帧动画不写 `setTimeout(16)` / `setInterval(16)`：Windows 上按系统时钟格（约 15.6ms）对齐，实际要等约 31ms。合批用 `src/main/platform/batch-timer.ts`，逐帧动画写 10ms。动画"不明显"时先把每一帧的时间和值打出来看。
- **超大历史会话切 tab**（2026-12-29 实测，真实数据：301 个会话文件 / 904MB，单个打开标签 235MB、88.7MB、61.6MB、39.8MB、7.4MB）：88MB 会话的压缩前历史有 175 条历史消息、813 个历史工具节点、1500+ KaTeX，**未优化时直接挂出约 10 万 DOM 节点**，每次切回都重建整棵历史树（父 `InlineSurface` 重渲染 + 未 memo）；同时历史里每个 `PathText` 各自调 `resolvePathLinks`，单次切 tab 发出约 **2476 个 IPC**，把 6 条 IPC 连接打满，`openTask` / `getTspHistory` 被排队 10s+；侧栏还按 `selectedTaskId` 同步重算 301 个历史会话的列表。处理：
  - `markdown/PathText.tsx` 按任务把 `resolvePathLinks` 合批（每批最多 64 条，`setTimeout 0` 合并同轮 effect）并缓存结果；实测滚到 88MB 历史顶部时 49 个路径链接只发 **2 个** `resolvePathLinks`。
  - `features/tsp/PreCompactionHistory.tsx` 用 `memo`、按 4 条 / 12000 字符分块，离屏块只留估算高度的占位，`IntersectionObserver`（`rootMargin: 300px 0px`）进入视口附近才挂 React 子树；挂过的块不卸载。88MB 会话初始仅 291 个 DOM 节点（93 个历史占位块），滚到顶部只挂 2 块（675 节点）。压缩前历史里的文字只有已挂载的块能被 Ctrl+F 找到（与折叠工具卡片同为“只找页面里有的文字”）。点击对话线 / 大纲 / 会话图跳到尚未挂载的历史消息时，经 `history-reveal.ts` 注册表找到所在分块，强制挂载占位块并用它先滚到附近，真实卡片出现后再由 `ConversationLine` 的 `jump` + `holdLanding` 把目标消息对到视口顶部（不会因为 `[data-id]` 暂时不存在而静默不跳）。
  - `features/sidebar/Sidebar.tsx` 外层订阅 `selectedTaskId` 并用 `useDeferredValue`，切 tab 先渲染对话和顶栏，侧栏选中态/自动展开随后在后台补。
  - `src-tauri/src/tasks/pool.rs::open_task` 只读一次 runner 状态，不再对 `starting` 的任务重复调 `runner.start()`（避免第二个 `openTask` 等 11s 堵住 IPC）。
  - 结果：88MB 会话缓存视图切回点击处理约 **61ms**（事件总长 104ms，最大帧间隔 82ms），切走约 17ms（事件 56ms）；之前点击处理约 2s、最大帧间隔 3.4s。**首次打开未启动的 88MB 任务仍约 14s 才收到 TSP**，那是 omp 启动并加载 88MB 会话文件的时间，不是渲染进程/DOM；要缩短只能做后台预热或持久化快照缓存。
- **换页动画"没有了"先看 GPU 进程**：主线程 JS 只有几毫秒、LoAF 里也没有脚本，帧却断了几百毫秒时，CDP trace 带上 `gpu`、`cc`、`viz` 看 GPU 进程的 `RasterDecoderImpl::DoEndRasterCHROMIUM`。设置页的主题画廊曾因 16 张带模糊滤镜的 SVG 每次打开卡 300–550ms，200ms 的淡入整段被吞（2026-11-04，[themes.md](themes.md)「主题画廊的缩略图」）。带滤镜的 SVG 不要成批当背景图用。
