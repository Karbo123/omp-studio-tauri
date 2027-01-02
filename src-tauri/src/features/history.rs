// 会话历史：omp 的会话目录建索引（history/ 子模块），恢复会话交给任务池；会话树、压缩前历史、项目会话图只读会话文件。
// 删除 / 打标签 / 分叉 / 回溯都交给任务池（经 omp 的 `/delete`、`/tree`），这里只做参数校验和文件读取。
// 参数一律是未知值，先校验再用（和 Electron 版 src/main/ipc/history-handlers.ts、session-info-handlers.ts 对齐）。
mod chat_graph;
mod chat_graph_delete;
mod chat_graph_edit;
pub(crate) mod image_refs;
pub(crate) mod index;
pub(crate) mod mutations;
mod pins;
mod session_file;
pub(crate) mod session_header;
pub(crate) mod session_tree;
pub(crate) mod subagent;
mod summaries;
pub(crate) mod usage;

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
    state
        .pool
        .get()
        .ok_or_else(|| "task pool is not ready".to_string())
}

fn at(args: &[Value], index: usize) -> Value {
    args.get(index).cloned().unwrap_or(Value::Null)
}

/// 和 Electron 版 validate.ts 的 parseString 同一套规则：类型、长度、非空。
fn parse_string(value: &Value, name: &str, max_chars: usize) -> Result<String, String> {
    let text = value
        .as_str()
        .ok_or_else(|| format!("{name} 必须是字符串"))?;
    if crate::commands::arg::utf16_len(text) > max_chars {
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

fn parse_optional_string(
    value: &Value,
    name: &str,
    max_chars: usize,
) -> Result<Option<String>, String> {
    match value {
        Value::Null => Ok(None),
        value => parse_string(value, name, max_chars).map(Some),
    }
}

fn parse_optional_bool(value: &Value, name: &str) -> Result<Option<bool>, String> {
    match value {
        Value::Null => Ok(None),
        value => parse_bool(value, name).map(Some),
    }
}

/// 标签：null 或空串 = 清除；其余去掉首尾空白，最多 200 字（和 Electron 版 parseString(label, 200, allowEmpty) 一致）。
fn parse_label(value: &Value) -> Result<Option<String>, String> {
    match value {
        Value::Null => Ok(None),
        Value::String(text) => {
            if crate::commands::arg::utf16_len(text) > 200 {
                return Err("label 超过 200 个字符".to_string());
            }
            let text = text.trim();
            Ok(if text.is_empty() {
                None
            } else {
                Some(text.to_string())
            })
        }
        _ => Err("label 必须是字符串或 null".to_string()),
    }
}

fn parse_fork_mode(value: &Value) -> Result<String, String> {
    match value.as_str() {
        Some(mode @ ("before-user" | "after-answer" | "before-entry" | "at-entry")) => {
            Ok(mode.to_string())
        }
        Some(other) => Err(format!("unknown fork mode: {other}")),
        None => Err("mode 必须是字符串".to_string()),
    }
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
    // 重扫会话列表（启动、窗口回到前台）时顺带对账：会话文件在 omp 里删掉的任务记录去掉（issue #10）。
    // 不等它：任务池自己单飞 + 重检，去掉时推 taskRemoved；这次列出的会话本来就不含已删的文件。
    pool.prune_missing_sessions();
    let sessions_dir = sessions_dir(state);
    let scan = index::scan_sessions(&sessions_dir);
    if scan.skipped > 0 {
        log::debug!(
            "session index skipped {} unreadable or unrecognized session file(s)",
            scan.skipped
        );
    }
    if sessions_dir.is_dir() {
        let existing: std::collections::HashSet<String> = scan
            .sessions
            .iter()
            .map(|session| session.id.clone())
            .collect();
        if let Err(error) = state.organize.lock().prune_sessions(&existing) {
            log::error!("pruning sidebar organize sessions failed: {error}");
        }
    }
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

/// 删除一条历史会话：经 omp 的 `/delete`（活任务走任务自己的进程，归档 / 终端里的走临时进程），
/// 会话目录没了也能删。找不到会话文件时和参考版一样报错。
fn delete_session(state: &AppState, session_id: &Value) -> Result<Value, String> {
    let session_id = parse_string(session_id, "sessionId", 200)?;
    let session = find_session(state, &session_id)?;
    pool(state)?.delete_session(&session.file, &session.cwd)?;
    Ok(Value::Null)
}

/// 给会话树条目打标签：经 omp 的 `/tree`（select → label → edit → label-save → Esc），不能用读改写盖掉 omp 追加的行。
fn label_tree_entry(
    state: &AppState,
    task_id: &Value,
    entry_id: &Value,
    label: &Value,
) -> Result<Value, String> {
    let task_id = parse_string(task_id, "taskId", 200)?;
    let entry_id = parse_string(entry_id, "entryId", 200)?;
    let label = parse_label(label)?;
    pool(state)?.label_tree_entry(&task_id, &entry_id, label.as_deref())?;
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

fn reveal_task_session(
    app: &AppHandle,
    state: &AppState,
    task_id: &Value,
) -> Result<Value, String> {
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
    let worktree = match (
        &record.worktree_path,
        &record.worktree_branch,
        &record.worktree_base,
    ) {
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

fn get_task_plan(state: &AppState, task_id: &Value) -> Result<Value, String> {
    let task_id = parse_string(task_id, "taskId", 200)?;
    let file = pool(state)?.current_session_file_of(&task_id)?;
    let Some(file) = file else {
        return Ok(Value::Null);
    };
    let Some(plan) = session_header::read_approved_plan(Path::new(&file)) else {
        return Ok(Value::Null);
    };
    let resolved = crate::features::files::resolve_local_uri_for_session(&file, &plan.uri);
    let (path, exists) = match resolved {
        Some((path, exists)) => (Value::String(path), exists),
        None => (Value::Null, false),
    };
    Ok(json!({
        "uri": plan.uri,
        "path": path,
        "exists": exists,
    }))
}

fn get_task_session_trace(
    state: &AppState,
    task_id: &Value,
    refresh: &Value,
) -> Result<Value, String> {
    let task_id = parse_string(task_id, "taskId", 200)?;
    let refresh = parse_bool(refresh, "refresh")?;
    let file = pool(state)?.session_file_of(&task_id)?;
    // refresh 时先让 omp 同步 stats.db（单飞、15 分钟一次，和热力图共用）；同步失败照常抛，不拿旧数据冒充新的。
    if refresh {
        crate::features::stats::sync_stats_db(state)?;
    }
    match file {
        Some(file) => crate::features::stats::session_trace(state, &file),
        None => Ok(json!({ "hasDatabase": true, "requests": [], "truncated": false })),
    }
}

fn get_session_tree(state: &AppState, task_id: &Value) -> Result<Value, String> {
    let task_id = parse_string(task_id, "taskId", 200)?;
    let pool = pool(state)?;
    // 活 runner 的 OSC 可能已经换到新文件；树和回溯 / 标签动作必须读同一份。
    let Some(file) = pool.current_session_file_of(&task_id)? else {
        return Ok(json!({ "nodes": [] }));
    };
    let entries = session_tree::read_session_entries(Path::new(&file))?;
    // 页内 `/tree` 回溯后、文件长出新条目之前，当前分支按任务记下的叶子算（key 和任务池同一套 pathKey）。
    let overrides = pool.leaf_overrides();
    let nodes = session_tree::build_tree_from_entries(
        &entries,
        overrides.get(&crate::tasks::pool::path_key_of(&file)),
    );
    Ok(json!({ "nodes": nodes }))
}

fn get_pre_compaction_history(state: &AppState, task_id: &Value) -> Result<Value, String> {
    let task_id = parse_string(task_id, "taskId", 200)?;
    let pool = pool(state)?;
    let Some(file) = pool.current_session_file_of(&task_id)? else {
        log::info!("pre-compaction history skipped: no session file yet");
        return Ok(json!({ "nodes": [] }));
    };
    let overrides = pool.leaf_overrides();
    let leaf_override = overrides.get(&crate::tasks::pool::path_key_of(&file));
    // 读失败不能挡住主对话：没压缩过、文件坏了都返回空。
    let nodes = match session_tree::read_session_entries(Path::new(&file)) {
        Ok(entries) => session_tree::pre_compaction_entries(&entries, leaf_override),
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
    Ok(chat_graph::build_project_chat_graph(
        &project_cwd,
        &scan.sessions,
        &links,
        &pool.leaf_overrides(),
    ))
}

fn merge_chat_graph_lines(
    state: &AppState,
    project_cwd: &Value,
    lines: &Value,
    title: &Value,
) -> Result<Value, String> {
    let project_cwd = parse_string(project_cwd, "projectCwd", 4096)?;
    let lines = chat_graph_edit::parse_lines(lines)?;
    if lines.len() < 2 {
        return Err("合并至少需要选择两条线".to_string());
    }
    let title = chat_graph_edit::parse_title(title)?;
    let scan = index::scan_sessions(&sessions_dir(state));
    let created = chat_graph_edit::create_derived_session(
        &project_cwd,
        &scan.sessions,
        &lines,
        title.as_deref(),
    )?;
    Ok(json!({
        "sessionId": created.id,
        "file": created.file,
        "title": created.title,
    }))
}

fn delete_chat_graph_lines(
    state: &AppState,
    project_cwd: &Value,
    lines: &Value,
    remaining: &Value,
) -> Result<Value, String> {
    let project_cwd = parse_string(project_cwd, "projectCwd", 4096)?;
    let selected = chat_graph_edit::parse_lines(lines)?;
    let remaining = chat_graph_edit::parse_keep_lines(remaining)?;
    let wanted = crate::tasks::registry::path_key(&project_cwd);
    let scan = index::scan_sessions(&sessions_dir(state));
    let sessions_by_id: HashMap<&str, &IndexedSession> = scan
        .sessions
        .iter()
        .filter(|session| crate::tasks::registry::path_key(&session.cwd) == wanted)
        .map(|session| (session.id.as_str(), session))
        .collect();
    struct Group {
        session_id: String,
        selected: Vec<String>,
        keep: Vec<String>,
    }
    let mut groups: Vec<Group> = Vec::new();
    let mut group_index: HashMap<String, usize> = HashMap::new();
    for line in selected {
        let index = *group_index.entry(line.session_id.clone()).or_insert_with(|| {
            let index = groups.len();
            groups.push(Group {
                session_id: line.session_id.clone(),
                selected: Vec::new(),
                keep: Vec::new(),
            });
            index
        });
        if !groups[index].selected.contains(&line.leaf_entry_id) {
            groups[index].selected.push(line.leaf_entry_id);
        }
    }
    for line in remaining {
        if let Some(&index) = group_index.get(&line.session_id) {
            if !groups[index].keep.contains(&line.leaf_entry_id) {
                groups[index].keep.push(line.leaf_entry_id);
            }
        }
    }
    let pool = pool(state)?;
    let mut results: Vec<Value> = Vec::with_capacity(groups.len());
    for group in groups {
        let Some(session) = sessions_by_id.get(group.session_id.as_str()).copied() else {
            results.push(json!({
                "sessionId": group.session_id,
                "ok": false,
                "error": "会话不在当前项目里或已经不存在",
            }));
            continue;
        };
        if group.keep.is_empty() {
            match pool.delete_session(&session.file, &session.cwd) {
                Ok(()) => results.push(json!({
                    "sessionId": group.session_id,
                    "ok": true,
                    "mode": "deleted",
                })),
                Err(error) => results.push(json!({
                    "sessionId": group.session_id,
                    "ok": false,
                    "error": error,
                })),
            }
            continue;
        }
        let paused = match pool.pause_session_file_owner_for_rewrite(&session.file) {
            Ok(paused) => paused,
            Err(error) => {
                results.push(json!({
                    "sessionId": group.session_id,
                    "ok": false,
                    "error": error,
                }));
                continue;
            }
        };
        let rewrite = (|| -> Result<&'static str, String> {
            let text = session_file::read_session_text(Path::new(&session.file))?
                .ok_or_else(|| "会话文件不存在".to_string())?;
            let trimmed = chat_graph_delete::trim_session_text(&text, &group.selected, &group.keep)?;
            if trimmed.removed_entries == 0 {
                return Ok("unchanged");
            }
            crate::settings::write_text_atomic(Path::new(&session.file), &trimmed.text)
                .map_err(|error| error.to_string())?;
            Ok("trimmed")
        })();
        if let Some(task_id) = paused {
            if let Err(error) = pool.restart_task(&task_id) {
                log::warn!("restarting task {task_id} after trimming session failed: {error}");
            }
        }
        match rewrite {
            Ok(mode) => results.push(json!({
                "sessionId": group.session_id,
                "ok": true,
                "mode": mode,
            })),
            Err(error) => results.push(json!({
                "sessionId": group.session_id,
                "ok": false,
                "error": error,
            })),
        }
    }
    Ok(json!({ "results": results }))
}

fn compression_command(mode: &str) -> Result<&'static str, String> {
    match mode {
        "auto" => Ok("/compact"),
        "soft" => Ok("/compact soft"),
        "remote" => Ok("/compact remote"),
        "snapcompact" => Ok("/compact snapcompact"),
        "handoff" => Ok("/handoff"),
        _ => Err(format!("不支持的压缩方式：{mode}")),
    }
}

fn compress_chat_graph_lines(
    state: &AppState,
    project_cwd: &Value,
    lines: &Value,
    mode: &Value,
) -> Result<Value, String> {
    let project_cwd = parse_string(project_cwd, "projectCwd", 4096)?;
    let lines = chat_graph_edit::parse_lines(lines)?;
    let mode = parse_string(mode, "mode", 40)?;
    let command = compression_command(&mode)?;
    let scan = index::scan_sessions(&sessions_dir(state));
    let pool = pool(state)?;
    let mut results: Vec<Value> = Vec::with_capacity(lines.len());
    for line in lines {
        let source_session = line.session_id.clone();
        let source_leaf = line.leaf_entry_id.clone();
        let created = match chat_graph_edit::create_derived_session(
            &project_cwd,
            &scan.sessions,
            std::slice::from_ref(&line),
            line.title.as_deref(),
        ) {
            Ok(created) => created,
            Err(error) => {
                results.push(json!({
                    "sessionId": source_session,
                    "leafEntryId": source_leaf,
                    "ok": false,
                    "error": error,
                }));
                continue;
            }
        };
        match pool.compress_session_file(&created.file, &project_cwd, command) {
            Ok(()) => results.push(json!({
                "sessionId": source_session,
                "leafEntryId": source_leaf,
                "ok": true,
                "created": {
                    "sessionId": created.id,
                    "file": created.file,
                    "title": created.title,
                },
            })),
            Err(error) => {
                let _ = std::fs::remove_file(&created.file);
                results.push(json!({
                    "sessionId": source_session,
                    "leafEntryId": source_leaf,
                    "ok": false,
                    "error": error,
                }));
            }
        }
    }
    Ok(json!({ "results": results }))
}

fn share_listed_value<'a>(listed: &'a Value, key: &str) -> Option<&'a Value> {
    listed.get(key).and_then(|entry| entry.get("value"))
}

fn share_store(listed: &Value) -> String {
    share_listed_value(listed, "share.store")
        .and_then(Value::as_str)
        .filter(|store| !store.is_empty())
        .unwrap_or("blob")
        .to_string()
}

/// 确认框要显示的分享设置；`secrets.enabled=off` 时 omp 整个脱敏都不做，`share.redactSecrets` 开着也没用。
fn share_settings_from_listed(listed: &Value) -> Value {
    let server_url = share_listed_value(listed, "share.serverUrl")
        .and_then(Value::as_str)
        .filter(|url| !url.is_empty())
        .unwrap_or("https://my.omp.sh/s");
    let redact = share_listed_value(listed, "share.redactSecrets")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let secrets_off =
        share_listed_value(listed, "secrets.enabled").and_then(Value::as_str) == Some("off");
    json!({
        "serverUrl": server_url,
        "store": share_store(listed),
        "redactSecrets": redact && !secrets_off,
    })
}

fn share_settings(state: &AppState, task_id: &Value) -> Result<Value, String> {
    let id = parse_string(task_id, "taskId", 200)?;
    let cwd = pool(state)?.task_cwd(&id)?;
    let listed = crate::features::omp_config::config_service::config_list(state, Some(&cwd))?;
    Ok(share_settings_from_listed(&listed))
}

/// omp 选存储是 `--gist ? "gist" : share.store`，没有 `--blob`：配置是 gist 而用户没勾时，用全局 `--config <覆盖文件>`
/// （必须放在子命令前）把 share.store 盖成 blob，否则界面说传服务器、实际却传了 gist。
fn share_args(
    session_file: &str,
    gist: bool,
    configured_store: &str,
    overlay: &Path,
) -> Vec<String> {
    if gist {
        vec!["share".into(), session_file.into(), "--gist".into()]
    } else if configured_store == "gist" {
        vec![
            "--config".into(),
            overlay.to_string_lossy().into_owned(),
            "share".into(),
            session_file.into(),
        ]
    } else {
        vec!["share".into(), session_file.into()]
    }
}

fn share_task(state: &AppState, task_id: &Value, gist: &Value) -> Result<Value, String> {
    let id = parse_string(task_id, "taskId", 200)?;
    let gist = parse_bool(gist, "gist")?;
    let pool = pool(state)?;
    let session_file = pool.session_file_of(&id)?.ok_or_else(|| {
        "this task has no session file yet, so there is nothing to share".to_string()
    })?;
    let cwd = pool.task_cwd(&id)?;
    let ready = crate::features::omp_config::omp_ready(state)?;
    // 没勾 gist 时要知道配置的存储是不是 gist（是的话得强制 blob），所以在同一目录下再读一次设置。
    let configured_store = if gist {
        "gist".to_string()
    } else {
        let listed = crate::features::omp_config::config_service::config_list(state, Some(&cwd))?;
        share_store(&listed)
    };
    // 覆盖文件放临时目录，跑完即删。
    let mut scratch: Option<PathBuf> = None;
    let mut overlay = PathBuf::new();
    if !gist && configured_store == "gist" {
        let dir = std::env::temp_dir().join(format!("omp-studio-share-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir)
            .map_err(|error| format!("creating the share config overlay failed: {error}"))?;
        overlay = dir.join("share-blob.yml");
        if let Err(error) = std::fs::write(&overlay, "share:\n  store: blob\n") {
            let _ = std::fs::remove_dir_all(&dir);
            return Err(format!("writing the share config overlay failed: {error}"));
        }
        scratch = Some(dir);
    }
    let args = share_args(&session_file, gist, &configured_store, &overlay);
    let result = crate::features::omp_config::run_omp(
        &ready.path,
        Path::new(&cwd),
        args,
        std::time::Duration::from_secs(120),
    );
    if let Some(dir) = scratch {
        let _ = std::fs::remove_dir_all(dir);
    }
    let output = result?;
    if output.code != 0 {
        let stderr = output.stderr_text();
        let message = share_error_message(&stderr);
        return Err(if message.is_empty() {
            format!("omp share exited with code {}", output.code)
        } else {
            message
        });
    }
    let text = output.stdout_text();
    let (url, gist_url) = parse_share_output(&text);
    Ok(json!({ "url": url, "gistUrl": gist_url, "text": text }))
}

// 分叉和就地回溯要起 omp 进程（`--fork`）并在进程里驱动 `/tree`，任务池（tasks/pool.rs、tasks/runner.rs）
// 还没有这些接口；这个切片只拥有 history 模块，不能安全地自己起进程、改任务表。先明确报"不支持"，不伪造结果。
fn fork_task(
    state: &AppState,
    task_id: &Value,
    entry_id: &Value,
    mode: &Value,
) -> Result<Value, String> {
    let id = parse_string(task_id, "taskId", 200)?;
    let entry_id = parse_optional_string(entry_id, "entryId", 200)?;
    let mode = parse_fork_mode(mode)?;
    let (task, text) = pool(state)?.fork_task(&id, entry_id.as_deref(), &mode)?;
    Ok(json!({ "task": task, "text": text }))
}

fn fork_session(
    state: &AppState,
    session_id: &Value,
    entry_id: &Value,
    mode: &Value,
) -> Result<Value, String> {
    let session_id = parse_string(session_id, "sessionId", 200)?;
    let entry_id = parse_optional_string(entry_id, "entryId", 200)?;
    let mode = parse_fork_mode(mode)?;
    let session = find_live_session(state, &session_id)?;
    let pool = pool(state)?;
    let task = pool.resume_session(
        &session.file,
        &session.cwd,
        session.title.as_deref(),
        session.modified_at,
    )?;
    let task_id = task
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| "the restored task has no id".to_string())?
        .to_string();
    let (task, text) = pool.fork_task(&task_id, entry_id.as_deref(), &mode)?;
    Ok(json!({ "task": task, "text": text }))
}

fn branch_task(
    state: &AppState,
    task_id: &Value,
    entry_id: &Value,
    summarize: &Value,
    include: &Value,
) -> Result<Value, String> {
    let id = parse_string(task_id, "taskId", 200)?;
    let entry_id = parse_string(entry_id, "entryId", 200)?;
    let summarize = parse_optional_bool(summarize, "summarize")?.unwrap_or(false);
    let include = parse_optional_bool(include, "include")?.unwrap_or(false);
    let (text, summarized) = pool(state)?.branch_task(&id, &entry_id, include, summarize)?;
    Ok(json!({ "text": text, "summarized": summarized }))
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
        "deleteSession" => delete_session(state, &at(args, 0)),
        "revealProject" => reveal_project(app, state, &at(args, 0)),
        "revealTaskSession" => reveal_task_session(app, state, &at(args, 0)),
        "getTaskSessionRef" => get_task_session_ref(state, &at(args, 0)),
        "getSessionModelUsage" => get_session_model_usage(state, &at(args, 0)),
        // ── 会话信息、请求记录、分享 ──
        "getTaskPlan" => get_task_plan(state, &at(args, 0)),
        "getTaskSessionInfo" => get_task_session_info(state, &at(args, 0)),
        "getTaskSessionTrace" => get_task_session_trace(state, &at(args, 0), &at(args, 1)),
        "getShareSettings" => share_settings(state, &at(args, 0)),
        "shareTask" => share_task(state, &at(args, 0), &at(args, 1)),
        // ── 会话树、压缩前历史、项目会话图 ──
        "getSessionTree" => get_session_tree(state, &at(args, 0)),
        "getTspFigureSources" => get_tsp_figure_sources(state, &at(args, 0), &at(args, 1)),
        "getTspSessionExtras" => get_tsp_session_extras(state, &at(args, 0)),
        "getTspSubagentRecord" => get_tsp_subagent_record(state, &at(args, 0), &at(args, 1)),
        "getPreCompactionHistory" => get_pre_compaction_history(state, &at(args, 0)),
        "getProjectChatGraph" => get_project_chat_graph(state, &at(args, 0)),
        "mergeChatGraphLines" => {
            merge_chat_graph_lines(state, &at(args, 0), &at(args, 1), &at(args, 2))
        }
        "compressChatGraphLines" => {
            compress_chat_graph_lines(state, &at(args, 0), &at(args, 1), &at(args, 2))
        }
        "deleteChatGraphLines" => {
            delete_chat_graph_lines(state, &at(args, 0), &at(args, 1), &at(args, 2))
        }
        "labelTreeEntry" => label_tree_entry(state, &at(args, 0), &at(args, 1), &at(args, 2)),
        "forkTask" => fork_task(state, &at(args, 0), &at(args, 1), &at(args, 2)),
        "forkSession" => fork_session(state, &at(args, 0), &at(args, 1), &at(args, 2)),
        "branchTask" => branch_task(
            state,
            &at(args, 0),
            &at(args, 1),
            &at(args, 2),
            &at(args, 3),
        ),
        _ => return None,
    };
    Some(result)
}

fn is_http_url(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    (lower.starts_with("http://") && value.len() > "http://".len())
        || (lower.starts_with("https://") && value.len() > "https://".len())
}

/// `omp share` 成功输出里的链接：整行必须是 `Share URL:` / `Gist URL:` + 一个 http(s) 链接（没有空白），第一个生效。
/// 这个值会交给 shell.openExternal，所以只认 http(s)。
fn parse_share_output(text: &str) -> (Option<String>, Option<String>) {
    let mut url: Option<String> = None;
    let mut gist_url: Option<String> = None;
    for line in text.lines() {
        let Some((label, value)) = line.split_once(':') else {
            continue;
        };
        let label = label.trim();
        let value = value.trim();
        if value.is_empty() || value.chars().any(char::is_whitespace) || !is_http_url(value) {
            continue;
        }
        if label.eq_ignore_ascii_case("share url") {
            url.get_or_insert_with(|| value.to_string());
        } else if label.eq_ignore_ascii_case("gist url") {
            gist_url.get_or_insert_with(|| value.to_string());
        }
    }
    (url, gist_url)
}

/// 失败时给界面的那一句：优先 stderr 里第一条 `^error:` 行（去掉前缀），否则最后一个非空行；最多 400 个 UTF-16 单位。
fn share_error_message(stderr: &str) -> String {
    let lines: Vec<&str> = stderr
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    let picked = lines
        .iter()
        .find(|line| {
            line.get(..6)
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case("error:"))
        })
        .or_else(|| lines.last())
        .copied()
        .unwrap_or_default();
    let message = match picked.get(..6) {
        Some(prefix) if prefix.eq_ignore_ascii_case("error:") => picked[6..].trim_start(),
        _ => picked,
    };
    take_utf16(message, 400)
}

fn take_utf16(text: &str, max_units: usize) -> String {
    let mut units = 0;
    let mut out = String::new();
    for ch in text.chars() {
        let width = ch.len_utf16();
        if units + width > max_units {
            break;
        }
        units += width;
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod share_tests {
    use super::{parse_share_output, share_args, share_error_message, share_settings_from_listed};
    use serde_json::json;
    use std::path::Path;

    #[test]
    fn share_settings_treat_secrets_off_as_unredacted() {
        let settings = share_settings_from_listed(&json!({
            "share.serverUrl": { "value": "https://example.test/s" },
            "share.store": { "value": "gist" },
            "share.redactSecrets": { "value": true },
            "secrets.enabled": { "value": "off" }
        }));
        assert_eq!(settings["serverUrl"], "https://example.test/s");
        assert_eq!(settings["store"], "gist");
        assert_eq!(settings["redactSecrets"], false);

        let defaults = share_settings_from_listed(&json!({}));
        assert_eq!(defaults["serverUrl"], "https://my.omp.sh/s");
        assert_eq!(defaults["store"], "blob");
        assert_eq!(defaults["redactSecrets"], true);
    }

    #[test]
    fn share_args_force_blob_only_when_not_gist_and_store_is_gist() {
        let overlay = Path::new("/tmp/share-blob.yml");
        assert_eq!(
            share_args("/s/session.jsonl", true, "blob", overlay),
            vec!["share", "/s/session.jsonl", "--gist"]
        );
        assert_eq!(
            share_args("/s/session.jsonl", false, "gist", overlay),
            vec![
                "--config",
                "/tmp/share-blob.yml",
                "share",
                "/s/session.jsonl"
            ]
        );
        assert_eq!(
            share_args("/s/session.jsonl", false, "blob", overlay),
            vec!["share", "/s/session.jsonl"]
        );
    }

    #[test]
    fn parses_share_links() {
        let (url, gist) = parse_share_output(
            "Share URL: https://my.omp.sh/s/abc#key\nGist URL: https://gist.github.com/x\n",
        );
        assert_eq!(url.as_deref(), Some("https://my.omp.sh/s/abc#key"));
        assert_eq!(gist.as_deref(), Some("https://gist.github.com/x"));
        let (none, _) = parse_share_output("Share URL: file:///x\n");
        assert_eq!(none, None);
    }

    #[test]
    fn rejects_embedded_whitespace_and_keeps_first_link() {
        let (url, gist) = parse_share_output(
            "  share url :  HTTPS://first\nShare URL: https://second\nGist URL: https://gist.example/x extra\n",
        );
        assert_eq!(url.as_deref(), Some("HTTPS://first"));
        assert_eq!(gist, None);
    }

    #[test]
    fn extracts_error_line_then_last_line() {
        assert_eq!(
            share_error_message("noise\n  error:   boom  \nmore"),
            "boom"
        );
        assert_eq!(share_error_message("first\nlast line"), "last line");
        // 只有行首的 error: 被剥掉；中间的冒号保留。
        assert_eq!(
            share_error_message("error:Share upload to https://x failed: nope"),
            "Share upload to https://x failed: nope"
        );
    }

    #[test]
    fn truncates_to_400_utf16_units() {
        let emoji = "\u{1f600}".repeat(300);
        let message = share_error_message(&format!("error: {emoji}"));
        assert_eq!(message.encode_utf16().count(), 400);
    }
}

#[cfg(test)]
mod chat_graph_edit_tests {
    use super::compression_command;

    #[test]
    fn maps_every_supported_chat_graph_compression_mode() {
        assert_eq!(compression_command("auto").unwrap(), "/compact");
        assert_eq!(compression_command("soft").unwrap(), "/compact soft");
        assert_eq!(compression_command("remote").unwrap(), "/compact remote");
        assert_eq!(
            compression_command("snapcompact").unwrap(),
            "/compact snapcompact"
        );
        assert_eq!(compression_command("handoff").unwrap(), "/handoff");
        assert!(compression_command("unknown").is_err());
    }
}

fn get_tsp_subagent_record(
    state: &AppState,
    task_id: &Value,
    name: &Value,
) -> Result<Value, String> {
    let task_id = parse_string(task_id, "taskId", 200)?;
    let name = parse_string(name, "name", 128)?;
    if !crate::tsp::subagent_revival::is_agent_name(&name) {
        return Err("name 不是合法的子代理名".into());
    }
    let files = pool(state)?.runner(&task_id)?.candidate_session_files();
    Ok(subagent::record(&files, &name))
}

fn get_tsp_figure_sources(
    state: &AppState,
    task_id: &Value,
    signature: &Value,
) -> Result<Value, String> {
    let task_id = parse_string(task_id, "taskId", 200)?;
    let signature = parse_string(signature, "signature", 200_000)?;
    let Some(file) = pool(state)?.session_file_of(&task_id)? else {
        return Ok(Value::Null);
    };
    Ok(
        match crate::tsp::session_files::session_figure_sources(Path::new(&file), &signature)? {
            Some(svgs) => json!(svgs),
            None => Value::Null,
        },
    )
}

fn get_tsp_session_extras(state: &AppState, task_id: &Value) -> Result<Value, String> {
    let task_id = parse_string(task_id, "taskId", 200)?;
    let pool = pool(state)?;
    let model_names = pool.session_model_display_names(&task_id);
    let Some(file) = pool.session_file_of(&task_id)? else {
        return Ok(json!({ "turns": [], "calls": [], "modelNames": model_names }));
    };
    // 每轮脚注、每次助手调用的模型 / 思考档位由会话文件的增量读取器累加；和 TSP 快照同一份缓存。
    let snapshot = crate::tsp::session_files::read_session_snapshot(Path::new(&file))?;
    Ok(json!({
        "turns": snapshot.extras,
        "calls": snapshot.calls,
        "modelNames": model_names,
    }))
}
