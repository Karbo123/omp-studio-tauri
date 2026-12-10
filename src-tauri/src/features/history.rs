// 会话历史：只读 omp 的会话目录建索引（history/ 子模块），恢复会话交给任务池；会话树、压缩前历史、项目会话图只读会话文件。
// 参数一律是未知值，先校验再用（和 Electron 版 src/main/ipc/history-handlers.ts、session-info-handlers.ts 对齐）。
mod chat_graph;
mod index;
mod pins;
mod session_file;
mod session_header;
mod session_tree;
mod summaries;
mod usage;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{json, Value};
use tauri::AppHandle;
use tauri_plugin_opener::OpenerExt;

use crate::state::AppState;
use crate::tasks::pool::TaskPool;

use index::IndexedSession;

fn pool(state: &AppState) -> Result<&Arc<TaskPool>, String> {
    state.pool.get().ok_or_else(|| "task pool is not ready".to_string())
}

fn at(args: &[Value], index: usize) -> Value {
    args.get(index).cloned().unwrap_or(Value::Null)
}

/// 和 Electron 版 validate.ts 的 parseString 同一套规则：类型、长度、非空。
fn parse_string(value: &Value, name: &str, max_chars: usize) -> Result<String, String> {
    let text = value
        .as_str()
        .ok_or_else(|| format!("{name} 必须是字符串"))?;
    if text.chars().count() > max_chars {
        return Err(format!("{name} 超过 {max_chars} 个字符"));
    }
    if text.is_empty() {
        return Err(format!("{name} 不能为空"));
    }
    Ok(text.to_string())
}

fn parse_bool(value: &Value, name: &str) -> Result<bool, String> {
    value
        .as_bool()
        .ok_or_else(|| format!("{name} 必须是布尔值"))
}

fn agent_dir(state: &AppState) -> PathBuf {
    index::resolve_agent_dir(&state.paths.home)
}

fn sessions_dir(state: &AppState) -> PathBuf {
    agent_dir(state).join("sessions")
}

fn find_session(state: &AppState, session_id: &str) -> Result<IndexedSession, String> {
    index::find_by_id(&sessions_dir(state), session_id)
        .ok_or_else(|| "找不到这个会话，它的文件可能已被移动或删除".to_string())
}

/// 恢复/加入项目之前确认会话的项目目录还在：omp 拒绝跨项目切换，studio 不替用户迁移会话。
fn find_live_session(state: &AppState, session_id: &str) -> Result<IndexedSession, String> {
    let session = find_session(state, session_id)?;
    let exists = std::fs::metadata(&session.cwd)
        .map(|metadata| metadata.is_dir())
        .unwrap_or(false);
    if !exists {
        return Err(format!("会话的项目目录已不存在：{}", session.cwd));
    }
    Ok(session)
}

fn list_sessions(state: &AppState, project_id: &Value) -> Result<Value, String> {
    let wanted = match project_id {
        Value::Null => None,
        value => Some(parse_string(value, "projectId", 200)?),
    };
    let pool = pool(state)?;
    // 重扫会话列表时 Electron 版顺带对账（pool.pruneMissingSessions）；这个移植版的任务池还没有这个方法，
    // 已经删掉的会话文件对应的任务记录暂时留着，等任务池接上对账。
    let scan = index::scan_sessions(&sessions_dir(state));
    let pins = pins::read_session_pins(&agent_dir(state))?;
    let links = summaries::parse_links(&pool.list_session_links());
    let projects = pool.list_projects();
    let rows = summaries::build_session_summaries(
        &scan.sessions,
        &projects,
        &links,
        wanted.as_deref(),
        &pins,
    );
    serde_json::to_value(rows).map_err(|error| error.to_string())
}

fn resume_session(state: &AppState, session_id: &Value) -> Result<Value, String> {
    let session_id = parse_string(session_id, "sessionId", 200)?;
    let session = find_live_session(state, &session_id)?;
    let pool = pool(state)?;
    pool.resume_session(
        &session.file,
        &session.cwd,
        session.title.as_deref(),
        session.modified_at,
    )
}

fn ensure_session_project(state: &AppState, session_id: &Value) -> Result<Value, String> {
    let session_id = parse_string(session_id, "sessionId", 200)?;
    let session = find_live_session(state, &session_id)?;
    let project = pool(state)?.ensure_project(&session.cwd)?;
    serde_json::to_value(project).map_err(|error| error.to_string())
}

fn archive_session(state: &AppState, session_id: &Value) -> Result<Value, String> {
    let session_id = parse_string(session_id, "sessionId", 200)?;
    // 归档不起进程，会话的目录没了也能归档（只按 id 找文件）。
    let session = find_session(state, &session_id)?;
    pool(state)?.archive_session(
        &session.file,
        &session.cwd,
        session.title.as_deref(),
        session.modified_at,
    )?;
    Ok(Value::Null)
}

fn reveal_project(app: &AppHandle, state: &AppState, project_id: &Value) -> Result<Value, String> {
    let project_id = parse_string(project_id, "projectId", 200)?;
    let project = pool(state)?
        .list_projects()
        .into_iter()
        .find(|candidate| candidate.id == project_id)
        .ok_or_else(|| "项目不存在".to_string())?;
    app.opener()
        .open_path(project.path.clone(), None::<&str>)
        .map_err(|error| error.to_string())?;
    Ok(Value::Null)
}

fn reveal_task_session(app: &AppHandle, state: &AppState, task_id: &Value) -> Result<Value, String> {
    let task_id = parse_string(task_id, "taskId", 200)?;
    let file = pool(state)?
        .session_file_of(&task_id)?
        .ok_or_else(|| "这个任务还没有会话文件".to_string())?;
    std::fs::metadata(&file).map_err(|error| format!("reading {file} failed: {error}"))?;
    app.opener()
        .reveal_item_in_dir(Path::new(&file))
        .map_err(|error| error.to_string())?;
    Ok(Value::Null)
}

fn get_task_session_ref(state: &AppState, task_id: &Value) -> Result<Value, String> {
    let task_id = parse_string(task_id, "taskId", 200)?;
    let Some(file) = pool(state)?.session_file_of(&task_id)? else {
        return Ok(Value::Null);
    };
    let Ok(metadata) = std::fs::metadata(&file) else {
        return Ok(Value::Null);
    };
    let head = index::read_session_head(Path::new(&file), metadata.len())?;
    match head {
        None => Ok(Value::Null),
        Some(head) => Ok(json!({ "sessionId": head.id, "sessionFile": file })),
    }
}

fn get_session_model_usage(state: &AppState, task_id: &Value) -> Result<Value, String> {
    let task_id = parse_string(task_id, "taskId", 200)?;
    let file = pool(state)?.session_file_of(&task_id)?;
    let usage = usage::read_session_usage(file.as_deref().map(Path::new))?;
    serde_json::to_value(usage).map_err(|error| error.to_string())
}

fn get_task_session_info(state: &AppState, task_id: &Value) -> Result<Value, String> {
    let task_id = parse_string(task_id, "taskId", 200)?;
    let pool = pool(state)?;
    let runner = pool.runner(&task_id)?;
    let record = runner.record();
    let project_path = runner.project.path.clone();
    let session_file = record.session_file.clone();
    let header = match &session_file {
        Some(file) => session_header::read_session_header(Path::new(file))?,
        None => None,
    };
    let pins = pins::read_session_pins(&agent_dir(state))?;
    let session_id = header.as_ref().map(|header| header.id.clone());
    let pinned = session_id
        .as_ref()
        .is_some_and(|session_id| pins.contains(session_id));
    let worktree = match (&record.worktree_path, &record.worktree_branch, &record.worktree_base) {
        (Some(path), Some(branch), Some(base)) => json!({
            "path": path,
            "branch": branch,
            "base": base,
        }),
        _ => Value::Null,
    };
    let usage = usage::read_session_usage(session_file.as_deref().map(Path::new))?;
    let header = header.map(|header| {
        json!({
            "version": header.version,
            "timestamp": header.timestamp,
            "cwd": header.cwd,
            "title": header.title,
            "parentSession": header.parent_session,
            "additionalDirectories": header.additional_directories,
        })
    });
    Ok(json!({
        "sessionId": session_id,
        "sessionFile": session_file,
        "header": header,
        "pinned": pinned,
        "projectPath": project_path,
        "worktree": worktree,
        "usage": serde_json::to_value(usage).map_err(|error| error.to_string())?,
    }))
}

fn stats_db_path(state: &AppState) -> PathBuf {
    let config = std::env::var("PI_CONFIG_DIR").ok().filter(|dir| !dir.is_empty());
    let root = match config {
        Some(dir) if Path::new(&dir).is_absolute() => PathBuf::from(dir),
        Some(dir) => state.paths.home.join(dir),
        None => state.paths.home.join(".omp"),
    };
    // OMP_PROFILE 优先（即使为空串也压过 PI_PROFILE）；空串和 default 都是默认 profile。
    let profile = std::env::var("OMP_PROFILE")
        .ok()
        .or_else(|| std::env::var("PI_PROFILE").ok())
        .unwrap_or_default();
    if profile.is_empty() || profile == "default" {
        root.join("stats.db")
    } else {
        root.join("profiles").join(profile).join("stats.db")
    }
}

fn get_task_session_trace(state: &AppState, task_id: &Value, refresh: &Value) -> Result<Value, String> {
    let task_id = parse_string(task_id, "taskId", 200)?;
    let _refresh = parse_bool(refresh, "refresh")?;
    // 先确认任务存在（和 Electron 版一样按任务 id 查会话文件）。
    let _file = pool(state)?.session_file_of(&task_id)?;
    // 请求记录来自 omp 的 stats.db（SQLite）。这个移植版没有 SQLite 依赖，读不了；
    // 返回"数据库是否存在 + 空记录"的形状，界面照常打开，不假装读到了记录。
    log::warn!("getTaskSessionTrace: reading stats.db is not implemented in this port; returning an empty trace");
    Ok(json!({
        "hasDatabase": stats_db_path(state).is_file(),
        "requests": [],
        "truncated": false,
    }))
}

fn get_session_tree(state: &AppState, task_id: &Value) -> Result<Value, String> {
    let task_id = parse_string(task_id, "taskId", 200)?;
    let Some(file) = pool(state)?.session_file_of(&task_id)? else {
        return Ok(json!({ "nodes": [] }));
    };
    let entries = session_tree::read_session_entries(Path::new(&file))?;
    let nodes = session_tree::build_tree_from_entries(&entries, None);
    Ok(json!({ "nodes": nodes }))
}

fn get_pre_compaction_history(state: &AppState, task_id: &Value) -> Result<Value, String> {
    let task_id = parse_string(task_id, "taskId", 200)?;
    let Some(file) = pool(state)?.session_file_of(&task_id)? else {
        log::info!("pre-compaction history skipped: no session file yet");
        return Ok(json!({ "nodes": [] }));
    };
    // 读失败不能挡住主对话：没压缩过、文件坏了都返回空。
    let nodes = match session_tree::read_session_entries(Path::new(&file)) {
        Ok(entries) => session_tree::pre_compaction_entries(&entries, None),
        Err(error) => {
            log::warn!("reading pre-compaction history failed: {error}");
            Vec::new()
        }
    };
    Ok(json!({ "nodes": nodes }))
}

fn get_project_chat_graph(state: &AppState, project_cwd: &Value) -> Result<Value, String> {
    let project_cwd = parse_string(project_cwd, "projectCwd", 4096)?;
    let pool = pool(state)?;
    let scan = index::scan_sessions(&sessions_dir(state));
    let links = summaries::parse_links(&pool.list_session_links());
    // 任务池没有记录页内 /tree 的叶子位置（TspRunner 的 LeafOverride）：回溯后、文件长出新条目之前，
    // 图里的当前分支按文件最后一个条目算。
    Ok(chat_graph::build_project_chat_graph(
        &project_cwd,
        &scan.sessions,
        &links,
        &HashMap::new(),
    ))
}

fn share_settings(task_id: &Value) -> Result<Value, String> {
    let _ = parse_string(task_id, "taskId", 200)?;
    // 分享经 `omp share` 上传会话快照；这个移植版还没接 omp CLI 和分享输出解析。
    // 明确报"不支持"，不走确认流程、不伪造上传结果。
    Err("sharing is not supported in this build".to_string())
}

fn share_task(task_id: &Value, gist: &Value) -> Result<Value, String> {
    let _ = parse_string(task_id, "taskId", 200)?;
    let _ = parse_bool(gist, "gist")?;
    Err("sharing is not supported in this build".to_string())
}

pub fn dispatch(
    app: &AppHandle,
    state: &AppState,
    name: &str,
    args: &[Value],
) -> Option<Result<Value, String>> {
    let result = match name {
        // ── 会话历史 ──
        "listSessions" => list_sessions(state, &at(args, 0)),
        "resumeSession" => resume_session(state, &at(args, 0)),
        "ensureSessionProject" => ensure_session_project(state, &at(args, 0)),
        "archiveSession" => archive_session(state, &at(args, 0)),
        "revealProject" => reveal_project(app, state, &at(args, 0)),
        "revealTaskSession" => reveal_task_session(app, state, &at(args, 0)),
        "getTaskSessionRef" => get_task_session_ref(state, &at(args, 0)),
        "getSessionModelUsage" => get_session_model_usage(state, &at(args, 0)),
        // ── 会话信息、请求记录、分享 ──
        "getTaskSessionInfo" => get_task_session_info(state, &at(args, 0)),
        "getTaskSessionTrace" => get_task_session_trace(state, &at(args, 0), &at(args, 1)),
        "getShareSettings" => share_settings(&at(args, 0)),
        "shareTask" => share_task(&at(args, 0), &at(args, 1)),
        // ── 会话树、压缩前历史、项目会话图（只读） ──
        "getSessionTree" => get_session_tree(state, &at(args, 0)),
        "getPreCompactionHistory" => get_pre_compaction_history(state, &at(args, 0)),
        "getProjectChatGraph" => get_project_chat_graph(state, &at(args, 0)),
        _ => return None,
    };
    Some(result)
}
