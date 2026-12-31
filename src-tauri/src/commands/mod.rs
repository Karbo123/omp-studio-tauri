// IPC 调度：渲染进程按 `studio:<name>` 调用的全部函数在这里按名字分发。
// 参数一律是 unknown 值数组，各命令自己校验后再用（和 Electron 版 register.ts 的约定一致）。
use serde_json::{json, Value};
use tauri::{AppHandle, Manager, State};

use crate::events;
use crate::state::AppState;
use crate::tasks::pool::TaskPool;

fn refresh_after_credentials(app: &AppHandle, state: &AppState) {
    // 服务进程里 omp 缓存的认证状态 / 模型目录是旧的：关掉它并清目录缓存，重新读默认模型推给界面（可能为 null）。
    state.service.close_service();
    crate::features::omp_config::fetch_models::clear_cache();
    crate::startup_cache::forget_catalog();
    events::emit(app, "defaultModel", app::get_default_model(state));
}

pub(crate) fn pool(state: &AppState) -> Result<&std::sync::Arc<TaskPool>, String> {
    state
        .pool
        .get()
        .ok_or_else(|| "task pool is not ready".to_string())
}

pub mod app;
pub mod arg;

fn at(args: &[Value], index: usize) -> Value {
    args.get(index).cloned().unwrap_or(Value::Null)
}

fn queued_item_id(value: &Value) -> Result<String, String> {
    let id = arg::string(value, "itemId")?;
    if id.is_empty() || arg::utf16_len(&id) > 1000 {
        return Err("itemId 必须是 1-1000 个字符".into());
    }
    Ok(id)
}

fn queued_item_ids(value: &Value) -> Result<Vec<String>, String> {
    let list = value
        .as_array()
        .ok_or_else(|| "itemIds 必须是数组".to_string())?;
    if list.is_empty() || list.len() > 1000 {
        return Err("itemIds 必须是 1-1000 个条目".into());
    }
    let mut ids = Vec::with_capacity(list.len());
    for item in list {
        ids.push(queued_item_id(item)?);
    }
    Ok(ids)
}

/// 渲染进程能发给 omp 的 TSP 事件（和 src/main/ipc/validate.ts 的 TSP_RENDERER_EVENTS 一致；
/// `ack` / `error` / `gone` 由会话自己发）。
const TSP_RENDERER_EVENTS: [&str; 16] = [
    "resize",
    "theme",
    "motion",
    "visible",
    "toggle",
    "select",
    "activate",
    "action",
    "change",
    "edit",
    "undo",
    "send",
    "focus",
    "comment",
    "uncomment",
    "editing",
];

fn validate_tsp_event(event: &Value) -> Result<(), String> {
    let Some(record) = event.as_object() else {
        return Err("event 必须是对象".into());
    };
    let ev = record
        .get("ev")
        .and_then(Value::as_str)
        .ok_or_else(|| "event.ev 必须是字符串".to_string())?;
    if !TSP_RENDERER_EVENTS.contains(&ev) {
        return Err(format!(
            "event.ev 必须是 {} 之一",
            TSP_RENDERER_EVENTS.join(" | ")
        ));
    }
    if let Some(sf) = record.get("sf") {
        let sf = sf
            .as_str()
            .ok_or_else(|| "event.sf 必须是字符串".to_string())?;
        if sf.is_empty() {
            return Err("event.sf 不能为空".into());
        }
        if arg::utf16_len(sf) > 200 {
            return Err("event.sf 超过 200 个字符".into());
        }
    }
    Ok(())
}

/// createTask 的形状校验（Electron 的 task-handlers 用 parseProjectId / parseModelKey / parseThinkingLevel）：
/// projectId 非空且 ≤200；可选 model 是 { provider ≤200, modelId ≤500 }（都非空）；
/// thinkingLevel 是任务支持的 8 档之一（不含 inherit）；worktree 是布尔。
fn validate_create_task_input(input: &Value) -> Result<(), String> {
    let Some(record) = input.as_object() else {
        return Err("task 必须是对象".into());
    };
    arg::project_id(record.get("projectId").unwrap_or(&Value::Null))?;
    if let Some(model) = record.get("model").filter(|value| !value.is_null()) {
        let Some(model) = model.as_object() else {
            return Err("model 必须是对象".into());
        };
        let provider = model
            .get("provider")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| "model.provider 不能为空".to_string())?;
        if arg::utf16_len(provider) > 200 {
            return Err("model.provider 超过 200 个字符".into());
        }
        let model_id = model
            .get("modelId")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| "model.modelId 不能为空".to_string())?;
        if arg::utf16_len(model_id) > 500 {
            return Err("model.modelId 超过 500 个字符".into());
        }
    }
    if let Some(level) = record.get("thinkingLevel").filter(|value| !value.is_null()) {
        let level = level
            .as_str()
            .ok_or_else(|| "thinkingLevel 必须是字符串".to_string())?;
        if ![
            "auto", "off", "minimal", "low", "medium", "high", "xhigh", "max",
        ]
        .contains(&level)
        {
            return Err("thinkingLevel 不是支持的档位".into());
        }
    }
    if let Some(worktree) = record.get("worktree") {
        if !worktree.is_boolean() {
            return Err("worktree 必须是布尔值".into());
        }
    }
    Ok(())
}

#[derive(Clone)]
struct PromptModelInput {
    provider: String,
    model_id: String,
    name: String,
}

struct SendPromptInput {
    text: String,
    images: Vec<(String, String)>,
    file_ids: Vec<String>,
    when_busy: String,
    model: Option<PromptModelInput>,
    thinking_level: Option<String>,
}

const PROMPT_IMAGE_MIME_TYPES: [&str; 4] = ["image/png", "image/jpeg", "image/webp", "image/gif"];
const PROMPT_MAX_IMAGES: usize = 8;
const PROMPT_MAX_FILES: usize = 20;

/// 参考版 `parseImages` 的 `/^[A-Za-z0-9+/]+={0,2}$/`：至少一个非填充字符，末尾最多两个 `=`。
fn is_base64_data(text: &str) -> bool {
    let body = text.trim_end_matches('=');
    let padding = text.len() - body.len();
    !body.is_empty()
        && padding <= 2
        && body
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'+' || byte == b'/')
}

/// sendPrompt 的形状校验（Electron 的 `parsePromptInput`）：文字不限长但必须是字符串；
/// 图片最多 8 张、mime 在白名单、data 是 base64；文件最多 20 个、id 非空且 ≤64；whenBusy 必填。
fn validate_prompt_input(input: &Value) -> Result<SendPromptInput, String> {
    let Some(record) = input.as_object() else {
        return Err("input 必须是对象".into());
    };
    let text = record
        .get("text")
        .and_then(Value::as_str)
        .ok_or_else(|| "input.text 必须是字符串".to_string())?;
    let images = match record.get("images") {
        None => Vec::new(),
        Some(value) => {
            let Some(items) = value.as_array() else {
                return Err("images 必须是数组".into());
            };
            if items.len() > PROMPT_MAX_IMAGES {
                return Err(format!("图片最多 {PROMPT_MAX_IMAGES} 张"));
            }
            let mut images = Vec::with_capacity(items.len());
            for (index, item) in items.iter().enumerate() {
                let Some(image) = item.as_object() else {
                    return Err(format!("images[{index}] 必须是对象"));
                };
                let data = image
                    .get("data")
                    .and_then(Value::as_str)
                    .ok_or_else(|| format!("images[{index}].data 必须是字符串"))?;
                if !is_base64_data(data) {
                    return Err(format!("images[{index}].data 不是 base64"));
                }
                let mime = image
                    .get("mimeType")
                    .and_then(Value::as_str)
                    .ok_or_else(|| format!("images[{index}].mimeType 必须是字符串"))?;
                if !PROMPT_IMAGE_MIME_TYPES.contains(&mime) {
                    return Err(format!(
                        "images[{index}].mimeType 必须是 {} 之一",
                        PROMPT_IMAGE_MIME_TYPES.join(" | ")
                    ));
                }
                images.push((mime.to_string(), data.to_string()));
            }
            images
        }
    };
    let file_ids = match record.get("fileIds") {
        None => Vec::new(),
        Some(value) => {
            let Some(items) = value.as_array() else {
                return Err("fileIds 必须是数组".into());
            };
            if items.len() > PROMPT_MAX_FILES {
                return Err(format!("文件最多 {PROMPT_MAX_FILES} 个"));
            }
            let mut ids = Vec::with_capacity(items.len());
            for (index, item) in items.iter().enumerate() {
                let Some(id) = item.as_str() else {
                    return Err(format!("fileIds[{index}] 必须是字符串"));
                };
                if id.is_empty() {
                    return Err(format!("fileIds[{index}] 不能为空"));
                }
                if arg::utf16_len(id) > 64 {
                    return Err(format!("fileIds[{index}] 超过 64 个字符"));
                }
                ids.push(id.to_string());
            }
            ids
        }
    };
    if text.is_empty() && images.is_empty() {
        return Err("消息不能为空".into());
    }
    let when_busy = record
        .get("whenBusy")
        .and_then(Value::as_str)
        .ok_or_else(|| "input.whenBusy 必须是字符串".to_string())?;
    if when_busy != "steer" && when_busy != "followUp" {
        return Err("input.whenBusy 必须是 steer | followUp 之一".into());
    }
    let model = match record.get("model") {
        None | Some(Value::Null) => None,
        Some(value) => {
            let Some(model) = value.as_object() else {
                return Err("input.model 必须是对象".into());
            };
            let provider = model
                .get("provider")
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| "input.model.provider 不能为空".to_string())?;
            if arg::utf16_len(provider) > 200 {
                return Err("input.model.provider 超过 200 个字符".into());
            }
            let model_id = model
                .get("modelId")
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| "input.model.modelId 不能为空".to_string())?;
            if arg::utf16_len(model_id) > 500 {
                return Err("input.model.modelId 超过 500 个字符".into());
            }
            let name = model
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or(model_id);
            if arg::utf16_len(name) > 500 {
                return Err("input.model.name 超过 500 个字符".into());
            }
            Some(PromptModelInput {
                provider: provider.to_string(),
                model_id: model_id.to_string(),
                name: name.to_string(),
            })
        }
    };
    let thinking_level = match record.get("thinkingLevel") {
        None | Some(Value::Null) => None,
        Some(value) => {
            let level = value
                .as_str()
                .ok_or_else(|| "input.thinkingLevel 必须是字符串或 null".to_string())?;
            if ![
                "auto", "off", "minimal", "low", "medium", "high", "xhigh", "max",
            ]
            .contains(&level)
            {
                return Err("input.thinkingLevel 不是支持的档位".into());
            }
            Some(level.to_string())
        }
    };
    Ok(SendPromptInput {
        text: text.to_string(),
        images,
        file_ids,
        when_busy: when_busy.to_string(),
        model,
        thinking_level,
    })
}

pub fn dispatch(
    app: &AppHandle,
    state: &AppState,
    name: &str,
    args: &[Value],
) -> Result<Value, String> {
    for handler in [
        crate::features::export::dispatch,
        crate::features::usage::dispatch,
        crate::features::files::dispatch,
        crate::features::git::dispatch,
        crate::features::history::dispatch,
        crate::features::session_management::dispatch,
        crate::features::sidebar_organize::dispatch,
        crate::features::omp_config::dispatch,
        crate::features::terminal::dispatch,
        crate::features::workflows::dispatch,
        crate::pet::dispatch,
    ] {
        if let Some(result) = handler(app, state, name, args) {
            return result;
        }
    }
    match name {
        // ── 应用和设置 ──
        "getAppInfo" => Ok(app::app_info(state)),
        "getSettings" => app::get_settings(state),
        "setLocale" => app::set_locale(app, state, &at(args, 0)),
        "setTheme" => app::set_theme(app, state, &at(args, 0)),
        "setBackdrop" => app::set_backdrop(app, state, &at(args, 0)),
        "setBackdropStrength" => app::set_backdrop_strength(app, state, &at(args, 0)),
        "chooseBackdropImage" => app::choose_backdrop_image(app, state),
        "setGlass" => app::set_glass(app, state, &at(args, 0)),
        "setFontSize" => app::set_font_size(app, state, &at(args, 0)),
        "setChatFontSize" => app::set_chat_font_size(app, state, &at(args, 0)),
        "setComposerFontSize" => app::set_composer_font_size(app, state, &at(args, 0)),
        "setProxy" => app::set_proxy(app, state, &at(args, 0)),
        "setReduceMotion" => app::set_reduce_motion(app, state, &at(args, 0)),
        "setEnterWhileRunning" => app::set_enter_while_running(app, state, &at(args, 0)),
        "setSoundOnDone" => app::set_sound_on_done(app, state, &at(args, 0)),
        "setCopyOnSelect" => app::set_copy_on_select(app, state, &at(args, 0)),
        "setToolHeadsOnly" => app::set_tool_heads_only(app, state, &at(args, 0)),
        "setGroupToolCalls" => app::set_group_tool_calls(app, state, &at(args, 0)),
        "setDynamicWorkflowEnabled" => app::set_dynamic_workflow_enabled(app, state, &at(args, 0)),
        "setPetEnabled" => app::set_pet_enabled(app, state, &at(args, 0)),
        "setPetTalk" => app::set_pet_talk(app, state, &at(args, 0)),
        "setYoloConfirmed" => app::set_yolo_confirmed(app, state),
        "setPromptEnhanceSettings" => app::set_prompt_enhance_settings(app, state, &at(args, 0)),
        "setShowPreCompactionHistory" => {
            app::set_show_pre_compaction_history(app, state, &at(args, 0))
        }
        "openExternal" => app::open_external(app, &at(args, 0)),
        "openLogsFolder" => app::open_logs_folder(app, state),
        "exportDiagnostics" => crate::features::diagnostics::export(app, state),
        "getShellState" => app::get_shell_state(state),
        "setShellState" => app::set_shell_state(state, &at(args, 0)),
        "setTitleBarDimmed" => app::set_title_bar_dimmed(app, &at(args, 0), &at(args, 1)),
        "setTitleBarTheme" => app::set_title_bar_theme(app, &at(args, 0), &at(args, 1)),
        "editField" => app::edit_field(app, &at(args, 0)),
        "windowReady" => app::window_ready(app),

        // ── 启动数据 ──
        // getModelDefaults / getModelRoles / getApprovalMode / getModelPerf / getOmpKeybindings 由
        // features::omp_config::dispatch 先接走（这里不再留返回假数据的兜底）。
        "getStartupSnapshot" => Ok(app::get_startup_snapshot()),
        "getDefaultModel" => Ok(app::get_default_model(state)),
        "getUpdateState" => Ok(app::get_update_state(state)),
        "installOmp" => {
            crate::features::omp_manager::install_omp(app, state)?;
            Ok(Value::Null)
        }
        "cancelOmpInstall" => {
            crate::features::omp_manager::cancel(state);
            Ok(Value::Null)
        }
        "checkOmpUpdate" => crate::features::omp_manager::check_update(app, state),
        "upgradePathOmp" => crate::features::omp_manager::upgrade_path(app, state),
        "takeOverOmp" => {
            crate::features::omp_manager::take_over(app, state)?;
            Ok(Value::Null)
        }
        "addManagedOmpToPath" => {
            crate::features::omp_manager::add_to_path(state)?;
            crate::events::emit(app, "ompStatus", state.omp.read().clone());
            Ok(Value::Null)
        }
        "retryOmpSetup" => {
            crate::features::omp_manager::retry(app, state)?;
            Ok(Value::Null)
        }
        "answerTakeover" => {
            let accept = arg::boolean(&at(args, 0), "accept")?;
            crate::features::omp_manager::answer_takeover(app, accept)?;
            Ok(Value::Null)
        }
        "checkForUpdate" => {
            crate::features::update::check(app, state)?;
            Ok(Value::Null)
        }
        "installUpdate" => {
            crate::features::update::install(app, state)?;
            Ok(Value::Null)
        }
        "getOmpStatus" => Ok(app::get_omp_status(state)),

        // ── 草稿和输入历史 ──
        "getDrafts" => state.drafts.all(),
        "saveDraft" => {
            let key = arg::string(&at(args, 0), "key")?;
            let text = arg::string(&at(args, 1), "text")?;
            state.drafts.save(&key, &text)?;
            Ok(Value::Null)
        }
        "getInputHistory" => {
            let project_id = arg::project_id(&at(args, 0))?;
            pool(state)?.project_path(&project_id)?;
            Ok(serde_json::json!(state.input_history.get(&project_id)?))
        }
        "recordInputHistory" => {
            let project_id = arg::project_id(&at(args, 0))?;
            pool(state)?.project_path(&project_id)?;
            let text = arg::string(&at(args, 1), "text")?;
            state.input_history.record(&project_id, &text)?;
            Ok(Value::Null)
        }

        // ── 任务和会话 ──
        "listProjects" => Ok(serde_json::json!(pool(state)?.list_projects())),
        "addProject" => {
            use tauri_plugin_dialog::DialogExt;
            let Some(folder) = app.dialog().file().blocking_pick_folder() else {
                return Ok(Value::Null);
            };
            let path = folder.into_path().map_err(|error| error.to_string())?;
            Ok(serde_json::json!(
                pool(state)?.ensure_project(&path.to_string_lossy())?
            ))
        }
        "ensureChatsProject" => {
            std::fs::create_dir_all(&state.paths.chats_dir).map_err(|error| error.to_string())?;
            Ok(serde_json::json!(pool(state)?.ensure_project(
                &state.paths.chats_dir.to_string_lossy()
            )?))
        }
        "removeProject" => {
            let project_id = arg::project_id(&at(args, 0))?;
            pool(state)?.remove_project(&project_id)?;
            Ok(Value::Null)
        }
        "listTasks" => Ok(serde_json::json!(pool(state)?.list_tasks())),
        "createTask" => {
            let input = at(args, 0);
            validate_create_task_input(&input)?;
            pool(state)?.create_task(&input)
        }
        "openTask" => {
            let task_id = arg::task_id(&at(args, 0))?;
            pool(state)?.open_task(&task_id)?;
            Ok(Value::Null)
        }
        "sendPrompt" => {
            let task_id = arg::task_id(&at(args, 0))?;
            let input = validate_prompt_input(&at(args, 1))?;
            let paths = if input.file_ids.is_empty() {
                Vec::new()
            } else {
                state.composer_files.resolve(&input.file_ids)?
            };
            let body = crate::composer_files::fill_file_slots(&input.text, &paths);
            let model = input.model.as_ref().map(|model| {
                (
                    model.provider.as_str(),
                    model.model_id.as_str(),
                    model.name.as_str(),
                )
            });
            if input.images.is_empty() {
                pool(state)?.send_prompt_with_target(
                    &task_id,
                    &body,
                    &input.when_busy,
                    model,
                    input.thinking_level.as_deref(),
                )?;
            } else {
                pool(state)?.send_prompt_images_with_target(
                    &task_id,
                    &body,
                    &input.images,
                    &input.when_busy,
                    model,
                    input.thinking_level.as_deref(),
                )?;
            }
            Ok(Value::Null)
        }
        "deferPrompt" => {
            let task_id = arg::task_id(&at(args, 0))?;
            let input = validate_prompt_input(&at(args, 1))?;
            let paths = if input.file_ids.is_empty() {
                Vec::new()
            } else {
                state.composer_files.resolve(&input.file_ids)?
            };
            let body = crate::composer_files::fill_file_slots(&input.text, &paths);
            let model = input.model.as_ref().map(|model| {
                (
                    model.provider.as_str(),
                    model.model_id.as_str(),
                    model.name.as_str(),
                )
            });
            pool(state)?.defer_prompt(
                &task_id,
                &body,
                &input.images,
                model,
                input.thinking_level.as_deref(),
            )?;
            Ok(Value::Null)
        }
        "editDeferredPrompt" => {
            let task_id = arg::task_id(&at(args, 0))?;
            let item_id = queued_item_id(&at(args, 1))?;
            pool(state)?.edit_deferred_prompt(&task_id, &item_id)
        }
        "removeDeferredPrompt" => {
            let task_id = arg::task_id(&at(args, 0))?;
            let item_id = queued_item_id(&at(args, 1))?;
            pool(state)?.remove_deferred_prompt(&task_id, &item_id)?;
            Ok(Value::Null)
        }
        "reorderDeferredPrompts" => {
            let task_id = arg::task_id(&at(args, 0))?;
            let ids = queued_item_ids(&at(args, 1))?;
            pool(state)?.reorder_deferred_prompts(&task_id, &ids)?;
            Ok(Value::Null)
        }
        "sendDeferredPromptNow" => {
            let task_id = arg::task_id(&at(args, 0))?;
            let item_id = queued_item_id(&at(args, 1))?;
            pool(state)?.send_deferred_prompt_now(&task_id, &item_id)?;
            Ok(Value::Null)
        }
        "enhancePrompt" => {
            let target = at(args, 0);
            let text = at(args, 1);
            let fallback = at(args, 2);
            let options = at(args, 3);
            Ok(crate::features::prompt_enhance::enhance(
                app, state, &target, &text, &fallback, &options,
            )?)
        }
        "cancelEnhancePrompt" => {
            crate::features::prompt_enhance::cancel(state, &at(args, 0))?;
            Ok(Value::Null)
        }
        "askBtw" => {
            let task_id = arg::task_id(&at(args, 0))?;
            let question = arg::string(&at(args, 1), "question")?;
            let record_id = at(args, 2);
            let record_id = if record_id.is_null() {
                None
            } else {
                Some(arg::string(&record_id, "recordId")?)
            };
            let model = at(args, 3);
            let model = if model.is_null() {
                None
            } else {
                Some(crate::tasks::runner::BtwAskModel::from_value(&model)?)
            };
            Ok(json!(pool(state)?.ask_btw(
                &task_id,
                &question,
                record_id.as_deref(),
                model.as_ref()
            )?))
        }
        "cancelBtw" => {
            let task_id = arg::task_id(&at(args, 0))?;
            let record_id = at(args, 1);
            let record_id = if record_id.is_null() {
                None
            } else {
                Some(arg::string(&record_id, "recordId")?)
            };
            Ok(json!(
                pool(state)?.cancel_btw(&task_id, record_id.as_deref())?
            ))
        }
        "getBtw" => {
            let task_id = arg::task_id(&at(args, 0))?;
            pool(state)?.get_btw(&task_id)
        }
        "stopTask" => {
            let task_id = arg::task_id(&at(args, 0))?;
            pool(state)?.stop_task(&task_id)
        }
        "closeTask" => {
            let task_id = arg::task_id(&at(args, 0))?;
            pool(state)?.close_task(&task_id)?;
            Ok(Value::Null)
        }
        "restartTask" => {
            let task_id = arg::task_id(&at(args, 0))?;
            pool(state)?.restart_task(&task_id)?;
            Ok(Value::Null)
        }
        "renameTask" => {
            let task_id = arg::task_id(&at(args, 0))?;
            let title = arg::string(&at(args, 1), "title")?;
            if title.is_empty() {
                return Err("title 不能为空".into());
            }
            if arg::utf16_len(&title) > 200 {
                return Err("title 超过 200 个字符".into());
            }
            pool(state)?.rename_task(&task_id, &title)?;
            Ok(Value::Null)
        }
        "archiveTask" => {
            let task_id = arg::task_id(&at(args, 0))?;
            pool(state)?.archive_task(&task_id)?;
            state.exports.lock().remove(&task_id);
            Ok(Value::Null)
        }
        "discardTaskWorktree" => {
            let task_id = arg::task_id(&at(args, 0))?;
            pool(state)?.discard_worktree(&task_id)?;
            Ok(Value::Null)
        }
        "cleanupOrphanWorktrees" => {
            let project_id = arg::project_id(&at(args, 0))?;
            pool(state)?.cleanup_orphan_worktrees(&project_id)
        }
        "deleteTask" => {
            let task_id = arg::task_id(&at(args, 0))?;
            pool(state)?.delete_task(&task_id)?;
            state.exports.lock().remove(&task_id);
            Ok(Value::Null)
        }
        "releaseTspDocument" => {
            let task_id = arg::task_id(&at(args, 0))?;
            if let Some(feed) = crate::tasks::feed::tsp_feed() {
                feed.release(&task_id);
            }
            if task_id != crate::terminal_login::LOGIN_TASK_ID {
                pool(state)?.release_tsp_document(&task_id);
            }
            Ok(Value::Null)
        }
        "placeBrowser" => {
            let task_id = arg::task_id(&at(args, 0))?;
            let bounds = at(args, 1);
            if !bounds.is_null() && bounds.as_str() != Some("covered") && !bounds.is_object() {
                return Err("bounds must be an object, covered or null".into());
            }
            crate::features::browser::place(app, state, &task_id, &bounds)
        }
        "navigateBrowser" => {
            let task_id = arg::task_id(&at(args, 0))?;
            let text = arg::string(&at(args, 1), "text")?;
            crate::features::browser::navigate(state, &task_id, &text)?;
            Ok(Value::Null)
        }
        "browserAction" => {
            let task_id = arg::task_id(&at(args, 0))?;
            let action = arg::string(&at(args, 1), "action")?;
            crate::features::browser::action(state, &task_id, &action)?;
            Ok(Value::Null)
        }
        "getTspSnapshot" => {
            let task_id = arg::task_id(&at(args, 0))?;
            if task_id == crate::terminal_login::LOGIN_TASK_ID {
                if let Some(feed) = crate::tasks::feed::tsp_feed() {
                    feed.mirror(&task_id);
                }
                match state.terminal_login.lock().clone() {
                    Some(login) => Ok(login.snapshot()),
                    None => Ok(
                        json!({ "taskId": task_id, "seq": 0, "document": { "surfaces": [], "blobIds": [], "revealSeq": 0 } }),
                    ),
                }
            } else {
                pool(state)?.get_tsp_snapshot(&task_id)
            }
        }
        "getTspSeq" => {
            let task_id = arg::task_id(&at(args, 0))?;
            if task_id == crate::terminal_login::LOGIN_TASK_ID {
                let seq = state
                    .terminal_login
                    .lock()
                    .as_ref()
                    .map(|login| login.seq())
                    .unwrap_or(0);
                let delivered = crate::tasks::feed::tsp_feed()
                    .map(|feed| feed.delivered(&task_id, seq))
                    .unwrap_or(seq);
                Ok(json!(delivered))
            } else {
                pool(state)?.get_tsp_seq(&task_id)
            }
        }
        "getTspBlob" => {
            let task_id = arg::task_id(&at(args, 0))?;
            let blob_id = arg::string(&at(args, 1), "blobId")?;
            if blob_id.len() != 64 || !blob_id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                return Err("blobId 必须是 64 位十六进制".into());
            }
            let blob_id = blob_id.to_ascii_lowercase();
            if task_id == crate::terminal_login::LOGIN_TASK_ID {
                Ok(state
                    .terminal_login
                    .lock()
                    .as_ref()
                    .and_then(|login| login.blob(&blob_id))
                    .unwrap_or(Value::Null))
            } else {
                pool(state)?.get_tsp_blob(&task_id, &blob_id)
            }
        }
        "sendTspEvent" => {
            let task_id = arg::task_id(&at(args, 0))?;
            let event = at(args, 1);
            validate_tsp_event(&event)?;
            if task_id == crate::terminal_login::LOGIN_TASK_ID {
                if let Some(login) = state.terminal_login.lock().clone() {
                    login.send_event(event)?;
                }
            } else {
                pool(state)?.send_tsp_event(&task_id, event)?;
            }
            Ok(Value::Null)
        }
        "sendTspKeys" => {
            let task_id = arg::task_id(&at(args, 0))?;
            let data = arg::string(&at(args, 1), "data")?;
            if data.is_empty() {
                return Err("data 不能为空".into());
            }
            if arg::utf16_len(&data) > 1_000_000 {
                return Err("data 超过 1000000 个字符".into());
            }
            if task_id == crate::terminal_login::LOGIN_TASK_ID {
                if let Some(login) = state.terminal_login.lock().clone() {
                    login.send_keys(data)?;
                }
            } else {
                pool(state)?.send_tsp_keys(&task_id, &data)?;
            }
            Ok(Value::Null)
        }
        "resizeTsp" => {
            let task_id = arg::task_id(&at(args, 0))?;
            let cols = arg::integer(&at(args, 1), "cols")?;
            if !(2..=1000).contains(&cols) {
                return Err("cols 必须是 2–1000 的整数".into());
            }
            pool(state)?.resize_tsp(&task_id, cols as u16)?;
            Ok(Value::Null)
        }
        "setTaskModel" => {
            let task_id = arg::task_id(&at(args, 0))?;
            pool(state)?.set_task_model(&task_id, &at(args, 1))?;
            Ok(Value::Null)
        }
        "setTaskThinkingLevel" => {
            let task_id = arg::task_id(&at(args, 0))?;
            let level = arg::string(&at(args, 1), "level")?;
            pool(state)?.set_task_thinking_level(&task_id, &level)?;
            Ok(Value::Null)
        }
        "setTaskFastMode" => {
            let task_id = arg::task_id(&at(args, 0))?;
            let enabled = arg::boolean(&at(args, 1), "enabled")?;
            pool(state)?.set_task_fast_mode(&task_id, enabled)?;
            Ok(Value::Null)
        }
        "setTaskSlowMode" => {
            let task_id = arg::task_id(&at(args, 0))?;
            let enabled = arg::boolean(&at(args, 1), "enabled")?;
            pool(state)?.set_task_slow_mode(&task_id, enabled)?;
            Ok(Value::Null)
        }
        "setTaskAutoCompactThreshold" => {
            let task_id = arg::task_id(&at(args, 0))?;
            let threshold = crate::tasks::auto_compact::parse_threshold(&at(args, 1))?;
            pool(state)?.set_task_auto_compact_threshold(&task_id, threshold)?;
            Ok(Value::Null)
        }
        "compactTask" => {
            let task_id = arg::task_id(&at(args, 0))?;
            pool(state)?.compact_task(&task_id)?;
            Ok(Value::Null)
        }
        "submitQueuedMessages" => {
            let task_id = arg::task_id(&at(args, 0))?;
            pool(state)?.submit_queued_messages(&task_id)?;
            Ok(Value::Null)
        }
        "submitQueuedMessageNow" => {
            let task_id = arg::task_id(&at(args, 0))?;
            let item_id = queued_item_id(&at(args, 1))?;
            pool(state)?.submit_queued_message_now(&task_id, &item_id)?;
            Ok(Value::Null)
        }
        "editQueuedMessage" => {
            let task_id = arg::task_id(&at(args, 0))?;
            let item_id = queued_item_id(&at(args, 1))?;
            pool(state)?.edit_queued_message(&task_id, &item_id)
        }
        "removeQueuedMessage" => {
            let task_id = arg::task_id(&at(args, 0))?;
            let item_id = queued_item_id(&at(args, 1))?;
            pool(state)?.remove_queued_message(&task_id, &item_id)?;
            Ok(Value::Null)
        }
        "reorderQueuedMessages" => {
            let task_id = arg::task_id(&at(args, 0))?;
            let ids = queued_item_ids(&at(args, 1))?;
            pool(state)?.reorder_queued_messages(&task_id, &ids)?;
            Ok(Value::Null)
        }
        "runTaskCommand" => {
            let task_id = arg::task_id(&at(args, 0))?;
            pool(state)?.run_task_command(&task_id, &at(args, 1))
        }
        "focusTspSubagent" => {
            let task_id = arg::task_id(&at(args, 0))?;
            let name = arg::agent_name(&at(args, 1))?;
            pool(state)?.focus_subagent(&task_id, &name)?;
            Ok(Value::Null)
        }
        "steerTspSubagent" => {
            let task_id = arg::task_id(&at(args, 0))?;
            let name = arg::agent_name(&at(args, 1))?;
            let text = arg::string(&at(args, 2), "text")?;
            if text.is_empty() {
                return Err("text 不能为空".into());
            }
            if arg::utf16_len(&text) > 20_000 {
                return Err("text 超过 20000 个字符".into());
            }
            if text.trim().is_empty() {
                return Err("text 不能为空".into());
            }
            pool(state)?.steer_subagent(&task_id, &name, &text)?;
            Ok(Value::Null)
        }
        "killTspSubagent" => {
            let task_id = arg::task_id(&at(args, 0))?;
            let name = arg::agent_name(&at(args, 1))?;
            pool(state)?.kill_subagent(&task_id, &name)?;
            Ok(Value::Null)
        }
        "reviveTspSubagent" => {
            let task_id = arg::task_id(&at(args, 0))?;
            let name = arg::agent_name(&at(args, 1))?;
            pool(state)?.revive_subagent(&task_id, &name)?;
            Ok(Value::Null)
        }
        "listTaskModels" => {
            let task_id = arg::task_id(&at(args, 0))?;
            pool(state)?.list_task_models(&task_id)
        }
        "taskGoal" => {
            let task_id = arg::task_id(&at(args, 0))?;
            pool(state)?.task_goal(&task_id, &at(args, 1), &at(args, 2))
        }
        "readTspContext" => {
            let task_id = arg::task_id(&at(args, 0))?;
            pool(state)?.read_tsp_context(&task_id)
        }
        "readTspContextDetail" => {
            let task_id = arg::task_id(&at(args, 0))?;
            pool(state)?.read_tsp_context_detail(&task_id)
        }
        "runBuiltin" => run_builtin(state, &at(args, 0), &at(args, 1)),
        "startMcpReauth" => {
            let name = arg::string(&at(args, 0), "name")?;
            let project = match at(args, 1) {
                Value::Null => None,
                value => Some(arg::string(&value, "projectId")?),
            };
            crate::mcp_reauth::start(app, state, name, project.as_deref())
        }
        "cancelMcpReauth" => {
            crate::mcp_reauth::cancel(state);
            Ok(Value::Null)
        }
        "startTerminalLogin" => {
            let provider = arg::string(&at(args, 0), "providerId")?;
            let outcome =
                crate::terminal_login::start_terminal_login(app, state, provider.clone())?;
            if outcome.ok {
                refresh_after_credentials(app, state);
                Ok(json!({ "ok": true, "providerId": provider }))
            } else {
                Ok(json!({ "ok": false, "message": outcome.message }))
            }
        }
        "cancelTerminalLogin" => {
            crate::terminal_login::cancel_terminal_login(state);
            Ok(Value::Null)
        }
        "startLogin" => {
            let provider = arg::string(&at(args, 0), "providerId")?;
            let outcome = crate::login::start_login(app, state, provider.clone())?;
            if outcome.ok {
                refresh_after_credentials(app, state);
                Ok(json!({ "ok": true, "providerId": provider }))
            } else {
                Ok(json!({ "ok": false, "message": outcome.message }))
            }
        }
        "answerLoginInput" => {
            let input_id = arg::string(&at(args, 0), "inputId")?;
            let value = match at(args, 1) {
                Value::Null => None,
                Value::String(value) if value.encode_utf16().count() <= 8192 => Some(value),
                _ => return Err("value must be a string or null".into()),
            };
            crate::login::answer(state, input_id, value)?;
            Ok(Value::Null)
        }
        "cancelLogin" => {
            crate::login::cancel(state);
            Ok(Value::Null)
        }
        "listLoginProviders" => {
            let data = state
                .service
                .request(state, "get_login_providers", Value::Null)?;
            Ok(data.get("providers").cloned().unwrap_or_else(|| json!([])))
        }
        "listAccounts" => {
            let provider_id = arg::string(&at(args, 0), "providerId")?;
            let data = state.service.request(
                state,
                "get_logout_accounts",
                json!({ "providerId": provider_id }),
            )?;
            let accounts = data.get("accounts").cloned().unwrap_or_else(|| json!([]));
            // 订阅只认 OAuth 账户；只有 API key 的 provider 不能显示 "(sub)"。
            crate::startup_cache::set_subscription(
                &provider_id,
                accounts
                    .as_array()
                    .is_some_and(|list| accounts_include_subscription(list)),
            );
            Ok(accounts)
        }
        "logout" => {
            let provider_id = arg::string(&at(args, 0), "providerId")?;
            let credential_id = at(args, 1)
                .as_i64()
                .ok_or_else(|| "credentialId must be an integer".to_string())?;
            if credential_id < 0 {
                return Err("credentialId must be a non-negative integer".into());
            }
            let data = state.service.request(
                state,
                "logout",
                json!({ "providerId": provider_id, "credentialId": credential_id }),
            )?;
            refresh_after_credentials(app, state);
            Ok(data.get("signOutError").cloned().unwrap_or(Value::Null))
        }
        "apiKeyEnvSources" => api_key_env_sources(state),
        "saveApiKey" => {
            let result = save_api_key(state, &at(args, 0), &at(args, 1))?;
            refresh_after_credentials(app, state);
            Ok(result)
        }
        "tavilyBackupKeyCount" => Ok(json!(
            crate::features::tavily::read_backup_keys(state)?.len()
        )),
        "setTavilyBackupKeys" => {
            let keys = arg::string(&at(args, 0), "keys")?;
            if arg::utf16_len(&keys) > 4096 {
                return Err("keys 超过 4096 个字符".into());
            }
            Ok(json!(crate::features::tavily::set_backup_keys(
                state, &keys
            )?))
        }
        "tavilyKeyUsage" => Ok(json!(crate::features::tavily::key_usage(state)?)),
        "listSlashCommands" => {
            let cwd = match at(args, 0) {
                Value::Null => None,
                value => {
                    let task_id = arg::task_id(&value)?;
                    Some(std::path::PathBuf::from(pool(state)?.task_cwd(&task_id)?))
                }
            };
            state.service.list_slash_commands(state, cwd.as_deref())
        }

        // 每个契约命令都由上面的功能分发器或本 match 处理；没有返回假数据的兜底。
        other => Err(format!("unknown command: {other}")),
    }
}

#[tauri::command]
pub async fn studio_invoke(
    app: AppHandle,
    name: String,
    args: Vec<Value>,
) -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        dispatch(&app, &state, &name, &args)
    })
    .await
    .map_err(|error| format!("ipc task failed: {error}"))?
}

/// preload 的拖入 / 粘贴通道：路径只在桥里取，渲染进程只拿到 id。返回没登记的路径（目录等）。
#[tauri::command]
pub async fn studio_composer_files(
    app: AppHandle,
    state: State<'_, AppState>,
    paths: Vec<String>,
    paste: bool,
) -> Result<Vec<String>, String> {
    let _ = paste;
    let (files, rest) = state.composer_files.register(&paths);
    if !files.is_empty() {
        events::emit(&app, "composerFilesAdded", Value::Array(files));
    }
    Ok(rest)
}

/// 拖进窗口的路径：目录作为项目加入并通知界面，其余忽略。
#[tauri::command]
pub async fn studio_drop_paths(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    paths: Vec<String>,
) -> Result<bool, String> {
    let Some(first) = paths.first() else {
        return Ok(false);
    };
    if !std::path::Path::new(first).is_dir() {
        return Ok(false);
    }
    let project = pool(&state)?.ensure_project(first)?;
    crate::events::emit(
        &app,
        "projectDropped",
        serde_json::to_value(project).map_err(|error| error.to_string())?,
    );
    Ok(true)
}

// 设置页能填 API key 的内置 provider（变量表、来源判定、.env 写入/凭据库导入都在 features/omp_config/env_file.rs）。
// 顺序和 omp 的 provider 列表一致；provider_key_env 给出实际取的变量名。
static KEY_ENV_PROVIDERS: &[&str] = &[
    "anthropic",
    "openai",
    "google",
    "groq",
    "cerebras",
    "fireworks",
    "together",
    "huggingface",
    "synthetic",
    "nvidia",
    "nanogpt",
    "novita",
    "venice",
    "litellm",
    "xiaomi",
    "moonshot",
    "stepfun",
    "xai",
    "openrouter",
    "mistral",
    "zai",
    "zhipu-coding-plan",
    "minimax",
    "minimax-code",
    "minimax-code-cn",
    "opencode-go",
    "opencode-zen",
    "qianfan",
    "qwen-portal",
    "zenmux",
    "vercel-ai-gateway",
    "deepinfra",
    "deepseek",
    "siliconflow",
    "siliconflow-cn",
    "kilo",
    "ollama-cloud",
    "cline-pass",
    "baseten",
    "sambanova",
    "alibaba-coding-plan",
    "alibaba-token-plan",
    "tavily",
    "exa",
    "kagi",
    "parallel",
];

fn api_key_env_sources(state: &AppState) -> Result<Value, String> {
    use crate::features::omp_config::env_file::{provider_key_env, read_env_text};
    let text = read_env_text(&crate::features::omp_config::agent_dir(state))?;
    let mut result = serde_json::Map::new();
    for provider in KEY_ENV_PROVIDERS {
        if let Some((name, source)) = provider_key_env(provider, text.as_deref()) {
            result.insert(
                (*provider).to_string(),
                json!({ "name": name, "source": source }),
            );
        }
    }
    Ok(Value::Object(result))
}

fn save_api_key(state: &AppState, provider_id: &Value, key: &Value) -> Result<Value, String> {
    let provider = arg::string(provider_id, "providerId")?;
    if provider.is_empty() {
        return Err("providerId 不能为空".into());
    }
    if arg::utf16_len(&provider) > 200 {
        return Err("providerId 超过 200 个字符".into());
    }
    let key = arg::string(key, "key")?;
    if key.is_empty() {
        return Err("key 不能为空".into());
    }
    if arg::utf16_len(&key) > 4096 {
        return Err("key 超过 4096 个字符".into());
    }
    crate::features::omp_config::env_file::save_api_key(state, &provider, &key)?;
    Ok(Value::Null)
}

fn run_builtin(state: &AppState, command: &Value, scope: &Value) -> Result<Value, String> {
    use crate::features::builtin::{builtin_text, command_name};
    use std::time::Duration;
    let text = builtin_text(command)?;
    let cwd = match scope.get("projectId").and_then(Value::as_str) {
        Some(project_id) => pool(state)?
            .list_projects()
            .into_iter()
            .find(|project| project.id == project_id)
            .map(|project| std::path::PathBuf::from(project.path))
            .ok_or_else(|| "unknown project".to_string())?,
        None => state.paths.user_data.join("service"),
    };
    let (available, _) = state.service.request_in_dir(
        state,
        &cwd,
        "get_available_commands",
        Value::Null,
        Duration::from_secs(90),
    )?;
    let name = command_name(&text)?;
    let commands = available
        .get("commands")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let known = commands.iter().any(|entry| {
        entry.get("source").and_then(Value::as_str) == Some("builtin")
            && (entry.get("name").and_then(Value::as_str) == Some(name.as_str())
                || entry
                    .get("aliases")
                    .and_then(Value::as_array)
                    .is_some_and(|aliases| {
                        aliases
                            .iter()
                            .any(|alias| alias.as_str() == Some(name.as_str()))
                    }))
    });
    if !known {
        return Err(format!("/{name} is not an omp builtin command"));
    }
    let (ack, frames) = state.service.request_in_dir(
        state,
        &cwd,
        "prompt",
        json!({ "message": text }),
        Duration::from_secs(180),
    )?;
    if ack.get("agentInvoked").and_then(Value::as_bool) != Some(false) {
        return Err(format!(
            "omp treated {text} as a message to the model, not a builtin command"
        ));
    }
    let mut output = Vec::new();
    let mut failures = Vec::new();
    for frame in frames {
        match frame
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default()
        {
            "command_output" => output.push(
                frame
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
            ),
            "notice" => output.push(
                frame
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
            ),
            "extension_error" | "rpc_frame_error" => failures.push(
                frame
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("omp command failed")
                    .to_string(),
            ),
            _ => {}
        }
    }
    if !failures.is_empty() {
        return Err(failures.join("\n"));
    }
    Ok(json!({ "text": output.join("\n") }))
}

fn accounts_include_subscription(accounts: &[Value]) -> bool {
    accounts
        .iter()
        .any(|account| account.get("type").and_then(Value::as_str) == Some("oauth"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn subscription_requires_an_oauth_account() {
        assert!(!accounts_include_subscription(&[]));
        assert!(!accounts_include_subscription(&[
            json!({ "type": "api_key" })
        ]));
        assert!(accounts_include_subscription(&[
            json!({ "type": "api_key" }),
            json!({ "type": "oauth" })
        ]));
    }

    #[test]
    fn accepts_only_renderer_tsp_events() {
        assert!(validate_tsp_event(&json!({ "ev": "action", "sf": "s:1", "id": "x" })).is_ok());
        assert!(validate_tsp_event(&json!({ "ev": "resize" })).is_ok());
        assert!(validate_tsp_event(&json!({ "ev": "ack" })).is_err());
        assert!(validate_tsp_event(&json!({ "ev": "gone" })).is_err());
        assert!(validate_tsp_event(&json!({ "ev": "error" })).is_err());
        assert!(validate_tsp_event(&json!({ "sf": "s:1" })).is_err());
        assert!(validate_tsp_event(&json!({ "ev": "send", "sf": "" })).is_err());
        assert!(validate_tsp_event(&json!({ "ev": "send", "sf": "x".repeat(201) })).is_err());
        assert!(validate_tsp_event(&json!("action")).is_err());
    }

    #[test]
    fn validates_create_task_shape() {
        assert!(validate_create_task_input(&json!({ "projectId": "p" })).is_ok());
        assert!(validate_create_task_input(&json!({
            "projectId": "p",
            "model": { "provider": "local", "modelId": "m" },
            "thinkingLevel": "auto",
            "worktree": false
        }))
        .is_ok());
        assert!(validate_create_task_input(&json!({})).is_err());
        assert!(validate_create_task_input(&json!({ "projectId": "" })).is_err());
        assert!(validate_create_task_input(
            &json!({ "projectId": "p", "model": { "provider": "local" } })
        )
        .is_err());
        assert!(validate_create_task_input(
            &json!({ "projectId": "p", "thinkingLevel": "inherit" })
        )
        .is_err());
        assert!(
            validate_create_task_input(&json!({ "projectId": "p", "worktree": "yes" })).is_err()
        );
    }

    #[test]
    fn validates_prompt_input_shape() {
        assert!(validate_prompt_input(&json!({ "text": "hi", "whenBusy": "steer" })).is_ok());
        let image = json!({ "mimeType": "image/png", "data": "aGk=" });
        assert!(validate_prompt_input(
            &json!({ "text": "", "images": [image], "whenBusy": "followUp" })
        )
        .is_ok());
        assert!(validate_prompt_input(&json!({ "text": "hi" })).is_err());
        assert!(validate_prompt_input(&json!({ "text": "hi", "whenBusy": "later" })).is_err());
        assert!(validate_prompt_input(&json!({ "text": "", "whenBusy": "steer" })).is_err());
        assert!(validate_prompt_input(
            &json!({ "text": "hi", "images": "x", "whenBusy": "steer" })
        )
        .is_err());
        assert!(validate_prompt_input(
            &json!({ "text": "hi", "images": [{ "mimeType": "image/png", "data": "a b" }], "whenBusy": "steer" })
        )
        .is_err());
        assert!(validate_prompt_input(
            &json!({ "text": "hi", "images": [{ "mimeType": "image/png" }], "whenBusy": "steer" })
        )
        .is_err());
        assert!(validate_prompt_input(
            &json!({ "text": "hi", "fileIds": ["x".repeat(65)], "whenBusy": "steer" })
        )
        .is_err());
        let too_many_files: Vec<String> = (0..21).map(|index| format!("f{index}")).collect();
        assert!(validate_prompt_input(
            &json!({ "text": "hi", "fileIds": too_many_files, "whenBusy": "steer" })
        )
        .is_err());
        assert!(validate_prompt_input(
            &json!({ "text": "hi", "images": vec![json!({ "mimeType": "image/png", "data": "aGk=" }); 9], "whenBusy": "steer" })
        )
        .is_err());
        let valid = validate_prompt_input(
            &json!({ "text": "hi", "fileIds": ["f"], "whenBusy": "followUp" }),
        )
        .unwrap();
        assert_eq!(valid.file_ids, ["f"]);
        assert_eq!(valid.when_busy, "followUp");
        assert!(valid.images.is_empty());
        let targeted = validate_prompt_input(&json!({
            "text": "later",
            "whenBusy": "steer",
            "model": { "provider": "local", "modelId": "flash", "name": "Flash" },
            "thinkingLevel": "high"
        }))
        .unwrap();
        let model = targeted.model.expect("model snapshot");
        assert_eq!(model.provider, "local");
        assert_eq!(model.model_id, "flash");
        assert_eq!(model.name, "Flash");
        assert_eq!(targeted.thinking_level.as_deref(), Some("high"));
        assert!(validate_prompt_input(&json!({
            "text": "x",
            "whenBusy": "steer",
            "model": { "provider": "", "modelId": "m" }
        }))
        .is_err());
        assert!(validate_prompt_input(&json!({
            "text": "x",
            "whenBusy": "steer",
            "thinkingLevel": "inherit"
        }))
        .is_err());
        assert!(is_base64_data("aGk="));
        assert!(!is_base64_data("a b"));
        assert!(!is_base64_data("==="));
    }
}
