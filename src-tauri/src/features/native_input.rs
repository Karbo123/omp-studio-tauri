// 主 WebView 的原生输入补充：Ctrl+滚轮在 iframe 里缩放时页面收不到，Esc 在跨进程子框架里也到不了应用页面。
// WebView2 的 ZoomFactorChanged / AcceleratorKeyPressed 事件在 Windows 上把这两类信号转给渲染进程。
use tauri::AppHandle;

/// 关掉 WebView2 的默认右键菜单（Back / Reload / Save as / Inspect……）。
/// 只设 `AreDefaultContextMenusEnabled(false)` 在部分 WebView2 版本 / 页面上仍会弹出，所以再挂一个
/// `ContextMenuRequested` 处理器把默认菜单直接取消；页面自己的 `contextmenu` 事件和 Studio 自绘菜单不受影响。
pub fn disable_default_context_menus(webview: &tauri::Webview) {
    #[cfg(windows)]
    windows_impl::schedule(webview.clone(), 0);
    #[cfg(not(windows))]
    let _ = webview;
}

pub fn install(app: &AppHandle) {
    #[cfg(windows)]
    {
        if let Some(webview) = crate::main_webview(app) {
            disable_default_context_menus(&webview);
        }
        windows_impl::install(app);
    }
    let _ = app;
}

#[cfg(windows)]
mod windows_impl {
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use tauri::{AppHandle, Manager};
    use webview2_com::Microsoft::Web::WebView2::Win32::*;
    use webview2_com::{
        AcceleratorKeyPressedEventHandler, ContextMenuRequestedEventHandler,
        ZoomFactorChangedEventHandler,
    };
    use windows_core::Interface;

    /// 关掉一个 WebView 的默认右键菜单；CoreWebView2 还没建好（刚 add_child 的子 WebView）就 200ms 后重试。
    pub fn schedule(webview: tauri::Webview, attempt: u32) {
        let label = webview.label().to_string();
        let retry = webview.clone();
        let _ = webview.with_webview(move |platform| {
            let Ok(core) = (unsafe { platform.controller().CoreWebView2() }) else {
                if attempt < 25 {
                    std::thread::spawn(move || {
                        std::thread::sleep(Duration::from_millis(200));
                        schedule(retry, attempt + 1);
                    });
                }
                return;
            };
            if let Ok(settings) = unsafe { core.Settings() } {
                let _ = unsafe { settings.SetAreDefaultContextMenusEnabled(false) };
            }
            // 双保险：把默认菜单在弹出前取消（页面自己的 contextmenu / Studio 自绘菜单不受影响）。
            // ContextMenuRequested 在 ICoreWebView2_11 上；旧运行时拿不到接口就只靠上面的设置。
            let Ok(core11) = core.cast::<ICoreWebView2_11>() else {
                log::info!(
                    "webview default context menu disabled by settings only (label={label})"
                );
                return;
            };
            let handler = ContextMenuRequestedEventHandler::create(Box::new(|_webview, args| {
                if let Some(args) = args {
                    let _ = unsafe { args.SetHandled(true) };
                }
                Ok(())
            }));
            let mut token = 0i64;
            match unsafe { core11.add_ContextMenuRequested(&handler, &mut token) } {
                Ok(()) => log::info!("webview default context menu disabled (label={label})"),
                Err(error) => {
                    log::warn!("webview context menu handler failed (label={label}): {error}")
                }
            }
        });
    }

    const VK_SHIFT: i32 = 0x10;
    const VK_CONTROL: i32 = 0x11;
    const VK_MENU: i32 = 0x12;
    const VK_ESCAPE: u32 = 0x1B;
    const VK_LWIN: i32 = 0x5B;
    const VK_RWIN: i32 = 0x5C;
    const VK_0: u32 = 0x30;
    const VK_OEM_PLUS: u32 = 0xBB;
    const VK_OEM_MINUS: u32 = 0xBD;

    #[link(name = "user32")]
    extern "system" {
        fn GetAsyncKeyState(key: i32) -> i16;
    }

    /// 修饰键现在按着没有（高字节的最高位）：AcceleratorKeyPressed 只在按键本身给信息。
    fn key_down(key: i32) -> bool {
        unsafe { GetAsyncKeyState(key) as u16 & 0x8000 != 0 }
    }

    pub fn install(app: &AppHandle) {
        let Some(window) = crate::main_webview(app) else {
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
                    .map(|state| {
                        state.settings.get().font_size as f64
                            / crate::settings::DEFAULT_FONT_SIZE as f64
                    })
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
                if let Some(window) = crate::main_window(&zoom_handle) {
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
                    crate::events::emit(
                        &zoom_handle,
                        "zoomGesture",
                        serde_json::json!({ "direction": direction, "x": x, "y": y }),
                    );
                    if let Some(webview) = crate::main_webview(&zoom_handle) {
                        let _ = webview.set_zoom(expected);
                    }
                }
                Ok(())
            }));
            let mut token = 0i64;
            unsafe {
                let _ = controller.add_ZoomFactorChanged(&zoom, &mut token);
            }

            let escape_handle = handle.clone();
            let escape =
                AcceleratorKeyPressedEventHandler::create(Box::new(move |_controller, args| {
                    let Some(args) = args else {
                        return Ok(());
                    };
                    let mut kind = COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN;
                    let mut key = 0u32;
                    unsafe {
                        if args.KeyEventKind(&mut kind).is_err()
                            || args.VirtualKey(&mut key).is_err()
                        {
                            return Ok(());
                        }
                    }
                    if kind != COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN {
                        return Ok(());
                    }
                    let ctrl = key_down(VK_CONTROL);
                    let alt = key_down(VK_MENU);
                    let shift = key_down(VK_SHIFT);
                    let win = key_down(VK_LWIN) || key_down(VK_RWIN);
                    // 页面缩放只由设置里的字号决定：拦下 Chromium 的 Ctrl +/-/0，别让它再发一个假的 zoomGesture。
                    if ctrl && !alt && matches!(key, VK_OEM_PLUS | VK_OEM_MINUS | VK_0) {
                        unsafe {
                            let _ = args.SetHandled(true);
                        }
                        return Ok(());
                    }
                    // 焦点在跨进程子框架里时按键到不了应用页面：不带修饰键的 Esc 转给渲染进程。
                    if key == VK_ESCAPE && !ctrl && !alt && !shift && !win {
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
