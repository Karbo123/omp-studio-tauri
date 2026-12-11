// 右栏的内置浏览器：任务一个原生子 WebView，盖在占位区上。AI 的 CDP 控制还没接；这里只做用户浏览。
use std::collections::HashMap;
use std::sync::OnceLock;

use parking_lot::Mutex;
use serde_json::{json, Value};
use tauri::webview::{PageLoadEvent, WebviewBuilder};
use tauri::{Emitter, WebviewUrl};
use tauri::{AppHandle, LogicalPosition, LogicalSize, Manager};

use crate::state::AppState;

struct BrowserEntry {
    webview: tauri::Webview,
    state: Value,
}

static BROWSER: OnceLock<Mutex<HashMap<String, BrowserEntry>>> = OnceLock::new();

fn browsers() -> &'static Mutex<HashMap<String, BrowserEntry>> {
    BROWSER.get_or_init(|| Mutex::new(HashMap::new()))
}

fn label(task_id: &str) -> String {
    format!(
        "browser-{}",
        task_id.chars().map(|ch| if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' { ch } else { '-' }).collect::<String>()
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

fn emit(app: &AppHandle, state: &Value) {
    let _ = app.emit("browserState", state.clone());
}

fn update(app: &AppHandle, task_id: &str, patch: impl FnOnce(&mut Value)) {
    let mut map = browsers().lock();
    let Some(entry) = map.get_mut(task_id) else {
        return;
    };
    patch(&mut entry.state);
    let state = entry.state.clone();
    drop(map);
    emit(app, &state);
}

fn history_flags(app: &AppHandle, task_id: &str, webview: &tauri::Webview) {
    let app = app.clone();
    let task_id = task_id.to_string();
    let _ = webview.eval_with_callback(
        "JSON.stringify({ back: history.length > 1, forward: false })",
        move |value| {
            let Ok(parsed) = serde_json::from_str::<Value>(&value) else {
                return;
            };
            update(&app, &task_id, |state| {
                state["canGoBack"] = parsed.get("back").cloned().unwrap_or(json!(false));
                state["canGoForward"] = parsed.get("forward").cloned().unwrap_or(json!(false));
            });
        },
    );
}

pub fn is_browsable(url: &str) -> bool {
    url.starts_with("http://") || url.starts_with("https://") || url == "about:blank"
}

pub fn address_to_url(text: &str) -> Option<String> {
    let value = text.trim();
    if value.is_empty() {
        return None;
    }
    let has_space = value.chars().any(char::is_whitespace);
    if !has_space {
        let local = value.starts_with("localhost")
            || value.starts_with("127.")
            || value.starts_with("[::1]");
        if local {
            return url::Url::parse(&format!("http://{value}")).ok().map(|url| url.to_string());
        }
        if let Some((scheme, rest)) = value.split_once(':') {
            let port = rest.chars().next().is_some_and(|ch| ch.is_ascii_digit());
            if !port {
                let Ok(url) = url::Url::parse(value) else {
                    return None;
                };
                return matches!(url.scheme(), "http" | "https").then(|| url.to_string());
            }
        }
        if value.contains('.') && !value.contains('/') {
            if let Ok(url) = url::Url::parse(&format!("https://{value}")) {
                return Some(url.to_string());
            }
        }
    }
    Some(format!(
        "https://www.bing.com/search?q={}",
        percent_encoding::utf8_percent_encode(value, percent_encoding::NON_ALPHANUMERIC)
    ))
}

pub fn place(app: &AppHandle, state: &AppState, task_id: &str, bounds: &Value) -> Result<Value, String> {
    crate::commands::pool(state)?.runner(task_id)?;
    let label = label(task_id);
    if bounds.is_null() {
        if let Some(mut entry) = browsers().lock().remove(task_id) {
            let _ = entry.webview.close();
        }
        return Ok(state_of(task_id, "", "", false));
    }
    let covered = bounds.as_str() == Some("covered");
    if covered {
        if let Some(entry) = browsers().lock().get(task_id) {
            let _ = entry.webview.hide();
            return Ok(entry.state.clone());
        }
        return Ok(state_of(task_id, "", "", false));
    }
    let x = bounds.get("x").and_then(Value::as_f64).unwrap_or(0.0);
    let y = bounds.get("y").and_then(Value::as_f64).unwrap_or(0.0);
    let width = bounds.get("width").and_then(Value::as_f64).unwrap_or(1.0).max(1.0);
    let height = bounds.get("height").and_then(Value::as_f64).unwrap_or(1.0).max(1.0);
    let existing = browsers().lock().get(task_id).map(|entry| entry.webview.clone());
    if let Some(webview) = existing {
        let _ = webview.set_position(LogicalPosition::new(x, y));
        let _ = webview.set_size(LogicalSize::new(width, height));
        let _ = webview.show();
        return Ok(browsers().lock().get(task_id).map(|entry| entry.state.clone()).unwrap_or_else(|| state_of(task_id, "", "", false)));
    }
    let window = app.get_window("main").ok_or_else(|| "main window is missing".to_string())?;
    let app_for_load = app.clone();
    let task_for_load = task_id.to_string();
    let app_for_title = app.clone();
    let task_for_title = task_id.to_string();
    let builder = WebviewBuilder::new(&label, WebviewUrl::External("about:blank".parse().map_err(|error| format!("{error}"))?))
        .on_navigation(|url| is_browsable(url.as_str()))
        .on_page_load(move |webview, payload| {
            let url = payload.url().to_string();
            let loading = matches!(payload.event(), PageLoadEvent::Started);
            update(&app_for_load, &task_for_load, |state| {
                state["url"] = json!(url);
                state["loading"] = json!(loading);
            });
            if !loading {
                history_flags(&app_for_load, &task_for_load, &webview);
            }
        })
        .on_document_title_changed(move |_webview, title| {
            update(&app_for_title, &task_for_title, |state| {
                state["title"] = json!(title);
            });
        });
    let webview = window
        .add_child(builder, LogicalPosition::new(x, y), LogicalSize::new(width, height))
        .map_err(|error| error.to_string())?;
    let value = state_of(task_id, "about:blank", "", false);
    browsers().lock().insert(
        task_id.to_string(),
        BrowserEntry {
            webview: webview.clone(),
            state: value.clone(),
        },
    );
    emit(app, &value);
    let _ = webview.set_focus();
    Ok(value)
}

pub fn navigate(state: &AppState, task_id: &str, text: &str) -> Result<(), String> {
    crate::commands::pool(state)?.runner(task_id)?;
    let url = address_to_url(text).ok_or_else(|| "the address is not a URL".to_string())?;
    let parsed = url::Url::parse(&url).map_err(|error| error.to_string())?;
    let webview = browsers()
        .lock()
        .get(task_id)
        .map(|entry| entry.webview.clone())
        .ok_or_else(|| "the browser page is not open".to_string())?;
    webview.navigate(parsed).map_err(|error| error.to_string())
}

pub fn action(state: &AppState, task_id: &str, action: &str) -> Result<(), String> {
    crate::commands::pool(state)?.runner(task_id)?;
    let webview = browsers()
        .lock()
        .get(task_id)
        .map(|entry| entry.webview.clone())
        .ok_or_else(|| "the browser page is not open".to_string())?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turns_addresses_into_urls() {
        assert_eq!(address_to_url("example.com").as_deref(), Some("https://example.com/"));
        assert_eq!(address_to_url("localhost:3000").as_deref(), Some("http://localhost:3000/"));
        assert!(address_to_url("hello world").unwrap().starts_with("https://www.bing.com/search"));
        assert_eq!(address_to_url("javascript:alert(1)"), None);
    }
}
