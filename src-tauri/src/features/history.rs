// 会话历史：omp 的会话目录建索引（history/ 子模块），恢复会话交给任务池；会话树、压缩前历史、项目会话图只读会话文件。
// 变更在 history/mutations.rs：删除会话（移进回收站、清置顶）和给会话树条目追加标签；分叉 / 回溯还没接。
// 参数一律是未知值，先校验再用（和 Electron 版 src/main/ipc/history-handlers.ts、session-info-handlers.ts 对齐）。
mod chat_graph;
mod index;
mod mutations;
mod pins;
mod session_file;
pub(crate) mod subagent;
mod session_header;
pub(crate) mod session_tree;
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

fn parse_optional_string(value: &Value, name: &str, max_chars: usize) -> Result<Option<String>, String> {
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
            if text.chars().count() > 200 {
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
        Some(mode @ ("before-user" | "after-answer" | "before-entry" | "at-entry")) => Ok(mode.to_string()),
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

/// 删除一条历史会话：挂在任务上的拒绝（任务有自己的 omp 进程，删除要经 omp 的 `/delete`，这个移植版还没接）；
/// 没挂的移进系统回收站，并清掉 `session-pins.json` 里的置顶。文件已经不在时什么也不做。
fn delete_session(state: &AppState, session_id: &Value) -> Result<Value, String> {
    let session_id = parse_string(session_id, "sessionId", 200)?;
    let session = find_session(state, &session_id)?;
    if let Some(task_id) = pool(state)?.task_for_session(&session.file) {
        return Err(format!(
            "这个会话正挂在任务 {task_id} 上；请先关闭或删除那个任务"
        ));
    }
    mutations::delete_session_file(
        Path::new(&session.file),
        &agent_dir(state),
        &session.id,
        |file| {
            trash::delete(file).map_err(|error| {
                format!("moving {} to the trash failed: {error}", file.display())
            })
        },
    )?;
    Ok(Value::Null)
}

/// 给会话树条目打标签：直接往任务的会话文件末尾追加 `label` 条目（和 omp `/tree` 写的形状一致）。
fn label_tree_entry(
    state: &AppState,
    task_id: &Value,
    entry_id: &Value,
    label: &Value,
) -> Result<Value, String> {
    let task_id = parse_string(task_id, "taskId", 200)?;
    let entry_id = parse_string(entry_id, "entryId", 200)?;
    let label = parse_label(label)?;
    let Some(file) = pool(state)?.session_file_of(&task_id)? else {
        return Err("这个任务还没有会话文件".to_string());
    };
    mutations::append_label_entry(Path::new(&file), &entry_id, label.as_deref())?;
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

fn get_task_session_trace(state: &AppState, task_id: &Value, refresh: &Value) -> Result<Value, String> {
    let task_id = parse_string(task_id, "taskId", 200)?;
    let refresh = parse_bool(refresh, "refresh")?;
    let file = pool(state)?.session_file_of(&task_id)?;
    if refresh {
        if let Ok(ready) = crate::features::omp_config::omp_ready(state) {
            let _ = crate::features::omp_config::run_omp(
                &ready.path,
                &state.paths.user_data.join("service"),
                vec!["stats".into(), "--json".into()],
                std::time::Duration::from_secs(120),
            );
        }
    }
    crate::features::stats::session_trace(state, file.as_deref().unwrap_or_default())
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

fn share_settings(state: &AppState, task_id: &Value) -> Result<Value, String> {
    let id = parse_string(task_id, "taskId", 200)?;
    let cwd = pool(state)?.task_cwd(&id)?;
    let listed = crate::features::omp_config::config_service::config_list(state, Some(&cwd))?;
    let value = |key: &str| listed.get(key).and_then(|entry| entry.get("value"));
    let server_url = value("share.serverUrl")
        .and_then(Value::as_str)
        .filter(|url| !url.is_empty())
        .unwrap_or("https://my.omp.sh/s");
    let store = value("share.store")
        .and_then(Value::as_str)
        .filter(|store| !store.is_empty())
        .unwrap_or("blob");
    let redact = value("share.redactSecrets").and_then(Value::as_bool).unwrap_or(true);
    Ok(json!({ "serverUrl": server_url, "store": store, "redactSecrets": redact }))
}

fn share_task(state: &AppState, task_id: &Value, gist: &Value) -> Result<Value, String> {
    let id = parse_string(task_id, "taskId", 200)?;
    let gist = parse_bool(gist, "gist")?;
    let pool = pool(state)?;
    let session_file = pool
        .session_file_of(&id)?
        .ok_or_else(|| "this task has no session file yet, so there is nothing to share".to_string())?;
    let cwd = pool.task_cwd(&id)?;
    let ready = crate::features::omp_config::omp_ready(state)?;
    let mut args = vec!["share".to_string(), session_file, ];
    if gist {
        args.push("--gist".into());
    }
    let output = crate::features::omp_config::run_omp(
        &ready.path,
        Path::new(&cwd),
        args,
        std::time::Duration::from_secs(120),
    )?;
    if output.code != 0 {
        let stderr = output.stderr_text();
        let lines: Vec<&str> = stderr
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .collect();
        let picked = lines
            .iter()
            .find(|line| line.to_ascii_lowercase().starts_with("error:"))
            .or_else(|| lines.last())
            .copied()
            .unwrap_or_default();
        let message = picked
            .trim_start_matches(|ch: char| ch != ':')
            .trim_start_matches(':')
            .trim()
            .chars()
            .take(400)
            .collect::<String>();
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
fn fork_task(state: &AppState, task_id: &Value, entry_id: &Value, mode: &Value) -> Result<Value, String> {
    let id = parse_string(task_id, "taskId", 200)?;
    let entry_id = parse_optional_string(entry_id, "entryId", 200)?;
    let mode = parse_fork_mode(mode)?;
    let (task, text) = pool(state)?.fork_task(&id, entry_id.as_deref(), &mode)?;
    Ok(json!({ "task": task, "text": text }))
}

fn fork_session(state: &AppState, session_id: &Value, entry_id: &Value, mode: &Value) -> Result<Value, String> {
    let session_id = parse_string(session_id, "sessionId", 200)?;
    let entry_id = parse_optional_string(entry_id, "entryId", 200)?;
    let mode = parse_fork_mode(mode)?;
    let session = find_live_session(state, &session_id)?;
    let pool = pool(state)?;
    let task = pool.resume_session(&session.file, &session.cwd, session.title.as_deref(), session.modified_at)?;
    let task_id = task
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| "the restored task has no id".to_string())?
        .to_string();
    for _ in 0..100 {
        if pool.runner(&task_id)?.status() == "idle" {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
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
    let _ = parse_optional_bool(include, "include")?;
    let (text, summarized) = pool(state)?.branch_task(&id, &entry_id, summarize)?;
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
        "labelTreeEntry" => label_tree_entry(state, &at(args, 0), &at(args, 1), &at(args, 2)),
        "forkTask" => fork_task(state, &at(args, 0), &at(args, 1), &at(args, 2)),
        "forkSession" => fork_session(state, &at(args, 0), &at(args, 1), &at(args, 2)),
        "branchTask" => branch_task(state, &at(args, 0), &at(args, 1), &at(args, 2), &at(args, 3)),
        _ => return None,
    };
    Some(result)
}

fn parse_share_output(text: &str) -> (Option<String>, Option<String>) {
    let mut url: Option<String> = None;
    let mut gist_url: Option<String> = None;
    for line in text.lines() {
        let Some((label, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        if !(value.starts_with("http://") || value.starts_with("https://")) {
            continue;
        }
        match label.trim().to_ascii_lowercase().as_str() {
            "share url" => url.get_or_insert_with(|| value.to_string()),
            "gist url" => gist_url.get_or_insert_with(|| value.to_string()),
            _ => continue,
        };
    }
    (url, gist_url)
}

#[cfg(test)]
mod share_tests {
    use super::parse_share_output;

    #[test]
    fn parses_share_links() {
        let (url, gist) = parse_share_output("Share URL: https://my.omp.sh/s/abc#key\nGist URL: https://gist.github.com/x\n");
        assert_eq!(url.as_deref(), Some("https://my.omp.sh/s/abc#key"));
        assert_eq!(gist.as_deref(), Some("https://gist.github.com/x"));
        let (none, _) = parse_share_output("Share URL: file:///x\n");
        assert_eq!(none, None);
    }
}

fn get_tsp_subagent_record(state: &AppState, task_id: &Value, name: &Value) -> Result<Value, String> {
    let task_id = parse_string(task_id, "taskId", 200)?;
    let name = parse_string(name, "name", 200)?;
    let file = pool(state)?.session_file_of(&task_id)?;
    Ok(subagent::record(file.as_deref(), &name))
}

fn get_tsp_figure_sources(state: &AppState, task_id: &Value, signature: &Value) -> Result<Value, String> {
    let task_id = parse_string(task_id, "taskId", 200)?;
    let signature = parse_string(signature, "signature", 200_000)?;
    let Some(file) = pool(state)?.session_file_of(&task_id)? else {
        return Ok(Value::Null);
    };
    let Ok(mut handle) = std::fs::File::open(&file) else {
        return Ok(Value::Null);
    };
    use std::io::{Read, Seek, SeekFrom};
    let size = handle.metadata().map(|meta| meta.len()).unwrap_or(0);
    let max = 8 * 1024 * 1024;
    let start = size.saturating_sub(max);
    if start > 0 {
        handle.seek(SeekFrom::Start(start)).map_err(|error| error.to_string())?;
    }
    let mut bytes = Vec::new();
    handle.read_to_end(&mut bytes).map_err(|error| error.to_string())?;
    let text = String::from_utf8_lossy(&bytes);
    let text = if start > 0 {
        text.split_once('\n').map(|(_, rest)| rest).unwrap_or("")
    } else {
        &text
    };
    Ok(match figure_sources_in_session(text, &signature) {
        Some(svgs) => json!(svgs),
        None => Value::Null,
    })
}

fn figure_sources_in_session(text: &str, signature: &str) -> Option<Vec<String>> {
    for line in text.lines() {
        let Ok(entry) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if entry.get("type").and_then(Value::as_str) != Some("message") {
            continue;
        }
        let Some(message) = entry.get("message") else {
            continue;
        };
        if message.get("role").and_then(Value::as_str) != Some("assistant") {
            continue;
        }
        let mut content = String::new();
        match message.get("content") {
            Some(Value::String(value)) => content.push_str(value),
            Some(Value::Array(parts)) => {
                for part in parts {
                    if part.get("type").and_then(Value::as_str) == Some("text") {
                        if let Some(value) = part.get("text").and_then(Value::as_str) {
                            if !content.is_empty() {
                                content.push('\n');
                            }
                            content.push_str(value);
                        }
                    }
                }
            }
            _ => continue,
        }
        let split = crate::tsp::figures::split_svg_fences(&content);
        if crate::tsp::figures::figure_signature(&split.segments) == signature {
            return Some(split.svgs);
        }
    }
    None
}

#[cfg(test)]
mod figure_tests {
    use super::figure_sources_in_session;

    #[test]
    fn finds_svg_sources_by_signature() {
        let line = serde_json::json!({
            "type": "message",
            "message": { "role": "assistant", "content": [
                { "type": "text", "text": "before\n```svg\n<svg/>\n```\nafter" }
            ] }
        });
        let text = format!("{line}\n");
        assert_eq!(
            figure_sources_in_session(&text, "before\u{0}after"),
            Some(vec!["<svg/>".to_string()])
        );
        assert_eq!(figure_sources_in_session(&text, "other"), None);
    }
}

fn get_tsp_session_extras(state: &AppState, task_id: &Value) -> Result<Value, String> {
    let task_id = parse_string(task_id, "taskId", 200)?;
    let Some(file) = pool(state)?.session_file_of(&task_id)? else {
        return Ok(json!({ "turns": [] }));
    };
    let Ok(text) = std::fs::read_to_string(&file) else {
        return Ok(json!({ "turns": [] }));
    };
    Ok(session_extras_in_session(&text))
}

fn session_extras_in_session(text: &str) -> Value {
    let mut turns: Vec<Value> = Vec::new();
    let mut user_at: Option<f64> = None;
    let mut input = 0.0;
    let mut output = 0.0;
    let mut cost = 0.0;
    let mut cache_read = 0.0;
    let mut cache_write = 0.0;
    let finite = |value: Option<&Value>| value.and_then(Value::as_f64).filter(|number| number.is_finite()).unwrap_or(0.0);
    for line in text.lines() {
        let Ok(entry) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if entry.get("type").and_then(Value::as_str) != Some("message") {
            continue;
        }
        let Some(message) = entry.get("message") else {
            continue;
        };
        let timestamp = finite(message.get("timestamp"));
        match message.get("role").and_then(Value::as_str) {
            Some("user") if message.get("attribution").and_then(Value::as_str) != Some("agent") => {
                turns.push(Value::Null);
                user_at = (timestamp > 0.0).then_some(timestamp);
                input = 0.0; output = 0.0; cost = 0.0; cache_read = 0.0; cache_write = 0.0;
                continue;
            }
            Some("developer") if message.get("synthetic").and_then(Value::as_bool) == Some(true) => {
                user_at = if message.get("userInitiated").and_then(Value::as_bool) == Some(true) && timestamp > 0.0 { Some(timestamp) } else { None };
                input = 0.0; output = 0.0; cost = 0.0; cache_read = 0.0; cache_write = 0.0;
                continue;
            }
            Some("assistant") => {}
            _ => continue,
        }
        let usage = message.get("usage");
        let orchestration = usage.and_then(|usage| usage.get("orchestration"));
        let usage_cost = usage.and_then(|usage| usage.get("cost")).and_then(|cost| cost.get("total"));
        input += finite(usage.and_then(|usage| usage.get("input")))
            + finite(usage.and_then(|usage| usage.get("cacheWrite")))
            + finite(orchestration.and_then(|orchestration| orchestration.get("input")));
        output += finite(usage.and_then(|usage| usage.get("output")))
            + finite(orchestration.and_then(|orchestration| orchestration.get("output")));
        cost += finite(usage_cost);
        cache_read += finite(usage.and_then(|usage| usage.get("cacheRead")));
        cache_write += finite(usage.and_then(|usage| usage.get("cacheWrite")));
        if message.get("stopReason").and_then(Value::as_str) == Some("toolUse") {
            continue;
        }
        if let Some(last) = turns.last_mut() {
            if input + output > 0.0 || cost > 0.0 {
                let completed_at = finite(message.get("completedAt"));
                let elapsed = user_at.filter(|user_at| completed_at > 0.0).map(|user_at| (completed_at - user_at).round()).filter(|elapsed| *elapsed > 0.0);
                *last = json!({
                    "elapsedMs": elapsed,
                    "completedAt": (completed_at > 0.0).then_some(completed_at),
                    "input": input,
                    "output": output,
                    "cost": cost,
                    "cacheRead": cache_read,
                    "cacheWrite": cache_write,
                });
            }
        }
        input = 0.0; output = 0.0; cost = 0.0; cache_read = 0.0; cache_write = 0.0;
    }
    json!({ "turns": turns })
}

#[cfg(test)]
mod extras_tests {
    use super::session_extras_in_session;

    #[test]
    fn accumulates_turn_footers() {
        let user = serde_json::json!({ "type": "message", "message": { "role": "user", "timestamp": 1000 } });
        let tool = serde_json::json!({ "type": "message", "message": { "role": "assistant", "stopReason": "toolUse", "usage": { "input": 5, "output": 2, "cacheRead": 1, "cacheWrite": 3, "cost": { "total": 0.5 } } } });
        let done = serde_json::json!({ "type": "message", "message": { "role": "assistant", "completedAt": 2500, "usage": { "input": 7, "output": 4, "cacheRead": 2, "cacheWrite": 1, "cost": { "total": 0.25 } } } });
        let text = format!("{user}\n{tool}\n{done}\n");
        let parsed = session_extras_in_session(&text);
        let turns = parsed.get("turns").and_then(serde_json::Value::as_array).unwrap();
        assert_eq!(turns.len(), 1);
        let footer = turns[0].as_object().unwrap();
        assert_eq!(footer["input"].as_f64(), Some(16.0));
        assert_eq!(footer["output"].as_f64(), Some(6.0));
        assert_eq!(footer["cost"].as_f64(), Some(0.75));
        assert_eq!(footer["cacheRead"].as_f64(), Some(3.0));
        assert_eq!(footer["cacheWrite"].as_f64(), Some(4.0));
        assert_eq!(footer["elapsedMs"].as_f64(), Some(1500.0));
        assert_eq!(footer["completedAt"].as_f64(), Some(2500.0));
    }
}
