# 浏览器面板：右栏的网页，也是 omp 用的浏览器

每个任务一个页面，显示在右栏（spec §4.29）。同一个页面也是这个任务的 omp `browser` 工具用的浏览器：AI 操作的就是面板里这一页，用户看得见，登录状态共用。

## 结构

```mermaid
flowchart LR
  R[渲染进程 BrowserPanel<br/>占位区位置] -- placeBrowser / navigateBrowser / browserAction --> M[features/browser.rs]
  M -- 子 WebView2 --> W[主窗口]
  O[omp 进程<br/>Puppeteer] -- CDP over WebSocket<br/>127.0.0.1 随机端口 + token --> S[features/browser_cdp.rs]
  S -- CallDevToolsProtocolMethod --> W
  S -- browserState / browserConnected --> R
```

- `src-tauri/src/features/browser.rs`：每个任务一个 `tauri::Webview` 子页面。地址栏、导航、前进后退、`covered` / 关闭和页面状态事件在这里；页面按需创建，面板关了或任务结束时销毁。
- `src-tauri/src/features/browser_cdp.rs`：每个任务一个只听 `127.0.0.1` 的 HTTP + WebSocket 口。自己实现最小的 RFC 6455 服务端，不依赖额外运行时；把 Puppeteer 的 tab/page 模型转成 WebView2 的 CDP。
- `src-tauri/src/tasks/pool.rs`：任务启动时向 `browser_cdp::endpoint` 要口，写 `--config` overlay 并设置 `STUDIO_BROWSER_CDP`；任务关闭 / 归档 / 删除时清掉口、页面和 overlay。
- 渲染进程 `src/renderer/src/features/browser/`：`BrowserPanel`、`BrowserToggle`、`browser-store.ts`。

## 页面生命周期

1. 任务启动：`build_launch` 为任务启动 CDP 口（Windows），生成 `userData/browser-overlays/<taskId>.yml`：
   ```yaml
   browser:
     cdpUrl: http://127.0.0.1:<port>
   ```
   同时设置 `STUDIO_BROWSER_CDP`。omp 进程带 `--config` 读这个 overlay，`browser` 工具就连到本任务的页面。overlay 是进程级覆盖，不写用户的 `~/.omp` 配置。
2. omp 第一次连上 WebSocket：`ensure_page` 创建 1024×768 的子 WebView2，显示它，订阅 WebView2 的 CDP 事件，再发 `browserConnected`。渲染进程收到后打开浏览器面板，`placeBrowser` 把页面移到占位区。
3. 面板关掉（`placeBrowser(null)`）：销毁子 WebView2，给已连接的 CDP 客户端发 `Target.targetDestroyed` 并断开它们；CDP 口保留，omp 下一次连接会重新建页面。
4. omp 关掉它自己打开的页面（`browser.close` 的 `Target.closeTarget`）：和面板关掉一样销毁页面并通知客户端，另外发 `browserClosed` 让渲染进程收起面板；CDP 口保留，omp 下次连接会重新建页面。
5. 任务关闭 / 归档 / 删除 / 应用退出：CDP 口、子页面和 overlay 一起清掉。

**为什么要先显示页面**：WebView2 在隐藏状态下 `Page.captureScreenshot` 不返回（2026-12-11 实测，1×1 和 1024×768 都超时）；显示后同一命令正常返回。现在隐藏页收到 `Page.captureScreenshot` 时，截图桥把子 WebView 临时移到窗口外（-10000,0）显示，截完隐藏（`browser.rs::capture_visible`，`browser_cdp` 串行化），面板状态不变；面板打开时保持正常显示。面板被菜单等暂时挡住（`covered`）时只隐藏，不销毁。

## CDP 转接

Puppeteer 25 用 Chrome 的 tab 目标模型（每个页面一个 `tab` 目标和一个 `page` 目标）：

1. `GET /json/version` 拿 `webSocketDebuggerUrl`（路径带只在这里给出的随机 token）；`/json`、`/json/list` 也返回同一个 page 目标。
2. 根会话：`Target.setDiscoverTargets`、`Target.setAutoAttach` → 发 `attachedToTarget`（`tab`）。
3. tab 会话：`Target.setAutoAttach` → 在 tab 会话下发 `attachedToTarget`（`page`）；`Runtime.runIfWaitingForDebugger`。
4. page 会话的命令转给 WebView2 `CallDevToolsProtocolMethod`；WebView2 给出的子会话（iframe 等）用 `CallDevToolsProtocolMethodForSession` 转发，子会话 id 原样透传。
5. WebView2 的页面事件按各客户端自己的 page 会话 id 改写后转发；`Target.*` 事件也订阅并透传。
6. `OMP.claimTarget` 回 `-32601`；`Browser.close`、`Page.close`、`Target.createTarget` 等一律拒绝：页面归应用所有，只有一个页面。**例外（所有者要求，偏离参考版）**：`Target.closeTarget` 对 omp 自己打开的页面（它发过 `Target.createTarget`）真的关——销毁子 WebView、给客户端发 `targetDestroyed`、发 `browserClosed` 让界面收起面板，回 `{"success": true}`；用户的页面（omp 没打开过）和别的目标照旧拒绝（`'Target.closeTarget' is not allowed in the omp-studio browser`）。

## 安全

- CDP 口只 bind `127.0.0.1`；请求必须带正确的 `Host`，`Origin` 只能是本口（浏览器页面发起的请求会被挡），WebSocket 路径带随机 token。token 只经环境变量和本任务的 overlay 交给这个任务的 omp。
- 子页面拒绝所有权限请求；只能导航到 http/https/`about:blank`。
- 子页面通过 `with_environment` 复用主 WebView 的 WebView2 环境（同一个 profile / 浏览器进程；也让带 `WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS` 的自动化录制 / 调试启动能正常创建子页面）；应用主页面只加载本地 `app://`，不把远程页面放进主 WebView。需要彻底隔离时再给浏览器页面单独的 WebView2 data directory。

## 平台

原生 CDP 目前只有 Windows WebView2 实现。`browser_cdp` 的 HTTP/WebSocket、目标模型和生命周期是跨平台的；macOS / Linux 的 `call_webview` 返回明确错误，`build_launch` 在这些平台不设置 CDP 口，用户仍可正常用浏览器面板。以后接 WKWebView / WebKitGTK 时只替换 `call_webview` 和事件订阅。

## 测试

- `cargo test --lib features::browser_cdp`：WebSocket 掩码 / 分片 / 服务端帧和 HTTP 请求解析；`close_target_only_closes_pages_omp_opened` 钉住关闭规则（只放行 omp 自己打开的页面）。
- 真实 omp 19.4.8 + Puppeteer 25.18.1（2026-12-11）：临时任务带 overlay，`omp -p "用 browser 打开 https://example.com 并报告标题"` 返回 `Example Domain`；同一页面 CDP `Runtime.evaluate` 和 `Page.captureScreenshot` 通过。
- 真实 omp 的 `/btw`、TSP 任务和界面回归仍按 `docs/architecture/testing.md` 的方式跑。
