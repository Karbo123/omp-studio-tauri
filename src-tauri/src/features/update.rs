// 应用自身的更新：Tauri updater 检查 GitHub Release 的 latest.json，下载后按用户操作安装。
// 状态和 Electron 版的 UpdateState 对齐；没有 feed / 开发版保持 disabled，不发假状态。
use std::sync::atomic::Ordering;
use std::time::Duration;

use serde_json::{json, Value};
use tauri::{AppHandle, Manager};
use tauri_plugin_updater::{Error as UpdaterError, UpdaterExt};

use crate::events;
use crate::state::AppState;

pub fn initial(version: &str, packaged: bool) -> Value {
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

/// 更新检查 / 下载用的代理：设置里的显式代理优先，空着跟随系统代理（参考版是 updater 的 `mode: system`）。
fn updater_proxy(app: &AppHandle, state: &AppState) -> Option<url::Url> {
    let target = app
        .config()
        .plugins
        .0
        .get("updater")
        .and_then(|value| value.get("endpoints"))
        .and_then(Value::as_array)
        .and_then(|endpoints| endpoints.first())
        .and_then(Value::as_str)
        .unwrap_or("https://github.com/");
    crate::system_proxy::resolve(state.settings.proxy().as_deref(), target)
        .and_then(|proxy| url::Url::parse(&proxy).ok())
}

/// 按给定代理检查更新；`None` 为直连。系统代理不通时调用方会再用直连重试一次（Chromium 的代理回退）。
async fn check_updates(
    app: &AppHandle,
    proxy: Option<url::Url>,
    direct: bool,
) -> Result<Option<tauri_plugin_updater::Update>, UpdaterError> {
    let mut builder = app.updater_builder();
    if let Some(proxy) = proxy {
        builder = builder.proxy(proxy);
    }
    // reqwest 默认会自动读系统代理；回退直连时必须显式清掉，否则仍然走同一个代理。
    if direct {
        builder = builder.no_proxy();
    }
    builder.build()?.check().await
}

pub fn check(app: &AppHandle, state: &AppState) -> Result<(), String> {
    if !state.is_packaged {
        return Err("updates are disabled: this is a development build".into());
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
    *state.pending_update.lock() = None;
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        let Some(state) = handle.try_state::<AppState>() else {
            return;
        };
        let explicit = state
            .settings
            .proxy()
            .is_some_and(|proxy| !proxy.trim().is_empty());
        let proxy = updater_proxy(&handle, &state);
        let mut result = check_updates(&handle, proxy.clone(), false).await;
        if result.is_err() && !explicit && proxy.is_some() {
            log::info!("update check: the system proxy failed, retrying directly");
            result = check_updates(&handle, None, true).await;
        }
        match &result {
            Ok(None) | Err(UpdaterError::ReleaseNotFound) => {
                log::info!("update check: up to date");
                set(
                    &handle,
                    &state,
                    json!({
                        "phase": "up-to-date",
                        "latestVersion": null,
                        "percent": 0,
                        "lastCheckedAt": now_ms(),
                        "error": null,
                    }),
                );
                finish(&state);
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
                        *state.pending_update.lock() = Some(bytes);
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
                        set(
                            &handle,
                            &state,
                            json!({
                                "phase": "error",
                                "percent": 0,
                                "lastCheckedAt": now_ms(),
                                "error": error.to_string(),
                            }),
                        );
                    }
                }
                finish(&state);
            }
            Err(error) => {
                log::warn!("update check failed: {error}");
                set(
                    &handle,
                    &state,
                    json!({
                        "phase": "error",
                        "percent": 0,
                        "lastCheckedAt": now_ms(),
                        "error": error.to_string(),
                    }),
                );
                finish(&state);
            }
        }
    });
    Ok(())
}

pub fn install(app: &AppHandle, state: &AppState) -> Result<(), String> {
    let bytes = state
        .pending_update
        .lock()
        .take()
        .ok_or_else(|| "there is no downloaded update to install".to_string())?;
    let expected = state
        .update_state
        .lock()
        .get("latestVersion")
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| "the downloaded update has no version".to_string())?;
    state.update_busy.store(true, Ordering::SeqCst);
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        let Some(state) = handle.try_state::<AppState>() else {
            return;
        };
        let explicit = state
            .settings
            .proxy()
            .is_some_and(|proxy| !proxy.trim().is_empty());
        let proxy = updater_proxy(&handle, &state);
        let mut checked = check_updates(&handle, proxy.clone(), false)
            .await
            .map_err(|error| error.to_string());
        if checked.is_err() && !explicit && proxy.is_some() {
            log::info!("update install: the system proxy failed, retrying the feed directly");
            checked = check_updates(&handle, None, true)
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
        // Windows 的 updater 会启动安装器后直接退出进程：和托盘退出走同一套全量收尾
        // （任务池、终端、浏览器、窗口状态、设置、预览都落盘 / 关闭）。
        crate::run_shutdown(&handle);
        if let Err(error) = update.install(bytes) {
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
    });
    Ok(())
}

pub fn start(app: &AppHandle) {
    let handle = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(8));
        let Some(state) = handle.try_state::<AppState>() else {
            return;
        };
        if state.is_packaged {
            let _ = check(&handle, &state);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
