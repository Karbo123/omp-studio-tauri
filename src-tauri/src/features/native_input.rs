// 主 WebView 的原生输入补充：Ctrl+滚轮在 iframe 里缩放时页面收不到，Esc 在跨进程子框架里也到不了应用页面。
// WebView2 的 ZoomFactorChanged / AcceleratorKeyPressed 事件在 Windows 上把这两类信号转给渲染进程。
use tauri::{AppHandle, Manager};

pub fn install(app: &AppHandle) {
    #[cfg(windows)]
    windows_impl::install(app);
    let _ = app;
}

#[cfg(windows)]
mod windows_impl {
    use std::sync::{Arc, Mutex};

    use tauri::{AppHandle, Manager};
    use webview2_com::Microsoft::Web::WebView2::Win32::*;
    use webview2_com::{AcceleratorKeyPressedEventHandler, ZoomFactorChangedEventHandler};

    pub fn install(app: &AppHandle) {
        let Some(window) = app.get_webview_window("main") else {
            return;
        };
        let handle = app.clone();
        let previous = Arc::new(Mutex::new(None::<f64>));
        let _ = window.with_webview(move |platform| {
            let controller = platform.controller();
            let mut factor = 0.0;
            if unsafe { controller.ZoomFactor(&mut factor) }.is_ok() {
                *previous.lock().unwrap() = Some(factor);
            }
            let zoom_previous = Arc::clone(&previous);
            let zoom_handle = handle.clone();
            let zoom = ZoomFactorChangedEventHandler::create(Box::new(move |controller, _args| {
                let Some(controller) = controller else {
                    return Ok(());
                };
                let mut factor = 0.0;
                if unsafe { controller.ZoomFactor(&mut factor) }.is_err() {
                    return Ok(());
                }
                let expected = zoom_handle
                    .try_state::<crate::state::AppState>()
                    .map(|state| state.settings.get().font_size as f64 / crate::settings::DEFAULT_FONT_SIZE as f64)
                    .unwrap_or(1.0);
                let mut old = zoom_previous.lock().unwrap();
                if old.is_some_and(|value| (value - factor).abs() < 0.0001) {
                    return Ok(());
                }
                *old = Some(factor);
                // Programmatic font-size changes also fire this event; only a user zoom differs from the setting.
                if (factor - expected).abs() < 0.0001 {
                    return Ok(());
                }
                let direction = if factor < expected { "out" } else { "in" };
                drop(old);
                if let Some(window) = zoom_handle.get_webview_window("main") {
                    let cursor = window.cursor_position().ok();
                    let origin = window.inner_position().ok();
                    let scale = window.scale_factor().unwrap_or(1.0);
                    let (x, y) = match (cursor, origin) {
                        (Some(cursor), Some(origin)) => (
                            (cursor.x - origin.x as f64) / scale,
                            (cursor.y - origin.y as f64) / scale,
                        ),
                        _ => (0.0, 0.0),
                    };
                    crate::events::emit(&zoom_handle, "zoomGesture", serde_json::json!({ "direction": direction, "x": x, "y": y }));
                    let _ = window.set_zoom(expected);
                }
                Ok(())
            }));
            let mut token = 0i64;
            unsafe {
                let _ = controller.add_ZoomFactorChanged(&zoom, &mut token);
            }

            let escape_handle = handle.clone();
            let escape = AcceleratorKeyPressedEventHandler::create(Box::new(move |_controller, args| {
                let Some(args) = args else {
                    return Ok(());
                };
                let mut kind = COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN;
                let mut key = 0u32;
                unsafe {
                    if args.KeyEventKind(&mut kind).is_err() || args.VirtualKey(&mut key).is_err() {
                        return Ok(());
                    }
                }
                if kind == COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN && key == 0x1B {
                    crate::events::emit(&escape_handle, "frameEscape", serde_json::Value::Null);
                }
                Ok(())
            }));
            let mut token = 0i64;
            unsafe {
                let _ = controller.add_AcceleratorKeyPressed(&escape, &mut token);
            }
        });
    }

}
