// 主进程 → 渲染进程的事件推送。事件名和 Electron 版一致：`studio:event:<name>`。
use serde_json::Value;
use tauri::{AppHandle, Emitter};

pub fn emit(app: &AppHandle, name: &str, payload: Value) {
    if let Err(error) = app.emit(&format!("studio:event:{name}"), payload) {
        log::warn!("emit {name} failed: {error}");
    }
}

pub fn emit_settings(app: &AppHandle, settings: &crate::settings::StudioSettings) {
    match serde_json::to_value(settings) {
        Ok(value) => emit(app, "settings", value),
        Err(error) => log::error!("serialize settings failed: {error}"),
    }
}
