// 应用和设置相关的命令：读写走 settings-store（userData/settings.json）；外壳状态走 window-state.json。
use serde_json::{json, Map, Value};
use tauri::AppHandle;
use tauri_plugin_opener::OpenerExt;

use crate::events::{self, emit_settings};
use crate::settings::{
    normalize_proxy_url, StudioSettings, FONT_SIZE_STEPS, PROMPT_ENHANCE_CUSTOM_MAX_CHARS,
    PROMPT_ENHANCE_STYLES, THEME_NAMES,
};
use crate::shell_state::{
    CONVERSATION_WIDTH_RANGE, SIDEBAR_FILES_SHARE_RANGE, SIDEBAR_VIEWS, SIDEBAR_WIDTH_RANGE,
    TERMINAL_HEIGHT_RANGE,
};
use crate::state::AppState;

use super::arg;

pub fn platform() -> &'static str {
    if cfg!(windows) {
        "win32"
    } else if cfg!(target_os = "macos") {
        "darwin"
    } else {
        "linux"
    }
}

pub fn app_info(state: &AppState) -> Value {
    let locale = state.locale();
    json!({
        "version": state.app_version,
        "platform": platform(),
        "locale": locale,
        "isPackaged": state.is_packaged,
        "glassSupported": state.glass_supported(),
        "chatsDir": state.paths.chats_dir,
        "whatsNew": crate::features::whats_new::whats_new_for_this_launch(&state.paths),
        "releaseNotes": crate::features::whats_new::studio_release_notes(&state.app_version, &locale),
        "runtime": {
            "tauri": format!("Tauri {}", tauri::VERSION),
            "webview": webview_version(),
            "rust": env!("RUSTC_VERSION")
        }
    })
}

fn webview_version() -> String {
    // WebView2 的版本从注册表读会拖慢启动；这里给个稳定值，关于对话框只做展示。
    "WebView2".to_string()
}

fn update_settings(
    app: &AppHandle,
    state: &AppState,
    patch: impl FnOnce(&mut StudioSettings),
) -> Result<Value, String> {
    let next = state.settings.update_fields(patch);
    emit_settings(app, &next);
    // 和 Electron 版 updateSettings 一样：每次设置变化都重新同步系统主题和运行中的 TSP 会话（它们只发有变化的）。
    apply_appearance(app, state);
    Ok(serde_json::to_value(next).map_err(|error| error.to_string())?)
}

/// 设置的深浅主题 → 窗口的系统主题（具名主题强制 light/dark，system 跟随系统）+ 运行中 TSP 会话的主题 / 减少动效。
pub fn apply_appearance(app: &AppHandle, state: &AppState) {
    let settings = state.settings.get();
    let system_dark = system_dark(app);
    let dark = crate::settings::resolved_dark(&settings.theme, system_dark);
    if let Some(window) = crate::main_window(app) {
        let theme = match settings.theme.as_str() {
            "system" => None,
            _ if dark => Some(tauri::Theme::Dark),
            _ => Some(tauri::Theme::Light),
        };
        if let Err(error) = window.set_theme(theme) {
            log::warn!("setting the window theme failed: {error}");
        }
    }
    if let Some(pool) = state.pool.get() {
        pool.set_appearance(dark, settings.reduce_motion);
    }
}

/// 系统是不是深色：Windows 读注册表（nativeTheme.shouldUseDarkColors 的等价物），其他系统看窗口当前主题。
fn system_dark(app: &AppHandle) -> bool {
    #[cfg(windows)]
    {
        use winreg::enums::HKEY_CURRENT_USER;
        if let Ok(key) = winreg::RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize")
        {
            if let Ok(light) = key.get_value::<u32, _>("AppsUseLightTheme") {
                return light == 0;
            }
        }
    }
    crate::main_window(app)
        .and_then(|window| window.theme().ok())
        .map(|theme| theme == tauri::Theme::Dark)
        .unwrap_or(false)
}

/// Windows 11 22H2 起的 Acrylic：开着毛玻璃时挂系统材质，关掉时清除（只在支持的构建上做）。
pub fn apply_glass(app: &AppHandle, state: &AppState) {
    if !state.glass_supported() {
        return;
    }
    let Some(window) = crate::main_window(app) else {
        return;
    };
    let effects = if state.settings.get().glass {
        Some(tauri::utils::config::WindowEffectsConfig {
            effects: vec![tauri::utils::WindowEffect::Acrylic],
            ..Default::default()
        })
    } else {
        None
    };
    if let Err(error) = window.set_effects(effects) {
        log::warn!("setting the window effects failed: {error}");
    }
}

fn validate_theme(value: &Value) -> Result<String, String> {
    let text = arg::string(value, "theme")?;
    if text == "system" || THEME_NAMES.contains(&text.as_str()) {
        Ok(text)
    } else {
        Err("theme 不是已知的主题".into())
    }
}

fn validate_font_size(value: &Value) -> Result<i32, String> {
    let size = arg::number(value, "fontSize")? as i32;
    if FONT_SIZE_STEPS.contains(&size) {
        Ok(size)
    } else {
        Err(format!("fontSize 必须是 {:?} 之一", FONT_SIZE_STEPS))
    }
}

/// 对话区、输入框的字号：null 是跟随上一级。
fn validate_follow_font_size(value: &Value, name: &str) -> Result<Option<i32>, String> {
    if value.is_null() {
        return Ok(None);
    }
    let size = arg::number(value, name)? as i32;
    if FONT_SIZE_STEPS.contains(&size) {
        Ok(Some(size))
    } else {
        Err(format!("{name} 必须是 {:?} 之一或 null", FONT_SIZE_STEPS))
    }
}

fn validate_one_of(value: &Value, name: &str, allowed: &[&str]) -> Result<String, String> {
    let text = arg::string(value, name)?;
    if allowed.contains(&text.as_str()) {
        Ok(text)
    } else {
        Err(format!("{name} 必须是 {} 之一", allowed.join(" | ")))
    }
}

pub fn get_settings(state: &AppState) -> Result<Value, String> {
    serde_json::to_value(state.settings.get()).map_err(|error| error.to_string())
}

pub fn set_locale(app: &AppHandle, state: &AppState, value: &Value) -> Result<Value, String> {
    let locale = validate_one_of(value, "locale", &["system", "zh-CN", "en"])?;
    update_settings(app, state, |settings| settings.locale = locale)
}

pub fn set_theme(app: &AppHandle, state: &AppState, value: &Value) -> Result<Value, String> {
    let theme = validate_theme(value)?;
    update_settings(app, state, |settings| settings.theme = theme)
}

pub fn set_backdrop(app: &AppHandle, state: &AppState, value: &Value) -> Result<Value, String> {
    let backdrop = validate_one_of(value, "backdrop", &["theme", "custom", "none"])?;
    if backdrop == "custom" && state.settings.get().custom_backdrop.is_none() {
        return Err("no custom backdrop chosen yet".into());
    }
    update_settings(app, state, |settings| settings.backdrop = backdrop)
}

pub fn set_backdrop_strength(
    app: &AppHandle,
    state: &AppState,
    value: &Value,
) -> Result<Value, String> {
    let strength = validate_one_of(value, "backdropStrength", &["low", "medium", "high"])?;
    update_settings(app, state, |settings| settings.backdrop_strength = strength)
}

pub fn set_glass(app: &AppHandle, state: &AppState, value: &Value) -> Result<Value, String> {
    let glass = arg::boolean(value, "glass")?;
    let next = update_settings(app, state, |settings| settings.glass = glass)?;
    apply_glass(app, state);
    Ok(next)
}

pub fn set_font_size(app: &AppHandle, state: &AppState, value: &Value) -> Result<Value, String> {
    let size = validate_font_size(value)?;
    let next = update_settings(app, state, |settings| settings.font_size = size)?;
    if let Some(webview) = crate::main_webview(app) {
        let _ = webview.set_zoom(size as f64 / crate::settings::DEFAULT_FONT_SIZE as f64);
    }
    Ok(next)
}

pub fn set_chat_font_size(
    app: &AppHandle,
    state: &AppState,
    value: &Value,
) -> Result<Value, String> {
    let size = validate_follow_font_size(value, "chatFontSize")?;
    update_settings(app, state, |settings| settings.chat_font_size = size)
}

pub fn set_composer_font_size(
    app: &AppHandle,
    state: &AppState,
    value: &Value,
) -> Result<Value, String> {
    let size = validate_follow_font_size(value, "composerFontSize")?;
    update_settings(app, state, |settings| settings.composer_font_size = size)
}

pub fn set_proxy(app: &AppHandle, state: &AppState, value: &Value) -> Result<Value, String> {
    let proxy = match value {
        Value::Null => None,
        Value::String(text) => Some(normalize_proxy_url(text).ok_or_else(|| {
            "proxy 必须是 http / https / socks5 地址（不带账号密码和路径）".to_string()
        })?),
        _ => return Err("proxy 必须是字符串或 null".into()),
    };
    update_settings(app, state, |settings| settings.proxy = proxy)
}

pub fn set_reduce_motion(
    app: &AppHandle,
    state: &AppState,
    value: &Value,
) -> Result<Value, String> {
    let on = arg::boolean(value, "reduceMotion")?;
    update_settings(app, state, |settings| settings.reduce_motion = on)
}

pub fn set_enter_while_running(
    app: &AppHandle,
    state: &AppState,
    value: &Value,
) -> Result<Value, String> {
    let mode = validate_one_of(value, "enterWhileRunning", &["steer", "followUp"])?;
    update_settings(app, state, |settings| settings.enter_while_running = mode)
}

pub fn set_sound_on_done(
    app: &AppHandle,
    state: &AppState,
    value: &Value,
) -> Result<Value, String> {
    let on = arg::boolean(value, "soundOnDone")?;
    update_settings(app, state, |settings| settings.sound_on_done = on)
}

pub fn set_copy_on_select(
    app: &AppHandle,
    state: &AppState,
    value: &Value,
) -> Result<Value, String> {
    let on = arg::boolean(value, "copyOnSelect")?;
    update_settings(app, state, |settings| settings.copy_on_select = on)
}

pub fn set_tool_heads_only(
    app: &AppHandle,
    state: &AppState,
    value: &Value,
) -> Result<Value, String> {
    let on = arg::boolean(value, "toolHeadsOnly")?;
    update_settings(app, state, |settings| settings.tool_heads_only = on)
}

pub fn set_group_tool_calls(
    app: &AppHandle,
    state: &AppState,
    value: &Value,
) -> Result<Value, String> {
    let on = arg::boolean(value, "groupToolCalls")?;
    update_settings(app, state, |settings| settings.group_tool_calls = on)
}

/// 打开：先把内嵌插件装好/启用，成功后写设置并推 settings 事件；失败则保持关闭。
/// 关闭：先写设置并推事件（右上角入口立即消失），再停用 omp 的插件登记。
pub fn set_dynamic_workflow_enabled(
    app: &AppHandle,
    state: &AppState,
    value: &Value,
) -> Result<Value, String> {
    let on = arg::boolean(value, "dynamicWorkflowEnabled")?;
    if on {
        crate::features::dynamic_workflow::set_enabled(state, true)?;
        update_settings(app, state, |settings| {
            settings.dynamic_workflow_enabled = true
        })
    } else {
        // 先改插件登记，再落设置并广播：反过来时改登记失败，界面已经显示“关”，
        // Promise 再拒绝也拉不回开关（用户看到的状态是假的）。
        crate::features::dynamic_workflow::set_enabled(state, false)?;
        update_settings(app, state, |settings| {
            settings.dynamic_workflow_enabled = false
        })
    }
}

pub fn set_pet_enabled(app: &AppHandle, state: &AppState, value: &Value) -> Result<Value, String> {
    let on = arg::boolean(value, "petEnabled")?;
    update_settings(app, state, |settings| settings.pet_enabled = on)
}

pub fn set_pet_talk(app: &AppHandle, state: &AppState, value: &Value) -> Result<Value, String> {
    let on = arg::boolean(value, "petTalk")?;
    update_settings(app, state, |settings| settings.pet_talk = on)
}

pub fn set_yolo_confirmed(app: &AppHandle, state: &AppState) -> Result<Value, String> {
    update_settings(app, state, |settings| settings.yolo_confirmed = true)
}

pub fn set_prompt_enhance_settings(
    app: &AppHandle,
    state: &AppState,
    value: &Value,
) -> Result<Value, String> {
    let patch = value.as_object().ok_or("promptEnhance 必须是对象")?;
    // 参考版 parseSettingsPatch：给的字段逐个校验形状与上限（不是截断），错误原文抛给界面。
    if let Some(style) = patch.get("style") {
        let style = style
            .as_str()
            .ok_or_else(|| "promptEnhance.style 必须是字符串".to_string())?;
        if !PROMPT_ENHANCE_STYLES.contains(&style) {
            return Err(format!(
                "promptEnhance.style 必须是 {} 之一",
                PROMPT_ENHANCE_STYLES.join(" | ")
            ));
        }
    }
    if let Some(text) = patch.get("customInstruction") {
        let text = text
            .as_str()
            .ok_or_else(|| "promptEnhance.customInstruction 必须是字符串".to_string())?;
        if crate::commands::arg::utf16_len(text) > PROMPT_ENHANCE_CUSTOM_MAX_CHARS {
            return Err(format!(
                "promptEnhance.customInstruction 超过 {PROMPT_ENHANCE_CUSTOM_MAX_CHARS} 个字符"
            ));
        }
    }
    for field in ["includeHistory", "includeGit"] {
        if let Some(value) = patch.get(field) {
            if !value.is_boolean() {
                return Err(format!("promptEnhance.{field} 必须是布尔值"));
            }
        }
    }
    update_settings(app, state, |settings| {
        let target = &mut settings.prompt_enhance;
        if let Some(style) = patch.get("style").and_then(Value::as_str) {
            if PROMPT_ENHANCE_STYLES.contains(&style) {
                target.style = style.to_string();
            }
        }
        if let Some(text) = patch.get("customInstruction").and_then(Value::as_str) {
            target.custom_instruction = text.to_string();
        }
        if let Some(on) = patch.get("includeHistory").and_then(Value::as_bool) {
            target.include_history = on;
        }
        if let Some(on) = patch.get("includeGit").and_then(Value::as_bool) {
            target.include_git = on;
        }
    })
}

pub fn get_shell_state(state: &AppState) -> Result<Value, String> {
    serde_json::to_value(state.shell.lock().get()).map_err(|error| error.to_string())
}

/// folderOrder / pinnedFolders 共用：非空、不超过 4096 个 UTF-16 码元、不重复，最多 500 个。
fn parse_folder_keys(value: &Value, field: &str) -> Result<Vec<String>, String> {
    let list = value
        .as_array()
        .ok_or_else(|| format!("{field} 必须是数组"))?;
    let mut keys: Vec<String> = Vec::new();
    for (index, item) in list.iter().enumerate() {
        let key = arg::string(item, &format!("{field}[{index}]"))?;
        if key.is_empty() || arg::utf16_len(&key) > 4096 {
            return Err(format!("{field} 里有空项或过长项"));
        }
        if keys.contains(&key) {
            return Err(format!("{field} 有重复项"));
        }
        keys.push(key);
    }
    if keys.len() > 500 {
        return Err(format!("{field} 必须是不超过 500 项的数组"));
    }
    Ok(keys)
}

/// 渲染进程只发它负责的字段；每个字段单独校验，坏字段整个调用失败（和 Electron 版一致）。
pub fn set_shell_state(state: &AppState, value: &Value) -> Result<Value, String> {
    let record = value.as_object().ok_or("shellState 必须是对象")?;
    let mut shell = state.shell.lock().get();
    if let Some(width) = record.get("sidebarWidth") {
        let width = arg::integer(width, "sidebarWidth")?;
        if !(SIDEBAR_WIDTH_RANGE.0..=SIDEBAR_WIDTH_RANGE.1).contains(&width) {
            return Err("sidebarWidth 必须是 200–360 的整数".into());
        }
        shell.sidebar_width = width;
    }
    if let Some(value) = record.get("sidebarCollapsed") {
        shell.sidebar_collapsed = arg::boolean(value, "sidebarCollapsed")?;
    }
    if let Some(value) = record.get("terminalHeight") {
        let height = arg::integer(value, "terminalHeight")?;
        if !(TERMINAL_HEIGHT_RANGE.0..=TERMINAL_HEIGHT_RANGE.1).contains(&height) {
            return Err("terminalHeight 必须是 120–4000 的整数".into());
        }
        shell.terminal_height = height;
    }
    if let Some(value) = record.get("historyOrder") {
        shell.history_order = validate_one_of(value, "historyOrder", &["folder", "chats"])?;
    }
    if let Some(value) = record.get("sidebarView") {
        shell.sidebar_view = validate_one_of(value, "sidebarView", &SIDEBAR_VIEWS)?;
    }
    if let Some(value) = record.get("sidebarFlatten") {
        shell.sidebar_flatten = arg::boolean(value, "sidebarFlatten")?;
    }
    if let Some(value) = record.get("conversationWidth") {
        shell.conversation_width = match value {
            Value::Null => None,
            Value::Number(number) => {
                let width = number.as_f64().unwrap_or_default();
                if !(CONVERSATION_WIDTH_RANGE.0..=CONVERSATION_WIDTH_RANGE.1).contains(&width) {
                    return Err("conversationWidth 必须是 null 或 10–100 的数".into());
                }
                Some((width * 100.0).round() / 100.0)
            }
            _ => return Err("conversationWidth 必须是 null 或数字".into()),
        };
    }
    if let Some(value) = record.get("folderOrder") {
        shell.folder_order = parse_folder_keys(value, "folderOrder")?;
    }
    if let Some(value) = record.get("pinnedFolders") {
        shell.pinned_folders = parse_folder_keys(value, "pinnedFolders")?;
    }
    if let Some(value) = record.get("sidebarFilesOpen") {
        shell.sidebar_files_open = arg::boolean(value, "sidebarFilesOpen")?;
    }
    if let Some(value) = record.get("sidebarFilesShare") {
        shell.sidebar_files_share = match value {
            Value::Null => None,
            Value::Number(number) => {
                let share = number.as_i64().unwrap_or(-1);
                if !(SIDEBAR_FILES_SHARE_RANGE.0..=SIDEBAR_FILES_SHARE_RANGE.1).contains(&share) {
                    return Err("sidebarFilesShare 必须是 null 或 15–85 的整数".into());
                }
                Some(share)
            }
            _ => return Err("sidebarFilesShare 必须是 null 或数字".into()),
        };
    }
    if let Some(value) = record.get("openTabs") {
        let list = value.as_array().ok_or("openTabs 必须是数组")?;
        let mut tabs: Vec<String> = Vec::new();
        for item in list {
            let id = arg::string(item, "openTabs[]")?;
            if tabs.contains(&id) {
                return Err("openTabs 有重复项".into());
            }
            tabs.push(id);
        }
        if tabs.len() > 1000 {
            return Err("openTabs 必须是不超过 1000 项的数组".into());
        }
        shell.open_tabs = tabs;
    }
    if let Some(value) = record.get("activeTab") {
        shell.active_tab = match value {
            Value::Null => None,
            Value::String(id) if !id.is_empty() => Some(id.clone()),
            _ => return Err("activeTab 必须是 null 或任务 id".into()),
        };
    }
    if let Some(value) = record.get("taskColors") {
        let colors = value.as_object().ok_or("taskColors 必须是对象")?;
        if colors.len() > 1000 {
            return Err("taskColors 不能超过 1000 条".into());
        }
        let mut next = Map::new();
        for (id, color) in colors {
            let color = arg::integer(color, &format!("taskColors.{id}"))?;
            if !(1..=6).contains(&color) {
                return Err("taskColors 的值必须是 1–6".into());
            }
            next.insert(id.clone(), json!(color));
        }
        shell.task_colors = next;
    }
    let saved = shell.clone();
    state.shell.lock().set(saved);
    serde_json::to_value(shell).map_err(|error| error.to_string())
}

pub fn get_omp_status(state: &AppState) -> Value {
    state.omp.read().clone()
}

pub fn get_update_state(state: &AppState) -> Value {
    crate::features::update::get(state)
}

fn external_url(value: &Value) -> Result<String, String> {
    let url = arg::string(value, "url")?;
    if url.is_empty() {
        return Err("url 不能为空".into());
    }
    if arg::utf16_len(&url) > 8192 {
        return Err("url 超过 8192 个字符".into());
    }
    let parsed = url::Url::parse(&url).map_err(|_| "url 只能是 http 或 https".to_string())?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("url 只能是 http 或 https".into());
    }
    Ok(parsed.to_string())
}

pub fn open_external(app: &AppHandle, value: &Value) -> Result<Value, String> {
    let url = external_url(value)?;
    app.opener()
        .open_url(url, None::<&str>)
        .map_err(|error| error.to_string())?;
    Ok(Value::Null)
}

pub fn open_logs_folder(app: &AppHandle, state: &AppState) -> Result<Value, String> {
    std::fs::create_dir_all(&state.paths.logs_dir).map_err(|error| error.to_string())?;
    app.opener()
        .open_path(state.paths.logs_dir.to_string_lossy(), None::<&str>)
        .map_err(|error| error.to_string())?;
    Ok(Value::Null)
}

static WINDOW_REVEALED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 渲染进程第一帧画完：只有首次显示窗口（重载页面不再抢焦点）。
pub fn window_ready(app: &AppHandle) -> Result<Value, String> {
    if !WINDOW_REVEALED.swap(true, std::sync::atomic::Ordering::SeqCst) {
        if let Some(window) = crate::main_window(app) {
            crate::reveal_main_window(&window);
        }
    }
    Ok(Value::Null)
}

pub fn choose_backdrop_image(app: &AppHandle, state: &AppState) -> Result<Value, String> {
    use tauri_plugin_dialog::DialogExt;
    let Some(file) = app.dialog().file().blocking_pick_file() else {
        return Ok(Value::Null);
    };
    let path = file.into_path().map_err(|error| error.to_string())?;
    crate::backdrop::import(app, state, &path)
}

/// 新任务实际会用的默认模型：服务进程 `get_state` 读出的当前 model 和 thinkingLevel。
/// 读不到（omp 没就绪、服务起不来、没有可用模型）一律返回 null；界面按"没有默认模型"处理。
pub fn get_default_model(state: &AppState) -> Value {
    // 只有“当前活着的服务连接是用占位模型起的”才跳过；连接已经关掉时标志随连接一起消失，
    // 下次请求会重新起进程、重新读真实默认模型（登录后不必重启应用）。
    if state.service.has_placeholder_model() {
        return Value::Null;
    }
    match read_default_model(state) {
        Ok(model) => model,
        Err(error) => {
            log::warn!("reading the default model failed: {error}");
            Value::Null
        }
    }
}

fn read_default_model(state: &AppState) -> Result<Value, String> {
    let stamp = crate::features::omp_config::catalog_stamp(state);
    let generation = crate::startup_cache::catalog_generation();
    if let Some(cached) = crate::startup_cache::fresh_default_model(&stamp) {
        return Ok(cached.unwrap_or(Value::Null));
    }
    let data = state.service.request(state, "get_state", Value::Null)?;
    if state.service.has_placeholder_model() {
        // 这次请求可能刚把占位连接拉起来；它回答的 model 不是用户的默认模型。
        return Ok(Value::Null);
    }
    let value = (|| -> Value {
        let Some(model) = data.get("model").filter(|model| !model.is_null()) else {
            return Value::Null;
        };
        let (Some(provider), Some(model_id)) = (
            model.get("provider").and_then(Value::as_str),
            model.get("id").and_then(Value::as_str),
        ) else {
            return Value::Null;
        };
        // 自动模式下 thinkingLevel 是 omp 这轮挑的档位，configuredThinkingLevel 才是用户的选择（`auto`）；旧 omp 没有这个字段。
        let thinking = data
            .get("configuredThinkingLevel")
            .filter(|value| !value.is_null())
            .or_else(|| data.get("thinkingLevel"))
            .cloned()
            .unwrap_or(Value::Null);
        json!({
            "key": { "provider": provider, "modelId": model_id },
            "name": model.get("name").cloned().unwrap_or(Value::Null),
            "thinkingLevel": thinking,
        })
    })();
    crate::startup_cache::set_default_model(&value, &stamp, generation);
    Ok(value)
}

pub fn get_startup_snapshot() -> Value {
    crate::startup_cache::snapshot()
}

/// 无边框窗口没有系统三键；渲染进程的遮罩打开时发这个事件，界面里的三键跟着变暗。
pub fn set_title_bar_theme(
    app: &AppHandle,
    theme: &Value,
    _crossfade: &Value,
) -> Result<Value, String> {
    let name = theme.as_str().unwrap_or("system");
    let value = match name {
        "dark" => Some(tauri::Theme::Dark),
        "light" => Some(tauri::Theme::Light),
        _ => None,
    };
    if let Some(window) = crate::main_window(app) {
        let _ = window.set_theme(value);
    }
    Ok(Value::Null)
}

pub fn set_title_bar_dimmed(
    app: &AppHandle,
    dimmed: &Value,
    fade: &Value,
) -> Result<Value, String> {
    let dimmed = dimmed.as_bool().ok_or("dimmed must be a boolean")?;
    let fade = fade.as_str().ok_or("fade must be a string")?;
    if !matches!(fade, "scrim" | "palette" | "zoom") {
        return Err("unknown title bar fade".into());
    }
    events::emit(
        app,
        "titleBarDimmed",
        json!({ "dimmed": dimmed, "fade": fade }),
    );
    Ok(Value::Null)
}

/// 输入框右键菜单的编辑命令。参考版调 Electron 的 webContents.edit 方法；Tauri 没有对应 API，
/// 这里把菜单项换算成 Ctrl 组合键，经 SendInput 送进当前持有焦点的 WebView2。这样粘贴是原生
/// paste 事件，输入框的附件（图片 / 文件 / 大段粘贴）处理与按 Ctrl+V 完全一致。
pub fn edit_field(app: &AppHandle, command: &Value) -> Result<Value, String> {
    let command = arg::string(command, "command")?;
    let vk = match command.as_str() {
        "undo" => 0x5A,      // Z
        "cut" => 0x58,       // X
        "copy" => 0x43,      // C
        "paste" => 0x56,     // V
        "selectAll" => 0x41, // A
        _ => return Err("unknown edit command".into()),
    };
    #[cfg(windows)]
    {
        // SendInput 发给前台窗口；菜单回调里先把主窗口拉到前台，避免命令落到别的应用上。
        if let Some(window) = crate::main_window(app) {
            let _ = window.set_focus();
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
        send_edit_chord(vk)?;
    }
    #[cfg(not(windows))]
    {
        let js = match command.as_str() {
            "undo" => "document.execCommand('undo')",
            "cut" => "document.execCommand('cut')",
            "copy" => "document.execCommand('copy')",
            "selectAll" => "document.execCommand('selectAll')",
            "paste" => "navigator.clipboard.readText().then((text) => { if (text) document.execCommand('insertText', false, text); })",
            _ => unreachable!(),
        };
        if let Some(webview) = crate::main_webview(app) {
            webview.eval(js).map_err(|error| error.to_string())?;
        }
    }
    Ok(Value::Null)
}

#[cfg(windows)]
fn send_edit_chord(key: u16) -> Result<(), String> {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP,
        VIRTUAL_KEY, VK_CONTROL,
    };

    fn input(vk: u16, flags: u32) -> INPUT {
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(vk),
                    wScan: 0,
                    dwFlags: KEYBD_EVENT_FLAGS(flags),
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        }
    }
    let inputs = [
        input(VK_CONTROL.0, 0),
        input(key, 0),
        input(key, KEYEVENTF_KEYUP.0),
        input(VK_CONTROL.0, KEYEVENTF_KEYUP.0),
    ];
    let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
    if sent != inputs.len() as u32 {
        return Err("sending the edit shortcut failed".into());
    }
    Ok(())
}

pub fn set_show_pre_compaction_history(
    app: &AppHandle,
    state: &AppState,
    value: &Value,
) -> Result<Value, String> {
    let on = arg::boolean(value, "showPreCompactionHistory")?;
    update_settings(app, state, |settings| {
        settings.show_pre_compaction_history = on
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn shell_state_validates_sidebar_view_and_flatten() {
        let temp =
            std::env::temp_dir().join(format!("omp-studio-shell-state-{}", uuid::Uuid::new_v4()));
        let paths = crate::paths::Paths {
            user_data: temp.join("data"),
            home: temp.clone(),
            omp_agent_dir: temp.join(".omp"),
            chats_dir: temp.join("chats"),
            logs_dir: temp.join("logs"),
        };
        let state = AppState::new(paths, "test".into(), false);
        let saved = set_shell_state(
            &state,
            &json!({
                "sidebarView": "semantic",
                "sidebarFlatten": true,
                "historyOrder": "chats"
            }),
        )
        .unwrap();
        assert_eq!(saved["sidebarView"], "semantic");
        assert_eq!(saved["sidebarFlatten"], true);
        assert_eq!(saved["historyOrder"], "chats");

        assert!(set_shell_state(&state, &json!({ "sidebarView": "archived" })).is_err());
        assert!(set_shell_state(&state, &json!({ "sidebarView": 1 })).is_err());
        assert!(set_shell_state(&state, &json!({ "sidebarFlatten": "yes" })).is_err());
        assert!(set_shell_state(&state, &json!({ "historyOrder": "bad" })).is_err());
        // 失败不落地：已保存值保持不变
        let current = get_shell_state(&state).unwrap();
        assert_eq!(current["sidebarView"], "semantic");
        assert_eq!(current["sidebarFlatten"], true);
        assert_eq!(current["historyOrder"], "chats");
        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn shell_state_validates_pinned_folders() {
        let temp =
            std::env::temp_dir().join(format!("omp-studio-shell-pinned-{}", uuid::Uuid::new_v4()));
        let paths = crate::paths::Paths {
            user_data: temp.join("data"),
            home: temp.clone(),
            omp_agent_dir: temp.join(".omp"),
            chats_dir: temp.join("chats"),
            logs_dir: temp.join("logs"),
        };
        let state = AppState::new(paths, "test".into(), false);
        let saved = set_shell_state(
            &state,
            &json!({
                "folderOrder": ["c:/work/app"],
                "pinnedFolders": ["c:/work/lib", "d:/notes"]
            }),
        )
        .unwrap();
        assert_eq!(saved["folderOrder"], json!(["c:/work/app"]));
        assert_eq!(saved["pinnedFolders"], json!(["c:/work/lib", "d:/notes"]));

        assert!(set_shell_state(&state, &json!({ "pinnedFolders": "c:/work/lib" })).is_err());
        assert!(set_shell_state(&state, &json!({ "pinnedFolders": ["a", "a"] })).is_err());
        assert!(set_shell_state(&state, &json!({ "pinnedFolders": [""] })).is_err());
        assert!(set_shell_state(&state, &json!({ "pinnedFolders": [1] })).is_err());
        assert!(set_shell_state(&state, &json!({ "pinnedFolders": ["a".repeat(4097)] })).is_err());
        let many: Vec<String> = (0..=500).map(|index| format!("k{index}")).collect();
        assert!(set_shell_state(&state, &json!({ "pinnedFolders": many })).is_err());

        // 失败不落地：已保存值保持不变
        let current = get_shell_state(&state).unwrap();
        assert_eq!(current["folderOrder"], json!(["c:/work/app"]));
        assert_eq!(current["pinnedFolders"], json!(["c:/work/lib", "d:/notes"]));
        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn external_url_is_bounded_and_normalized() {
        assert_eq!(
            external_url(&json!("https://example.com")).unwrap(),
            "https://example.com/"
        );
        assert!(external_url(&json!("file:///C:/x")).is_err());
        assert!(external_url(&json!("")).is_err());
        assert!(external_url(&json!("https://x/".to_string() + &"a".repeat(8192 - 10))).is_ok());
        assert!(external_url(&json!("https://x/".to_string() + &"a".repeat(8193 - 10))).is_err());
    }
}
