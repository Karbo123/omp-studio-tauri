// IPC 调度：渲染进程按 `studio:<name>` 调用的全部函数在这里按名字分发。
// 参数一律是 unknown 值数组，各命令自己校验后再用（和 Electron 版 register.ts 的约定一致）。
use serde_json::Value;
use tauri::{AppHandle, Manager, State};

use crate::events;
use crate::state::AppState;
use crate::tasks::pool::TaskPool;

fn pool(state: &AppState) -> Result<&std::sync::Arc<TaskPool>, String> {
    state.pool.get().ok_or_else(|| "task pool is not ready".to_string())
}

pub mod app;
pub mod arg;

fn at(args: &[Value], index: usize) -> Value {
    args.get(index).cloned().unwrap_or(Value::Null)
}

pub fn dispatch(app: &AppHandle, state: &AppState, name: &str, args: &[Value]) -> Result<Value, String> {
    for handler in [
        crate::features::export::dispatch,
        crate::features::files::dispatch,
        crate::features::git::dispatch,
        crate::features::history::dispatch,
        crate::features::omp_config::dispatch,
        crate::features::shell::dispatch,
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
        "setProxy" => app::set_proxy(app, state, &at(args, 0)),
        "setReduceMotion" => app::set_reduce_motion(app, state, &at(args, 0)),
        "setEnterWhileRunning" => app::set_enter_while_running(app, state, &at(args, 0)),
        "setSoundOnDone" => app::set_sound_on_done(app, state, &at(args, 0)),
        "setCopyOnSelect" => app::set_copy_on_select(app, state, &at(args, 0)),
        "setToolHeadsOnly" => app::set_tool_heads_only(app, state, &at(args, 0)),
        "setGroupToolCalls" => app::set_group_tool_calls(app, state, &at(args, 0)),
        "setPetEnabled" => app::set_pet_enabled(app, state, &at(args, 0)),
        "setPetTalk" => app::set_pet_talk(app, state, &at(args, 0)),
        "setYoloConfirmed" => app::set_yolo_confirmed(app, state),
        "setPromptEnhanceSettings" => app::set_prompt_enhance_settings(app, state, &at(args, 0)),
        "setShowPreCompactionHistory" => app::set_show_pre_compaction_history(app, state, &at(args, 0)),
        "openExternal" => app::open_external(app, &at(args, 0)),
        "openLogsFolder" => app::open_logs_folder(app, state),
        "exportDiagnostics" => Err("exportDiagnostics is not implemented yet".into()),
        "getShellState" => app::get_shell_state(state),
        "setShellState" => app::set_shell_state(state, &at(args, 0)),
        "setTitleBarDimmed" => app::set_title_bar_dimmed(app, &at(args, 0), &at(args, 1)),
        "setTitleBarTheme" => Ok(Value::Null),
        "editField" => app::edit_field(app, &at(args, 0)),
        "windowReady" => app::window_ready(app),

        // ── 启动数据 ──
        "getStartupSnapshot" => Ok(app::get_startup_snapshot()),
        "getDefaultModel" => app::get_default_model(state),
        "getModelDefaults" => Ok(app::get_model_defaults()),
        "getModelRoles" => Ok(serde_json::json!({})),
        "getApprovalMode" => Ok(app::get_approval_mode()),
        "getModelPerf" => Ok(serde_json::json!({})),
        "getOmpKeybindings" => Ok(serde_json::json!([])),
        "getUpdateState" => Ok(app::get_update_state(state)),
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
            let project_id = arg::string(&at(args, 0), "projectId")?;
            Ok(serde_json::json!(state.input_history.get(&project_id)?))
        }
        "recordInputHistory" => {
            let project_id = arg::string(&at(args, 0), "projectId")?;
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
            Ok(serde_json::json!(pool(state)?.ensure_project(&path.to_string_lossy())?))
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
        "createTask" => pool(state)?.create_task(&at(args, 0)),
        "openTask" => {
            let task_id = arg::task_id(&at(args, 0))?;
            pool(state)?.open_task(&task_id)?;
            Ok(Value::Null)
        }
        "sendPrompt" => {
            let task_id = arg::task_id(&at(args, 0))?;
            let input = at(args, 1);
            let text = arg::string(
                input.get("text").unwrap_or(&Value::Null),
                "input.text",
            )?;
            pool(state)?.send_prompt(&task_id, &text)?;
            Ok(Value::Null)
        }
        "stopTask" => {
            let task_id = arg::task_id(&at(args, 0))?;
            pool(state)?.stop_task(&task_id)?;
            Ok(Value::Null)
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
            if title.chars().count() > 200 {
                return Err("title 过长".into());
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
        "deleteTask" => {
            let task_id = arg::task_id(&at(args, 0))?;
            pool(state)?.delete_task(&task_id)?;
            state.exports.lock().remove(&task_id);
            Ok(Value::Null)
        }
        "releaseTspDocument" => Ok(Value::Null),
        "getTspSnapshot" => {
            let task_id = arg::task_id(&at(args, 0))?;
            pool(state)?.get_tsp_snapshot(&task_id)
        }
        "getTspSeq" => {
            let task_id = arg::task_id(&at(args, 0))?;
            pool(state)?.get_tsp_seq(&task_id)
        }
        "getTspBlob" => {
            let task_id = arg::task_id(&at(args, 0))?;
            let blob_id = arg::string(&at(args, 1), "blobId")?;
            pool(state)?.get_tsp_blob(&task_id, &blob_id)
        }
        "sendTspEvent" => {
            let task_id = arg::task_id(&at(args, 0))?;
            let event = at(args, 1);
            if !event.is_object() {
                return Err("event 必须是对象".into());
            }
            pool(state)?.send_tsp_event(&task_id, event)?;
            Ok(Value::Null)
        }
        "sendTspKeys" => {
            let task_id = arg::task_id(&at(args, 0))?;
            let data = arg::string(&at(args, 1), "data")?;
            pool(state)?.send_tsp_keys(&task_id, &data)?;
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
        "getTaskSessionRef" => {
            let task_id = arg::task_id(&at(args, 0))?;
            let file = pool(state)?.session_file_of(&task_id)?;
            Ok(serde_json::json!({ "taskId": task_id, "sessionFile": file }))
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
        "runTaskCommand" => {
            let task_id = arg::task_id(&at(args, 0))?;
            pool(state)?.run_task_command(&task_id, &at(args, 1))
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
        "runBuiltin" => Err("runBuiltin is not implemented yet (omp service RPC is not ported)".into()),

        "listModels" | "listRunnerModels" | "listLoginProviders" | "listAccounts"
        | "listSlashCommands" | "listTerminalShells" => Ok(serde_json::json!([])),
        "listSessions" => Ok(serde_json::json!([])),
        "getTspSessionExtras" => Ok(serde_json::json!({ "turns": [] })),
        "getTspFigureSources" => Ok(Value::Null),
        "getBtw" => Ok(serde_json::json!([])),
        "getPetSpend" => Ok(Value::Null),
        "workflowsAvailable" => Ok(serde_json::json!(false)),
        "getWorkflowWebConsole" => Ok(Value::Null),
        "getLastCommit" => Ok(Value::Null),
        "getDraftGit" => Ok(Value::Null),
        "getWorktreeSetupScript" => Ok(Value::Null),
        "getTaskWorktree" => Ok(Value::Null),
        "getGitChangeStats" => Ok(serde_json::json!([])),
        "listDirectory" => Ok(serde_json::json!({ "entries": [], "truncated": false })),
        "listProjectFiles" => Ok(serde_json::json!([])),

        // ── 其余命令在对应功能移植时接入 ──
        other => Err(format!("unknown command: {other}")),
    }
}

#[tauri::command]
pub async fn studio_invoke(app: AppHandle, name: String, args: Vec<Value>) -> Result<Value, String> {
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

/// 拖进窗口的路径：目录作为项目加入（项目表接入前先返回 false），其余忽略。
#[tauri::command]
pub async fn studio_drop_paths(state: State<'_, AppState>, paths: Vec<String>) -> Result<bool, String> {
    let _ = state;
    let Some(first) = paths.first() else {
        return Ok(false);
    };
    Ok(std::path::Path::new(first).is_dir())
}

