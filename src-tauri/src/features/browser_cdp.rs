// 浏览器面板的 CDP 桥：omp 的 browser 工具连这里，命令转到任务的 WebView2 页面。
// 只监听 127.0.0.1，路径带一次性 token；页面在独立子 WebView 里，和应用自己的窗口分开。
// WebView2 的 COM 接口只在 Windows 上；其他平台先返回明确的错误，协议层仍是跨平台的。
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
use webview2_com::{take_pwstr, CallDevToolsProtocolMethodCompletedHandler, DevToolsProtocolEventReceivedEventHandler};
#[cfg(windows)]
use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2_11;
#[cfg(windows)]
use windows_core::{Interface, HSTRING, PCWSTR};

struct CdpServer {
    url: String,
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

fn page_state(app: &AppHandle, task_id: &str) -> (String, String) {
    let state = browser::state_of_task(task_id).unwrap_or_else(|| json!({}));
    let url = state.get("url").and_then(Value::as_str).unwrap_or("about:blank").to_string();
    let title = state.get("title").and_then(Value::as_str).unwrap_or("").to_string();
    let _ = app;
    (url, title)
}

impl Bridge {
    fn target_info(&self, kind: SessionKind) -> Value {
        let (url, title) = page_state(&self.app, &self.task_id);
        let (target_id, target_type) = match kind {
            SessionKind::Tab => (&self.tab_id, "tab"),
            SessionKind::Page => (&self.page_id, "page"),
        };
        json!({
            "targetId": target_id,
            "type": target_type,
            "title": title,
            "url": url,
            "attached": true,
            "canAccessOpener": false,
            "browserContextId": "default",
        })
    }

    fn send(&self, client: u64, value: Value) {
        let text = serde_json::to_string(&value).unwrap_or_else(|_| "{}".into());
        if let Some(tx) = self.clients.lock().get(&client).map(|entry| entry.tx.clone()) {
            let _ = tx.send(text);
        }
    }

    fn reply(&self, client: u64, id: Value, result: Value) {
        self.send(client, json!({ "id": id, "result": result }));
    }

    fn error(&self, client: u64, id: Value, code: i64, message: &str) {
        self.send(client, json!({ "id": id, "error": { "code": code, "message": message } }));
    }

    fn broadcast(&self, value: Value) {
        let text = serde_json::to_string(&value).unwrap_or_else(|_| "{}".into());
        let senders: Vec<_> = self.clients.lock().values().map(|entry| entry.tx.clone()).collect();
        for tx in senders {
            let _ = tx.send(text.clone());
        }
    }

    fn page_sessions(&self) -> Vec<String> {
        self.sessions
            .lock()
            .iter()
            .filter(|(_, session)| session.kind == SessionKind::Page)
            .map(|(id, _)| id.clone())
            .collect()
    }

    fn emit_event(&self, method: &str, params: Value) {
        let sessions = self.page_sessions();
        if sessions.is_empty() {
            return;
        }
        let text = serde_json::to_string(&json!({ "method": method, "params": params })).unwrap_or_default();
        let senders: Vec<_> = sessions
            .iter()
            .filter_map(|session| {
                let client = self.sessions.lock().get(session)?.client;
                self.clients.lock().get(&client).map(|entry| (session.clone(), entry.tx.clone()))
            })
            .collect();
        for (session, tx) in senders {
            let mut value: Value = serde_json::from_str(&text).unwrap_or_else(|_| json!({ "method": method, "params": params }));
            value["sessionId"] = json!(session);
            let _ = tx.send(serde_json::to_string(&value).unwrap_or_default());
        }
    }

    fn page_info_changed(&self) {
        let senders: Vec<_> = self.clients.lock().iter().filter(|(_, entry)| entry.discover).map(|(_, entry)| entry.tx.clone()).collect();
        let text = serde_json::to_string(&json!({
            "method": "Target.targetInfoChanged",
            "params": { "targetInfo": self.target_info(SessionKind::Page) },
        })).unwrap_or_default();
        for tx in senders {
            let _ = tx.send(text.clone());
        }
    }

    fn attach(&self, client: u64, target_id: &str, parent: Option<&str>) -> Result<String, String> {
        let kind = if target_id == self.tab_id {
            SessionKind::Tab
        } else if target_id == self.page_id {
            SessionKind::Page
        } else {
            return Err("no such target".into());
        };
        let session_id = format!("session-{}", Uuid::new_v4());
        self.sessions.lock().insert(session_id.clone(), Session { client, kind });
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
        Ok(session_id)
    }

    fn detach(&self, session_id: &str) {
        let removed = self.sessions.lock().remove(session_id);
        if let Some(session) = removed {
            self.send(session.client, json!({
                "method": "Target.detachedFromTarget",
                "params": { "sessionId": session_id },
            }));
        }
    }

    fn receive(&self, client: u64, text: &str) {
        let Ok(value) = serde_json::from_str::<Value>(text) else {
            return;
        };
        let Some(method) = value.get("method").and_then(Value::as_str) else {
            return;
        };
        let id = value.get("id").cloned().unwrap_or(Value::Null);
        let params = value.get("params").cloned().unwrap_or_else(|| json!({}));
        if let Some(session_id) = value.get("sessionId").and_then(Value::as_str) {
            self.session_command(client, id, session_id, method, params);
            return;
        }
        self.browser_command(client, id, method, params);
    }

    fn browser_command(&self, client: u64, id: Value, method: &str, params: Value) {
        match method {
            "Browser.getVersion" => self.reply(client, id, json!({
                "protocolVersion": "1.3",
                "product": "Chrome/120.0.0.0",
                "revision": "webview2",
                "userAgent": "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36",
                "jsVersion": "12.0",
            })),
            "Target.getBrowserContexts" => self.reply(client, id, json!({ "browserContextIds": [] })),
            "Target.getTargets" => self.reply(client, id, json!({
                "targetInfos": [self.target_info(SessionKind::Tab), self.target_info(SessionKind::Page)],
            })),
            "Target.getTargetInfo" => {
                let target_id = params.get("targetId").and_then(Value::as_str).unwrap_or(&self.page_id);
                let kind = if target_id == self.tab_id { SessionKind::Tab } else { SessionKind::Page };
                self.reply(client, id, json!({ "targetInfo": self.target_info(kind) }));
            }
            "Target.setDiscoverTargets" => {
                let discover = params.get("discover").and_then(Value::as_bool).unwrap_or(true);
                if let Some(entry) = self.clients.lock().get_mut(&client) {
                    entry.discover = discover;
                }
                if discover {
                    self.send(client, json!({
                        "method": "Target.targetCreated",
                        "params": { "targetInfo": self.target_info(SessionKind::Tab) },
                    }));
                    self.send(client, json!({
                        "method": "Target.targetCreated",
                        "params": { "targetInfo": self.target_info(SessionKind::Page) },
                    }));
                }
                self.reply(client, id, json!({}));
            }
            "Target.setAutoAttach" => {
                let _ = self.attach(client, &self.tab_id, None);
                self.reply(client, id, json!({}));
            }
            "Target.attachToTarget" => {
                let target_id = params.get("targetId").and_then(Value::as_str).unwrap_or(&self.page_id);
                match self.attach(client, target_id, None) {
                    Ok(session_id) => self.reply(client, id, json!({ "sessionId": session_id })),
                    Err(message) => self.error(client, id, -32602, &message),
                }
            }
            "Target.detachFromTarget" => {
                if let Some(session_id) = params.get("sessionId").and_then(Value::as_str) {
                    self.detach(session_id);
                }
                self.reply(client, id, json!({}));
            }
            "Target.activateTarget" => self.reply(client, id, json!({})),
            "Target.createTarget" | "Target.closeTarget" | "Target.createBrowserContext"
            | "Target.disposeBrowserContext" | "Target.setRemoteLocations" => {
                self.error(client, id, -32601, "the studio browser has one page; this command is not supported")
            }
            "Browser.close" => self.error(client, id, -32601, "the studio browser is owned by the app"),
            "OMP.claimTarget" => self.error(client, id, -32601, "the studio browser owns the target"),
            "Runtime.runIfWaitingForDebugger" | "Runtime.enable" | "Page.enable"
            | "Network.enable" | "DOM.enable" | "Log.enable" => {
                self.forward_page(client, id, method, params, None);
            }
            _ => self.error(client, id, -32601, "unknown browser command"),
        }
    }

    fn session_command(&self, client: u64, id: Value, session_id: &str, method: &str, params: Value) {
        let kind = self.sessions.lock().get(session_id).map(|session| session.kind);
        match kind {
            Some(SessionKind::Tab) => match method {
                "Target.setAutoAttach" => {
                    let _ = self.attach(client, &self.page_id, Some(session_id));
                    self.reply(client, id, json!({}));
                }
                "Target.getTargetInfo" => self.reply(client, id, json!({ "targetInfo": self.target_info(SessionKind::Page) })),
                "Runtime.runIfWaitingForDebugger" => self.reply(client, id, json!({})),
                "Target.detachFromTarget" => {
                    if let Some(target) = params.get("sessionId").and_then(Value::as_str) {
                        self.detach(target);
                    }
                    self.reply(client, id, json!({}));
                }
                _ => self.error(client, id, -32601, "unknown tab command"),
            },
            Some(SessionKind::Page) => {
                if method == "Runtime.runIfWaitingForDebugger" {
                    self.reply(client, id, json!({}));
                } else if method == "Target.setAutoAttach" {
                    self.reply(client, id, json!({}));
                } else {
                    self.forward_page(client, id, method, params, None);
                }
            }
            None => self.forward_page(client, id, method, params, Some(session_id)),
        }
    }

    fn forward_page(&self, client: u64, id: Value, method: &str, params: Value, webview_session: Option<&str>) {
        if matches!(method, "Page.close" | "Page.crash" | "Target.closeTarget" | "Browser.close") {
            self.error(client, id, -32601, "the studio browser owns the page");
            return;
        }
        match call_webview(&self.app, &self.task_id, method, &params, webview_session) {
            Ok(result) => self.reply(client, id, result),
            Err(message) => self.error(client, id, -32000, &message),
        }
    }
}

#[cfg(windows)]
fn call_webview(app: &AppHandle, task_id: &str, method: &str, params: &Value, session: Option<&str>) -> Result<Value, String> {
    let label = browser_label(task_id);
    let webview = app.get_webview(&label).ok_or_else(|| "the browser page is not open".to_string())?;
    let method = method.to_string();
    let params = params.to_string();
    let session = session.map(str::to_string);
    let (tx, rx) = mpsc::channel::<Result<String, String>>();
    webview
        .with_webview(move |platform| {
            let result = (|| -> Result<(), String> {
                let core = unsafe { platform.controller().CoreWebView2() }.map_err(|error| error.to_string())?;
                let method = HSTRING::from(method.as_str());
                let params = HSTRING::from(params.as_str());
                let session = session.as_ref().map(|value| HSTRING::from(value.as_str()));
                let tx = tx.clone();
                let handler = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |result, json| {
                    let value = if result.is_ok() { Ok(json) } else { Err(format!("{result:?}")) };
                    let _ = tx.send(value);
                    Ok(())
                }));
                unsafe {
                    if let Some(session) = session {
                        let core: ICoreWebView2_11 = core.cast().map_err(|error| error.to_string())?;
                        core.CallDevToolsProtocolMethodForSession(PCWSTR(session.as_ptr()), PCWSTR(method.as_ptr()), PCWSTR(params.as_ptr()), &handler)
                            .map_err(|error| error.to_string())?;
                    } else {
                        core.CallDevToolsProtocolMethod(PCWSTR(method.as_ptr()), PCWSTR(params.as_ptr()), &handler)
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
                serde_json::from_str(&text).map_err(|error| format!("CDP response is not JSON: {error}"))
            }
        }
        Ok(Err(error)) => Err(error),
        Err(_) => Err("the browser did not answer CDP in time".into()),
    }
}

#[cfg(not(windows))]
fn call_webview(_app: &AppHandle, _task_id: &str, _method: &str, _params: &Value, _session: Option<&str>) -> Result<Value, String> {
    Err("native CDP is only implemented for WebView2 on Windows".into())
}

#[cfg(windows)]
fn subscribe_events(app: &AppHandle, task_id: &str, bridge: Arc<Bridge>) -> Result<(), String> {
    const EVENTS: &[&str] = &[
        "Page.frameAttached", "Page.frameDetached", "Page.frameNavigated", "Page.frameStartedLoading",
        "Page.frameStoppedLoading", "Page.lifecycleEvent", "Page.loadEventFired", "Page.domContentEventFired",
        "Page.javascriptDialogOpening", "Page.javascriptDialogClosed", "Page.navigatedWithinDocument",
        "Page.screencastFrame", "Page.fileChooserOpened", "Runtime.consoleAPICalled", "Runtime.exceptionThrown",
        "Runtime.executionContextCreated", "Runtime.executionContextDestroyed", "Runtime.executionContextsCleared",
        "Runtime.bindingCalled", "Network.requestWillBeSent", "Network.requestWillBeSentExtraInfo",
        "Network.responseReceived", "Network.responseReceivedExtraInfo", "Network.loadingFinished",
        "Network.loadingFailed", "Network.dataReceived", "Network.requestServedFromCache", "DOM.documentUpdated",
        "DOM.setChildNodes", "DOM.attributeModified", "DOM.attributeRemoved", "DOM.childNodeInserted",
        "DOM.childNodeRemoved", "DOM.characterDataModified", "Log.entryAdded",
        "Target.targetCreated", "Target.targetInfoChanged", "Target.targetDestroyed", "Target.attachedToTarget", "Target.detachedFromTarget",
    ];
    let webview = app.get_webview(&browser_label(task_id)).ok_or_else(|| "the browser page is not open".to_string())?;
    let (tx, rx) = mpsc::channel::<Result<(), String>>();
    webview
        .with_webview(move |platform| {
            let result = (|| -> Result<(), String> {
                let core = unsafe { platform.controller().CoreWebView2() }.map_err(|error| error.to_string())?;
                for event in EVENTS {
                    let bridge = bridge.clone();
                    let name = (*event).to_string();
                    let handler = DevToolsProtocolEventReceivedEventHandler::create(Box::new(move |_sender, args| {
                        if let Some(args) = args {
                            let mut raw = windows_core::PWSTR::null();
                            if unsafe { args.ParameterObjectAsJson(&mut raw) }.is_ok() {
                                let text = take_pwstr(raw);
                                if let Ok(params) = serde_json::from_str::<Value>(&text) {
                                    bridge.emit_event(&name, params);
                                }
                            }
                        }
                        Ok(())
                    }));
                    let mut token = 0i64;
                    unsafe {
                        let receiver = core
                            .GetDevToolsProtocolEventReceiver(PCWSTR(HSTRING::from(*event).as_ptr()))
                            .map_err(|error| error.to_string())?;
                        receiver.add_DevToolsProtocolEventReceived(&handler, &mut token)
                            .map_err(|error| error.to_string())?;
                    }
                }
                Ok(())
            })();
            let _ = tx.send(result);
        })
        .map_err(|error| error.to_string())?;
    rx.recv_timeout(Duration::from_secs(10)).map_err(|_| "subscribing to WebView2 events timed out".to_string())?
}

#[cfg(not(windows))]
fn subscribe_events(_app: &AppHandle, _task_id: &str, _bridge: Arc<Bridge>) -> Result<(), String> {
    Err("native CDP is only implemented for WebView2 on Windows".into())
}

fn browser_label(task_id: &str) -> String {
    format!(
        "browser-{}",
        task_id.chars().map(|ch| if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' { ch } else { '-' }).collect::<String>()
    )
}

fn start_server(app: &AppHandle, task_id: &str) -> Result<Arc<CdpServer>, String> {
    let listener = TcpListener::bind("127.0.0.1:0").map_err(|error| error.to_string())?;
    listener.set_nonblocking(true).map_err(|error| error.to_string())?;
    let port = listener.local_addr().map_err(|error| error.to_string())?.port();
    let token = Uuid::new_v4().to_string();
    let bridge = Arc::new(Bridge {
        app: app.clone(),
        task_id: task_id.to_string(),
        tab_id: format!("tab-{}", Uuid::new_v4()),
        page_id: format!("page-{}", Uuid::new_v4()),
        clients: Mutex::new(HashMap::new()),
        sessions: Mutex::new(HashMap::new()),
        next_client: AtomicU64::new(1),
        subscribed: AtomicBool::new(false),
    });
    let server = Arc::new(CdpServer {
        url: format!("http://127.0.0.1:{port}"),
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

pub fn close_task(task_id: &str) {
    if let Some(server) = servers().lock().remove(task_id) {
        server.stop.store(true, Ordering::Relaxed);
        let clients = server.bridge.clients.lock();
        for entry in clients.values() {
            let _ = entry.tx.send("{\"method\":\"Inspector.detached\",\"params\":{\"reason\":\"target closed\"}}".into());
            let _ = entry.socket.shutdown(std::net::Shutdown::Both);
        }
        drop(clients);
        server.bridge.sessions.lock().clear();
    }
}

pub fn page_closed(task_id: &str) {
    let Some(server) = servers().lock().get(task_id).cloned() else {
        return;
    };
    let senders: Vec<_> = server
        .bridge
        .clients
        .lock()
        .values()
        .filter(|entry| entry.discover)
        .map(|entry| entry.tx.clone())
        .collect();
    let text = serde_json::to_string(&json!({
        "method": "Target.targetDestroyed",
        "params": { "targetId": server.bridge.page_id },
    }))
    .unwrap_or_default();
    for tx in senders {
        let _ = tx.send(text.clone());
    }
    server.bridge.sessions.lock().clear();
    let clients = server.bridge.clients.lock();
    for entry in clients.values() {
        let _ = entry.socket.shutdown(std::net::Shutdown::Both);
    }
    drop(clients);
    server.bridge.clients.lock().clear();
    server.bridge.subscribed.store(false, Ordering::SeqCst);
}

pub fn page_info_changed(app: &AppHandle, task_id: &str) {
    let server = servers().lock().get(task_id).cloned();
    let _ = app;
    if let Some(server) = server {
        server.bridge.page_info_changed();
    }
}

fn handle_http(mut stream: TcpStream, server: Arc<CdpServer>) -> Result<(), String> {
    stream.set_nonblocking(false).map_err(|error| error.to_string())?;
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok();
    let (request, headers) = read_http(&mut stream)?;
    let mut parts = request.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("");
    if method != "GET" {
        return write_http(&mut stream, 405, "Method Not Allowed", b"");
    }
    let host = headers.get("host").map(String::as_str).unwrap_or("");
    let host_ok = host == format!("127.0.0.1:{}", server.url.rsplit(':').next().unwrap_or(""))
        || host == format!("localhost:{}", server.url.rsplit(':').next().unwrap_or(""));
    if !host_ok {
        return write_http(&mut stream, 403, "Forbidden", b"");
    }
    if let Some(origin) = headers.get("origin") {
        let allowed = origin == &format!("http://127.0.0.1:{}", server.url.rsplit(':').next().unwrap_or(""))
            || origin == &format!("http://localhost:{}", server.url.rsplit(':').next().unwrap_or(""));
        if !allowed {
            return write_http(&mut stream, 403, "Forbidden", b"");
        }
    }
    let path = path.split('?').next().unwrap_or(path);
    if path == "/json/version" || path == "/json/list" || path == "/json" {
        let target = json!({
            "id": server.bridge.page_id,
            "type": "page",
            "title": page_state(&server.bridge.app, &server.bridge.task_id).1,
            "url": page_state(&server.bridge.app, &server.bridge.task_id).0,
            "webSocketDebuggerUrl": format!("ws://127.0.0.1:{}/devtools/page/{}", server.url.rsplit(':').next().unwrap_or(""), server.token),
        });
        let body = if path == "/json/version" {
            json!({
                "Browser": "Chrome/120.0.0.0",
                "Protocol-Version": "1.3",
                "User-Agent": "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36",
                "V8-Version": "12.0",
                "WebKit-Version": "537.36",
                "webSocketDebuggerUrl": format!("ws://127.0.0.1:{}/devtools/browser/{}", server.url.rsplit(':').next().unwrap_or(""), server.token),
            })
        } else {
            json!([target])
        };
        return write_http(&mut stream, 200, "OK", serde_json::to_string(&body).unwrap_or_default().as_bytes());
    }
    let expected_browser = format!("/devtools/browser/{}", server.token);
    let expected_page = format!("/devtools/page/{}", server.token);
    if path == expected_browser || path == expected_page {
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
    let end = buffer.windows(4).position(|window| window == b"\r\n\r\n").unwrap_or(0);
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

fn write_http(stream: &mut TcpStream, status: u16, reason: &str, body: &[u8]) -> Result<(), String> {
    let header = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(header.as_bytes()).map_err(|error| error.to_string())?;
    stream.write_all(body).map_err(|error| error.to_string())?;
    stream.flush().map_err(|error| error.to_string())
}

fn upgrade_websocket(mut stream: TcpStream, headers: &HashMap<String, String>, server: Arc<CdpServer>) -> Result<(), String> {
    if !headers.get("upgrade").map(|value| value.eq_ignore_ascii_case("websocket")).unwrap_or(false) {
        return write_http(&mut stream, 400, "Bad Request", b"");
    }
    let key = headers.get("sec-websocket-key").ok_or_else(|| "missing websocket key".to_string())?;
    let mut hasher = Sha1::new();
    hasher.update(key.as_bytes());
    hasher.update(b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
    let accept = base64::engine::general_purpose::STANDARD.encode(hasher.finalize());
    let response = format!(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
    );
    stream.write_all(response.as_bytes()).map_err(|error| error.to_string())?;
    stream.flush().map_err(|error| error.to_string())?;
    stream.set_read_timeout(None).ok();
    stream.set_nodelay(true).ok();
    serve_websocket(stream, server)
}

fn ensure_page(server: &Arc<CdpServer>) -> Result<(), String> {
    let created = browser::state_of_task(&server.bridge.task_id).is_none();
    if created {
        let _ = browser::ensure_child(&server.bridge.app, &server.bridge.task_id)?;
        browser::show_default(&server.bridge.task_id);
    }
    if !server.bridge.subscribed.swap(true, Ordering::SeqCst) {
        if let Err(error) = subscribe_events(&server.bridge.app, &server.bridge.task_id, server.bridge.clone()) {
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
    server.bridge.clients.lock().insert(client, Client { tx, socket: stream.try_clone().map_err(|error| error.to_string())?, discover: false });
    crate::events::emit(&server.bridge.app, "browserConnected", json!(server.bridge.task_id));
    let mut writer = stream.try_clone().map_err(|error| error.to_string())?;
    std::thread::spawn(move || {
        while let Ok(text) = rx.recv() {
            if write_ws_text(&mut writer, &text).is_err() {
                break;
            }
        }
    });
    let mut reader = stream;
    let mut fragment: Vec<u8> = Vec::new();
    loop {
        let frame = match read_ws_frame(&mut reader) {
            Ok(frame) => frame,
            Err(_) => break,
        };
        match frame {
            WsFrame::Text(text) => server.bridge.receive(client, &text),
            WsFrame::Binary(bytes) => {
                if let Ok(text) = String::from_utf8(bytes) {
                    server.bridge.receive(client, &text);
                }
            }
            WsFrame::Ping(payload) => {
                let mut stream = reader.try_clone().map_err(|error| error.to_string())?;
                write_ws_frame(&mut stream, 0x0A, &payload).ok();
            }
            WsFrame::Continuation(bytes, fin) => {
                fragment.extend_from_slice(&bytes);
                if fin {
                    if let Ok(text) = String::from_utf8(std::mem::take(&mut fragment)) {
                        server.bridge.receive(client, &text);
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
    let sessions: Vec<_> = server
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
    stream.read_exact(&mut head).map_err(|error| error.to_string())?;
    let fin = head[0] & 0x80 != 0;
    let opcode = head[0] & 0x0F;
    let masked = head[1] & 0x80 != 0;
    let mut length = (head[1] & 0x7F) as usize;
    if length == 126 {
        let mut raw = [0u8; 2];
        stream.read_exact(&mut raw).map_err(|error| error.to_string())?;
        length = u16::from_be_bytes(raw) as usize;
    } else if length == 127 {
        let mut raw = [0u8; 8];
        stream.read_exact(&mut raw).map_err(|error| error.to_string())?;
        length = u64::from_be_bytes(raw) as usize;
    }
    if length > 64 * 1024 * 1024 {
        return Err("websocket frame is too large".into());
    }
    let mut mask = [0u8; 4];
    if masked {
        stream.read_exact(&mut mask).map_err(|error| error.to_string())?;
    }
    let mut payload = vec![0u8; length];
    stream.read_exact(&mut payload).map_err(|error| error.to_string())?;
    if masked {
        for (index, byte) in payload.iter_mut().enumerate() {
            *byte ^= mask[index % 4];
        }
    }
    match opcode {
        0x0 => Ok(WsFrame::Continuation(payload, fin)),
        0x1 => Ok(if fin { WsFrame::Text(String::from_utf8_lossy(&payload).to_string()) } else { WsFrame::Continuation(payload, false) }),
        0x2 => Ok(if fin { WsFrame::Binary(payload) } else { WsFrame::Continuation(payload, false) }),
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
    stream.write_all(&header).map_err(|error| error.to_string())?;
    stream.write_all(payload).map_err(|error| error.to_string())?;
    stream.flush().map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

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
        client.write_all(&[0x01, 0x80 | 3, mask[0], mask[1], mask[2], mask[3], b'a' ^ mask[0], b'b' ^ mask[1], b'c' ^ mask[2]]).unwrap();
        client.write_all(&[0x80, 0x80 | 2, mask[0], mask[1], mask[2], mask[3], b'd' ^ mask[0], b'e' ^ mask[1]]).unwrap();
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
            .write_all(b"GET /json/version HTTP/1.1\r\nHost: 127.0.0.1:9\r\nUpgrade: websocket\r\n\r\n")
            .unwrap();
        let (request, headers) = read_http(&mut server).unwrap();
        assert_eq!(request, "GET /json/version HTTP/1.1");
        assert_eq!(headers.get("host").map(String::as_str), Some("127.0.0.1:9"));
        assert_eq!(headers.get("upgrade").map(String::as_str), Some("websocket"));
    }
}
