// 右栏的内置浏览器：任务一个原生子 WebView，盖在占位区上；同一个页面也是这个任务的 omp 用的 CDP 浏览器。
// 页面在面板显示或 omp 连上时创建；omp 进程不在、面板关着、没有 CDP 客户端时销毁（记下地址，下次重建后载回）。
// 和 Electron 版 src/main/browser/browser-manager.ts 对齐。
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use parking_lot::Mutex;
use serde_json::{json, Value};
use tauri::utils::config::BackgroundThrottlingPolicy;
use tauri::webview::{NewWindowResponse, PageLoadEvent, PermissionResponse, WebviewBuilder};
use tauri::{AppHandle, LogicalPosition, LogicalSize, Manager, WebviewUrl};

use crate::state::AppState;

const DEFAULT_WIDTH: f64 = 1024.0;
const DEFAULT_HEIGHT: f64 = 768.0;

struct BrowserEntry {
    webview: tauri::Webview,
    /// 原始 state：url 保留 about:blank，界面拿到的再映射成空串。
    state: Value,
    /// 面板开着（含被弹窗、菜单暂时挡住）。
    panel_open: bool,
    /// 子 WebView 当前是否可见（面板打开才是 true；截图会临时显示在窗口外）。
    visible: bool,
    /// 任务的 omp 进程在不在。
    omp_running: bool,
    /// omp 用 `Target.createTarget` 打开过这个页面：之后它的 `Target.closeTarget` 才能真的关
    /// （所有者要求的行为，偏离参考版；参考版一律拒绝）。随条目生灭，不会留给下一个页面。
    omp_opened: bool,
    /// 页面因为没人用被关掉时的地址：下次建页面、about:blank 载完时载入，用过（或被别的跳转打断）就清掉。
    restore_url: Option<String>,
}

static BROWSER: OnceLock<Mutex<HashMap<String, BrowserEntry>>> = OnceLock::new();

/// 主 WebView 的 WebView2 环境；子 WebView 通过 `with_environment` 复用它。
/// 这样浏览器页和主界面共享 profile / 浏览器进程，也能在带 `WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS`
/// （E2E 远程调试端口）启动时创建成功。环境在 UI 线程创建、只在 UI 线程交给 WebView2，
/// COM 接口本身不实现 Send/Sync，这里只用来跨线程暂存同一个引用（AddRef 由 Clone 完成）。
#[cfg(windows)]
struct SharedEnvironment(webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Environment);

#[cfg(windows)]
unsafe impl Send for SharedEnvironment {}
#[cfg(windows)]
unsafe impl Sync for SharedEnvironment {}

#[cfg(windows)]
static MAIN_ENVIRONMENT: OnceLock<SharedEnvironment> = OnceLock::new();

#[cfg(windows)]
pub fn remember_main_environment(
    environment: webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Environment,
) {
    let _ = MAIN_ENVIRONMENT.set(SharedEnvironment(environment));
}
static CREATING: OnceLock<Mutex<()>> = OnceLock::new();
/// omp 进程在的任务：新建页面时取初值，之后由 set_omp_running 更新。
static OMP_RUNNING: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
/// 正在 place 的任务：页面创建要先于 panel_open 落到条目上，期间不能被 collect 回收。
static PANEL_PENDING: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
/// navigate 不带 AppHandle（命令签名沿用 Electron 版）：第一次见到 AppHandle 时记住，创建页面向它要主窗口。
static APP: OnceLock<AppHandle> = OnceLock::new();

fn remember_app(app: &AppHandle) {
    let _ = APP.set(app.clone());
}

fn app_handle() -> Option<&'static AppHandle> {
    APP.get()
}

fn browsers() -> &'static Mutex<HashMap<String, BrowserEntry>> {
    BROWSER.get_or_init(|| Mutex::new(HashMap::new()))
}

fn omp_running() -> &'static Mutex<HashSet<String>> {
    OMP_RUNNING.get_or_init(|| Mutex::new(HashSet::new()))
}

fn panel_pending() -> &'static Mutex<HashSet<String>> {
    PANEL_PENDING.get_or_init(|| Mutex::new(HashSet::new()))
}

pub(crate) fn label(task_id: &str) -> String {
    format!(
        "browser-{}",
        task_id
            .chars()
            .map(
                |ch| if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                    ch
                } else {
                    '-'
                }
            )
            .collect::<String>()
    )
}

fn state_of(task_id: &str, url: &str, title: &str, loading: bool) -> Value {
    json!({
        "taskId": task_id,
        "url": url,
        "title": title,
        "loading": loading,
        "canGoBack": false,
        "canGoForward": false,
    })
}

fn empty_state(task_id: &str) -> Value {
    state_of(task_id, "", "", false)
}

/// 界面看到的 state：about:blank 是内部占位，地址栏不显示它。
fn ui_state(state: &Value) -> Value {
    let mut value = state.clone();
    if value.get("url").and_then(Value::as_str) == Some("about:blank") {
        value["url"] = json!("");
    }
    value
}

fn emit(app: &AppHandle, state: &Value) {
    crate::events::emit(app, "browserState", ui_state(state));
}

fn update(app: &AppHandle, task_id: &str, patch: impl FnOnce(&mut Value)) {
    let state = {
        let mut map = browsers().lock();
        let Some(entry) = map.get_mut(task_id) else {
            return;
        };
        patch(&mut entry.state);
        entry.state.clone()
    };
    emit(app, &state);
}

fn history_flags(app: &AppHandle, task_id: &str, webview: &tauri::Webview) {
    #[cfg(windows)]
    {
        let app = app.clone();
        let task_id = task_id.to_string();
        let _ = webview.with_webview(move |platform| {
            let Ok(core) = (unsafe { platform.controller().CoreWebView2() }) else {
                return;
            };
            let mut back = windows_core::BOOL(0);
            let mut forward = windows_core::BOOL(0);
            unsafe {
                let _ = core.CanGoBack(&mut back);
                let _ = core.CanGoForward(&mut forward);
            }
            update(&app, &task_id, |state| {
                state["canGoBack"] = json!(back.as_bool());
                state["canGoForward"] = json!(forward.as_bool());
            });
        });
        return;
    }
    #[cfg(not(windows))]
    {
        let app = app.clone();
        let task_id = task_id.to_string();
        let _ = webview.eval_with_callback("history.length > 1 ? '1' : '0'", move |value| {
            let back = value.trim().trim_matches('"') == "1";
            update(&app, &task_id, |state| {
                state["canGoBack"] = json!(back);
            });
        });
    }
}

pub fn is_browsable(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://") || url == "about:blank"
}

fn local_host_re() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| {
        regex::Regex::new(r"(?i)^(localhost|127(?:\.\d{1,3}){3}|\[::1\])(?::\d+)?(?:[/?#]|$)")
            .expect("local host regex")
    })
}

fn scheme_re() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"(?i)^[a-z][a-z\d+.-]*:").expect("scheme regex"))
}

fn host_port_re() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"(?i)^[^:/]+:\d+(?:[/?#]|$)").expect("host port regex"))
}

fn hostname_re() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"^[^/?#]+\.[^/?#]+").expect("hostname regex"))
}

pub fn address_to_url(text: &str) -> Option<String> {
    let value = text.trim();
    if value.is_empty() {
        return None;
    }
    if !value.chars().any(char::is_whitespace) {
        if local_host_re().is_match(value) {
            return url::Url::parse(&format!("http://{value}"))
                .ok()
                .map(|url| url.to_string());
        }
        // `host:port` 也会被当成协议，先排除它。
        if scheme_re().is_match(value) && !host_port_re().is_match(value) {
            let url = url::Url::parse(value).ok()?;
            return matches!(url.scheme(), "http" | "https").then(|| url.to_string());
        }
        if hostname_re().is_match(value) {
            if let Ok(url) = url::Url::parse(&format!("https://{value}")) {
                return Some(url.to_string());
            }
        }
    }
    Some(format!(
        "https://www.bing.com/search?q={}",
        encode_uri_component(value)
    ))
}

/// encodeURIComponent：只留下字母数字和 `- _ . ! ~ * ' ( )`。
fn encode_uri_component(value: &str) -> String {
    use percent_encoding::{AsciiSet, NON_ALPHANUMERIC};
    const SET: &AsciiSet = &NON_ALPHANUMERIC
        .remove(b'-')
        .remove(b'_')
        .remove(b'.')
        .remove(b'!')
        .remove(b'~')
        .remove(b'*')
        .remove(b'\'')
        .remove(b'(')
        .remove(b')');
    percent_encoding::utf8_percent_encode(value, SET).to_string()
}

/// about:blank 载完（或被别的跳转打断）时载回上次没人用而关掉时的地址。
fn page_loaded(app: &AppHandle, task_id: &str, webview: &tauri::Webview, url: &str, loading: bool) {
    let restore = {
        let mut map = browsers().lock();
        let Some(entry) = map.get_mut(task_id) else {
            return;
        };
        entry.state["url"] = json!(url);
        entry.state["loading"] = json!(loading);
        // 紧接着跳到别的地址时这次载入被打断：不再载回原来的地址。
        if loading && url != "about:blank" {
            entry.restore_url = None;
        }
        if !loading && url == "about:blank" {
            entry.restore_url.take()
        } else {
            None
        }
    };
    if let Some(state) = browsers()
        .lock()
        .get(task_id)
        .map(|entry| entry.state.clone())
    {
        emit(app, &state);
    }
    if !loading {
        history_flags(app, task_id, webview);
    }
    crate::features::browser_cdp::page_info_changed(task_id);
    if let Some(restore) = restore {
        if let Ok(parsed) = url::Url::parse(&restore) {
            let _ = webview.navigate(parsed);
        }
    }
}

pub fn ensure_child(app: &AppHandle, task_id: &str) -> Result<(tauri::Webview, Value), String> {
    let _creating = CREATING.get_or_init(|| Mutex::new(())).lock();
    if let Some(entry) = browsers().lock().get(task_id) {
        return Ok((entry.webview.clone(), entry.state.clone()));
    }
    let window = app
        .get_window("main")
        .ok_or_else(|| "main window is missing".to_string())?;
    let load_app = app.clone();
    let load_task = task_id.to_string();
    let title_app = app.clone();
    let title_task = task_id.to_string();
    let popup_app = app.clone();
    let popup_label = label(task_id);
    let builder = WebviewBuilder::new(
        &label(task_id),
        WebviewUrl::External("about:blank".parse().map_err(|error| format!("{error}"))?),
    )
    .on_navigation(|url| is_browsable(url.as_str()))
    .on_permission_request(|_, _| PermissionResponse::Deny)
    .on_new_window(move |url, _features| {
        // 只有一个页面：新窗口在原页面里打开。
        if is_browsable(url.as_str()) {
            if let Some(webview) = popup_app.get_webview(&popup_label) {
                let _ = webview.navigate(url);
            }
        }
        NewWindowResponse::Deny
    })
    .on_page_load(move |webview, payload| {
        page_loaded(
            &load_app,
            &load_task,
            &webview,
            payload.url().as_str(),
            matches!(payload.event(), PageLoadEvent::Started),
        );
    })
    .on_document_title_changed(move |_webview, title| {
        update(&title_app, &title_task, |state| {
            state["title"] = json!(title);
        });
        crate::features::browser_cdp::page_info_changed(&title_task);
    })
    // 隐藏的页面也要照常跑定时器、渲染：omp 在后台操作、截图不受影响。
    .background_throttling(BackgroundThrottlingPolicy::Disabled);
    #[cfg(windows)]
    let builder = match MAIN_ENVIRONMENT.get() {
        Some(environment) => builder.with_environment(environment.0.clone()),
        None => builder,
    };
    let webview = window
        .add_child(
            builder,
            LogicalPosition::new(0.0, 0.0),
            LogicalSize::new(DEFAULT_WIDTH, DEFAULT_HEIGHT),
        )
        .map_err(|error| error.to_string())?;
    crate::features::native_input::disable_default_context_menus(&webview);
    let _ = webview.hide();
    remember_app(app);
    let restore_url = browser_state_take_restore(task_id);
    let value = state_of(task_id, "about:blank", "", false);
    let omp = omp_running().lock().contains(task_id);
    browsers().lock().insert(
        task_id.to_string(),
        BrowserEntry {
            webview: webview.clone(),
            state: value.clone(),
            panel_open: false,
            visible: false,
            omp_running: omp,
            omp_opened: false,
            restore_url,
        },
    );
    emit(app, &value);
    Ok((webview, value))
}

fn page_webview(task_id: &str) -> Option<tauri::Webview> {
    browsers()
        .lock()
        .get(task_id)
        .map(|entry| entry.webview.clone())
}

/// 隐藏页截图期间临时把子 WebView 显示在窗口外；Drop 时恢复隐藏。
#[cfg(windows)]
pub(crate) struct CaptureGuard {
    webview: tauri::Webview,
    hide_after: bool,
}

#[cfg(windows)]
impl Drop for CaptureGuard {
    fn drop(&mut self) {
        if self.hide_after {
            let _ = self.webview.hide();
        }
    }
}

/// WebView2 的 `Page.captureScreenshot` 只在页面可见时返回；隐藏页临时移到窗口外显示，
/// 不改变面板状态、不盖住界面，截完由 guard 隐藏。调用方要串行化，避免两个截图互相 hide。
#[cfg(windows)]
pub(crate) fn capture_visible(task_id: &str) -> Option<CaptureGuard> {
    let (webview, visible) = {
        let map = browsers().lock();
        let entry = map.get(task_id)?;
        (entry.webview.clone(), entry.visible)
    };
    if visible {
        return Some(CaptureGuard {
            webview,
            hide_after: false,
        });
    }
    let _ = webview.set_position(LogicalPosition::new(-10000.0, 0.0));
    let _ = webview.show();
    Some(CaptureGuard {
        webview,
        hide_after: true,
    })
}

pub fn place(
    app: &AppHandle,
    state: &AppState,
    task_id: &str,
    bounds: &Value,
) -> Result<Value, String> {
    crate::commands::pool(state)?.runner(task_id)?;
    if bounds.is_null() {
        panel_pending().lock().remove(task_id);
        let webview = {
            let mut map = browsers().lock();
            match map.get_mut(task_id) {
                Some(entry) => {
                    entry.panel_open = false;
                    entry.visible = false;
                    Some(entry.webview.clone())
                }
                None => None,
            }
        };
        if let Some(webview) = webview {
            let _ = webview.hide();
        }
        collect(task_id);
        return Ok(state_of_task(task_id)
            .map(|state| ui_state(&state))
            .unwrap_or_else(|| empty_state(task_id)));
    }
    let covered = bounds.as_str() == Some("covered");
    if covered {
        panel_pending().lock().insert(task_id.to_string());
        let webview = match ensure_child(app, task_id) {
            Ok((webview, _)) => webview,
            Err(error) => {
                panel_pending().lock().remove(task_id);
                return Err(error);
            }
        };
        if let Some(entry) = browsers().lock().get_mut(task_id) {
            entry.panel_open = true;
            entry.visible = false;
        }
        panel_pending().lock().remove(task_id);
        // 藏起来但仍在窗口里；CDP 截图时临时移到窗口外显示（WebView2 只在可见时返回截图）。
        let _ = webview.hide();
        return Ok(state_of_task(task_id)
            .map(|state| ui_state(&state))
            .unwrap_or_else(|| empty_state(task_id)));
    }
    let x = bounds.get("x").and_then(Value::as_f64).unwrap_or(0.0);
    let y = bounds.get("y").and_then(Value::as_f64).unwrap_or(0.0);
    let width = bounds
        .get("width")
        .and_then(Value::as_f64)
        .unwrap_or(1.0)
        .max(1.0);
    let height = bounds
        .get("height")
        .and_then(Value::as_f64)
        .unwrap_or(1.0)
        .max(1.0);
    // 渲染进程给的是 CSS 像素（已按整页缩放放大过），子 WebView 的坐标是设备无关像素，再乘一次缩放。
    let scale = state.settings.get().font_size as f64 / crate::settings::DEFAULT_FONT_SIZE as f64;
    let scale = if scale > 0.0 { scale } else { 1.0 };
    let x = (x * scale).round();
    let y = (y * scale).round();
    let width = (width * scale).round().max(1.0);
    let height = (height * scale).round().max(1.0);
    panel_pending().lock().insert(task_id.to_string());
    let (webview, _) = match ensure_child(app, task_id) {
        Ok(value) => value,
        Err(error) => {
            panel_pending().lock().remove(task_id);
            return Err(error);
        }
    };
    if let Some(entry) = browsers().lock().get_mut(task_id) {
        entry.panel_open = true;
        entry.visible = true;
    }
    panel_pending().lock().remove(task_id);
    let _ = webview.set_position(LogicalPosition::new(x, y));
    let _ = webview.set_size(LogicalSize::new(width, height));
    let _ = webview.show();
    Ok(state_of_task(task_id)
        .map(|state| ui_state(&state))
        .unwrap_or_else(|| empty_state(task_id)))
}

/// omp 打开页面（`Target.createTarget`）：记下"这一页是它开的"，之后它才能关。
pub fn mark_omp_opened(task_id: &str) {
    if let Some(entry) = browsers().lock().get_mut(task_id) {
        entry.omp_opened = true;
    }
}

/// 这一页是不是 omp 自己打开的（见 `BrowserEntry::omp_opened`）。
pub fn omp_opened(task_id: &str) -> bool {
    browsers()
        .lock()
        .get(task_id)
        .map(|entry| entry.omp_opened)
        .unwrap_or(false)
}

/// omp 关掉它自己打开的页面（`Target.closeTarget`）：销毁子 WebView、通知 CDP 客户端
/// （`targetDestroyed`）、发 `browserClosed` 让界面收起面板。CDP 口保留，omp 下次连接会重新建页面。
/// 返回 false = 没有页面可关。
pub fn close_page(app: &AppHandle, task_id: &str) -> bool {
    let entry = browsers().lock().remove(task_id);
    let Some(entry) = entry else {
        return false;
    };
    crate::features::browser_cdp::page_closed(task_id);
    let _ = entry.webview.close();
    crate::events::emit(app, "browserClosed", json!(task_id));
    true
}

/// omp 进程不在、面板关着、没有 CDP 客户端：页面没人用，销毁它（省一个渲染进程），记下地址。
pub fn collect(task_id: &str) {
    let unused = {
        let map = browsers().lock();
        match map.get(task_id) {
            Some(entry) => {
                !entry.panel_open
                    && !entry.omp_running
                    && !panel_pending().lock().contains(task_id)
                    && crate::features::browser_cdp::client_count(task_id) == 0
            }
            None => false,
        }
    };
    if !unused {
        return;
    }
    let entry = browsers().lock().remove(task_id);
    let Some(entry) = entry else {
        return;
    };
    let url = entry
        .state
        .get("url")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if is_browsable(&url) && url != "about:blank" {
        browser_state_store_restore(task_id, &url);
    }
    crate::features::browser_cdp::page_closed(task_id);
    let _ = entry.webview.close();
}

pub fn close_all() {
    let ids: Vec<String> = browsers().lock().keys().cloned().collect();
    for id in ids {
        close_task(&id);
    }
    crate::features::browser_cdp::close_all();
}

pub fn close_task(task_id: &str) {
    omp_running().lock().remove(task_id);
    panel_pending().lock().remove(task_id);
    browser_state_forget(task_id);
    let entry = browsers().lock().remove(task_id);
    if let Some(entry) = entry {
        crate::features::browser_cdp::page_closed(task_id);
        let _ = entry.webview.close();
    }
    crate::features::browser_cdp::close_task(task_id);
}

/// 任务的 omp 进程起了 / 没了（任务状态不是 stopped / error 算在）。没开过浏览器的任务不建。
pub fn set_omp_running(task_id: &str, running: bool) {
    {
        let mut set = omp_running().lock();
        if running {
            set.insert(task_id.to_string());
        } else {
            set.remove(task_id);
        }
    }
    {
        let mut map = browsers().lock();
        if let Some(entry) = map.get_mut(task_id) {
            entry.omp_running = running;
        }
    }
    if !running {
        collect(task_id);
    }
}

pub fn state_of_task(task_id: &str) -> Option<Value> {
    browsers()
        .lock()
        .get(task_id)
        .map(|entry| entry.state.clone())
}

/// 没有页面时也给 CDP 一个空地址 / 标题。
pub fn cdp_page(task_id: &str) -> Option<(String, String)> {
    let map = browsers().lock();
    let entry = map.get(task_id)?;
    Some((
        entry
            .state
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        entry
            .state
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
    ))
}

pub fn navigate(state: &AppState, task_id: &str, text: &str) -> Result<(), String> {
    crate::commands::pool(state)?.runner(task_id)?;
    let url = address_to_url(text).ok_or_else(|| "只能打开 http / https 地址".to_string())?;
    let parsed = url::Url::parse(&url).map_err(|error| error.to_string())?;
    if let Some(webview) = page_webview(task_id) {
        return webview.navigate(parsed).map_err(|error| error.to_string());
    }
    let app = app_handle()
        .cloned()
        .ok_or_else(|| "the browser page is not open".to_string())?;
    navigate_url(&app, task_id, &url)
}

pub fn navigate_url(app: &AppHandle, task_id: &str, url: &str) -> Result<(), String> {
    let parsed = url::Url::parse(url).map_err(|error| error.to_string())?;
    let (webview, _) = ensure_child(app, task_id)?;
    webview.navigate(parsed).map_err(|error| error.to_string())
}

pub fn action(state: &AppState, task_id: &str, action: &str) -> Result<(), String> {
    crate::commands::pool(state)?.runner(task_id)?;
    let Some(webview) = page_webview(task_id) else {
        return Ok(());
    };
    match action {
        "back" => {
            let _ = webview.eval("history.back()");
        }
        "forward" => {
            let _ = webview.eval("history.forward()");
        }
        "reload" => webview.reload().map_err(|error| error.to_string())?,
        "stop" => {
            let _ = webview.eval("window.stop()");
        }
        _ => return Err("unknown browser action".into()),
    }
    Ok(())
}

// ---------- 页面销毁时的地址记忆 ----------

static RESTORE_URLS: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();

fn restore_urls() -> &'static Mutex<HashMap<String, String>> {
    RESTORE_URLS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn browser_state_store_restore(task_id: &str, url: &str) {
    restore_urls()
        .lock()
        .insert(task_id.to_string(), url.to_string());
}

fn browser_state_take_restore(task_id: &str) -> Option<String> {
    restore_urls().lock().remove(task_id)
}

fn browser_state_forget(task_id: &str) {
    restore_urls().lock().remove(task_id);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turns_addresses_into_urls() {
        assert_eq!(
            address_to_url("example.com").as_deref(),
            Some("https://example.com/")
        );
        assert_eq!(
            address_to_url("localhost:3000").as_deref(),
            Some("http://localhost:3000/")
        );
        assert_eq!(
            address_to_url("127.0.0.1:8080").as_deref(),
            Some("http://127.0.0.1:8080/")
        );
        assert!(address_to_url("hello world")
            .unwrap()
            .starts_with("https://www.bing.com/search?q=hello%20world"));
        assert_eq!(address_to_url("javascript:alert(1)"), None);
        assert!(!is_browsable("file:///C:/x"));
        assert!(is_browsable("HTTPS://example.com"));
    }
}
