// 应用自身的更新：Tauri updater 检查 GitHub Release 的 latest.json，下载后按用户操作安装。
// 状态和 Electron 版的 UpdateState 对齐；没有 feed / 开发版保持 disabled，不发假状态。
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use serde_json::{json, Value};
use tauri::{AppHandle, Manager};
use tauri_plugin_updater::{Error as UpdaterError, UpdaterExt};

use crate::events;
use crate::state::AppState;

pub fn initial(version: &str, packaged: bool) -> Value {
    initial_for(version, packaged, cfg!(target_os = "macos"))
}

fn initial_for(version: &str, packaged: bool, manual_only: bool) -> Value {
    if !packaged {
        return json!({
            "currentVersion": version,
            "latestVersion": null,
            "phase": "disabled",
            "percent": 0,
            "lastCheckedAt": null,
            "error": null,
            "disabledReason": "not-packaged",
        });
    }
    if manual_only {
        // macOS 的 Squirrel.Mac 安装未签名（ad-hoc）的更新会失败：不提供自动更新，只提示手动下载。
        return json!({
            "currentVersion": version,
            "latestVersion": null,
            "phase": "disabled",
            "percent": 0,
            "lastCheckedAt": null,
            "error": null,
            "disabledReason": "manual-only",
        });
    }
    json!({
        "currentVersion": version,
        "latestVersion": null,
        "phase": "idle",
        "percent": 0,
        "lastCheckedAt": null,
        "error": null,
        "disabledReason": null,
    })
}

pub fn get(state: &AppState) -> Value {
    state.update_state.lock().clone()
}

fn set(app: &AppHandle, state: &AppState, patch: Value) {
    let next = {
        let mut current = state.update_state.lock();
        if let (Some(target), Some(source)) = (current.as_object_mut(), patch.as_object()) {
            for (key, value) in source {
                target.insert(key.clone(), value.clone());
            }
        }
        current.clone()
    };
    events::emit(app, "updateState", next);
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|value| value.as_millis() as i64)
        .unwrap_or(0)
}

fn finish(state: &AppState) {
    state.update_busy.store(false, Ordering::SeqCst);
}

/// 更新源是不是本机目录：`file://` 地址或绝对路径；http(s) 地址返回 None。
/// 参考版 src/main/update/local-feed.ts `localFeedDir`。
pub fn local_feed_dir(source: &str) -> Option<PathBuf> {
    if source.starts_with("file:") {
        return url::Url::parse(source)
            .ok()
            .and_then(|url| url.to_file_path().ok());
    }
    if source.contains("://") || !Path::new(source).is_absolute() {
        return None;
    }
    Some(PathBuf::from(source))
}

/// 本机目录的只读静态服务：只提供目录第一层的普通文件，GET/HEAD，无 Range。以 / 结尾。
pub struct LocalFeed {
    pub dir: PathBuf,
    pub url: String,
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
}

impl LocalFeed {
    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        // 叫醒阻塞在 accept 上的线程。
        let _ = TcpStream::connect(self.addr);
    }
}

impl Drop for LocalFeed {
    fn drop(&mut self) {
        self.stop();
    }
}

static LOCAL_FEED: LazyLock<parking_lot::Mutex<Option<LocalFeed>>> =
    LazyLock::new(|| parking_lot::Mutex::new(None));

/// 测试可以要求固定端口（`STUDIO_UPDATE_FEED_PORT`），让 latest.json 里的绝对下载地址能指回来；
/// 生产 / 普通运行固定用 0（系统分配）。
fn feed_port() -> u16 {
    std::env::var("STUDIO_UPDATE_FEED_PORT")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(0)
}

pub fn serve_feed_dir(dir: &Path) -> Result<LocalFeed, String> {
    let listener = TcpListener::bind(("127.0.0.1", feed_port()))
        .map_err(|error| format!("update feed: bind failed: {error}"))?;
    let addr = listener
        .local_addr()
        .map_err(|error| format!("update feed: no local address: {error}"))?;
    let stop = Arc::new(AtomicBool::new(false));
    let stop_thread = Arc::clone(&stop);
    let root = dir.to_path_buf();
    std::thread::Builder::new()
        .name("update-feed".into())
        .spawn(move || {
            for stream in listener.incoming() {
                if stop_thread.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(mut stream) = stream else {
                    continue;
                };
                let root = root.clone();
                std::thread::spawn(move || {
                    let _ = respond(&root, &mut stream);
                });
            }
        })
        .map_err(|error| format!("update feed: server thread failed: {error}"))?;
    log::info!(
        "update feed: serving {} on port {}",
        dir.display(),
        addr.port()
    );
    Ok(LocalFeed {
        dir: dir.to_path_buf(),
        url: format!("http://127.0.0.1:{}/", addr.port()),
        addr,
        stop,
    })
}

fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let hex = text.get(index + 1..index + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn respond(root: &Path, stream: &mut TcpStream) -> std::io::Result<()> {
    // 只读请求头，够判方法 / 路径就行。
    let mut buffer = [0u8; 8192];
    let read = stream.read(&mut buffer)?;
    let head = String::from_utf8_lossy(&buffer[..read]);
    let mut parts = head.lines().next().unwrap_or_default().split_whitespace();
    let method = parts.next().unwrap_or_default().to_string();
    let target = parts.next().unwrap_or("/").to_string();
    log::info!("update feed: {method} {target}");
    if method != "GET" && method != "HEAD" {
        return write_response(
            stream,
            405,
            "text/plain",
            b"method not allowed",
            &[("Allow", "GET, HEAD")],
        );
    }
    let path = target.split(['?', '#']).next().unwrap_or("/");
    let name = path.trim_start_matches('/');
    let Some(name) = percent_decode(name) else {
        return write_response(stream, 400, "text/plain", b"bad request", &[]);
    };
    // 只认目录第一层的普通文件名：空、隐藏文件、子目录、..、盘符、反斜杠一律 404。
    if name.is_empty()
        || name.starts_with('.')
        || name.contains(['/', '\\', ':'])
        || Path::new(&name).file_name() != Some(std::ffi::OsStr::new(&name))
    {
        return write_response(stream, 404, "text/plain", b"not found", &[]);
    }
    let file = root.join(&name);
    let Ok(info) = std::fs::metadata(&file) else {
        return write_response(stream, 404, "text/plain", b"not found", &[]);
    };
    if !info.is_file() {
        return write_response(stream, 404, "text/plain", b"not found", &[]);
    }
    let content_type = if name.ends_with(".yml") || name.ends_with(".yaml") {
        "text/yaml; charset=utf-8"
    } else {
        "application/octet-stream"
    };
    let header = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        info.len(),
        content_type
    );
    stream.write_all(header.as_bytes())?;
    if method == "HEAD" {
        return stream.flush();
    }
    let mut file = std::fs::File::open(&file)?;
    std::io::copy(&mut file, stream)?;
    stream.flush()
}

fn write_response(
    stream: &mut TcpStream,
    status: u16,
    content_type: &str,
    body: &[u8],
    extra: &[(&str, &str)],
) -> std::io::Result<()> {
    let reason = match status {
        400 => "Bad Request",
        404 => "Not Found",
        405 => "Method Not Allowed",
        _ => "OK",
    };
    let mut head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\nContent-Type: {content_type}\r\nConnection: close\r\n",
        body.len()
    );
    for (key, value) in extra {
        head.push_str(&format!("{key}: {value}\r\n"));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes())?;
    stream.write_all(body)?;
    stream.flush()
}

/// `STUDIO_UPDATE_URL` 覆盖：本机目录起回环服务，http(s) 直接用；没设置时返回 None（用编译进配置的 endpoint）。
fn feed_endpoint() -> Result<Option<url::Url>, String> {
    let Some(source) = std::env::var("STUDIO_UPDATE_URL")
        .ok()
        .filter(|source| !source.is_empty())
    else {
        return Ok(None);
    };
    if let Some(dir) = local_feed_dir(&source) {
        if !dir.is_dir() {
            return Err(format!(
                "update feed: local directory {} does not exist",
                dir.display()
            ));
        }
        let mut slot = LOCAL_FEED.lock();
        let reuse = slot.as_ref().is_some_and(|feed| feed.dir == dir);
        if !reuse {
            *slot = Some(serve_feed_dir(&dir)?);
        }
        let url = slot
            .as_ref()
            .map(|feed| feed.url.clone())
            .unwrap_or_default();
        // Tauri 的 updater 直接把 endpoint 当 manifest 地址（不自动拼 latest.json）。
        let manifest = format!("{url}latest.json");
        log::info!(
            "update feed: STUDIO_UPDATE_URL {} -> {manifest}",
            dir.display()
        );
        return url::Url::parse(&manifest)
            .map(Some)
            .map_err(|error| format!("update feed: bad local url: {error}"));
    }
    let mut url = url::Url::parse(&source)
        .map_err(|error| format!("STUDIO_UPDATE_URL is not a valid URL: {error}"))?;
    // 和本地目录一致：endpoint 就是 manifest 地址；给的若已是 .json 就原样用。
    if !url.path().ends_with(".json") {
        if !url.path().ends_with('/') {
            url.set_path(&format!("{}/", url.path()));
        }
        let path = format!("{}latest.json", url.path());
        url.set_path(&path);
    }
    Ok(Some(url))
}

/// 更新检查 / 下载用的代理：设置里的显式代理优先，空着跟随系统代理（参考版是 updater 的 `mode: system`）。
fn updater_proxy(app: &AppHandle, state: &AppState, feed: Option<&url::Url>) -> Option<url::Url> {
    let target = match feed {
        Some(url) => url.as_str().to_string(),
        None => app
            .config()
            .plugins
            .0
            .get("updater")
            .and_then(|value| value.get("endpoints"))
            .and_then(Value::as_array)
            .and_then(|endpoints| endpoints.first())
            .and_then(Value::as_str)
            .unwrap_or("https://github.com/")
            .to_string(),
    };
    crate::system_proxy::resolve(state.settings.proxy().as_deref(), &target)
        .and_then(|proxy| url::Url::parse(&proxy).ok())
}

/// 按给定代理检查更新；`None` 为直连。系统代理不通时调用方会再用直连重试一次（Chromium 的代理回退）。
async fn check_updates(
    app: &AppHandle,
    feed: Option<&url::Url>,
    proxy: Option<url::Url>,
    direct: bool,
) -> Result<Option<tauri_plugin_updater::Update>, UpdaterError> {
    let mut builder = app.updater_builder();
    if let Some(feed) = feed {
        builder = builder
            .endpoints(vec![feed.clone()])
            .map_err(|error| UpdaterError::from(std::io::Error::other(error.to_string())))?;
    }
    if let Some(proxy) = proxy {
        builder = builder.proxy(proxy);
    }
    // reqwest 默认会自动读系统代理；回退直连时必须显式清掉，否则仍然走同一个代理。
    if direct {
        builder = builder.no_proxy();
    }
    builder.build()?.check().await
}

fn manual_check_is_skipped(manual: bool, has_pending: bool) -> bool {
    manual && has_pending
}

/// 检查结束后要发布的状态：还有已验签的包时，保留“已下载”而不是把安装入口换掉。
fn settled_state(pending: Option<&crate::state::PendingUpdate>, fallback: Value) -> Value {
    match pending {
        Some(pending) => json!({
            "phase": "downloaded",
            "latestVersion": pending.version,
            "percent": 100,
            "lastCheckedAt": now_ms(),
            "error": null,
        }),
        None => fallback,
    }
}

fn mark_up_to_date(app: &AppHandle, state: &AppState) {
    log::info!("update check: up to date");
    let pending = state.pending_update.lock();
    let next = settled_state(
        pending.as_ref(),
        json!({
            "phase": "up-to-date",
            "latestVersion": null,
            "percent": 0,
            "lastCheckedAt": now_ms(),
            "error": null,
        }),
    );
    drop(pending);
    set(app, state, next);
    finish(state);
}

pub fn check(app: &AppHandle, state: &AppState) -> Result<(), String> {
    check_with(app, state, true)
}

/// manual: 设置页 / 关于对话框的手动检查。参考版手动检查在有已下载且已验签的包时直接跳过，
/// 保留“立即安装”入口；启动和定时的自动检查仍会查 feed，但任何失败都不撤掉已下载的包。
fn check_with(app: &AppHandle, state: &AppState, manual: bool) -> Result<(), String> {
    if !state.is_packaged {
        return Err("updates are disabled: this is a development build".into());
    }
    if cfg!(target_os = "macos") {
        set(
            app,
            state,
            json!({ "phase": "disabled", "disabledReason": "manual-only", "percent": 0, "error": null }),
        );
        return Ok(());
    }
    if manual_check_is_skipped(manual, state.pending_update.lock().is_some()) {
        return Ok(());
    }
    if state.update_busy.swap(true, Ordering::SeqCst) {
        return Ok(());
    }
    log::info!("update check starting");
    set(
        app,
        state,
        json!({
            "phase": "checking",
            "percent": 0,
            "error": null,
            "latestVersion": null,
        }),
    );
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        let Some(state) = handle.try_state::<AppState>() else {
            return;
        };
        let feed = match feed_endpoint() {
            Ok(feed) => feed,
            Err(error) => {
                log::warn!("update check failed: {error}");
                let pending = state.pending_update.lock();
                let next = settled_state(
                    pending.as_ref(),
                    json!({
                        "phase": "error",
                        "percent": 0,
                        "lastCheckedAt": now_ms(),
                        "error": error,
                    }),
                );
                drop(pending);
                set(&handle, &state, next);
                finish(&state);
                return;
            }
        };
        let explicit = state
            .settings
            .proxy()
            .is_some_and(|proxy| !proxy.trim().is_empty());
        let proxy = updater_proxy(&handle, &state, feed.as_ref());
        let mut result = check_updates(&handle, feed.as_ref(), proxy.clone(), false).await;
        if result.is_err() && !explicit && proxy.is_some() {
            log::info!("update check: the system proxy failed, retrying directly");
            result = check_updates(&handle, feed.as_ref(), None, true).await;
        }
        match &result {
            Ok(None) => mark_up_to_date(&handle, &state),
            // 显式指定了更新源（STUDIO_UPDATE_URL）时 404 就是配置错误，不当成"已是最新"。
            Err(UpdaterError::ReleaseNotFound) if feed.is_none() => {
                mark_up_to_date(&handle, &state)
            }
            Ok(Some(update)) => {
                let version = update.version.clone();
                log::info!("update available: {version}");
                set(
                    &handle,
                    &state,
                    json!({
                        "phase": "downloading",
                        "latestVersion": version,
                        "percent": 0,
                        "lastCheckedAt": now_ms(),
                        "error": null,
                    }),
                );
                let handle_for_chunk = handle.clone();
                let mut received = 0u64;
                let mut last_percent = u64::MAX;
                let result = update
                    .download(
                        move |chunk, total| {
                            received += chunk as u64;
                            if let Some(total) = total.filter(|total| *total > 0) {
                                let percent = (received * 100 / total).min(100);
                                if percent != last_percent {
                                    last_percent = percent;
                                    if let Some(state) = handle_for_chunk.try_state::<AppState>() {
                                        set(
                                            &handle_for_chunk,
                                            &state,
                                            json!({ "phase": "downloading", "percent": percent }),
                                        );
                                    }
                                }
                            }
                        },
                        || {},
                    )
                    .await;
                match result {
                    Ok(bytes) => {
                        log::info!("update downloaded: {version} ({} bytes)", bytes.len());
                        *state.pending_update.lock() = Some(crate::state::PendingUpdate {
                            version: version.clone(),
                            bytes,
                        });
                        set(
                            &handle,
                            &state,
                            json!({
                                "phase": "downloaded",
                                "percent": 100,
                                "lastCheckedAt": now_ms(),
                                "error": null,
                            }),
                        );
                    }
                    Err(error) => {
                        let pending = state.pending_update.lock();
                        let next = settled_state(
                            pending.as_ref(),
                            json!({
                                "phase": "error",
                                "percent": 0,
                                "lastCheckedAt": now_ms(),
                                "error": error.to_string(),
                            }),
                        );
                        drop(pending);
                        set(&handle, &state, next);
                    }
                }
                finish(&state);
            }
            Err(error) => {
                log::warn!("update check failed: {error}");
                let pending = state.pending_update.lock();
                let next = settled_state(
                    pending.as_ref(),
                    json!({
                        "phase": "error",
                        "percent": 0,
                        "lastCheckedAt": now_ms(),
                        "error": error.to_string(),
                    }),
                );
                drop(pending);
                set(&handle, &state, next);
                finish(&state);
            }
        }
    });
    Ok(())
}

pub fn install(app: &AppHandle, state: &AppState) -> Result<(), String> {
    // 版本必须和字节来自同一个已下载包；分开读 update_state / pending_update 会在这两步之间
    // 被并发的检查换掉版本。早退路径一律不动已下载的包。
    let expected = state
        .pending_update
        .lock()
        .as_ref()
        .map(|pending| pending.version.clone())
        .ok_or_else(|| "there is no downloaded update to install".to_string())?;
    if state
        .update_busy
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return Err("another update operation is still running".into());
    }
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        let Some(state) = handle.try_state::<AppState>() else {
            return;
        };
        let feed = match feed_endpoint() {
            Ok(feed) => feed,
            Err(error) => {
                set(
                    &handle,
                    &state,
                    json!({ "phase": "error", "percent": 0, "error": error }),
                );
                finish(&state);
                return;
            }
        };
        let explicit = state
            .settings
            .proxy()
            .is_some_and(|proxy| !proxy.trim().is_empty());
        let proxy = updater_proxy(&handle, &state, feed.as_ref());
        let mut checked = check_updates(&handle, feed.as_ref(), proxy.clone(), false)
            .await
            .map_err(|error| error.to_string());
        if checked.is_err() && !explicit && proxy.is_some() {
            log::info!("update install: the system proxy failed, retrying the feed directly");
            checked = check_updates(&handle, feed.as_ref(), None, true)
                .await
                .map_err(|error| error.to_string());
        }
        let update = match checked {
            Ok(Some(update)) if update.version == expected => update,
            Ok(Some(update)) => {
                set(
                    &handle,
                    &state,
                    json!({
                        "phase": "error",
                        "percent": 0,
                        "error": format!("the update feed now offers {}, not {}", update.version, expected),
                    }),
                );
                finish(&state);
                return;
            }
            Ok(None) => {
                set(
                    &handle,
                    &state,
                    json!({
                        "phase": "error",
                        "percent": 0,
                        "error": "the update feed no longer offers this version",
                    }),
                );
                finish(&state);
                return;
            }
            Err(error) => {
                set(
                    &handle,
                    &state,
                    json!({ "phase": "error", "percent": 0, "error": error }),
                );
                finish(&state);
                return;
            }
        };
        let Some(pending) = state.pending_update.lock().take() else {
            set(
                &handle,
                &state,
                json!({ "phase": "error", "percent": 0, "error": "there is no downloaded update to install" }),
            );
            finish(&state);
            return;
        };
        log::info!(
            "update install: pending {} taken; running shutdown",
            pending.version
        );
        // Windows 的 updater 会启动安装器后直接退出进程：和托盘退出走同一套全量收尾
        // （任务池、终端、浏览器、窗口状态、设置、预览都落盘 / 关闭）。
        crate::run_shutdown(&handle);
        log::info!("update install: shutdown done; handing over to the installer");
        // install 按值消费字节；失败时用备份还原，让用户不用重新下载。
        let backup = pending.bytes.clone();
        match update.install(pending.bytes) {
            Ok(()) => {
                // Linux AppImage 的 updater 成功返回 Ok，不会自己退出；Windows 通常已经退出。
                std::process::exit(0);
            }
            Err(error) => {
                *state.pending_update.lock() = Some(crate::state::PendingUpdate {
                    version: pending.version,
                    bytes: backup,
                });
                // 安装没启动：把 running/stopped 的任务重建回来，否则 disposed 的 runner 让界面看着有任务却起不了进程。
                if let Some(pool) = state.pool.get() {
                    pool.revive_after_failed_shutdown();
                }
                state.shutting_down.store(false, Ordering::SeqCst);
                set(
                    &handle,
                    &state,
                    json!({ "phase": "error", "percent": 0, "error": error.to_string() }),
                );
                finish(&state);
            }
        }
    });
    Ok(())
}

pub fn start(app: &AppHandle) {
    if cfg!(target_os = "macos") {
        return;
    }
    // e2e：更新用例自己决定什么时候检查，别让启动后的自动检查改掉状态 / 清掉已下载的包。
    if std::env::var("STUDIO_E2E_NO_AUTO_UPDATE").ok().as_deref() == Some("1") {
        return;
    }
    let handle = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(8));
        let Some(state) = handle.try_state::<AppState>() else {
            return;
        };
        if state.is_packaged {
            let _ = check_with(&handle, &state, false);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("omp-studio-update-{tag}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn request(addr: &str, method: &str, path: &str) -> String {
        let mut stream = TcpStream::connect(addr).unwrap();
        write!(
            stream,
            "{method} {path} HTTP/1.1\r\nHost: feed\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        let mut text = String::new();
        stream.read_to_string(&mut text).unwrap();
        text
    }

    fn body(response: &str) -> &str {
        response
            .split_once("\r\n\r\n")
            .map(|(_, body)| body)
            .unwrap_or("")
    }

    #[test]
    fn a_verified_download_survives_failed_rechecks() {
        let pending = crate::state::PendingUpdate {
            version: "2.0.0".into(),
            bytes: vec![1, 2, 3],
        };
        let kept = settled_state(Some(&pending), json!({ "phase": "error" }));
        assert_eq!(kept["phase"], "downloaded");
        assert_eq!(kept["latestVersion"], "2.0.0");
        assert_eq!(kept["percent"], 100);
        assert!(kept["error"].is_null());
        let none = settled_state(None, json!({ "phase": "up-to-date" }));
        assert_eq!(none["phase"], "up-to-date");
    }

    #[test]
    fn manual_checks_skip_while_a_download_waits() {
        assert!(manual_check_is_skipped(true, true));
        assert!(!manual_check_is_skipped(true, false));
        assert!(
            !manual_check_is_skipped(false, true),
            "automatic checks still look for a newer version"
        );
    }

    #[test]
    fn local_feed_dir_accepts_absolute_paths_and_file_urls_only() {
        let dir = std::env::temp_dir();
        assert_eq!(local_feed_dir(&dir.to_string_lossy()), Some(dir.clone()));
        let file_url = url::Url::from_directory_path(&dir).unwrap().to_string();
        assert_eq!(local_feed_dir(&file_url), Some(dir));
        assert_eq!(local_feed_dir("https://example.com/feed/latest.json"), None);
        assert_eq!(local_feed_dir("relative/feed"), None);
    }

    #[test]
    fn feed_server_serves_first_level_files_and_rejects_the_rest() {
        let dir = temp_dir("feed");
        let payload = r#"{"version":"9.9.9"}"#;
        std::fs::write(dir.join("latest.json"), payload).unwrap();
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("sub").join("x"), "x").unwrap();
        std::fs::write(dir.join(".hidden"), "x").unwrap();
        let feed = serve_feed_dir(&dir).unwrap();
        let addr = feed
            .url
            .trim_start_matches("http://")
            .trim_end_matches('/')
            .to_string();

        let latest = request(&addr, "GET", "/latest.json");
        assert!(latest.starts_with("HTTP/1.1 200 OK"), "{latest}");
        assert!(latest.contains(&format!("Content-Length: {}", payload.len())));
        assert_eq!(body(&latest), payload);

        let head = request(&addr, "HEAD", "/latest.json");
        assert!(head.starts_with("HTTP/1.1 200 OK"), "{head}");
        assert_eq!(body(&head), "");

        assert!(request(&addr, "GET", "/missing.json").starts_with("HTTP/1.1 404"));
        assert!(request(&addr, "GET", "/sub/x").starts_with("HTTP/1.1 404"));
        assert!(request(&addr, "GET", "/.hidden").starts_with("HTTP/1.1 404"));
        assert!(request(&addr, "GET", "/..%2Fsecret").starts_with("HTTP/1.1 404"));
        let post = request(&addr, "POST", "/latest.json");
        assert!(post.starts_with("HTTP/1.1 405"), "{post}");
        assert!(post.contains("Allow: GET, HEAD"));
    }

    #[test]
    fn development_build_is_disabled() {
        let state = initial("0.1.0", false);
        assert_eq!(state["phase"], "disabled");
        assert_eq!(state["disabledReason"], "not-packaged");
        assert_eq!(state["currentVersion"], "0.1.0");
    }

    #[test]
    fn packaged_build_starts_idle() {
        let state = initial("0.1.0", true);
        assert_eq!(state["phase"], "idle");
        assert!(state["disabledReason"].is_null());
    }

    #[test]
    fn macos_build_is_manual_only() {
        let state = initial_for("0.1.0", true, true);
        assert_eq!(state["phase"], "disabled");
        assert_eq!(state["disabledReason"], "manual-only");
        assert_eq!(
            initial_for("0.1.0", false, true)["disabledReason"],
            "not-packaged"
        );
    }
}
