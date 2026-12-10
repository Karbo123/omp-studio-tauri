// IPC 调度：渲染进程按 `studio:<name>` 调用的全部函数在这里按名字分发。
// 参数一律是 unknown 值数组，各命令自己校验后再用（和 Electron 版 register.ts 的约定一致）。
use serde_json::Value;
use tauri::{AppHandle, State};

use crate::events;
use crate::state::AppState;

pub mod app;
pub mod arg;

fn at(args: &[Value], index: usize) -> Value {
    args.get(index).cloned().unwrap_or(Value::Null)
}

pub fn dispatch(app: &AppHandle, state: &AppState, name: &str, args: &[Value]) -> Result<Value, String> {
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
        "openExternal" => app::open_external(app, &at(args, 0)),
        "openLogsFolder" => app::open_logs_folder(app, state),
        "exportDiagnostics" => Err("exportDiagnostics is not implemented yet".into()),
        "getShellState" => app::get_shell_state(state),
        "setShellState" => app::set_shell_state(state, &at(args, 0)),
        "setTitleBarDimmed" | "setTitleBarTheme" | "editField" => Ok(Value::Null),
        "windowReady" => app::window_ready(app),

        // ── 启动数据 ──
        "getStartupSnapshot" => Ok(app::get_startup_snapshot()),
        "getDefaultModel" => Ok(app::get_default_model()),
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

        // ── 任务和会话（任务运行时接入前先给空表）──
        "listProjects" | "listTasks" | "listSessions" | "listTaskModels" | "listModels" | "listRunnerModels"
        | "listLoginProviders" | "listAccounts" | "listSlashCommands" | "listTerminalShells" => {
            Ok(serde_json::json!([]))
        }
        "getTspSnapshot" => Ok(Value::Null),
        "getTspSeq" => Ok(serde_json::json!(0)),
        "getTspSessionExtras" => Ok(serde_json::json!({})),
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
        "listDirectory" | "listProjectFiles" => Ok(serde_json::json!([])),

        // ── 其余命令在对应功能移植时接入 ──
        other => Err(format!("unknown command: {other}")),
    }
}

#[tauri::command]
pub async fn studio_invoke(
    app: AppHandle,
    state: State<'_, AppState>,
    name: String,
    args: Vec<Value>,
) -> Result<Value, String> {
    dispatch(&app, &state, &name, &args)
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

