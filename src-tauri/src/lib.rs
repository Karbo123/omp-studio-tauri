// omp-studio（Rust + Tauri 2）：Electron 主进程的 Rust 移植版。渲染进程是同一套 React 界面，
// 经 window.studio 的 Tauri 适配层调用这里的命令（src/bridge/studio.ts）。
mod backdrop;
mod commands;
mod composer_files;
mod drafts;
mod events;
mod features;
mod input_history;
mod logging;
mod login;
mod mcp_reauth;
mod omp;
mod paths;
mod pet;
mod previews;
mod process;
mod service;
mod settings;
mod shell_state;
mod startup_cache;
mod state;
mod tasks;
mod terminal_login;
mod tsp;
mod window_state;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use serde_json::{json, Value};
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::webview::{NewWindowResponse, PageLoadEvent, PermissionResponse, WebviewWindowBuilder};
use tauri::{AppHandle, Listener, Manager, RunEvent, WindowEvent};
use tauri_plugin_notification::NotificationExt;
use tauri_plugin_opener::OpenerExt;
use url::Url;

use crate::paths::Paths;
use crate::state::AppState;

const TRAY_ID: &str = "main-tray";
const TRAY_TASK_LIMIT: usize = 6;

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            show_main(app);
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
            // TSP 批次推给渲染进程前先过推送门控（镜像登记、窗口藏着时压着）；池和登录会话共用这一份。
            crate::tasks::feed::init(app.handle());
            {
                // 通知点击（tap / 动作）聚焦窗口并切到对应任务；参考版 runtime.ts 的通知 click。
                let action_app = app.handle().clone();
                let _ = app.notification().on_action(move |event| {
                    let task_id = event.notification().and_then(|notification| {
                        crate::tasks::pool::notification_task(notification.id())
                    });
                    show_main(&action_app);
                    if let Some(task_id) = task_id {
                        crate::events::emit(&action_app, "focusTask", json!(task_id));
                    }
                });
            }

            // tauri.conf.json 里的主窗口是 create:false：这里建，才能挂导航 / 新窗口钩子。
            let window = create_main_window(app.handle())?;
            {
                let state = app.state::<AppState>();
                let (bounds, maximized) = window_state::load(&window, &state.paths.user_data);
                window_state::apply(&window, bounds, maximized);
                let _ = window.set_zoom(
                    state.settings.get().font_size as f64
                        / crate::settings::DEFAULT_FONT_SIZE as f64,
                );
            }
            create_tray(app)?;
            let state = app.state::<AppState>();
            if let Err(error) = crate::features::client_accounts::deploy(&state.paths.omp_agent_dir)
            {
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
            if let Some(error) = pool.tasks_load_error() {
                use tauri_plugin_dialog::DialogExt;
                app.dialog()
                    .message(format!(
                        "任务列表 tasks.json 读取失败，原文件没有被改动。\n\n{error}\n\n修好或备份该文件后重启 omp-studio。"
                    ))
                    .title("omp-studio")
                    .show(|_| {});
            }
            let commands_handle = app.handle().clone();
            state
                .service
                .set_commands_listener(std::sync::Arc::new(move |cwd, commands| {
                    let Some(state) = commands_handle.try_state::<AppState>() else {
                        return;
                    };
                    let Some(pool) = state.pool.get() else {
                        return;
                    };
                    let key = crate::tasks::pool::path_key_of(&cwd.to_string_lossy());
                    for task in pool.list_tasks() {
                        let id = task.get("id").and_then(Value::as_str).unwrap_or_default();
                        let task_cwd = task.get("cwd").and_then(Value::as_str).unwrap_or_default();
                        if !id.is_empty() && crate::tasks::pool::path_key_of(task_cwd) == key {
                            crate::events::emit(
                                &commands_handle,
                                "slashCommands",
                                json!({
                                    "taskId": id,
                                    "commands": commands,
                                }),
                            );
                        }
                    }
                }));
            // 桌面宠物：按 settings.petEnabled 打开透明置顶窗口；之后跟着 settings 事件开关。
            pet::start(app.handle());
            crate::features::native_input::install(app.handle());
            crate::features::update::start(app.handle());

            // 设置里的主题 / 减少动效同步到系统窗口和正在跑的任务；毛玻璃在支持的 Windows 构建上挂 Acrylic。
            commands::app::apply_appearance(app.handle(), &state);
            commands::app::apply_glass(app.handle(), &state);

            // omp 发现、接管、启动默认值都在 omp_manager 里做；状态经 ompStatus 事件推给界面。
            crate::features::omp_manager::start(app.handle());
            // 输入框工具行的默认模型：omp 就绪后读一次再推（和旧启动路径一致；界面之后也会自己问）。
            let model_handle = app.handle().clone();
            std::thread::spawn(move || {
                let Some(state) = model_handle.try_state::<AppState>() else {
                    return;
                };
                if crate::features::omp_config::wait_omp_ready(&state).is_err() {
                    return;
                }
                crate::events::emit(
                    &model_handle,
                    "defaultModel",
                    commands::app::get_default_model(&state),
                );
            });

            // 任务状态变了：托盘提示 / 菜单与任务栏进度跟着刷新（具体任务字段由任务池推）。
            for event in [
                "studio:event:taskState",
                "studio:event:taskRemoved",
                "studio:event:settings",
            ] {
                let handle = app.handle().clone();
                app.listen(event, move |_| schedule_shell_refresh(&handle));
            }
            refresh_shell(app.handle());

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
                    let app = window.app_handle();
                    let shutting_down = app
                        .try_state::<AppState>()
                        .is_some_and(|state| state.shutting_down.load(Ordering::SeqCst));
                    if window.label() == "pet" {
                        // 宠物窗口按设置开关，不写主窗口的位置记忆。
                        api.prevent_close();
                        let _ = window.hide();
                        return;
                    }
                    // 真正退出时放行（退出链已经把窗口状态写掉）；否则常驻托盘：关窗口只隐藏（任务继续跑）。
                    if shutting_down {
                        return;
                    }
                    if let Some(webview) = app.get_webview_window(window.label()) {
                        window_state::track(&webview, true);
                    }
                    api.prevent_close();
                    let _ = window.hide();
                    if window.label() == "main" {
                        if let Some(feed) = crate::tasks::feed::tsp_feed() {
                            feed.sync_hidden();
                        }
                        announce_tray(app);
                    }
                }
                WindowEvent::Moved(_) | WindowEvent::Resized(_) => {
                    // window-state.json 只记主窗口；宠物的位置在 pet.json。
                    if window.label() == "main" {
                        if let Some(webview) =
                            window.app_handle().get_webview_window(window.label())
                        {
                            window_state::track(&webview, false);
                        }
                        // 最小化 / 还原也走 Resized：隐藏期间压住的批次要在这里补发（参考版把所有
                        // show/hide/minimize/restore/focus/maximize/unmaximize 都接到同一个 sync）。
                        if let Some(feed) = crate::tasks::feed::tsp_feed() {
                            feed.sync_hidden();
                        }
                    }
                }
                WindowEvent::Focused(true) => {
                    if window.label() == "main" {
                        if let Some(feed) = crate::tasks::feed::tsp_feed() {
                            feed.sync_hidden();
                        }
                    }
                }
                WindowEvent::ThemeChanged(theme) => {
                    if window.label() != "main" {
                        return;
                    }
                    if let Some(state) = window.app_handle().try_state::<AppState>() {
                        let settings = state.settings.get();
                        // 具名主题不跟系统；跟随系统时才把新的深浅推给运行中的 TSP 会话。
                        if settings.theme == "system" {
                            if let Some(pool) = state.pool.get() {
                                pool.set_appearance(
                                    *theme == tauri::Theme::Dark,
                                    settings.reduce_motion,
                                );
                            }
                        }
                    }
                }
                WindowEvent::Destroyed => {
                    if window.label() == "main" {
                        release_previews(window.app_handle());
                    }
                }
                _ => {}
            }
        })
        .build(tauri::generate_context!())
        .expect("error while building omp-studio")
        .run(|app, event| {
            if let RunEvent::ExitRequested { api, .. } = event {
                // 第一次退出请求拦下来跑完退出链（关 omp 子进程、写设置和窗口状态），
                // 之后退出链自己调 app.exit(0)，这次的 ExitRequested 直接放行。
                if SHUTDOWN_FINISHED.load(Ordering::SeqCst) {
                    return;
                }
                api.prevent_exit();
                begin_shutdown(app);
            }
        });
}

/// 主窗口：从 tauri.conf.json 的配置建，挂上导航 / 新窗口钩子（和 Electron 版 will-navigate / setWindowOpenHandler 一致）。
fn create_main_window(app: &AppHandle) -> tauri::Result<tauri::WebviewWindow> {
    let config = app
        .config()
        .app
        .windows
        .iter()
        .find(|window| window.label == "main")
        .cloned()
        .expect("tauri.conf.json is missing the main window");
    let nav_app = app.clone();
    let new_window_app = app.clone();
    let load_app = app.clone();
    let builder = WebviewWindowBuilder::from_config(app, &config)?;
    // 测试 / 多开隔离：WebView2 的 profile 默认在 %LOCALAPPDATA%，不受 STUDIO_USER_DATA 影响；
    // 不同数据目录的实例共用一个 profile 会互相踩缓存，这里跟着 userData 走。
    #[cfg(windows)]
    let builder = match std::env::var_os("STUDIO_USER_DATA") {
        Some(_) => builder.data_directory(app.state::<AppState>().paths.user_data.join("webview2")),
        None => builder,
    };
    builder
        .on_navigation(move |url| is_app_url(&nav_app, url))
        .on_permission_request(|_webview, _kind| PermissionResponse::Deny)
        .on_new_window(move |url, _features| {
            if is_web_url(&url) {
                open_external_url(&new_window_app, &url);
            }
            NewWindowResponse::Deny
        })
        .on_page_load(move |_window, payload| {
            if payload.event() == PageLoadEvent::Started {
                release_previews(&load_app);
                // 渲染进程换了（重载）：它的镜像全都没了，压着的批次也算过期。
                if let Some(feed) = crate::tasks::feed::tsp_feed() {
                    feed.reset();
                    feed.sync_hidden();
                }
            }
        })
        .build()
        .map(|window| {
            #[cfg(windows)]
            install_logoff_hook(app, &window);
            window
        })
}

/// 应用自己的页面：打包后是 tauri://localhost（Windows 也认 http://tauri.localhost），开发时认 dev server 的源。
fn is_app_url(app: &AppHandle, url: &Url) -> bool {
    match url.scheme() {
        "tauri" => url.host_str() == Some("localhost"),
        "http" | "https" if url.host_str() == Some("tauri.localhost") => true,
        _ => app
            .config()
            .build
            .dev_url
            .as_ref()
            .is_some_and(|dev| url.origin() == dev.origin()),
    }
}

fn is_web_url(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https")
}

fn open_external_url(app: &AppHandle, url: &Url) {
    if let Err(error) = app.opener().open_url(url.as_str(), None::<&str>) {
        log::warn!("opening {url} in the browser failed: {error}");
    }
}

fn release_previews(app: &AppHandle) {
    if let Some(state) = app.try_state::<AppState>() {
        state.previews.release_all();
    }
}

fn show_main(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
    if let Some(feed) = crate::tasks::feed::tsp_feed() {
        feed.sync_hidden();
    }
}

// ---------- 托盘 ----------

struct TrayCounts {
    running: usize,
    waiting: usize,
}

fn tray_counts(tasks: &[Value]) -> TrayCounts {
    let mut counts = TrayCounts {
        running: 0,
        waiting: 0,
    };
    for task in tasks {
        if task.get("status").and_then(Value::as_str) == Some("needs_you") {
            counts.waiting += 1;
        } else if crate::features::workflows::task_running_for_shell(task) {
            counts.running += 1;
        }
    }
    counts
}

fn task_title(task: &Value, zh: bool) -> String {
    let title = task
        .get("title")
        .and_then(Value::as_str)
        .map(crate::tsp::document::strip_icon_glyphs)
        .unwrap_or_default();
    let title = if title.is_empty() {
        if zh {
            "新任务".to_string()
        } else {
            "New task".to_string()
        }
    } else {
        title
    };
    // 菜单标签里的 & 是快捷键标记，任务标题里的要转义。
    title.replace('&', "&&")
}

fn create_tray(app: &mut tauri::App) -> tauri::Result<()> {
    let mut tray = TrayIconBuilder::with_id(TRAY_ID)
        .tooltip("omp-studio")
        // 参考版左键只打开窗口，菜单只走右键；Tauri 默认左键也会弹菜单。
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "tray-open" => show_main(app),
            "tray-quit" => begin_shutdown(app),
            id if id.starts_with("tray-task:") => {
                show_main(app);
                crate::events::emit(app, "focusTask", json!(&id["tray-task:".len()..]));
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
                show_main(tray.app_handle());
            }
        });
    let icon = tauri::image::Image::from_bytes(include_bytes!("../icons/tray.png"))
        .ok()
        .or_else(|| app.default_window_icon().cloned());
    if let Some(icon) = icon {
        #[allow(unused_mut)]
        let mut tray = tray.icon(icon);
        #[cfg(target_os = "macos")]
        {
            tray = tray.icon_as_template(true);
        }
        tray.build(app)?;
        return Ok(());
    }
    tray.build(app)?;
    Ok(())
}

static TRAY_SIGNATURE: Mutex<String> = Mutex::new(String::new());

fn refresh_tray(app: &AppHandle) {
    let Some(tray) = app.tray_by_id(TRAY_ID) else {
        return;
    };
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    let locale = state.locale();
    let zh = locale == "zh-CN";
    let tasks = state
        .pool
        .get()
        .map(|pool| pool.list_tasks())
        .unwrap_or_default();
    let counts = tray_counts(&tasks);
    let name = "omp-studio";
    let tooltip = if counts.running == 0 && counts.waiting == 0 {
        name.to_string()
    } else if zh {
        format!(
            "{name} · {} 个运行中，{} 个等你确认",
            counts.running, counts.waiting
        )
    } else {
        format!(
            "{name} · {} running, {} waiting for you",
            counts.running, counts.waiting
        )
    };
    let busy: Vec<&Value> = tasks
        .iter()
        .filter(|task| {
            task.get("status").and_then(Value::as_str) == Some("needs_you")
                || crate::features::workflows::task_running_for_shell(task)
        })
        .take(TRAY_TASK_LIMIT)
        .collect();
    let summary = if busy.is_empty() {
        if zh {
            "没有任务在运行".to_string()
        } else {
            "No tasks running".to_string()
        }
    } else if zh {
        format!("{} 个运行中，{} 个等你确认", counts.running, counts.waiting)
    } else {
        format!(
            "{} running, {} waiting for you",
            counts.running, counts.waiting
        )
    };
    let open_label = if zh {
        "打开 omp-studio"
    } else {
        "Open omp-studio"
    };
    let quit_label = if zh { "退出" } else { "Quit" };
    let mut labels: Vec<String> = vec![open_label.to_string(), summary.clone()];
    let mut task_labels: Vec<(String, String)> = Vec::new();
    for task in &busy {
        let id = task.get("id").and_then(Value::as_str).unwrap_or_default();
        if id.is_empty() {
            continue;
        }
        let waiting = task.get("status").and_then(Value::as_str) == Some("needs_you");
        let label = match (zh, waiting) {
            (true, true) => format!("等你确认 · {}", task_title(task, true)),
            (true, false) => format!("运行中 · {}", task_title(task, true)),
            (false, true) => format!("Waiting for you · {}", task_title(task, false)),
            (false, false) => format!("Running · {}", task_title(task, false)),
        };
        task_labels.push((id.to_string(), label));
        labels.push(
            task_labels
                .last()
                .map(|(_, label)| label.clone())
                .unwrap_or_default(),
        );
    }
    labels.push(quit_label.to_string());
    let signature = format!("{tooltip}\n{}", labels.join("\n"));
    {
        let last = TRAY_SIGNATURE
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if *last == signature {
            return;
        }
    }
    let build = || -> Result<Menu<tauri::Wry>, String> {
        let open = MenuItem::with_id(app, "tray-open", open_label, true, None::<&str>)
            .map_err(|error| error.to_string())?;
        let separator = PredefinedMenuItem::separator(app).map_err(|error| error.to_string())?;
        let summary_item = MenuItem::with_id(app, "tray-summary", &summary, false, None::<&str>)
            .map_err(|error| error.to_string())?;
        let mut task_items = Vec::new();
        for (id, label) in &task_labels {
            task_items.push(
                MenuItem::with_id(app, format!("tray-task:{id}"), label, true, None::<&str>)
                    .map_err(|error| error.to_string())?,
            );
        }
        let separator2 = PredefinedMenuItem::separator(app).map_err(|error| error.to_string())?;
        let quit = MenuItem::with_id(app, "tray-quit", quit_label, true, None::<&str>)
            .map_err(|error| error.to_string())?;
        let mut items: Vec<&dyn tauri::menu::IsMenuItem<tauri::Wry>> =
            vec![&open, &separator, &summary_item];
        for item in &task_items {
            items.push(item);
        }
        items.push(&separator2);
        items.push(&quit);
        Menu::with_items(app, &items).map_err(|error| error.to_string())
    };
    match build() {
        Ok(menu) => {
            // 先换菜单再换提示并记签名：换菜单失败时下一次刷新还会重试（只缓存真的应用上的那一份）。
            if let Err(error) = tray.set_menu(Some(menu)) {
                log::warn!("setting the tray menu failed: {error}");
                return;
            }
            if let Err(error) = tray.set_tooltip(Some(&tooltip)) {
                log::warn!("setting the tray tooltip failed: {error}");
            }
            let mut last = TRAY_SIGNATURE
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            *last = signature;
        }
        Err(error) => log::warn!("building the tray menu failed: {error}"),
    }
}

// ---------- 任务栏进度 ----------

static TASKBAR_RUNNING: AtomicBool = AtomicBool::new(false);

/// 任务栏进度：参考版只认 omp 的一轮（status running）；有 workflow 在跑也算在忙。
/// needs_you 仍算等待，不点进度条。
fn task_running_for_taskbar(task: &Value) -> bool {
    let status = task.get("status").and_then(Value::as_str);
    status == Some("running")
        || (status != Some("needs_you")
            && status != Some("stopped")
            && status != Some("error")
            && crate::features::workflows::has_running_workflow(task))
}

fn refresh_taskbar(app: &AppHandle) {
    if cfg!(target_os = "macos") {
        return;
    }
    let running = app
        .try_state::<AppState>()
        .and_then(|state| state.pool.get().map(|pool| pool.list_tasks()))
        .is_some_and(|tasks| tasks.iter().any(task_running_for_taskbar));
    if running == TASKBAR_RUNNING.load(Ordering::SeqCst) {
        return;
    }
    TASKBAR_RUNNING.store(running, Ordering::SeqCst);
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    let status = if running {
        tauri::window::ProgressBarStatus::Indeterminate
    } else {
        tauri::window::ProgressBarStatus::None
    };
    let _ = window.set_progress_bar(tauri::window::ProgressBarState {
        status: Some(status),
        progress: None,
    });
}

static SHELL_REFRESH_RUNNING: AtomicBool = AtomicBool::new(false);
static SHELL_REFRESH_DIRTY: AtomicBool = AtomicBool::new(false);

/// 任务状态 / 设置事件 → 托盘和任务栏刷新。放到单独的线程里做：发事件的一方可能还握着任务表的锁。
fn schedule_shell_refresh(app: &AppHandle) {
    SHELL_REFRESH_DIRTY.store(true, Ordering::SeqCst);
    if SHELL_REFRESH_RUNNING.swap(true, Ordering::SeqCst) {
        return;
    }
    let handle = app.clone();
    std::thread::spawn(move || {
        loop {
            if !SHELL_REFRESH_DIRTY.swap(false, Ordering::SeqCst) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
            refresh_shell(&handle);
        }
        SHELL_REFRESH_RUNNING.store(false, Ordering::SeqCst);
        if SHELL_REFRESH_DIRTY.load(Ordering::SeqCst) {
            schedule_shell_refresh(&handle);
        }
    });
}

fn refresh_shell(app: &AppHandle) {
    refresh_tray(app);
    refresh_taskbar(app);
}

// ---------- 关窗口提示 ----------

/// 第一次关窗口（隐藏到托盘）时提示一次；之后不再打扰（window-state.json 的 trayNoticeShown 记住）。
fn announce_tray(app: &AppHandle) {
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    if tray_notice_shown(&state.paths.user_data) {
        return;
    }
    mark_tray_notice_shown(&state.paths.user_data);
    let zh = state.locale() == "zh-CN";
    let (title, body) = tray_notice_text(zh);
    if let Err(error) = app.notification().builder().title(title).body(body).show() {
        log::warn!("showing the tray notice failed: {error}");
    }
}

fn tray_notice_text(zh: bool) -> (&'static str, &'static str) {
    if cfg!(target_os = "macos") {
        return if zh {
            (
                "omp-studio 仍在菜单栏运行",
                "关闭窗口不会中止任务。要退出，请按 ⌘Q，或点菜单栏图标选择“退出”。",
            )
        } else {
            ("omp-studio is still running in the menu bar", "Closing the window does not stop your tasks. To quit, press ⌘Q or use the menu bar icon and choose “Quit”.")
        };
    }
    if cfg!(target_os = "linux") {
        return if zh {
            ("omp-studio 仍在后台运行", "关闭窗口不会中止任务。要退出，请按 Ctrl+Q，或在托盘图标的菜单里选择“退出”。再次打开 omp-studio 即可找回窗口。")
        } else {
            ("omp-studio is still running in the background", "Closing the window does not stop your tasks. To quit, press Ctrl+Q or choose “Quit” from the tray icon. Open omp-studio again to bring the window back.")
        };
    }
    if zh {
        (
            "omp-studio 仍在托盘运行",
            "关闭窗口不会中止任务。要退出，请右键托盘图标，选择“退出”。",
        )
    } else {
        ("omp-studio is still running in the tray", "Closing the window does not stop your tasks. To quit, right-click the tray icon and choose “Quit”.")
    }
}

fn tray_notice_shown(user_data: &std::path::Path) -> bool {
    settings::read_json_file(&user_data.join("window-state.json"))
        .and_then(|value| value.get("trayNoticeShown").and_then(Value::as_bool))
        .unwrap_or(false)
}

fn mark_tray_notice_shown(user_data: &std::path::Path) {
    let file = user_data.join("window-state.json");
    let mut value = settings::read_json_file(&file).unwrap_or_else(|| json!({}));
    let Some(record) = value.as_object_mut() else {
        return;
    };
    record.insert("trayNoticeShown".into(), json!(true));
    if let Err(error) = settings::write_json_atomic(&file, &value) {
        log::warn!("saving window-state.json failed: {error}");
    }
}

// ---------- 退出 ----------

/// 系统注销 / 关机：tao 在 WM_ENDSESSION 之后直接 process::exit(0)，既不产生 ExitRequested，
/// 也不给 Tauri 回调；在主窗口上挂子类过程，先同步跑一遍收尾再放行。
#[cfg(windows)]
fn install_logoff_hook(app: &AppHandle, window: &tauri::WebviewWindow) {
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};

    unsafe extern "system" fn subclass(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        _id: usize,
        data: usize,
    ) -> LRESULT {
        const WM_ENDSESSION: u32 = 0x0016;
        if msg == WM_ENDSESSION && wparam.0 != 0 {
            // 只跑一次；收尾里会落盘设置和窗口位置。
            let handle = &*(data as *const AppHandle);
            if !SHUTDOWN_STARTED.swap(true, Ordering::SeqCst) {
                if let Some(state) = handle.try_state::<AppState>() {
                    state.shutting_down.store(true, Ordering::SeqCst);
                }
                run_shutdown(handle);
            }
        }
        DefSubclassProc(hwnd, msg, wparam, lparam)
    }

    let Ok(raw) = window.hwnd() else {
        log::warn!("cannot install the logoff hook: the window has no HWND");
        return;
    };
    let hwnd = HWND(raw.0 as *mut core::ffi::c_void);
    // AppHandle 跟着窗口活到进程结束，指针故意不回收。
    let data = Box::into_raw(Box::new(app.clone())) as usize;
    if !unsafe { SetWindowSubclass(hwnd, Some(subclass), 1, data) }.as_bool() {
        log::warn!("installing the logoff hook failed");
    }
}

static SHUTDOWN_STARTED: AtomicBool = AtomicBool::new(false);
static SHUTDOWN_FINISHED: AtomicBool = AtomicBool::new(false);

/// 唯一的退出入口（托盘点退出 / 系统退出）：只跑一遍收尾，再 app.exit(0)。
fn begin_shutdown(app: &AppHandle) {
    if SHUTDOWN_STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    // 收尾线程起来之前用户还可能点开任务：这里先同步挡住新的受管进程启动。
    if let Some(state) = app.try_state::<AppState>() {
        state.shutting_down.store(true, Ordering::SeqCst);
    }
    let handle = app.clone();
    std::thread::spawn(move || {
        run_shutdown(&handle);
        SHUTDOWN_FINISHED.store(true, Ordering::SeqCst);
        handle.exit(0);
    });
}

pub(crate) fn run_shutdown(app: &AppHandle) {
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    state.shutting_down.store(true, Ordering::SeqCst);
    if let Some(pool) = state.pool.get() {
        pool.shutdown();
    }
    crate::features::browser::close_all();
    crate::features::omp_manager::cancel(&state);
    crate::mcp_reauth::cancel(&state);
    crate::login::cancel(&state);
    crate::features::prompt_enhance::cancel_all(&state);
    pet::shutdown(app);
    crate::terminal_login::cancel_terminal_login(&state);
    state.service.close();
    if let Some(window) = app.get_webview_window("main") {
        // 没有单独的 flush：强制写一次窗口状态就是退出前的落盘。
        window_state::track(&window, true);
    }
    state.previews.release_all();
    state.settings.flush(Duration::from_secs(2));
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn tray_counts_include_running_workflows() {
        let tasks = vec![
            json!({"status": "idle", "workflows": [{"status": "running"}]}),
            json!({"status": "needs_you", "workflows": [{"status": "running"}]}),
            json!({"status": "idle", "workflows": [{"status": "paused"}]}),
        ];
        let counts = tray_counts(&tasks);
        assert_eq!(counts.running, 1);
        assert_eq!(counts.waiting, 1);
    }

    #[test]
    fn taskbar_running_includes_running_workflows() {
        assert!(task_running_for_taskbar(&json!({
            "status": "idle",
            "workflows": [{"status": "running"}]
        })));
        assert!(!task_running_for_taskbar(&json!({
            "status": "needs_you",
            "workflows": [{"status": "running"}]
        })));
        assert!(!task_running_for_taskbar(
            &json!({"status": "idle", "workflows": []})
        ));
    }
}
