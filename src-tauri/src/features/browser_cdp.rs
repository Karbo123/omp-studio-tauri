// 浏览器面板的 CDP 桥：omp 的 browser 工具连这里，命令转到任务的 WebView2 页面。
// 目标是照 Chrome 的形状给 puppeteer 一个 `tab` 目标和一个 `page` 目标；行为对齐 Electron 版
// src/main/browser/cdp-bridge.ts + cdp-server.ts：只认一个页面、拒绝任何 Origin、每个回复带请求的 sessionId、
// 会关页面 / 浏览器或另开页面的命令一律拒绝。只监听 127.0.0.1，路径带一次性 token。
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, OnceLock};
use std::time::Duration;

use base64::Engine;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sha1::{Digest, Sha1};
use tauri::{AppHandle, Manager};
use uuid::Uuid;

use crate::features::browser;

#[cfg(windows)]
use webview2_com::Microsoft::Web::WebView2::Win32::{
    ICoreWebView2DevToolsProtocolEventReceivedEventArgs2, ICoreWebView2_11,
};
#[cfg(windows)]
use webview2_com::{
    take_pwstr, CallDevToolsProtocolMethodCompletedHandler,
    DevToolsProtocolEventReceivedEventHandler,
};
#[cfg(windows)]
use windows_core::{Interface, HSTRING, PCWSTR, PWSTR};

const CHROME_VERSION: &str = "120.0.0.0";
const V8_VERSION: &str = "12.0";

struct CdpServer {
    url: String,
    port: u16,
    token: String,
    bridge: Arc<Bridge>,
    stop: Arc<AtomicBool>,
}

static SERVERS: OnceLock<Mutex<HashMap<String, Arc<CdpServer>>>> = OnceLock::new();

fn servers() -> &'static Mutex<HashMap<String, Arc<CdpServer>>> {
    SERVERS.get_or_init(|| Mutex::new(HashMap::new()))
}

struct Client {
    tx: mpsc::Sender<String>,
    socket: TcpStream,
    discover: bool,
    auto_attach: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SessionKind {
    Tab,
    Page,
}

struct Session {
    client: u64,
    kind: SessionKind,
}

/// 协议层的错误：`code` 是 CDP 错误码；转发页面失败统一 -32000。
struct CdpError {
    code: i64,
    message: String,
}

impl CdpError {
    fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    fn forward(message: impl Into<String>) -> Self {
        Self::new(-32000, message)
    }
}

/// 会关掉页面或浏览器、或另开页面的命令：面板里的页面归用户，omp 只能用、不能关；不管从哪一级发来都不执行。
const BLOCKED_METHODS: &[&str] = &[
    "Browser.close",
    "Browser.crash",
    "Browser.crashGpuProcess",
    "Page.close",
    "Page.crash",
    "Target.closeTarget",
    "Target.disposeBrowserContext",
];

/// `Target.closeTarget` 的处置：omp 自己打开的页面真的关（所有者要求的行为，偏离参考版）；其余照旧拒绝。
#[derive(Debug, PartialEq)]
enum CloseTarget {
    Close,
    Refuse,
}

/// 参考版一律拒绝关闭（"面板里的页面归用户，omp 只能用、不能关"）；这里只放行 omp 自己打开的页面。
fn plan_close_target(
    target_id: Option<&str>,
    tab_id: &str,
    page_id: &str,
    has_page: bool,
    omp_opened: bool,
) -> CloseTarget {
    let ours = target_id == Some(tab_id) || target_id == Some(page_id);
    if has_page && omp_opened && ours {
        CloseTarget::Close
    } else {
        CloseTarget::Refuse
    }
}

struct Bridge {
    app: AppHandle,
    task_id: String,
    tab_id: String,
    page_id: String,
    clients: Mutex<HashMap<u64, Client>>,
    sessions: Mutex<HashMap<String, Session>>,
    next_client: AtomicU64,
    subscribed: AtomicBool,
}

fn page_state(task_id: &str) -> (String, String) {
    browser::cdp_page(task_id).unwrap_or_else(|| ("".to_string(), "".to_string()))
}

fn has_page(task_id: &str) -> bool {
    browser::state_of_task(task_id).is_some()
}

impl Bridge {
    fn attached(&self, kind: SessionKind) -> bool {
        self.sessions
            .lock()
            .values()
            .any(|session| session.kind == kind)
    }

    fn target_info(&self, kind: SessionKind) -> Value {
        let (url, title) = page_state(&self.task_id);
        let (target_id, target_type) = match kind {
            SessionKind::Tab => (&self.tab_id, "tab"),
            SessionKind::Page => (&self.page_id, "page"),
        };
        json!({
            "targetId": target_id,
            "type": target_type,
            "title": title,
            "url": url,
            "attached": self.attached(kind),
            "canAccessOpener": false,
            "browserContextId": "studio",
        })
    }

    fn send(&self, client: u64, value: Value) {
        let text = serde_json::to_string(&value).unwrap_or_else(|_| "{}".into());
        if let Some(tx) = self
            .clients
            .lock()
            .get(&client)
            .map(|entry| entry.tx.clone())
        {
            let _ = tx.send(text);
        }
    }

    fn reply(&self, client: u64, id: Value, result: Value, session: Option<&str>) {
        let mut message = json!({ "id": id, "result": result });
        if let Some(session) = session {
            message["sessionId"] = json!(session);
        }
        self.send(client, message);
    }

    fn error(&self, client: u64, id: Value, session: Option<&str>, error: CdpError) {
        let mut message =
            json!({ "id": id, "error": { "code": error.code, "message": error.message } });
        if let Some(session) = session {
            message["sessionId"] = json!(session);
        }
        self.send(client, message);
    }

    fn page_sessions(&self) -> Vec<(String, u64)> {
        self.sessions
            .lock()
            .iter()
            .filter(|(_, session)| session.kind == SessionKind::Page)
            .map(|(id, session)| (id.clone(), session.client))
            .collect()
    }

    fn send_event(&self, client: u64, method: &str, params: &Value, session_id: &str) {
        let text = self
            .clients
            .lock()
            .get(&client)
            .map(|entry| entry.tx.clone());
        if let Some(tx) = text {
            let value = json!({ "method": method, "params": params, "sessionId": session_id });
            let _ = tx.send(serde_json::to_string(&value).unwrap_or_default());
        }
    }

    /// 页面 debugger 的事件：子会话的事件带它自己的 sessionId 原样转发，根会话的事件换成各客户端的 page 会话 id。
    fn emit_event(&self, method: &str, params: Value, webview_session: Option<&str>) {
        if let Some(webview_session) = webview_session.filter(|session| !session.is_empty()) {
            let known = self
                .sessions
                .lock()
                .get(webview_session)
                .map(|session| session.client);
            if let Some(client) = known {
                self.send_event(client, method, &params, webview_session);
            } else {
                // WebView2 自动为子 frame / worker 分配的会话还没有登记到 sessions；
                // 发给所有页面客户端，事件里的 sessionId 保持 WebView2 的原值。
                for (_, client) in self.page_sessions() {
                    self.send_event(client, method, &params, webview_session);
                }
            }
            return;
        }
        for (session_id, client) in self.page_sessions() {
            self.send_event(client, method, &params, &session_id);
        }
    }

    /// 标题或地址变了：发现了目标的客户端收到 tab 和 page 两个目标的更新。
    fn page_info_changed(&self) {
        if !has_page(&self.task_id) {
            return;
        }
        let senders: Vec<_> = self
            .clients
            .lock()
            .iter()
            .filter(|(_, entry)| entry.discover)
            .map(|(_, entry)| entry.tx.clone())
            .collect();
        let tab = json!({ "method": "Target.targetInfoChanged", "params": { "targetInfo": self.target_info(SessionKind::Tab) } });
        let page = json!({ "method": "Target.targetInfoChanged", "params": { "targetInfo": self.target_info(SessionKind::Page) } });
        for tx in senders {
            let _ = tx.send(serde_json::to_string(&tab).unwrap_or_default());
            let _ = tx.send(serde_json::to_string(&page).unwrap_or_default());
        }
    }

    fn attach(&self, client: u64, kind: SessionKind, parent: Option<&str>) -> String {
        let session_id = format!("STUDIO{}", Uuid::new_v4().simple());
        self.sessions
            .lock()
            .insert(session_id.clone(), Session { client, kind });
        let mut event = json!({
            "method": "Target.attachedToTarget",
            "params": {
                "sessionId": session_id,
                "targetInfo": self.target_info(kind),
                "waitingForDebugger": false,
            },
        });
        if let Some(parent) = parent {
            event["sessionId"] = json!(parent);
        }
        self.send(client, event);
        session_id
    }

    fn detach(&self, client: u64, session_id: &str) {
        let mut sessions = self.sessions.lock();
        if sessions
            .get(session_id)
            .is_some_and(|session| session.client == client)
        {
            sessions.remove(session_id);
        }
    }

    fn release_if_unused(&self) {
        // WebView2 的 debugger 不在这里挂 / 摘；页面没人用时的回收由 browser::collect 做。
    }

    fn page(&self) -> Result<(), CdpError> {
        if has_page(&self.task_id) {
            Ok(())
        } else {
            Err(CdpError::new(-32602, "No target with given id found"))
        }
    }

    fn browser_command(
        &self,
        client: u64,
        method: &str,
        params: &Value,
    ) -> Result<Value, CdpError> {
        match method {
            "Browser.getVersion" => Ok(json!({
                "protocolVersion": "1.3",
                "product": format!("Chrome/{CHROME_VERSION}"),
                "revision": "",
                "userAgent": format!("Chrome/{CHROME_VERSION}"),
                "jsVersion": V8_VERSION,
            })),
            "Target.getBrowserContexts" => Ok(json!({ "browserContextIds": [] })),
            "Target.setDiscoverTargets" => {
                let discover = params
                    .get("discover")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if let Some(entry) = self.clients.lock().get_mut(&client) {
                    entry.discover = discover;
                }
                if discover && has_page(&self.task_id) {
                    self.send(
                        client,
                        json!({
                            "method": "Target.targetCreated",
                            "params": { "targetInfo": self.target_info(SessionKind::Tab) },
                        }),
                    );
                    self.send(
                        client,
                        json!({
                            "method": "Target.targetCreated",
                            "params": { "targetInfo": self.target_info(SessionKind::Page) },
                        }),
                    );
                }
                Ok(json!({}))
            }
            "Target.setAutoAttach" => {
                let enable = params
                    .get("autoAttach")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let previous = self
                    .clients
                    .lock()
                    .get(&client)
                    .map(|entry| entry.auto_attach)
                    .unwrap_or(false);
                if enable && !previous && has_page(&self.task_id) {
                    self.attach(client, SessionKind::Tab, None);
                }
                if let Some(entry) = self.clients.lock().get_mut(&client) {
                    entry.auto_attach = enable;
                }
                Ok(json!({}))
            }
            "Target.getTargets" => {
                let target_infos = if has_page(&self.task_id) {
                    vec![
                        self.target_info(SessionKind::Tab),
                        self.target_info(SessionKind::Page),
                    ]
                } else {
                    Vec::new()
                };
                Ok(json!({ "targetInfos": target_infos }))
            }
            "Target.getTargetInfo" => {
                let target_id = params.get("targetId").and_then(Value::as_str);
                if has_page(&self.task_id) {
                    if let Some(target_id) = target_id {
                        if target_id == self.tab_id {
                            return Ok(json!({ "targetInfo": self.target_info(SessionKind::Tab) }));
                        }
                        if target_id == self.page_id {
                            return Ok(
                                json!({ "targetInfo": self.target_info(SessionKind::Page) }),
                            );
                        }
                    }
                }
                if target_id.is_some() {
                    return Err(CdpError::new(-32602, "No target with given id found"));
                }
                Ok(json!({
                    "targetInfo": {
                        "targetId": "browser",
                        "type": "browser",
                        "title": "",
                        "url": "",
                        "attached": true,
                        "canAccessOpener": false,
                    },
                }))
            }
            "Target.attachToTarget" => {
                self.page()?;
                let target_id = params.get("targetId").and_then(Value::as_str);
                if target_id == Some(self.tab_id.as_str()) {
                    return Ok(json!({ "sessionId": self.attach(client, SessionKind::Tab, None) }));
                }
                if target_id == Some(self.page_id.as_str()) {
                    return Ok(
                        json!({ "sessionId": self.attach(client, SessionKind::Page, None) }),
                    );
                }
                Err(CdpError::new(
                    -32602,
                    format!(
                        "No target with given id {}",
                        target_id.unwrap_or("undefined")
                    ),
                ))
            }
            "Target.detachFromTarget" => {
                if let Some(session_id) = params.get("sessionId").and_then(Value::as_str) {
                    self.detach(client, session_id);
                }
                self.release_if_unused();
                Ok(json!({}))
            }
            "Target.createTarget" => {
                // 面板只有一个页面：新开页面就是在这个页面里打开地址。这一页从此归 omp，它可以关。
                let webview = browser::ensure_child(&self.app, &self.task_id)
                    .map_err(|error| CdpError::forward(error))?
                    .0;
                browser::mark_omp_opened(&self.task_id);
                if let Some(url) = params.get("url").and_then(Value::as_str) {
                    if !url.is_empty() && url != "about:blank" {
                        if let Ok(parsed) = url::Url::parse(url) {
                            let _ = webview.navigate(parsed);
                        }
                    }
                }
                Ok(json!({ "targetId": self.page_id }))
            }
            "Target.activateTarget" | "Browser.setDownloadBehavior" => Ok(json!({})),
            other => Err(not_found(other)),
        }
    }

    fn tab_command(
        &self,
        client: u64,
        session_id: &str,
        method: &str,
        params: &Value,
    ) -> Result<Value, CdpError> {
        match method {
            "Target.setAutoAttach" => {
                self.page()?;
                let enable = params
                    .get("autoAttach")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let attached =
                    self.sessions.lock().values().any(|session| {
                        session.kind == SessionKind::Page && session.client == client
                    });
                if enable && !attached {
                    self.attach(client, SessionKind::Page, Some(session_id));
                }
                Ok(json!({}))
            }
            "Runtime.runIfWaitingForDebugger" => Ok(json!({})),
            other => Err(not_found(other)),
        }
    }

    fn receive(&self, client: u64, text: &str) {
        let Ok(value) = serde_json::from_str::<Value>(text) else {
            return;
        };
        let Some(id) = value.get("id").filter(|id| id.is_number()).cloned() else {
            return;
        };
        let Some(method) = value.get("method").and_then(Value::as_str) else {
            return;
        };
        let params = value
            .get("params")
            .filter(|params| params.is_object())
            .cloned()
            .unwrap_or_else(|| json!({}));
        let session_id = value.get("sessionId").and_then(Value::as_str);

        // 所有者要求：omp 能关掉它自己打开的页面。只有它自己打开的（`Target.createTarget` 过）
        // 才放行，用户的页面、别的目标照旧拒绝。见 docs/architecture/browser.md。
        if method == "Target.closeTarget"
            && plan_close_target(
                params.get("targetId").and_then(Value::as_str),
                &self.tab_id,
                &self.page_id,
                has_page(&self.task_id),
                browser::omp_opened(&self.task_id),
            ) == CloseTarget::Close
        {
            // 先回包再销毁：Puppeteer 等 closeTarget 的结果，targetDestroyed 随后到。
            self.reply(client, id, json!({ "success": true }), session_id);
            browser::close_page(&self.app, &self.task_id);
            return;
        }

        if BLOCKED_METHODS.contains(&method) {
            self.error(
                client,
                id,
                session_id,
                CdpError::new(
                    -32000,
                    format!("'{method}' is not allowed in the omp-studio browser"),
                ),
            );
            return;
        }

        let result = match session_id {
            None => self.browser_command(client, method, &params),
            Some(session_id) => {
                let kind = self
                    .sessions
                    .lock()
                    .get(session_id)
                    .map(|session| session.kind);
                match kind {
                    Some(SessionKind::Tab) => self.tab_command(client, session_id, method, &params),
                    Some(SessionKind::Page) => self.forward_page(method, &params, None),
                    // 不认识的会话 id：页面里的子会话（iframe、worker），原样交给页面的 debugger。
                    None => self.forward_page(method, &params, Some(session_id)),
                }
            }
        };
        match result {
            Ok(result) => {
                let result = if result.is_null() { json!({}) } else { result };
                self.reply(client, id, result, session_id);
            }
            Err(error) => self.error(client, id, session_id, error),
        }
    }

    fn forward_page(
        &self,
        method: &str,
        params: &Value,
        webview_session: Option<&str>,
    ) -> Result<Value, CdpError> {
        call_webview(&self.app, &self.task_id, method, params, webview_session)
            .map_err(CdpError::forward)
    }
}

fn not_found(method: &str) -> CdpError {
    CdpError::new(-32601, format!("'{method}' wasn't found"))
}

#[cfg(windows)]
fn call_webview(
    app: &AppHandle,
    task_id: &str,
    method: &str,
    params: &Value,
    session: Option<&str>,
) -> Result<Value, String> {
    let label = browser::label(task_id);
    let webview = app
        .get_webview(&label)
        .ok_or_else(|| "the browser page is not open".to_string())?;
    let method = method.to_string();
    let params = params.to_string();
    let session = session.map(str::to_string);
    // 隐藏页的 CDP 截图在 WebView2 上不返回；截图期间把页面临时移到窗口外显示。
    // 两个截图并发会互相 hide，串行化；其它命令不受影响。
    static CAPTURE_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    let capturing = method == "Page.captureScreenshot";
    let _capture_lock = capturing.then(|| CAPTURE_LOCK.get_or_init(|| Mutex::new(())).lock());
    let _capture_visible = capturing
        .then(|| browser::capture_visible(task_id))
        .flatten();
    let (tx, rx) = mpsc::channel::<Result<String, String>>();
    webview
        .with_webview(move |platform| {
            let result = (|| -> Result<(), String> {
                let core = unsafe { platform.controller().CoreWebView2() }
                    .map_err(|error| error.to_string())?;
                let method = HSTRING::from(method.as_str());
                let params = HSTRING::from(params.as_str());
                let session = session.as_ref().map(|value| HSTRING::from(value.as_str()));
                let tx = tx.clone();
                let handler = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(
                    move |result, json| {
                        let value = if result.is_ok() {
                            Ok(json)
                        } else {
                            Err(format!("{result:?}"))
                        };
                        let _ = tx.send(value);
                        Ok(())
                    },
                ));
                unsafe {
                    if let Some(session) = session {
                        let core: ICoreWebView2_11 =
                            core.cast().map_err(|error| error.to_string())?;
                        core.CallDevToolsProtocolMethodForSession(
                            PCWSTR(session.as_ptr()),
                            PCWSTR(method.as_ptr()),
                            PCWSTR(params.as_ptr()),
                            &handler,
                        )
                        .map_err(|error| error.to_string())?;
                    } else {
                        core.CallDevToolsProtocolMethod(
                            PCWSTR(method.as_ptr()),
                            PCWSTR(params.as_ptr()),
                            &handler,
                        )
                        .map_err(|error| error.to_string())?;
                    }
                }
                Ok(())
            })();
            if let Err(error) = result {
                let _ = tx.send(Err(error));
            }
        })
        .map_err(|error| error.to_string())?;
    match rx.recv_timeout(Duration::from_secs(30)) {
        Ok(Ok(text)) => {
            if text.trim().is_empty() {
                Ok(json!({}))
            } else {
                serde_json::from_str(&text)
                    .map_err(|error| format!("CDP response is not JSON: {error}"))
            }
        }
        Ok(Err(error)) => Err(error),
        Err(_) => Err("the browser did not answer CDP in time".into()),
    }
}

#[cfg(not(windows))]
fn call_webview(
    _app: &AppHandle,
    _task_id: &str,
    _method: &str,
    _params: &Value,
    _session: Option<&str>,
) -> Result<Value, String> {
    Err("native CDP is only implemented for WebView2 on Windows".into())
}

#[cfg(windows)]
fn subscribe_events(app: &AppHandle, task_id: &str, bridge: Arc<Bridge>) -> Result<(), String> {
    const EVENTS: &[&str] = &[
        "Page.frameAttached",
        "Page.frameDetached",
        "Page.frameNavigated",
        "Page.frameStartedLoading",
        "Page.frameStoppedLoading",
        "Page.lifecycleEvent",
        "Page.loadEventFired",
        "Page.domContentEventFired",
        "Page.javascriptDialogOpening",
        "Page.javascriptDialogClosed",
        "Page.navigatedWithinDocument",
        "Page.screencastFrame",
        "Page.fileChooserOpened",
        "Runtime.consoleAPICalled",
        "Runtime.exceptionThrown",
        "Runtime.executionContextCreated",
        "Runtime.executionContextDestroyed",
        "Runtime.executionContextsCleared",
        "Runtime.bindingCalled",
        "Network.requestWillBeSent",
        "Network.requestWillBeSentExtraInfo",
        "Network.responseReceived",
        "Network.responseReceivedExtraInfo",
        "Network.loadingFinished",
        "Network.loadingFailed",
        "Network.dataReceived",
        "Network.requestServedFromCache",
        "DOM.documentUpdated",
        "DOM.setChildNodes",
        "DOM.attributeModified",
        "DOM.attributeRemoved",
        "DOM.childNodeInserted",
        "DOM.childNodeRemoved",
        "DOM.characterDataModified",
        "Log.entryAdded",
        "Target.targetCreated",
        "Target.targetInfoChanged",
        "Target.targetDestroyed",
        "Target.attachedToTarget",
        "Target.detachedFromTarget",
    ];
    let webview = app
        .get_webview(&browser::label(task_id))
        .ok_or_else(|| "the browser page is not open".to_string())?;
    let (tx, rx) = mpsc::channel::<Result<(), String>>();
    webview
        .with_webview(move |platform| {
            let result = (|| -> Result<(), String> {
                let core = unsafe { platform.controller().CoreWebView2() }
                    .map_err(|error| error.to_string())?;
                for event in EVENTS {
                    let bridge = bridge.clone();
                    let name = (*event).to_string();
                    let handler = DevToolsProtocolEventReceivedEventHandler::create(Box::new(
                        move |_sender, args| {
                            if let Some(args) = args {
                                let mut raw = windows_core::PWSTR::null();
                                if unsafe { args.ParameterObjectAsJson(&mut raw) }.is_ok() {
                                    let text = take_pwstr(raw);
                                    if let Ok(params) = serde_json::from_str::<Value>(&text) {
                                        // WebView2 EventArgs2 带自动附接子 frame / worker 的 session id；
                                        // EventArgs（旧运行时）没有这个属性，退回页面级事件。
                                        let event_session = args
                                            .cast::<ICoreWebView2DevToolsProtocolEventReceivedEventArgs2>()
                                            .ok()
                                            .and_then(|args| {
                                                let mut session = PWSTR::null();
                                                unsafe { args.SessionId(&mut session) }
                                                    .is_ok()
                                                    .then(|| take_pwstr(session))
                                                    .filter(|session| !session.is_empty())
                                            });
                                        bridge.emit_event(
                                            &name,
                                            params,
                                            event_session.as_deref(),
                                        );
                                    }
                                }
                            }
                            Ok(())
                        },
                    ));
                    let mut token = 0i64;
                    unsafe {
                        let receiver = core
                            .GetDevToolsProtocolEventReceiver(PCWSTR(
                                HSTRING::from(*event).as_ptr(),
                            ))
                            .map_err(|error| error.to_string())?;
                        receiver
                            .add_DevToolsProtocolEventReceived(&handler, &mut token)
                            .map_err(|error| error.to_string())?;
                    }
                }
                Ok(())
            })();
            let _ = tx.send(result);
        })
        .map_err(|error| error.to_string())?;
    rx.recv_timeout(Duration::from_secs(10))
        .map_err(|_| "subscribing to WebView2 events timed out".to_string())?
}

#[cfg(not(windows))]
fn subscribe_events(_app: &AppHandle, _task_id: &str, _bridge: Arc<Bridge>) -> Result<(), String> {
    Err("native CDP is only implemented for WebView2 on Windows".into())
}

fn start_server(app: &AppHandle, task_id: &str) -> Result<Arc<CdpServer>, String> {
    let listener = TcpListener::bind("127.0.0.1:0").map_err(|error| error.to_string())?;
    listener
        .set_nonblocking(true)
        .map_err(|error| error.to_string())?;
    let port = listener
        .local_addr()
        .map_err(|error| error.to_string())?
        .port();
    let token = Uuid::new_v4().to_string();
    let bridge = Arc::new(Bridge {
        app: app.clone(),
        task_id: task_id.to_string(),
        tab_id: Uuid::new_v4().simple().to_string().to_uppercase(),
        page_id: Uuid::new_v4().simple().to_string().to_uppercase(),
        clients: Mutex::new(HashMap::new()),
        sessions: Mutex::new(HashMap::new()),
        next_client: AtomicU64::new(1),
        subscribed: AtomicBool::new(false),
    });
    let server = Arc::new(CdpServer {
        url: format!("http://127.0.0.1:{port}"),
        port,
        token: token.clone(),
        bridge: bridge.clone(),
        stop: Arc::new(AtomicBool::new(false)),
    });
    let thread_server = server.clone();
    std::thread::spawn(move || {
        while !thread_server.stop.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((stream, _)) => {
                    let server = thread_server.clone();
                    std::thread::spawn(move || {
                        let _ = handle_http(stream, server);
                    });
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(_) => break,
            }
        }
    });
    Ok(server)
}

pub fn endpoint(app: &AppHandle, task_id: &str) -> Result<String, String> {
    if let Some(server) = servers().lock().get(task_id) {
        return Ok(server.url.clone());
    }
    let server = start_server(app, task_id)?;
    let url = server.url.clone();
    servers().lock().insert(task_id.to_string(), server);
    Ok(url)
}

/// 页面没了（任务关掉、渲染进程崩溃）：所有会话断开，发现了目标的客户端收到销毁通知。
pub fn page_closed(task_id: &str) {
    let server = servers().lock().get(task_id).cloned();
    let Some(server) = server else {
        return;
    };
    server.bridge.page_destroyed();
    server.bridge.subscribed.store(false, Ordering::SeqCst);
}

impl Bridge {
    fn page_destroyed(&self) {
        let sessions: Vec<(String, Session)> = self.sessions.lock().drain().collect();
        for (id, session) in sessions {
            let target_id = if session.kind == SessionKind::Tab {
                &self.tab_id
            } else {
                &self.page_id
            };
            self.send(
                session.client,
                json!({
                    "method": "Target.detachedFromTarget",
                    "params": { "sessionId": id, "targetId": target_id },
                }),
            );
        }
        let senders: Vec<_> = self
            .clients
            .lock()
            .iter()
            .filter(|(_, entry)| entry.discover)
            .map(|(_, entry)| entry.tx.clone())
            .collect();
        for tx in senders {
            let _ = tx.send(
                serde_json::to_string(&json!({
                    "method": "Target.targetDestroyed",
                    "params": { "targetId": self.page_id },
                }))
                .unwrap_or_default(),
            );
            let _ = tx.send(
                serde_json::to_string(&json!({
                    "method": "Target.targetDestroyed",
                    "params": { "targetId": self.tab_id },
                }))
                .unwrap_or_default(),
            );
        }
    }
}

pub fn close_task(task_id: &str) {
    if let Some(server) = servers().lock().remove(task_id) {
        server.stop.store(true, Ordering::Relaxed);
        let clients = server.bridge.clients.lock();
        for entry in clients.values() {
            let _ = entry.socket.shutdown(std::net::Shutdown::Both);
        }
        drop(clients);
        server.bridge.sessions.lock().clear();
        server.bridge.clients.lock().clear();
    }
}

pub fn close_all() {
    let ids: Vec<String> = servers().lock().keys().cloned().collect();
    for id in ids {
        close_task(&id);
    }
}

pub fn client_count(task_id: &str) -> usize {
    servers()
        .lock()
        .get(task_id)
        .map(|server| server.bridge.clients.lock().len())
        .unwrap_or(0)
}

pub fn page_info_changed(task_id: &str) {
    let server = servers().lock().get(task_id).cloned();
    if let Some(server) = server {
        server.bridge.page_info_changed();
    }
}

fn handle_http(mut stream: TcpStream, server: Arc<CdpServer>) -> Result<(), String> {
    stream
        .set_nonblocking(false)
        .map_err(|error| error.to_string())?;
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok();
    let (request, headers) = read_http(&mut stream)?;
    let mut parts = request.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("");
    // 网页里发起的请求都带 Origin（挡 DNS rebinding 和别的页面的探测）；omp 的 puppeteer 不带。
    if headers.contains_key("origin") {
        return write_http(&mut stream, 403, "Forbidden", b"");
    }
    let host = headers.get("host").map(String::as_str).unwrap_or("");
    let host_ok = host == format!("127.0.0.1:{}", server.port)
        || host == format!("localhost:{}", server.port);
    if !host_ok {
        return write_http(&mut stream, 403, "Forbidden", b"");
    }
    if method != "GET" {
        return write_http(&mut stream, 404, "Not Found", b"");
    }
    if path == "/json/version" {
        let body = json!({
            "Browser": format!("Chrome/{CHROME_VERSION}"),
            "Protocol-Version": "1.3",
            "User-Agent": format!("Chrome/{CHROME_VERSION}"),
            "V8-Version": V8_VERSION,
            "webSocketDebuggerUrl": format!("ws://127.0.0.1:{}/devtools/browser/{}", server.port, server.token),
        });
        return write_http(
            &mut stream,
            200,
            "OK",
            serde_json::to_string(&body).unwrap_or_default().as_bytes(),
        );
    }
    if path == "/json" || path == "/json/list" {
        let targets = if has_page(&server.bridge.task_id) {
            let (url, title) = page_state(&server.bridge.task_id);
            json!([{
                "description": "",
                "devtoolsFrontendUrl": "",
                "id": server.bridge.page_id,
                "title": title,
                "type": "page",
                "url": url,
                "active": "true",
            }])
        } else {
            json!([])
        };
        return write_http(
            &mut stream,
            200,
            "OK",
            serde_json::to_string(&targets)
                .unwrap_or_default()
                .as_bytes(),
        );
    }
    if path == format!("/devtools/browser/{}", server.token) {
        return upgrade_websocket(stream, &headers, server);
    }
    write_http(&mut stream, 404, "Not Found", b"")
}

fn read_http(stream: &mut TcpStream) -> Result<(String, HashMap<String, String>), String> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let read = stream.read(&mut chunk).map_err(|error| error.to_string())?;
        if read == 0 {
            return Err("the connection closed before the request".into());
        }
        buffer.extend_from_slice(&chunk[..read]);
        if buffer.windows(4).any(|window| window == b"\r\n\r\n") {
            break;
        }
        if buffer.len() > 64 * 1024 {
            return Err("the request is too large".into());
        }
    }
    let end = buffer
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .unwrap_or(0);
    let text = String::from_utf8_lossy(&buffer[..end]).to_string();
    let mut lines = text.lines();
    let request = lines.next().unwrap_or("").to_string();
    let mut headers = HashMap::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
        }
    }
    Ok((request, headers))
}

fn write_http(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    body: &[u8],
) -> Result<(), String> {
    let header = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream
        .write_all(header.as_bytes())
        .map_err(|error| error.to_string())?;
    stream.write_all(body).map_err(|error| error.to_string())?;
    stream.flush().map_err(|error| error.to_string())
}

fn upgrade_websocket(
    mut stream: TcpStream,
    headers: &HashMap<String, String>,
    server: Arc<CdpServer>,
) -> Result<(), String> {
    if !headers
        .get("upgrade")
        .map(|value| value.eq_ignore_ascii_case("websocket"))
        .unwrap_or(false)
    {
        return write_http(&mut stream, 400, "Bad Request", b"");
    }
    let key = headers
        .get("sec-websocket-key")
        .ok_or_else(|| "missing websocket key".to_string())?;
    let mut hasher = Sha1::new();
    hasher.update(key.as_bytes());
    hasher.update(b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
    let accept = base64::engine::general_purpose::STANDARD.encode(hasher.finalize());
    let response = format!(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
    );
    stream
        .write_all(response.as_bytes())
        .map_err(|error| error.to_string())?;
    stream.flush().map_err(|error| error.to_string())?;
    stream.set_read_timeout(None).ok();
    stream.set_nodelay(true).ok();
    serve_websocket(stream, server)
}

fn ensure_page(server: &Arc<CdpServer>) -> Result<(), String> {
    if !has_page(&server.bridge.task_id) {
        // AI 连上来时必须有页面；建出来是隐藏的，不能盖住界面。
        let _ = browser::ensure_child(&server.bridge.app, &server.bridge.task_id)?;
    }
    if !server.bridge.subscribed.swap(true, Ordering::SeqCst) {
        if let Err(error) = subscribe_events(
            &server.bridge.app,
            &server.bridge.task_id,
            server.bridge.clone(),
        ) {
            server.bridge.subscribed.store(false, Ordering::SeqCst);
            return Err(error);
        }
    }
    Ok(())
}

fn serve_websocket(stream: TcpStream, server: Arc<CdpServer>) -> Result<(), String> {
    ensure_page(&server)?;
    let client = server.bridge.next_client.fetch_add(1, Ordering::Relaxed);
    let (tx, rx) = mpsc::channel::<String>();
    server.bridge.clients.lock().insert(
        client,
        Client {
            tx,
            socket: stream.try_clone().map_err(|error| error.to_string())?,
            discover: false,
            auto_attach: false,
        },
    );
    crate::events::emit(
        &server.bridge.app,
        "browserConnected",
        json!(server.bridge.task_id),
    );
    let mut writer = stream.try_clone().map_err(|error| error.to_string())?;
    // 写线程和 Ping 应答共用一把锁：两处同时写会把 WebSocket 帧交错。
    let write_lock = Arc::new(parking_lot::Mutex::new(()));
    {
        let write_lock = Arc::clone(&write_lock);
        std::thread::spawn(move || {
            while let Ok(text) = rx.recv() {
                let _guard = write_lock.lock();
                if write_ws_text(&mut writer, &text).is_err() {
                    break;
                }
            }
        });
    }
    let mut reader = stream;
    let mut fragment: Vec<u8> = Vec::new();
    loop {
        let frame = match read_ws_frame(&mut reader) {
            Ok(frame) => frame,
            Err(_) => break,
        };
        match frame {
            // 每条命令单独处理：某个命令等 WebView2 时不能挡住同一连接后续命令（参考版 CDP 桥是并发的）。
            WsFrame::Text(text) => {
                let bridge = server.bridge.clone();
                std::thread::spawn(move || bridge.receive(client, &text));
            }
            WsFrame::Binary(bytes) => {
                if let Ok(text) = String::from_utf8(bytes) {
                    let bridge = server.bridge.clone();
                    std::thread::spawn(move || bridge.receive(client, &text));
                }
            }
            WsFrame::Ping(payload) => {
                let mut stream = reader.try_clone().map_err(|error| error.to_string())?;
                let _guard = write_lock.lock();
                write_ws_frame(&mut stream, 0x0A, &payload).ok();
            }
            WsFrame::Continuation(bytes, fin) => {
                fragment.extend_from_slice(&bytes);
                if fin {
                    if let Ok(text) = String::from_utf8(std::mem::take(&mut fragment)) {
                        let bridge = server.bridge.clone();
                        std::thread::spawn(move || bridge.receive(client, &text));
                    }
                }
            }
            WsFrame::Close => break,
            WsFrame::None => {}
        }
        if fragment.len() > 64 * 1024 * 1024 {
            break;
        }
    }
    server.bridge.clients.lock().remove(&client);
    let sessions: Vec<String> = server
        .bridge
        .sessions
        .lock()
        .iter()
        .filter(|(_, session)| session.client == client)
        .map(|(id, _)| id.clone())
        .collect();
    for session in sessions {
        server.bridge.sessions.lock().remove(&session);
    }
    server.bridge.release_if_unused();
    // 最后一个客户端断开：没有 AI 在用这个浏览器，按面板 / omp 进程状态回收页面。
    if server.bridge.clients.lock().is_empty() {
        browser::collect(&server.bridge.task_id);
    }
    Ok(())
}

enum WsFrame {
    Text(String),
    Binary(Vec<u8>),
    Continuation(Vec<u8>, bool),
    Ping(Vec<u8>),
    Close,
    None,
}

fn read_ws_frame(stream: &mut TcpStream) -> Result<WsFrame, String> {
    let mut head = [0u8; 2];
    stream
        .read_exact(&mut head)
        .map_err(|error| error.to_string())?;
    let fin = head[0] & 0x80 != 0;
    let opcode = head[0] & 0x0F;
    let masked = head[1] & 0x80 != 0;
    let mut length = (head[1] & 0x7F) as usize;
    if length == 126 {
        let mut raw = [0u8; 2];
        stream
            .read_exact(&mut raw)
            .map_err(|error| error.to_string())?;
        length = u16::from_be_bytes(raw) as usize;
    } else if length == 127 {
        let mut raw = [0u8; 8];
        stream
            .read_exact(&mut raw)
            .map_err(|error| error.to_string())?;
        length = u64::from_be_bytes(raw) as usize;
    }
    if length > 64 * 1024 * 1024 {
        return Err("websocket frame is too large".into());
    }
    let mut mask = [0u8; 4];
    if masked {
        stream
            .read_exact(&mut mask)
            .map_err(|error| error.to_string())?;
    }
    let mut payload = vec![0u8; length];
    stream
        .read_exact(&mut payload)
        .map_err(|error| error.to_string())?;
    if masked {
        for (index, byte) in payload.iter_mut().enumerate() {
            *byte ^= mask[index % 4];
        }
    }
    match opcode {
        0x0 => Ok(WsFrame::Continuation(payload, fin)),
        0x1 => Ok(if fin {
            WsFrame::Text(String::from_utf8_lossy(&payload).to_string())
        } else {
            WsFrame::Continuation(payload, false)
        }),
        0x2 => Ok(if fin {
            WsFrame::Binary(payload)
        } else {
            WsFrame::Continuation(payload, false)
        }),
        0x8 => Ok(WsFrame::Close),
        0x9 => Ok(WsFrame::Ping(payload)),
        0xA => Ok(WsFrame::None),
        _ => Ok(WsFrame::None),
    }
}

fn write_ws_text(stream: &mut TcpStream, text: &str) -> Result<(), String> {
    write_ws_frame(stream, 0x01, text.as_bytes())
}

fn write_ws_frame(stream: &mut TcpStream, opcode: u8, payload: &[u8]) -> Result<(), String> {
    let mut header = Vec::with_capacity(10);
    header.push(0x80 | opcode);
    if payload.len() < 126 {
        header.push(payload.len() as u8);
    } else if payload.len() <= u16::MAX as usize {
        header.push(126);
        header.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    } else {
        header.push(127);
        header.extend_from_slice(&(payload.len() as u64).to_be_bytes());
    }
    stream
        .write_all(&header)
        .map_err(|error| error.to_string())?;
    stream
        .write_all(payload)
        .map_err(|error| error.to_string())?;
    stream.flush().map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn close_target_only_closes_pages_omp_opened() {
        let tab = "TAB";
        let page = "PAGE";
        // omp 自己打开的页面：tab 目标或 page 目标都放行。
        assert_eq!(
            plan_close_target(Some(page), tab, page, true, true),
            CloseTarget::Close
        );
        assert_eq!(
            plan_close_target(Some(tab), tab, page, true, true),
            CloseTarget::Close
        );
        // 用户的页面（omp 没打开过）：照旧拒绝。
        assert_eq!(
            plan_close_target(Some(page), tab, page, true, false),
            CloseTarget::Refuse
        );
        // 别的目标、没有页面：拒绝。
        assert_eq!(
            plan_close_target(Some("OTHER"), tab, page, true, true),
            CloseTarget::Refuse
        );
        assert_eq!(
            plan_close_target(None, tab, page, true, true),
            CloseTarget::Refuse
        );
        assert_eq!(
            plan_close_target(Some(page), tab, page, false, true),
            CloseTarget::Refuse
        );
    }

    fn pair() -> (TcpStream, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let client = TcpStream::connect(addr).unwrap();
        let (server, _) = listener.accept().unwrap();
        (client, server)
    }

    fn masked_text(text: &str) -> Vec<u8> {
        let payload = text.as_bytes();
        let mask = [1u8, 2, 3, 4];
        let mut frame = vec![0x81, 0x80 | payload.len() as u8];
        frame.extend_from_slice(&mask);
        for (index, byte) in payload.iter().enumerate() {
            frame.push(byte ^ mask[index % 4]);
        }
        frame
    }

    #[test]
    fn reads_masked_text_frames() {
        let (mut client, mut server) = pair();
        client.write_all(&masked_text("{\"id\":1}")).unwrap();
        match read_ws_frame(&mut server).unwrap() {
            WsFrame::Text(text) => assert_eq!(text, "{\"id\":1}"),
            _ => panic!("expected a text frame"),
        }
    }

    #[test]
    fn reads_fragmented_text_frames() {
        let (mut client, mut server) = pair();
        let mask = [9u8, 8, 7, 6];
        client
            .write_all(&[
                0x01,
                0x80 | 3,
                mask[0],
                mask[1],
                mask[2],
                mask[3],
                b'a' ^ mask[0],
                b'b' ^ mask[1],
                b'c' ^ mask[2],
            ])
            .unwrap();
        client
            .write_all(&[
                0x80,
                0x80 | 2,
                mask[0],
                mask[1],
                mask[2],
                mask[3],
                b'd' ^ mask[0],
                b'e' ^ mask[1],
            ])
            .unwrap();
        match read_ws_frame(&mut server).unwrap() {
            WsFrame::Continuation(bytes, false) => assert_eq!(bytes, b"abc"),
            _ => panic!("expected the first fragment"),
        }
        match read_ws_frame(&mut server).unwrap() {
            WsFrame::Continuation(bytes, true) => assert_eq!(bytes, b"de"),
            _ => panic!("expected the final fragment"),
        }
    }

    #[test]
    fn writes_server_frames_without_a_mask() {
        let (mut client, mut server) = pair();
        write_ws_text(&mut server, "hello").unwrap();
        match read_ws_frame(&mut client).unwrap() {
            WsFrame::Text(text) => assert_eq!(text, "hello"),
            _ => panic!("expected a text frame"),
        }
    }

    #[test]
    fn parses_http_requests() {
        let (mut client, mut server) = pair();
        client
            .write_all(
                b"GET /json/version HTTP/1.1\r\nHost: 127.0.0.1:9\r\nUpgrade: websocket\r\n\r\n",
            )
            .unwrap();
        let (request, headers) = read_http(&mut server).unwrap();
        assert_eq!(request, "GET /json/version HTTP/1.1");
        assert_eq!(headers.get("host").map(String::as_str), Some("127.0.0.1:9"));
        assert_eq!(
            headers.get("upgrade").map(String::as_str),
            Some("websocket")
        );
    }
}
