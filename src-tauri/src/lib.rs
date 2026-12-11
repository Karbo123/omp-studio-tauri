// omp-studio（Rust + Tauri 2）：Electron 主进程的 Rust 移植版。渲染进程是同一套 React 界面，
// 经 window.studio 的 Tauri 适配层调用这里的命令（src/bridge/studio.ts）。
mod backdrop;
mod commands;
mod composer_files;
mod drafts;
mod events;
mod features;
mod process;
mod input_history;
mod logging;
mod login;
mod mcp_reauth;
mod terminal_login;
mod omp;
mod paths;
mod pet;
mod previews;
mod service;
mod settings;
mod shell_state;
mod window_state;
mod tasks;
mod tsp;
mod state;

use std::sync::atomic::Ordering;
use std::time::Duration;

use tauri::{Manager, WindowEvent};

use crate::paths::Paths;
use crate::state::AppState;

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.show();
                let _ = window.unminimize();
                let _ = window.set_focus();
            }
        }))
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .register_uri_scheme_protocol("studio-preview", previews::handle_preview)
        .register_uri_scheme_protocol("app", previews::handle_app)
        .setup(|app| {
            let paths = Paths::resolve();
            logging::init(paths.logs_dir.clone(), &paths.home);
            log::info!(
                "omp-studio {} starting, userData={}",
                app.package_info().version,
                paths.user_data.display()
            );
            let is_packaged = !cfg!(debug_assertions);
            let state = AppState::new(paths, app.package_info().version.to_string(), is_packaged);
            app.manage(state);

            let state = app.state::<AppState>();
            if let Some(window) = app.get_webview_window("main") {
                let (bounds, maximized) = window_state::load(&window, &state.paths.user_data);
                window_state::apply(&window, bounds, maximized);
                let _ = window.set_zoom(state.settings.get().font_size as f64 / crate::settings::DEFAULT_FONT_SIZE as f64);
            }
            if let Err(error) = crate::features::client_accounts::deploy(&state.paths.omp_agent_dir) {
                log::error!("account provider extension: deploy failed: {error}");
            }
            let _ = std::fs::remove_dir_all(state.paths.user_data.join("omp-extensions"));
            let pool = tasks::pool::TaskPool::new(
                app.handle().clone(),
                std::sync::Arc::clone(&state.omp),
                std::sync::Arc::clone(&state.shutting_down),
            );
            let _ = state.pool.set(std::sync::Arc::clone(&pool));
            pool.init();
            let commands_handle = app.handle().clone();
            state.service.set_commands_listener(std::sync::Arc::new(move |cwd, commands| {
                let Some(state) = commands_handle.try_state::<AppState>() else {
                    return;
                };
                let Some(pool) = state.pool.get() else {
                    return;
                };
                let key = crate::tasks::pool::path_key_of(&cwd.to_string_lossy());
                for task in pool.list_tasks() {
                    let id = task.get("id").and_then(serde_json::Value::as_str).unwrap_or_default();
                    let task_cwd = task.get("cwd").and_then(serde_json::Value::as_str).unwrap_or_default();
                    if !id.is_empty() && crate::tasks::pool::path_key_of(task_cwd) == key {
                        crate::events::emit(&commands_handle, "slashCommands", serde_json::json!({
                            "taskId": id,
                            "commands": commands,
                        }));
                    }
                }
            }));
            // 桌面宠物：按 settings.petEnabled 打开透明置顶窗口；之后跟着 settings 事件开关。
            pet::start(app.handle());
            crate::features::native_input::install(app.handle());
            crate::features::update::start(app.handle());

            // omp 发现在后台做，不挡首帧；界面先拿到 discovering，结果到了推 ompStatus。
            let handle = app.handle().clone();
            std::thread::spawn(move || {
                let status = handle
                    .try_state::<AppState>()
                    .and_then(|state| crate::features::omp_manager::managed_status(&state))
                    .unwrap_or_else(omp::discover_status);
                if let Some(state) = handle.try_state::<AppState>() {
                    *state.omp.write() = status.clone();
                }
                log::info!("omp status: {status}");
                events::emit(&handle, "ompStatus", status);
                if let Some(state) = handle.try_state::<AppState>() {
                    crate::features::omp_config::apply_startup_defaults(&state);
                    if let Ok(model) = commands::app::get_default_model(&state) {
                        events::emit(&handle, "defaultModel", model);
                    }
                }
            });

            // 常驻托盘：关窗口只隐藏；退出走托盘菜单。
            use tauri::menu::{Menu, MenuItem};
            use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
            let show_item = MenuItem::with_id(app, "show", "Show omp-studio", true, None::<&str>)?;
            let quit_item = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&show_item, &quit_item])?;
            let mut tray = TrayIconBuilder::new()
                .menu(&menu)
                .tooltip("omp-studio")
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "show" => {
                        if let Some(window) = app.get_webview_window("main") {
                            let _ = window.show();
                            let _ = window.unminimize();
                            let _ = window.set_focus();
                        }
                    }
                    "quit" => {
                        if let Some(state) = app.try_state::<AppState>() {
                            state.shutting_down.store(true, Ordering::SeqCst);
                            if let Some(pool) = state.pool.get() {
                                pool.shutdown();
                            }
                            state.service.close();
                            state.settings.flush(Duration::from_secs(2));
                        }
                        app.exit(0);
                    }
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        if let Some(window) = tray.app_handle().get_webview_window("main") {
                            let _ = window.show();
                            let _ = window.unminimize();
                            let _ = window.set_focus();
                        }
                    }
                });
            if let Some(icon) = app.default_window_icon().cloned() {
                tray = tray.icon(icon);
            }
            tray.build(app)?;

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::studio_invoke,
            commands::studio_composer_files,
            commands::studio_drop_paths,
            pet::pet_invoke
        ])
        .on_menu_event(|app, event| {
            crate::features::files::handle_context_menu_event(app, event.id().as_ref());
            crate::pet::handle_menu_event(app, event.id().as_ref());
        })
        .on_window_event(|window, event| {
            match event {
                WindowEvent::CloseRequested { api, .. } => {
                    // 常驻托盘：关窗口只隐藏（任务继续跑）；真正的退出走托盘 / 菜单。
                    if window.label() == "pet" {
                        // 宠物窗口按设置开关，不写主窗口的位置记忆。
                        api.prevent_close();
                        let _ = window.hide();
                        return;
                    }
                    if let Some(webview) = window.app_handle().get_webview_window(window.label()) {
                        window_state::track(&webview, true);
                    }
                    api.prevent_close();
                    let _ = window.hide();
                }
                WindowEvent::Moved(_) | WindowEvent::Resized(_) => {
                    // window-state.json 只记主窗口；宠物的位置在 pet.json。
                    if window.label() == "main" {
                        if let Some(webview) = window.app_handle().get_webview_window(window.label()) {
                            window_state::track(&webview, false);
                        }
                    }
                }
                _ => {}
            }
        })
        .build(tauri::generate_context!())
        .expect("error while building omp-studio")
        .run(|app, event| {
            if let tauri::RunEvent::ExitRequested { .. } = event {
                if let Some(state) = app.try_state::<AppState>() {
                    state.shutting_down.store(true, Ordering::SeqCst);
                    state.service.close();
                    state.settings.flush(Duration::from_secs(2));
                }
            }
        });
}
