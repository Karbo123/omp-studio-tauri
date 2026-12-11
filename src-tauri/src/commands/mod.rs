// IPC 调度：渲染进程按 `studio:<name>` 调用的全部函数在这里按名字分发。
// 参数一律是 unknown 值数组，各命令自己校验后再用（和 Electron 版 register.ts 的约定一致）。
use serde_json::{json, Value};
use tauri::{AppHandle, Manager, State};

use crate::events;
use crate::state::AppState;
use crate::tasks::pool::TaskPool;

fn refresh_after_credentials(app: &AppHandle, state: &AppState) {
    state.service.close();
    crate::features::omp_config::fetch_models::clear_cache();
    if let Ok(model) = app::get_default_model(state) {
        events::emit(app, "defaultModel", model);
    }
}

pub(crate) fn pool(state: &AppState) -> Result<&std::sync::Arc<TaskPool>, String> {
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
        crate::features::usage::dispatch,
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
        "exportDiagnostics" => crate::features::diagnostics::export(app, state),
        "getShellState" => app::get_shell_state(state),
        "setShellState" => app::set_shell_state(state, &at(args, 0)),
        "setTitleBarDimmed" => app::set_title_bar_dimmed(app, &at(args, 0), &at(args, 1)),
        "setTitleBarTheme" => app::set_title_bar_theme(app, &at(args, 0), &at(args, 1)),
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
        "answerTakeover" => Err("omp-studio is not asking about taking over omp".into()),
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
            let file_ids: Vec<String> = input
                .get("fileIds")
                .and_then(Value::as_array)
                .map(|ids| ids.iter().filter_map(Value::as_str).map(str::to_owned).collect())
                .unwrap_or_default();
            let paths = if file_ids.is_empty() {
                Vec::new()
            } else {
                state.composer_files.resolve(&file_ids)?
            };
            let body = crate::composer_files::fill_file_slots(&text, &paths);
            let when_busy = input.get("whenBusy").and_then(Value::as_str).unwrap_or("steer");
            let images: Vec<(String, String)> = input
                .get("images")
                .and_then(Value::as_array)
                .map(|images| {
                    images
                        .iter()
                        .filter_map(|image| {
                            let mime = image.get("mimeType").and_then(Value::as_str)?.to_string();
                            let data = image.get("data").and_then(Value::as_str)?.to_string();
                            Some((mime, data))
                        })
                        .collect()
                })
                .unwrap_or_default();
            if images.is_empty() {
                pool(state)?.send_prompt_with(&task_id, &body, when_busy)?;
            } else {
                let runner = pool(state)?.runner(&task_id)?;
                let working = runner
                    .state_json()
                    .get("working")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let wire = if when_busy == "followUp" && working {
                    crate::tasks::runner::follow_up_text(&body)
                } else {
                    body
                };
                runner.send_prompt_images(wire, images)?;
            }
            Ok(Value::Null)
        }
        "enhancePrompt" => {
            let target = at(args, 0);
            let text = at(args, 1);
            let options = at(args, 3);
            Ok(crate::features::prompt_enhance::enhance(app, state, &target, &text, &options)?)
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
            Ok(json!(pool(state)?.ask_btw(&task_id, &question, record_id.as_deref())?))
        }
        "cancelBtw" => {
            let task_id = arg::task_id(&at(args, 0))?;
            let record_id = at(args, 1);
            let record_id = if record_id.is_null() {
                None
            } else {
                Some(arg::string(&record_id, "recordId")?)
            };
            Ok(json!(pool(state)?.cancel_btw(&task_id, record_id.as_deref())?))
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
            pool(state)?.release_tsp_document(&task_id);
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
                match state.terminal_login.lock().clone() {
                    Some(login) => Ok(login.snapshot()),
                    None => Ok(json!({ "taskId": task_id, "seq": 0, "document": { "surfaces": [], "blobIds": [], "revealSeq": 0 } })),
                }
            } else {
                pool(state)?.get_tsp_snapshot(&task_id)
            }
        }
        "getTspSeq" => {
            let task_id = arg::task_id(&at(args, 0))?;
            if task_id == crate::terminal_login::LOGIN_TASK_ID {
                Ok(json!(state.terminal_login.lock().as_ref().map(|login| login.seq()).unwrap_or(0)))
            } else {
                pool(state)?.get_tsp_seq(&task_id)
            }
        }
        "getTspBlob" => {
            let task_id = arg::task_id(&at(args, 0))?;
            let blob_id = arg::string(&at(args, 1), "blobId")?;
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
            if !event.is_object() {
                return Err("event 必须是对象".into());
            }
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
        "focusTspSubagent" => {
            let task_id = arg::task_id(&at(args, 0))?;
            let name = arg::string(&at(args, 1), "name")?;
            pool(state)?.focus_subagent(&task_id, &name)?;
            Ok(Value::Null)
        }
        "steerTspSubagent" => {
            let task_id = arg::task_id(&at(args, 0))?;
            let name = arg::string(&at(args, 1), "name")?;
            let text = arg::string(&at(args, 2), "text")?;
            if text.chars().count() > 20_000 {
                return Err("text is too long".into());
            }
            pool(state)?.steer_subagent(&task_id, &name, &text)?;
            Ok(Value::Null)
        }
        "killTspSubagent" => {
            let task_id = arg::task_id(&at(args, 0))?;
            let name = arg::string(&at(args, 1), "name")?;
            pool(state)?.kill_subagent(&task_id, &name)?;
            Ok(Value::Null)
        }
        "reviveTspSubagent" => {
            let task_id = arg::task_id(&at(args, 0))?;
            let name = arg::string(&at(args, 1), "name")?;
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
            let outcome = crate::terminal_login::start_terminal_login(app, state, provider.clone())?;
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
                Value::String(value) if value.len() <= 8192 => Some(value),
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
            let data = state.service.request(state, "get_login_providers", Value::Null)?;
            Ok(data.get("providers").cloned().unwrap_or_else(|| json!([])))
        }
        "listAccounts" => {
            let provider_id = arg::string(&at(args, 0), "providerId")?;
            let data = state
                .service
                .request(state, "get_logout_accounts", json!({ "providerId": provider_id }))?;
            Ok(data.get("accounts").cloned().unwrap_or_else(|| json!([])))
        }
        "logout" => {
            let provider_id = arg::string(&at(args, 0), "providerId")?;
            let credential_id = at(args, 1).as_i64().ok_or_else(|| "credentialId must be an integer".to_string())?;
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
        "tavilyBackupKeyCount" => Ok(json!(crate::features::tavily::read_backup_keys(state).len())),
        "setTavilyBackupKeys" => {
            let keys = arg::string(&at(args, 0), "keys")?;
            if keys.len() > 8192 {
                return Err("keys 过长".into());
            }
            Ok(json!(crate::features::tavily::set_backup_keys(state, &keys)?))
        }
        "tavilyKeyUsage" => Ok(json!(crate::features::tavily::key_usage(state))),
        "listSlashCommands" => {
            let cwd = match at(args, 0) {
                Value::Null => state.paths.user_data.join("service"),
                value => std::path::PathBuf::from(pool(state)?.task_cwd(&arg::task_id(&value)?)?),
            };
            let data = state.service.request_at(state, &cwd, "get_available_commands")?;
            Ok(data.get("commands").cloned().unwrap_or_else(|| json!([])))
        }

        "listModels" | "listRunnerModels" | "listTerminalShells" => Ok(serde_json::json!([])),
        "listSessions" => Ok(serde_json::json!([])),
        "getTspSessionExtras" => Ok(serde_json::json!({ "turns": [] })),
        "getTspFigureSources" => Ok(Value::Null),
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


// 设置页能填 API key 的内置 provider -> omp 认的环境变量（和 Electron 版 shared/provider-keys.ts 同表）。
static KEY_ENV_TABLE: &[(&str, &[&str])] = &[
    ("anthropic", &["ANTHROPIC_API_KEY"]),
    ("openai", &["OPENAI_API_KEY"]),
    ("google", &["GEMINI_API_KEY"]),
    ("groq", &["GROQ_API_KEY"]),
    ("cerebras", &["CEREBRAS_API_KEY"]),
    ("fireworks", &["FIREWORKS_API_KEY"]),
    ("together", &["TOGETHER_API_KEY"]),
    ("huggingface", &["HUGGINGFACE_HUB_TOKEN", "HF_TOKEN"]),
    ("synthetic", &["SYNTHETIC_API_KEY"]),
    ("nvidia", &["NVIDIA_API_KEY"]),
    ("nanogpt", &["NANO_GPT_API_KEY"]),
    ("novita", &["NOVITA_API_KEY"]),
    ("venice", &["VENICE_API_KEY"]),
    ("litellm", &["LITELLM_API_KEY"]),
    ("xiaomi", &["XIAOMI_API_KEY"]),
    ("moonshot", &["MOONSHOT_API_KEY", "KIMI_API_KEY"]),
    ("stepfun", &["STEPFUN_API_KEY"]),
    ("xai", &["XAI_API_KEY"]),
    ("openrouter", &["OPENROUTER_API_KEY"]),
    ("mistral", &["MISTRAL_API_KEY"]),
    ("zai", &["ZAI_API_KEY"]),
    ("zhipu-coding-plan", &["ZHIPU_API_KEY"]),
    ("minimax", &["MINIMAX_API_KEY"]),
    ("minimax-code", &["MINIMAX_CODE_API_KEY"]),
    ("minimax-code-cn", &["MINIMAX_CODE_CN_API_KEY"]),
    ("opencode-go", &["OPENCODE_API_KEY"]),
    ("opencode-zen", &["OPENCODE_API_KEY"]),
    ("qianfan", &["QIANFAN_API_KEY"]),
    ("qwen-portal", &["QWEN_PORTAL_API_KEY"]),
    ("zenmux", &["ZENMUX_API_KEY"]),
    ("vercel-ai-gateway", &["AI_GATEWAY_API_KEY", "VERCEL_AI_GATEWAY_API_KEY"]),
    ("deepinfra", &["DEEPINFRA_API_KEY"]),
    ("deepseek", &["DEEPSEEK_API_KEY"]),
    ("siliconflow", &["SILICONFLOW_API_KEY"]),
    ("siliconflow-cn", &["SILICONFLOW_CN_API_KEY"]),
    ("kilo", &["KILO_API_KEY"]),
    ("ollama-cloud", &["OLLAMA_CLOUD_API_KEY"]),
    ("cline-pass", &["CLINE_API_KEY"]),
    ("baseten", &["BASETEN_API_KEY"]),
    ("sambanova", &["SAMBANOVA_API_KEY"]),
    ("alibaba-coding-plan", &["ALIBABA_CODING_PLAN_API_KEY"]),
    ("alibaba-token-plan", &["ALIBABA_TOKEN_PLAN_API_KEY"]),
    ("tavily", &["TAVILY_API_KEY"]),
    ("exa", &["EXA_API_KEY"]),
    ("kagi", &["KAGI_API_KEY"]),
    ("parallel", &["PARALLEL_API_KEY"]),
];

fn api_key_env_sources(state: &AppState) -> Result<Value, String> {
    use crate::features::omp_config::env_file::{env_source, read_env_text};
    let text = read_env_text(&crate::features::omp_config::agent_dir(state))?;
    let mut result = serde_json::Map::new();
    for (provider, names) in KEY_ENV_TABLE {
        let chosen = names
            .iter()
            .find(|name| env_source(text.as_deref(), name) != "missing")
            .copied()
            .unwrap_or(names[0]);
        result.insert(
            (*provider).to_string(),
            json!({ "name": chosen, "source": env_source(text.as_deref(), chosen) }),
        );
    }
    Ok(Value::Object(result))
}

fn save_api_key(state: &AppState, provider_id: &Value, key: &Value) -> Result<Value, String> {
    use crate::features::omp_config::env_file::{env_file_path, env_source, read_env_text, set_env_line};
    let provider = arg::string(provider_id, "providerId")?;
    let key = key
        .as_str()
        .ok_or_else(|| "key must be a string".to_string())?
        .trim()
        .to_string();
    if key.is_empty() {
        return Err("the API key is empty".into());
    }
    if key.chars().any(|ch| ch.is_control()) {
        return Err("the API key contains control characters (such as a line break or NUL); paste it again".into());
    }
    let names: &[&str] = KEY_ENV_TABLE
        .iter()
        .find(|(id, _)| *id == provider)
        .map(|(_, names)| *names)
        .unwrap_or(&[]);
    let agent_dir = crate::features::omp_config::agent_dir(state);
    let text = read_env_text(&agent_dir)?;
    let in_env_file = names
        .iter()
        .find(|name| env_source(text.as_deref(), name) == "env-file");
    if let Some(name) = in_env_file {
        let next = set_env_line(text.as_deref(), name, &key)
            .map_err(|_| "the .env line is malformed; edit it by hand".to_string())?;
        std::fs::write(env_file_path(&agent_dir), next).map_err(|error| error.to_string())?;
        return Ok(Value::Null);
    }
    let ready = crate::features::omp_config::omp_ready(state)?;
    let cwd = state.paths.user_data.join("service");
    std::fs::create_dir_all(&cwd).map_err(|error| error.to_string())?;
    let input = serde_json::to_vec(&json!({
        "version": 1,
        "credentials": [{ "provider": provider, "credential": { "type": "api_key", "key": key } }],
    }))
    .map_err(|error| error.to_string())?;
    let mut spec = crate::process::CommandSpec::new(&ready.path, vec!["auth".into(), "import".into(), "-".into()]);
    let cwd_text = cwd.to_string_lossy().into_owned();
    spec.cwd = Some(&cwd_text);
    spec.env = crate::features::omp_config::standard_env();
    spec.input = Some(input);
    spec.timeout = std::time::Duration::from_secs(30);
    let output = crate::process::run(spec)?;
    if output.code != 0 {
        let tail = crate::features::omp_config::stderr_tail(&output.stderr_text());
        return Err(format!(
            "omp auth import exited with code {}{}",
            output.code,
            if tail.is_empty() { String::new() } else { format!(": {tail}") }
        ));
    }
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
                    .is_some_and(|aliases| aliases.iter().any(|alias| alias.as_str() == Some(name.as_str()))))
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
        return Err(format!("omp treated {text} as a message to the model, not a builtin command"));
    }
    let mut output = Vec::new();
    let mut failures = Vec::new();
    for frame in frames {
        match frame.get("type").and_then(Value::as_str).unwrap_or_default() {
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
