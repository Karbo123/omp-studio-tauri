// omp-studio（Rust + Tauri 2）：Electron 主进程的 Rust 移植版。渲染进程是同一套 React 界面，
// 经 window.studio 的 Tauri 适配层调用这里的命令（src/bridge/studio.ts）。
mod backdrop;
mod commands;
mod composer_files;
mod drafts;
mod events;
mod features;
mod input_history;
#[cfg(windows)]
mod instance_lock;
mod logging;
mod login;
mod login_path;
mod mcp_reauth;
mod omp;
mod paths;
mod pet;
mod previews;
mod process;
mod pty;
mod resource_pack;
mod service;
mod settings;
mod shell_state;
mod startup_cache;
mod startup_gate;
mod state;
mod system_proxy;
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
    let builder = tauri::Builder::default();
    #[cfg(windows)]
    let builder = builder.plugin(instance_lock::plugin());
    #[cfg(not(windows))]
    let builder = builder.plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
        show_main(app);
    }));
    builder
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
            // 必须在任何 TspSession / 终端创建 PTY 之前：内嵌 ConPTY 解出来并放到 PATH 最前。
            crate::pty::prepare_conpty(&paths.user_data);
            let is_packaged = !cfg!(debug_assertions);
            let state = AppState::new(paths, app.package_info().version.to_string(), is_packaged);
            app.manage(state);
            // 先登记启动默认闸门，再允许任务启动：omp 还在发现时任务也必须等默认值写完。
            crate::features::omp_config::prepare_startup_defaults_gate();
            // 账号扩展部署和登录 shell PATH 补全完成前，所有子进程等这道门；窗口照常先建。
            crate::startup_gate::hold_spawns_until({
                let handle = app.handle().clone();
                move || {
                    let Some(state) = handle.try_state::<AppState>() else {
                        return;
                    };
                    if let Err(error) =
                        crate::features::client_accounts::deploy(&state.paths.omp_agent_dir)
                    {
                        log::error!("account provider extension: deploy failed: {error}");
                    }
                    crate::login_path::fix();
                }
            });
            // 测试隔离模式（未打包 + STUDIO_USER_DATA）：启动应用的进程没了，应用就退出，不留后台 omp / 终端。
            if !is_packaged && std::env::var_os("STUDIO_USER_DATA").is_some() {
                install_orphan_guard(app.handle());
            }
            // TSP 批次推给渲染进程前先过推送门控（镜像登记、窗口藏着时压着）；池和登录会话共用这一份。
            crate::tasks::feed::init(app.handle());
            {
                // 通知点击（tap / 动作）聚焦窗口并切到对应任务；参考版 runtime.ts 的通知 click。
                let action_app = app.handle().clone();
                let _ = app.notification().on_action(move |event| {
                    let task_id = event.notification().and_then(|notification| {
                        crate::tasks::pool::notification_task(notification.id())
                    });
                    if let Some(task_id) = task_id {
                        show_main_and_focus_task(&action_app, task_id);
                    } else {
                        show_main(&action_app);
                    }
                });
            }

            // tauri.conf.json 里的主窗口是 create:false：这里建，才能挂导航 / 新窗口钩子。
            create_configured_main_window(app.handle())?;
            // 让后面的子 WebView（浏览器页）复用主 WebView 的 WebView2 环境：同一 profile / 同一进程，
            // 也避免多个环境用不同启动参数抢同一个用户数据目录（比如 E2E 的远程调试端口）。
            #[cfg(windows)]
            if let Some(webview) = app.get_webview("main") {
                let _ = webview.with_webview(|platform| {
                    crate::features::browser::remember_main_environment(platform.environment());
                });
            }
            schedule_startup_fallback(app.handle());
            create_tray(app)?;
            let state = app.state::<AppState>();
            if let Err(error) = crate::features::dynamic_workflow::ensure_if_enabled(&state) {
                log::warn!("ensuring the bundled Dynamic Workflow plugin failed: {error}");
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
                    window_state::track(window, true);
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
                        window_state::track(window, false);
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
    let builder = if e2e_background() {
        builder.skip_taskbar(true)
    } else {
        builder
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
                // 只有应用自己的页面加载才代表渲染进程换了；子 WebView（browser-*）的加载不算。
                // 顺手记一行：页面加载出现在意外时刻时能从日志里对上（tsp 批次断流排查用）。
                if !is_app_url(&load_app, payload.url()) {
                    log::info!("page load outside the app shell: {}", payload.url());
                    return;
                }
                log::info!("app shell page load: dropping the tsp feed mirrors");
                release_previews(&load_app);
                // 渲染进程换了（重载）：它的镜像全都没了，压着的批次也算过期。
                if let Some(feed) = crate::tasks::feed::tsp_feed() {
                    feed.reset();
                    feed.sync_hidden();
                }
            } else {
                flush_pending_focus(&load_app);
            }
        })
        .build()
        .map(|window| {
            #[cfg(windows)]
            if e2e_background() {
                cloak_window(&window);
            }
            #[cfg(windows)]
            install_logoff_hook(app, &window);
            #[cfg(windows)]
            install_frame_navigation_guard(app, &window);
            #[cfg(windows)]
            install_frame_escape_relay(&window);
            window
        })
}

/// Windows：DWM cloak 让窗口系统不画、点不到，页面照常绘制（e2e 后台模式）。
#[cfg(windows)]
fn cloak_window(window: &tauri::WebviewWindow) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_CLOAK};
    let Ok(raw) = window.hwnd() else {
        return;
    };
    let hwnd = HWND(raw.0 as *mut core::ffi::c_void);
    let cloak: i32 = 1;
    let result = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_CLOAK,
            &cloak as *const i32 as *const core::ffi::c_void,
            std::mem::size_of::<i32>() as u32,
        )
    };
    if result.is_err() {
        log::warn!("cloaking the e2e main window failed: {result:?}");
    }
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

fn is_app_url_str(app: &AppHandle, url: &str) -> bool {
    Url::parse(url).is_ok_and(|url| is_app_url(app, &url))
}

fn is_blank_frame_url(url: &str) -> bool {
    url.is_empty()
        || url.eq_ignore_ascii_case("about:blank")
        || url.eq_ignore_ascii_case("about:srcdoc")
}

/// 预览网页：Electron 的 studio-preview://，Tauri Windows 把它映射成 http://studio-preview.localhost/。
fn is_preview_frame_url(url: &str) -> bool {
    let Ok(parsed) = Url::parse(url) else {
        return false;
    };
    parsed.scheme() == "studio-preview"
        || (matches!(parsed.scheme(), "http" | "https")
            && parsed
                .host_str()
                .is_some_and(|host| host.eq_ignore_ascii_case("studio-preview.localhost")))
}

fn is_web_frame_url(url: &str) -> bool {
    let Ok(parsed) = Url::parse(url) else {
        return false;
    };
    matches!(parsed.scheme(), "http" | "https")
        && !parsed
            .host_str()
            .is_some_and(|host| host.eq_ignore_ascii_case("studio-preview.localhost"))
}

/// 子框架从 `current` 导航到 `target` 放不放行（参考版 window/web-frames.ts 的 frameNavigationAllowed）：
/// - 停在应用页面上的只能留在应用页面（或 about:blank）；
/// - 停在预览网页上的只能留在预览网页、about:blank / about:srcdoc；
/// - 停在网页（http/https）上的只能去别的网页；
/// - 刚建的框架（空、about:blank）可以去预览网页、网页、about:blank；
/// - 其余（file:、javascript:、data:…）一律拦。
fn frame_navigation_allowed(current: &str, target: &str, is_app: &dyn Fn(&str) -> bool) -> bool {
    if is_app(current) {
        return is_app(target) || is_blank_frame_url(target);
    }
    if is_preview_frame_url(current) {
        return is_preview_frame_url(target) || is_blank_frame_url(target);
    }
    if is_web_frame_url(current) {
        return is_web_frame_url(target);
    }
    if is_blank_frame_url(current) {
        return is_preview_frame_url(target)
            || is_blank_frame_url(target)
            || is_web_frame_url(target);
    }
    false
}

/// 主窗口子框架的导航守卫：WebView2 的 FrameNavigationStarting 管不到主框架，顶层仍由 builder 的 on_navigation 拦。
/// FrameNavigationStarting 的参数没有"框架现在停在哪里"，这里按 FrameId 记住每个框架上一次允许的地址。
#[cfg(windows)]
fn install_frame_navigation_guard(app: &AppHandle, window: &tauri::WebviewWindow) {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex as StdMutex};

    use webview2_com::Microsoft::Web::WebView2::Win32::{ICoreWebView2Frame, ICoreWebView2Frame5};
    use webview2_com::{
        take_pwstr, FrameDestroyedEventHandler, FrameNavigationStartingEventHandler,
    };
    use windows_core::{Interface, PWSTR};

    #[derive(Clone, Copy, PartialEq, Eq, Hash)]
    enum FrameKey {
        Id(u32),
        Ptr(usize),
    }

    fn frame_key(frame: &ICoreWebView2Frame) -> FrameKey {
        // FrameId 在 Frame5 里（较新的 WebView2 Runtime）；旧运行时退回接口指针，Destroyed 时清掉。
        if let Ok(frame) = frame.cast::<ICoreWebView2Frame5>() {
            let mut id = 0u32;
            if unsafe { frame.FrameId(&mut id) }.is_ok() {
                return FrameKey::Id(id);
            }
        }
        FrameKey::Ptr(Interface::as_raw(frame) as usize)
    }

    let handle = app.clone();
    // (框架当前地址, 是否已登记 Destroyed)
    let frames: Arc<StdMutex<HashMap<FrameKey, (String, bool)>>> =
        Arc::new(StdMutex::new(HashMap::new()));
    let _ = window.with_webview(move |platform| {
        let core = match unsafe { platform.controller().CoreWebView2() } {
            Ok(core) => core,
            Err(error) => {
                log::warn!("installing the frame navigation guard failed: {error}");
                return;
            }
        };
        let nav_frames = Arc::clone(&frames);
        let nav_app = handle.clone();
        let starting = FrameNavigationStartingEventHandler::create(Box::new(move |frame, args| {
            let (Some(frame), Some(args)) = (frame, args) else {
                return Ok(());
            };
            let mut uri = PWSTR::null();
            if unsafe { args.Uri(&mut uri) }.is_err() {
                return Ok(());
            }
            let target = take_pwstr(uri);
            let key = frame_key(&frame);
            let (allowed, needs_hook) = {
                let mut map = nav_frames
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner());
                let current = map
                    .get(&key)
                    .map(|(url, _)| url.clone())
                    .unwrap_or_default();
                let allowed = frame_navigation_allowed(&current, &target, &|url| {
                    is_app_url_str(&nav_app, url)
                });
                if allowed {
                    let entry = map.entry(key).or_insert_with(|| (String::new(), false));
                    entry.0 = target;
                    let needs_hook = !entry.1;
                    entry.1 = true;
                    (true, needs_hook)
                } else {
                    (false, false)
                }
            };
            if !allowed {
                let _ = unsafe { args.SetCancel(true) };
                return Ok(());
            }
            if needs_hook {
                let destroyed_frames = Arc::clone(&nav_frames);
                let destroyed = FrameDestroyedEventHandler::create(Box::new(move |frame, _| {
                    if let Some(frame) = frame {
                        destroyed_frames
                            .lock()
                            .unwrap_or_else(|poison| poison.into_inner())
                            .remove(&frame_key(&frame));
                    }
                    Ok(())
                }));
                let mut token = 0i64;
                if let Err(error) = unsafe { frame.add_Destroyed(&destroyed, &mut token) } {
                    log::warn!("watching a preview frame's lifetime failed: {error}");
                }
            }
            Ok(())
        }));
        let mut token = 0i64;
        // webview2-com 0.39 的 add_FrameNavigationStarting 把参数类型写成了 NavigationStartingEventHandler，
        // 这里直接走 vtable，传真正的 FrameNavigationStarting 处理器（ABI 相同，事件回调类型由 COM 按接口 IID 决定）。
        let result = unsafe {
            (core.vtable().add_FrameNavigationStarting)(
                Interface::as_raw(&core),
                Interface::as_raw(&starting),
                &mut token,
            )
        };
        if let Err(error) = result.ok() {
            log::warn!("installing the frame navigation guard failed: {error}");
        }
    });
}

/// 主窗口子框架里的 Esc 到不了应用页面：向每个文档注入一个 keydown 监听，按 Esc 时经 `postMessage`
/// 发给顶层页面；renderer 的 web 节点按 `document.activeElement` 判断是不是自己的 iframe。
#[cfg(windows)]
fn install_frame_escape_relay(window: &tauri::WebviewWindow) {
    use webview2_com::AddScriptToExecuteOnDocumentCreatedCompletedHandler;

    const RELAY_SCRIPT: &str = r#"
(function () {
  if (window.__ompFrameEscapeRelay) return;
  window.__ompFrameEscapeRelay = true;
  window.addEventListener('keydown', function (event) {
    if (event.key !== 'Escape' || event.ctrlKey || event.altKey || event.shiftKey || event.metaKey) return;
    try { window.top.postMessage('omp-frame-escape', '*'); } catch (_) {}
  }, true);
})();
"#;

    let _ = window.with_webview(move |platform| {
        let core = match unsafe { platform.controller().CoreWebView2() } {
            Ok(core) => core,
            Err(error) => {
                log::warn!("installing the frame escape relay failed: {error}");
                return;
            }
        };
        let script = webview2_com::CoTaskMemPWSTR::from(RELAY_SCRIPT);
        let result = AddScriptToExecuteOnDocumentCreatedCompletedHandler::wait_for_async_operation(
            Box::new(move |handler| unsafe {
                core.AddScriptToExecuteOnDocumentCreated(*script.as_ref().as_pcwstr(), &handler)
                    .map_err(webview2_com::Error::WindowsError)
            }),
            Box::new(|error_code, _id| error_code),
        );
        if let Err(error) = result {
            log::warn!("installing the frame escape relay failed: {error}");
        }
    });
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

/// e2e 在后台跑（`STUDIO_E2E_BACKGROUND=1`，仅未打包）：窗口不进任务栏，显示时不抢焦点，
/// Windows 上再 cloak 掉（系统不画、点不到，页面照常绘制）。参考版 src/main/window/main-window.ts。
fn e2e_background() -> bool {
    cfg!(debug_assertions) && std::env::var("STUDIO_E2E_BACKGROUND").ok().as_deref() == Some("1")
}

/// 显示主窗口；后台模式不激活窗口（用户正在打字时不打断）。
fn show_main_window(window: &tauri::Window) {
    if e2e_background() {
        #[cfg(windows)]
        {
            use windows::Win32::Foundation::HWND;
            use windows::Win32::UI::WindowsAndMessaging::{ShowWindow, SW_SHOWNOACTIVATE};
            if let Ok(raw) = window.hwnd() {
                unsafe {
                    let _ = ShowWindow(HWND(raw.0 as *mut core::ffi::c_void), SW_SHOWNOACTIVATE);
                };
                return;
            }
        }
    }
    let _ = window.show();
}

/// 显示主窗口并应用待生效的位置；非后台模式顺带抢焦点。
pub(crate) fn reveal_main_window(window: &tauri::Window) {
    show_main_window(window);
    window_state::apply_pending(window);
    if !e2e_background() {
        let _ = window.set_focus();
    }
}

/// 主窗口按 tauri.conf.json 的配置建出来，再套上持久化的位置、最大化和字号缩放。
fn create_configured_main_window(app: &AppHandle) -> tauri::Result<tauri::WebviewWindow> {
    let window = create_main_window(app)?;
    let state = app.state::<AppState>();
    let (bounds, maximized) = window_state::load(&window, &state.paths.user_data);
    window_state::apply(&window, bounds, maximized);
    let _ = window.set_zoom(
        state.settings.get().font_size as f64 / crate::settings::DEFAULT_FONT_SIZE as f64,
    );
    Ok(window)
}

/// 渲染进程第一帧（windowReady）迟迟不到时兜底显示主窗口：渲染进程崩溃不会留下无窗口的后台进程。
fn schedule_startup_fallback(app: &AppHandle) {
    let handle = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(10));
        if handle
            .try_state::<AppState>()
            .is_some_and(|state| state.shutting_down.load(Ordering::SeqCst))
        {
            return;
        }
        let Some(window) = main_window(&handle) else {
            log::warn!(
                "windowReady did not arrive within 10s and the main window is gone; recreating it"
            );
            show_main(&handle);
            return;
        };
        if window.is_visible().unwrap_or(false) {
            return;
        }
        log::warn!("windowReady did not arrive within 10s; showing the main window");
        reveal_main_window(&window);
        if let Some(feed) = crate::tasks::feed::tsp_feed() {
            feed.sync_hidden();
        }
    });
}

/// 主窗口。**不要用 `app.get_webview_window("main")`**：窗口里一旦加了子 WebView（浏览器页
/// `browser-<任务>`），Tauri 的 `is_webview_window()`（要求窗口里所有 WebView 都与窗口同名）
/// 就不再成立，这个查找会一直返回 None——tsp 的窗口隐藏判定（批次被压住、画面冻结）、窗口状态
/// 记忆、show_main 都会静默失效（2026-12-14 实测：浏览器页一创建，所有会话画面冻结）。窗口注册表
/// 不受子 WebView 影响。
pub(crate) fn main_window(app: &AppHandle) -> Option<tauri::Window> {
    app.get_window("main")
}

/// 主 WebView（WebView 注册表，同样不受子 WebView 影响）：`eval` / `with_webview` / `set_zoom` 用。
pub(crate) fn main_webview(app: &AppHandle) -> Option<tauri::Webview> {
    app.get_webview("main")
}

fn show_main(app: &AppHandle) -> bool {
    let rebuilt = match main_window(app) {
        Some(window) => {
            if window.is_minimized().unwrap_or(false) {
                let _ = window.unminimize();
            }
            show_main_window(&window);
            if !e2e_background() {
                let _ = window.set_focus();
            }
            false
        }
        None => {
            // 窗口被销毁过（渲染进程崩溃等）：按参考版 show-window.ts 重新建一个。
            // 通知点击回调在后台线程，而建窗必须在主线程，统一丢回事件循环。
            let handle = app.clone();
            if let Err(error) = app.run_on_main_thread(move || {
                match create_configured_main_window(&handle) {
                    Ok(window) => {
                        reveal_main_window(&window.as_ref().window());
                        // focusTask 等页面加载完由 on_page_load 的 Finished 分支统一补发。
                    }
                    Err(error) => log::error!("recreating the main window failed: {error}"),
                }
            }) {
                log::error!("queueing main window recreation failed: {error}");
            }
            true
        }
    };
    if let Some(feed) = crate::tasks::feed::tsp_feed() {
        feed.sync_hidden();
    }
    rebuilt
}

static PENDING_FOCUS: Mutex<Option<String>> = Mutex::new(None);

/// 托盘 / 通知点某个任务：窗口刚重建时渲染进程还没挂监听，focusTask 留到页面加载完再发。
fn show_main_and_focus_task(app: &AppHandle, task_id: String) {
    // 先登记再建窗口：页面可能在 show_main 返回前就加载完，Finished 时能拿到这条。
    *PENDING_FOCUS
        .lock()
        .unwrap_or_else(|poison| poison.into_inner()) = Some(task_id);
    if show_main(app) {
        return;
    }
    let pending = PENDING_FOCUS
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .take();
    if let Some(task_id) = pending {
        crate::events::emit(app, "focusTask", json!(task_id));
    }
}

fn flush_pending_focus(app: &AppHandle) {
    let pending = PENDING_FOCUS
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .take();
    if let Some(task_id) = pending {
        crate::events::emit(app, "focusTask", json!(task_id));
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
    let tray = TrayIconBuilder::with_id(TRAY_ID)
        .tooltip("omp-studio")
        // 参考版左键只打开窗口，菜单只走右键；Tauri 默认左键也会弹菜单。
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "tray-open" => {
                show_main(app);
            }
            "tray-quit" => begin_shutdown(app),
            id if id.starts_with("tray-task:") => {
                show_main_and_focus_task(app, id["tray-task:".len()..].to_string());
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
    let Some(window) = main_window(app) else {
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
/// 只有通知真的显示出去（或平台确实支持通知）才记下标记：平台不支持时保留，等下次关窗口再试。
fn announce_tray(app: &AppHandle) {
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    if tray_notice_shown(&state.paths.user_data) {
        return;
    }
    let zh = state.locale() == "zh-CN";
    let (title, body) = tray_notice_text(zh);
    match app.notification().builder().title(title).body(body).show() {
        Ok(()) => mark_tray_notice_shown(&state.paths.user_data),
        Err(error) => {
            log::warn!("showing the tray notice failed: {error}");
            if notification_platform_supported() {
                // 平台有通知能力，这次失败多半是临时错误：记下，避免每次关窗口都重试。
                mark_tray_notice_shown(&state.paths.user_data);
            } else {
                log::info!(
                    "notifications are not available; the tray notice stays for the next close"
                );
            }
        }
    }
}

/// tauri-plugin-notification 在桌面端没有 is_supported：Windows 用注册表里用户的 toast 开关做保守判断，
/// 其它桌面平台按可用处理（真正的失败由 show() 的错误呈现）。这是相对参考版 Notification.isSupported() 的缺口。
fn notification_platform_supported() -> bool {
    #[cfg(windows)]
    {
        use winreg::enums::HKEY_CURRENT_USER;
        use winreg::RegKey;
        let Ok(key) = RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\PushNotifications")
        else {
            // 读不到就按支持处理：Windows 10/11 默认有 toast，失败已被上面的日志记录。
            return true;
        };
        return match key.get_value::<u32, _>("ToastEnabled") {
            Ok(0) => false,
            _ => true,
        };
    }
    #[cfg(not(windows))]
    {
        true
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

/// 测试隔离模式（未打包 + `STUDIO_USER_DATA`）下的兜底：启动应用的进程（测试脚本、Playwright worker）没了，
/// 应用就退出，不留后台 omp / 终端。参考版 src/main/window/orphan-guard.ts。
/// 正常用户启动的应用不装这个：从资源管理器、开始菜单启动时父进程本来就会先退出。
fn install_orphan_guard(app: &AppHandle) {
    let Some(parent) = crate::process::parent_process_id() else {
        return;
    };
    let handle = app.clone();
    std::thread::spawn(move || {
        watch_parent_with(
            parent,
            Duration::from_secs(2),
            crate::process::process_alive,
            || {
                log::warn!("the launching process exited; quitting (test isolation mode)");
                // 强退期限必须在收尾之前起：run_shutdown 自己卡住时，旧写法永远走不到 sleep。
                std::thread::spawn(|| {
                    std::thread::sleep(Duration::from_secs(15));
                    if !SHUTDOWN_FINISHED.load(Ordering::SeqCst) {
                        log::warn!(
                            "quit did not finish in time; forcing exit (test isolation mode)"
                        );
                        std::process::exit(0);
                    }
                });
                // 走正常退出流程（结束 omp、终端等子进程树），完成即退，不白等 15 秒。
                begin_shutdown(&handle);
            },
        );
    });
}

/// 轮询父进程，没了就调一次 `on_exit`。`alive` 注入方便单测，不碰真实进程。
fn watch_parent_with<A, E>(parent: u32, interval: Duration, mut alive: A, mut on_exit: E)
where
    A: FnMut(u32) -> bool,
    E: FnMut(),
{
    loop {
        std::thread::sleep(interval);
        if alive(parent) {
            continue;
        }
        on_exit();
        return;
    }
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
    if let Some(window) = main_window(app) {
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
    fn orphan_guard_quits_once_when_the_parent_disappears() {
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen = std::sync::Arc::clone(&calls);
        let mut ticks = 0;
        watch_parent_with(
            4242,
            Duration::from_millis(5),
            move |_| {
                ticks += 1;
                ticks < 3
            },
            move || {
                seen.fetch_add(1, Ordering::SeqCst);
            },
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn process_liveness_sees_the_current_process() {
        assert!(crate::process::process_alive(std::process::id()));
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

    fn app_url(url: &str) -> bool {
        url.starts_with("tauri://localhost") || url.starts_with("http://tauri.localhost")
    }

    #[test]
    fn frame_navigation_policy_matches_reference() {
        let allowed =
            |current: &str, target: &str| frame_navigation_allowed(current, target, &app_url);
        // 预览网页：只能留在预览 / about:blank。
        assert!(allowed("studio-preview://abc/", "studio-preview://abc/#x"));
        assert!(allowed(
            "http://studio-preview.localhost/abc/",
            "http://studio-preview.localhost/def/"
        ));
        assert!(allowed("studio-preview://abc/", "about:blank"));
        assert!(!allowed("studio-preview://abc/", "https://example.com/"));
        assert!(!allowed("studio-preview://abc/", "tauri://localhost/"));
        // 网页：只能去别的网页，不能换成 file: / 预览 / 应用。
        assert!(allowed("https://example.com/", "http://other.test/page"));
        assert!(!allowed("https://example.com/", "studio-preview://abc/"));
        assert!(!allowed("https://example.com/", "file:///C:/secret.txt"));
        assert!(!allowed("https://example.com/", "javascript:alert(1)"));
        // 刚建的框架可以去预览、网页、about:blank，但不能直接去应用页面。
        assert!(allowed("", "https://example.com/"));
        assert!(allowed("about:blank", "studio-preview://abc/"));
        assert!(allowed("about:srcdoc", "about:blank"));
        assert!(!allowed("about:blank", "tauri://localhost/"));
        // 应用页面里的框架只留在应用页面。
        assert!(allowed("tauri://localhost/", "tauri://localhost/other"));
        assert!(allowed("http://tauri.localhost/", "about:blank"));
        assert!(!allowed("tauri://localhost/", "https://example.com/"));
        // 其余源一律拦。
        assert!(!allowed("file:///C:/a.html", "https://example.com/"));
    }

    #[test]
    fn preview_urls_cover_both_protocol_forms() {
        assert!(is_preview_frame_url("studio-preview://token/"));
        assert!(is_preview_frame_url(
            "http://studio-preview.localhost/token/"
        ));
        assert!(is_preview_frame_url(
            "https://studio-preview.localhost/token/"
        ));
        assert!(!is_preview_frame_url("https://example.com/"));
        assert!(!is_preview_frame_url(
            "http://studio-preview.localhost.example.com/"
        ));
    }
}
