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
        let result = async {
            let mut builder = handle.updater_builder();
            if let Some(proxy) = state.settings.proxy() {
                if let Ok(url) = url::Url::parse(&proxy) {
                    builder = builder.proxy(url);
                }
            }
            builder.build()?.check().await
        }
        .await;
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
        let checked = async {
            let mut builder = handle.updater_builder();
            if let Some(proxy) = state.settings.proxy() {
                if let Ok(url) = url::Url::parse(&proxy) {
                    builder = builder.proxy(url);
                }
            }
            let updater = builder.build().map_err(|error| error.to_string())?;
            updater.check().await.map_err(|error| error.to_string())
        }
        .await;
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
        // Windows 的 updater 会启动安装器后直接退出进程；先关掉所有 omp 和终端子进程。
        state.shutting_down.store(true, Ordering::SeqCst);
        if let Some(pool) = state.pool.get() {
            pool.shutdown();
        }
        state.service.close();
        // 和 begin_shutdown 同一组：登录 / 终端登录 / 续权 / 提示词增强的 omp 子进程不能留在安装器后面。
        crate::features::omp_manager::cancel(&state);
        crate::mcp_reauth::cancel(&state);
        crate::login::cancel(&state);
        crate::features::prompt_enhance::cancel_all(&state);
        crate::terminal_login::cancel_terminal_login(&state);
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
