// 设置 → 会话管理：统一盘点 omp 会话目录里的主会话、回溯旧版本、隐藏项目会话、空壳会话和附属记录。
// 主会话文件由 history::index 解析（同一份缓存）；附属目录按包在会话旁边的同名目录统计。
// 删除主会话经 TaskPool（omp 自己的 /delete）；孤立附属目录移到系统回收站（trash crate）；
// 项目恢复 / 回溯旧版本恢复只改 Studio 自己的 tasks.json。
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::{json, Value};
use tauri::AppHandle;
use tauri_plugin_opener::OpenerExt;

use crate::commands::arg;
use crate::features::history::index::{self, IndexedSession};
use crate::state::AppState;
use crate::tasks::registry::{path_key, Project};

const AUXILIARY_KINDS: [&str; 6] = ["subagent", "changes", "local", "blobs", "btw", "other"];

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or_default()
}

fn mtime_ms(metadata: &std::fs::Metadata) -> i64 {
    metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or_default()
}

#[derive(Clone, Copy, Debug, Default)]
struct AuxStats {
    files: [u64; 6],
    bytes: [u64; 6],
}

impl AuxStats {
    fn add_file(&mut self, kind: usize, size: u64) {
        self.files[kind] += 1;
        self.bytes[kind] += size;
    }

    fn add_stats(&mut self, other: &AuxStats) {
        for kind in 0..6 {
            self.files[kind] += other.files[kind];
            self.bytes[kind] += other.bytes[kind];
        }
    }

    fn total_files(&self) -> u64 {
        self.files.iter().sum()
    }

    fn total_bytes(&self) -> u64 {
        self.bytes.iter().sum()
    }

    fn categories(&self) -> Vec<AuxiliaryCategory> {
        AUXILIARY_KINDS
            .iter()
            .enumerate()
            .map(|(kind, name)| AuxiliaryCategory {
                kind: (*name).to_string(),
                file_count: self.files[kind],
                bytes: self.bytes[kind],
            })
            .collect()
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AuxiliaryCategory {
    kind: String,
    file_count: u64,
    bytes: u64,
}

fn walk_auxiliary_tree(dir: &Path, stats: &mut AuxStats, kind: usize) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_dir() {
            walk_auxiliary_tree(&entry.path(), stats, kind);
        } else {
            let size = entry.metadata().map(|metadata| metadata.len()).unwrap_or(0);
            stats.add_file(kind, size);
        }
    }
}

/// 统计一个会话旁边的同名目录：子代理记录（顶层 <名字>.jsonl / .md）、变更追踪（changes.jsonl）、
/// local/（local:// 挂载与工具日志）、blobs/（附件与二进制缓存）、btw-history/（旁路提问历史）、其他。
fn collect_auxiliary(dir: &Path) -> AuxStats {
    let mut stats = AuxStats::default();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return stats;
    };
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_dir() {
            let name = entry.file_name();
            let kind = match name.to_string_lossy().as_ref() {
                "local" => 2,
                "blobs" => 3,
                "btw-history" => 4,
                _ => 5,
            };
            walk_auxiliary_tree(&entry.path(), &mut stats, kind);
        } else if file_type.is_file() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let kind = if name == "changes.jsonl" {
                1
            } else if name.ends_with(".jsonl") || name.ends_with(".md") {
                0
            } else {
                5
            };
            let size = entry.metadata().map(|metadata| metadata.len()).unwrap_or(0);
            stats.add_file(kind, size);
        } else if let Ok(metadata) = entry.metadata() {
            // 符号链接等特殊项不递归，按其他文件计入，避免越出会话目录。
            stats.add_file(5, metadata.len());
        }
    }
    stats
}

fn sidecar_dir_for(file: &str) -> Option<PathBuf> {
    let path = Path::new(file);
    let name = path.file_name()?.to_str()?;
    let stem = name.strip_suffix(".jsonl")?;
    Some(path.parent()?.join(stem))
}

#[derive(Default)]
struct LinkInfo {
    id: String,
    title: Option<String>,
    project_id: Option<String>,
    session_file: Option<String>,
    archived: bool,
    left_files: Vec<String>,
}

fn parse_links(values: &[Value]) -> Vec<LinkInfo> {
    values
        .iter()
        .filter_map(|value| {
            let id = value.get("id")?.as_str()?.to_string();
            Some(LinkInfo {
                id,
                title: value
                    .get("title")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                project_id: value
                    .get("projectId")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                session_file: value
                    .get("sessionFile")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                archived: value
                    .get("archived")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                left_files: value
                    .get("leftSessionFiles")
                    .and_then(Value::as_array)
                    .map(|list| {
                        list.iter()
                            .filter_map(Value::as_str)
                            .filter(|file| !file.is_empty())
                            .map(str::to_owned)
                            .collect()
                    })
                    .unwrap_or_default(),
            })
        })
        .collect()
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ManagedSession {
    session_id: String,
    title: Option<String>,
    cwd: String,
    session_file: String,
    modified_at: i64,
    size_bytes: u64,
    kind: String,
    archived: bool,
    task_id: Option<String>,
    task_title: Option<String>,
    left_task_id: Option<String>,
    left_task_title: Option<String>,
    project_id: Option<String>,
    project_name: Option<String>,
    project_path: Option<String>,
    project_hidden: bool,
    auxiliary_file_count: u64,
    auxiliary_bytes: u64,
    can_delete: bool,
    can_restore_project: bool,
    can_restore_history: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct HiddenProject {
    project_id: String,
    name: String,
    path: String,
    session_count: u64,
    bytes: u64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct OrphanArtifact {
    artifact_key: String,
    name: String,
    modified_at: i64,
    file_count: u64,
    bytes: u64,
    categories: Vec<AuxiliaryCategory>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct StorageSummary {
    main_count: u64,
    main_bytes: u64,
    attached_aux_file_count: u64,
    attached_aux_bytes: u64,
    orphan_dir_count: u64,
    orphan_aux_file_count: u64,
    orphan_aux_bytes: u64,
    total_bytes: u64,
    skipped_count: u64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Snapshot {
    sessions_dir: String,
    scanned_at: i64,
    summary: StorageSummary,
    hidden_projects: Vec<HiddenProject>,
    sessions: Vec<ManagedSession>,
    attached_auxiliary: Vec<AuxiliaryCategory>,
    orphan_artifacts: Vec<OrphanArtifact>,
}

fn collect_orphan_artifacts(sessions_dir: &Path) -> Vec<OrphanArtifact> {
    let mut artifacts = Vec::new();
    let Ok(buckets) = std::fs::read_dir(sessions_dir) else {
        return artifacts;
    };
    for bucket in buckets.flatten() {
        let Ok(bucket_type) = bucket.file_type() else {
            continue;
        };
        if !bucket_type.is_dir() {
            continue;
        }
        let bucket_path = bucket.path();
        let bucket_name = bucket.file_name().to_string_lossy().into_owned();
        let Ok(children) = std::fs::read_dir(&bucket_path) else {
            continue;
        };
        for child in children.flatten() {
            let Ok(child_type) = child.file_type() else {
                continue;
            };
            if !child_type.is_dir() {
                continue;
            }
            let name = child.file_name().to_string_lossy().into_owned();
            // omp 的附属目录和主会话文件同名（<stem>/ 与 <stem>.jsonl）；旁边没有主会话文件就是孤立目录。
            if bucket_path.join(format!("{name}.jsonl")).is_file() {
                continue;
            }
            let path = child.path();
            let stats = collect_auxiliary(&path);
            let modified_at = std::fs::metadata(&path)
                .map(|meta| mtime_ms(&meta))
                .unwrap_or(0);
            artifacts.push(OrphanArtifact {
                artifact_key: format!("{bucket_name}/{name}"),
                name,
                modified_at,
                file_count: stats.total_files(),
                bytes: stats.total_bytes(),
                categories: stats.categories(),
            });
        }
    }
    artifacts.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.name.cmp(&b.name)));
    artifacts
}

fn build_snapshot(
    sessions_dir: &Path,
    sessions: &[IndexedSession],
    skipped: usize,
    projects: &[Project],
    links: &[Value],
) -> Snapshot {
    let parsed_links = parse_links(links);
    let project_by_id: HashMap<&str, usize> = projects
        .iter()
        .enumerate()
        .map(|(index, project)| (project.id.as_str(), index))
        .collect();
    let project_by_cwd: HashMap<String, usize> = projects
        .iter()
        .enumerate()
        .map(|(index, project)| (path_key(&project.path), index))
        .collect();
    let mut link_by_file: HashMap<String, usize> = HashMap::new();
    let mut left_owner_by_file: HashMap<String, usize> = HashMap::new();
    for (index, link) in parsed_links.iter().enumerate() {
        if let Some(file) = &link.session_file {
            link_by_file.entry(path_key(file)).or_insert(index);
        }
        for left in &link.left_files {
            left_owner_by_file.entry(path_key(left)).or_insert(index);
        }
    }

    let mut attached_auxiliary = AuxStats::default();
    let mut main_bytes = 0u64;
    let mut rows = Vec::with_capacity(sessions.len());

    for session in sessions {
        let file_key = path_key(&session.file);
        let current_link = link_by_file
            .get(&file_key)
            .map(|index| &parsed_links[*index]);
        let left_owner = left_owner_by_file
            .get(&file_key)
            .map(|index| &parsed_links[*index]);
        let is_left = left_owner.is_some() && current_link.is_none();
        let empty = session.title.is_none() && session.first_prompt.is_none();

        let auxiliary = sidecar_dir_for(&session.file)
            .filter(|dir| dir.is_dir())
            .map(|dir| collect_auxiliary(&dir))
            .unwrap_or_default();
        attached_auxiliary.add_stats(&auxiliary);
        main_bytes += session.size;

        let project_link = if is_left { left_owner } else { current_link };
        let project_index = project_link
            .and_then(|link| link.project_id.as_deref())
            .and_then(|id| project_by_id.get(id).copied())
            .or_else(|| project_by_cwd.get(&path_key(&session.cwd)).copied());
        let project = project_index.map(|index| &projects[index]);
        let project_hidden = project.is_some_and(|project| project.hidden);

        let kind = if is_left {
            "left"
        } else if empty {
            "empty"
        } else if project_hidden {
            "hidden-project"
        } else if let Some(link) = current_link {
            if link.archived {
                "archived"
            } else {
                "task"
            }
        } else {
            "history"
        };
        let title = session
            .title
            .clone()
            .or_else(|| session.first_prompt.clone());
        let has_content = session.title.is_some() || session.first_prompt.is_some();
        rows.push(ManagedSession {
            session_id: session.id.clone(),
            title,
            cwd: session.cwd.clone(),
            session_file: session.file.clone(),
            modified_at: session.modified_at,
            size_bytes: session.size,
            kind: kind.to_string(),
            archived: current_link.is_some_and(|link| link.archived),
            task_id: current_link.map(|link| link.id.clone()),
            task_title: current_link.and_then(|link| link.title.clone()),
            left_task_id: left_owner.map(|link| link.id.clone()),
            left_task_title: left_owner.and_then(|link| link.title.clone()),
            project_id: project.map(|project| project.id.clone()),
            project_name: project.map(|project| project.name.clone()),
            project_path: project.map(|project| project.path.clone()),
            project_hidden,
            auxiliary_file_count: auxiliary.total_files(),
            auxiliary_bytes: auxiliary.total_bytes(),
            can_delete: true,
            can_restore_project: kind == "hidden-project" && project.is_some(),
            can_restore_history: kind == "left" && has_content,
        });
    }
    rows.sort_by(|a, b| {
        b.modified_at
            .cmp(&a.modified_at)
            .then_with(|| a.session_id.cmp(&b.session_id))
    });

    let mut hidden_projects: Vec<HiddenProject> = projects
        .iter()
        .filter(|project| project.hidden)
        .map(|project| {
            let matching: Vec<&ManagedSession> = rows
                .iter()
                .filter(|row| {
                    row.kind == "hidden-project"
                        && row.project_id.as_deref() == Some(project.id.as_str())
                })
                .collect();
            HiddenProject {
                project_id: project.id.clone(),
                name: project.name.clone(),
                path: project.path.clone(),
                session_count: matching.len() as u64,
                bytes: matching.iter().map(|row| row.size_bytes).sum(),
            }
        })
        .collect();
    hidden_projects.sort_by(|a, b| a.name.cmp(&b.name));

    let orphan_artifacts = collect_orphan_artifacts(sessions_dir);
    let orphan_aux_file_count: u64 = orphan_artifacts.iter().map(|item| item.file_count).sum();
    let orphan_aux_bytes: u64 = orphan_artifacts.iter().map(|item| item.bytes).sum();
    let attached_aux_file_count = attached_auxiliary.total_files();
    let attached_aux_bytes = attached_auxiliary.total_bytes();
    let total_bytes = main_bytes + attached_aux_bytes + orphan_aux_bytes;

    Snapshot {
        sessions_dir: sessions_dir.to_string_lossy().into_owned(),
        scanned_at: now_ms(),
        summary: StorageSummary {
            main_count: rows.len() as u64,
            main_bytes,
            attached_aux_file_count,
            attached_aux_bytes,
            orphan_dir_count: orphan_artifacts.len() as u64,
            orphan_aux_file_count,
            orphan_aux_bytes,
            total_bytes,
            skipped_count: skipped as u64,
        },
        hidden_projects,
        sessions: rows,
        attached_auxiliary: attached_auxiliary.categories(),
        orphan_artifacts,
    }
}

fn sessions_dir(state: &AppState) -> PathBuf {
    index::resolve_agent_dir(&state.paths.home).join("sessions")
}

fn parse_id(value: &Value, name: &str) -> Result<String, String> {
    let id = arg::string(value, name)?;
    if id.is_empty() {
        return Err(format!("{name} 不能为空"));
    }
    if arg::utf16_len(&id) > 200 {
        return Err(format!("{name} 超过 200 个字符"));
    }
    Ok(id)
}

fn snapshot_value(state: &AppState) -> Result<Value, String> {
    let pool = crate::commands::pool(state)?;
    let dir = sessions_dir(state);
    let scan = index::scan_sessions(&dir);
    let projects = pool.list_projects();
    let links = pool.list_session_links();
    let snapshot = build_snapshot(&dir, &scan.sessions, scan.skipped, &projects, &links);
    serde_json::to_value(snapshot).map_err(|error| error.to_string())
}

fn open_sessions_folder(app: &AppHandle, state: &AppState) -> Result<Value, String> {
    let dir = sessions_dir(state);
    if !dir.is_dir() {
        return Err("会话目录还不存在：还没有创建过会话".into());
    }
    app.opener()
        .open_path(dir.to_string_lossy(), None::<&str>)
        .map_err(|error| error.to_string())?;
    Ok(Value::Null)
}

fn restore_session_project(state: &AppState, project_id: &Value) -> Result<Value, String> {
    let project_id = arg::project_id(project_id)?;
    crate::commands::pool(state)?.restore_project(&project_id)?;
    Ok(Value::Null)
}

fn restore_left_session(state: &AppState, session_id: &Value) -> Result<Value, String> {
    let session_id = parse_id(session_id, "sessionId")?;
    let dir = sessions_dir(state);
    let session = index::find_by_id(&dir, &session_id)
        .ok_or_else(|| "找不到这个会话，它的文件可能已被移动或删除".to_string())?;
    let pool = crate::commands::pool(state)?;
    if !pool.forget_left_session_file(&session.file)? {
        return Err("这个会话没有被任务隐藏，无需恢复".into());
    }
    Ok(Value::Null)
}

fn delete_managed_session(state: &AppState, session_id: &Value) -> Result<Value, String> {
    let session_id = parse_id(session_id, "sessionId")?;
    let dir = sessions_dir(state);
    let session = index::find_by_id(&dir, &session_id)
        .ok_or_else(|| "找不到这个会话，它的文件可能已被移动或删除".to_string())?;
    let pool = crate::commands::pool(state)?;
    // 经 omp 自己的 `/delete`（活任务走任务自己的进程，其余走临时进程；omp 会一并清理附属目录）。
    pool.delete_session(&session.file, &session.cwd)?;
    // 删除的是回溯旧版本时，清掉 tasks.json 里残留的 leftSessionFiles 引用。
    if let Err(error) = pool.forget_left_session_file(&session.file) {
        log::warn!(
            "cleaning leftSessionFiles for {} failed: {error}",
            session.file
        );
    }
    Ok(Value::Null)
}

fn valid_artifact_component(part: &str) -> bool {
    !part.is_empty()
        && part != "."
        && part != ".."
        && !part.contains('/')
        && !part.contains('\\')
        && !part.contains(':')
        && !part.contains('\0')
}

/// 把快照里的 `<bucket>/<目录>` key 解析回会话目录内的孤立附属目录；不接收绝对路径或 `..`。
fn resolve_orphan_artifact(sessions_dir: &Path, key: &str) -> Result<PathBuf, String> {
    let Some((bucket, name)) = key.split_once('/') else {
        return Err("artifactKey 格式无效".into());
    };
    if !valid_artifact_component(bucket) || !valid_artifact_component(name) {
        return Err("artifactKey 格式无效".into());
    }
    let bucket_path = sessions_dir.join(bucket);
    let bucket_meta = std::fs::symlink_metadata(&bucket_path)
        .map_err(|_| "这个孤立附属目录已经不存在".to_string())?;
    if !bucket_meta.file_type().is_dir() {
        return Err("artifactKey 指向的不是目录".into());
    }
    let path = bucket_path.join(name);
    let meta =
        std::fs::symlink_metadata(&path).map_err(|_| "这个孤立附属目录已经不存在".to_string())?;
    if !meta.file_type().is_dir() {
        return Err("artifactKey 指向的不是目录".into());
    }
    if bucket_path.join(format!("{name}.jsonl")).is_file() {
        return Err("主会话文件仍然存在，不是孤立附属目录".into());
    }
    Ok(path)
}

fn trash_orphan_artifacts(state: &AppState, keys_value: &Value) -> Result<Value, String> {
    let list = keys_value
        .as_array()
        .ok_or_else(|| "artifactKeys 必须是数组".to_string())?;
    if list.is_empty() || list.len() > 1000 {
        return Err("artifactKeys 必须是 1-1000 个条目".into());
    }
    let mut seen = HashSet::new();
    let mut keys = Vec::with_capacity(list.len());
    for item in list {
        let key = arg::string(item, "artifactKey")?;
        if arg::utf16_len(&key) > 512 {
            return Err("artifactKey 超过 512 个字符".into());
        }
        if seen.insert(key.clone()) {
            keys.push(key);
        }
    }
    let sessions_dir = sessions_dir(state);
    let mut trashed = 0u64;
    let mut bytes = 0u64;
    let mut failures = Vec::new();
    for key in keys {
        match resolve_orphan_artifact(&sessions_dir, &key) {
            Ok(path) => {
                let size = collect_auxiliary(&path).total_bytes();
                match trash::delete(&path) {
                    Ok(()) => {
                        trashed += 1;
                        bytes += size;
                    }
                    Err(error) => failures.push(json!({
                        "artifactKey": key,
                        "message": error.to_string(),
                    })),
                }
            }
            Err(message) => failures.push(json!({
                "artifactKey": key,
                "message": message,
            })),
        }
    }
    Ok(json!({
        "trashed": trashed,
        "bytes": bytes,
        "failures": failures,
    }))
}

pub fn dispatch(
    app: &AppHandle,
    state: &AppState,
    name: &str,
    args: &[Value],
) -> Option<Result<Value, String>> {
    let at = |index: usize| args.get(index).cloned().unwrap_or(Value::Null);
    let result = match name {
        "getSessionStorageSnapshot" => snapshot_value(state),
        "openSessionsFolder" => open_sessions_folder(app, state),
        "restoreSessionProject" => restore_session_project(state, &at(0)),
        "restoreLeftSession" => restore_left_session(state, &at(0)),
        "deleteManagedSession" => delete_managed_session(state, &at(0)),
        "trashOrphanSessionArtifacts" => trash_orphan_artifacts(state, &at(0)),
        _ => return None,
    };
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "omp-studio-session-management-{tag}-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_file(path: &Path, bytes: usize) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, vec![b'x'; bytes]).unwrap();
    }

    fn indexed(
        id: &str,
        file: &str,
        cwd: &str,
        title: Option<&str>,
        prompt: Option<&str>,
    ) -> IndexedSession {
        IndexedSession {
            id: id.into(),
            file: file.into(),
            cwd: cwd.into(),
            title: title.map(str::to_owned),
            first_prompt: prompt.map(str::to_owned),
            parent: None,
            last_turn: None,
            modified_at: 1,
            size: 10,
        }
    }

    fn project(id: &str, path: &str, hidden: bool) -> Project {
        Project {
            id: id.into(),
            path: path.into(),
            name: path.rsplit(['/', '\\']).next().unwrap_or(path).into(),
            hidden,
            extra: Default::default(),
        }
    }

    #[test]
    fn auxiliary_categories_are_counted_separately() {
        let dir = scratch("aux");
        write_file(&dir.join("Agent.jsonl"), 100);
        write_file(&dir.join("Agent.md"), 20);
        write_file(&dir.join("changes.jsonl"), 30);
        write_file(&dir.join("local").join("0.log"), 40);
        write_file(&dir.join("local").join("plan.md"), 5);
        write_file(&dir.join("blobs").join("hash"), 50);
        write_file(&dir.join("btw-history").join("entry.json"), 6);
        write_file(&dir.join("misc").join("stale.tombstone"), 7);
        write_file(&dir.join("notes.txt"), 8);
        let stats = collect_auxiliary(&dir);
        assert_eq!(stats.files, [2, 1, 2, 1, 1, 2]);
        assert_eq!(stats.bytes, [120, 30, 45, 50, 6, 15]);
        assert_eq!(stats.total_files(), 9);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn snapshot_classifies_sessions_and_orphans() {
        let root = scratch("snapshot");
        let sessions_dir = root.join("sessions");
        let bucket = sessions_dir.join("-work-");
        write_file(&bucket.join("main.jsonl"), 1);
        write_file(&bucket.join("main").join("Agent.jsonl"), 100);
        write_file(&bucket.join("main").join("Agent.md"), 20);
        write_file(&bucket.join("main").join("changes.jsonl"), 30);
        write_file(&bucket.join("main").join("local").join("0.log"), 40);
        write_file(&bucket.join("main").join("blobs").join("hash"), 50);
        write_file(
            &bucket.join("main").join("btw-history").join("entry.json"),
            6,
        );
        write_file(&bucket.join("main").join("notes.txt"), 8);
        write_file(&bucket.join("orphan-dir").join("Agent.jsonl"), 70);

        let main = bucket.join("main.jsonl").to_string_lossy().into_owned();
        let hidden = bucket.join("hidden.jsonl").to_string_lossy().into_owned();
        let left = bucket.join("old.jsonl").to_string_lossy().into_owned();
        let empty = bucket.join("empty.jsonl").to_string_lossy().into_owned();
        let history = bucket.join("history.jsonl").to_string_lossy().into_owned();
        let sessions = vec![
            indexed("main", &main, "C:/work", Some("Main session"), None),
            indexed("hidden", &hidden, "D:/gone", Some("Hidden session"), None),
            indexed("old", &left, "C:/work", Some("Old session"), None),
            indexed("empty", &empty, "C:/work", None, None),
            indexed(
                "history",
                &history,
                "C:/work",
                Some("History session"),
                None,
            ),
        ];
        let projects = vec![
            project("p-work", "C:/work", false),
            project("p-gone", "D:/gone", true),
        ];
        let links = vec![
            json!({
                "id": "t-main",
                "title": "Main task",
                "projectId": "p-work",
                "sessionFile": main,
                "archived": false,
                "leftSessionFiles": [left],
            }),
            json!({
                "id": "t-hidden",
                "title": "Hidden task",
                "projectId": "p-gone",
                "sessionFile": hidden,
                "archived": false,
                "leftSessionFiles": [],
            }),
        ];
        let snapshot = build_snapshot(&sessions_dir, &sessions, 2, &projects, &links);
        assert_eq!(snapshot.summary.main_count, 5);
        assert_eq!(snapshot.summary.main_bytes, 50);
        assert_eq!(snapshot.summary.skipped_count, 2);

        let kind = |id: &str| {
            snapshot
                .sessions
                .iter()
                .find(|row| row.session_id == id)
                .unwrap()
                .kind
                .as_str()
        };
        assert_eq!(kind("main"), "task");
        assert_eq!(kind("hidden"), "hidden-project");
        assert_eq!(kind("old"), "left");
        assert_eq!(kind("empty"), "empty");
        assert_eq!(kind("history"), "history");

        let old = snapshot
            .sessions
            .iter()
            .find(|row| row.session_id == "old")
            .unwrap();
        assert_eq!(old.left_task_title.as_deref(), Some("Main task"));
        assert!(old.can_restore_history);
        let hidden_row = snapshot
            .sessions
            .iter()
            .find(|row| row.session_id == "hidden")
            .unwrap();
        assert!(hidden_row.can_restore_project);
        assert_eq!(hidden_row.project_name.as_deref(), Some("gone"));
        assert_eq!(snapshot.hidden_projects.len(), 1);
        assert_eq!(snapshot.hidden_projects[0].session_count, 1);

        let main_row = snapshot
            .sessions
            .iter()
            .find(|row| row.session_id == "main")
            .unwrap();
        assert_eq!(main_row.auxiliary_file_count, 7);
        assert_eq!(main_row.auxiliary_bytes, 254);
        assert_eq!(
            snapshot
                .attached_auxiliary
                .iter()
                .find(|category| category.kind == "subagent")
                .unwrap()
                .file_count,
            2
        );
        assert_eq!(snapshot.summary.attached_aux_bytes, 254);
        assert_eq!(snapshot.summary.orphan_dir_count, 1);
        assert_eq!(snapshot.summary.orphan_aux_bytes, 70);
        assert_eq!(
            snapshot.orphan_artifacts[0].artifact_key,
            "-work-/orphan-dir"
        );
        assert_eq!(snapshot.summary.total_bytes, 50 + 254 + 70);
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn artifact_keys_stay_inside_sessions_dir() {
        let root = scratch("artifacts");
        let sessions_dir = root.join("sessions");
        let bucket = sessions_dir.join("bucket");
        std::fs::create_dir_all(bucket.join("orphan")).unwrap();
        write_file(&bucket.join("orphan").join("Agent.jsonl"), 9);
        assert!(resolve_orphan_artifact(&sessions_dir, "bucket/orphan").is_ok());
        for bad in [
            "",
            "bucket",
            "../orphan",
            "bucket/../orphan",
            "bucket/orphan/extra",
            "bucket\\orphan",
            "C:/orphan",
            "bucket/.",
            "bucket/a:b",
        ] {
            assert!(
                resolve_orphan_artifact(&sessions_dir, bad).is_err(),
                "{bad}"
            );
        }
        // 主会话文件存在时不能当成孤立目录。
        write_file(&bucket.join("orphan.jsonl"), 1);
        assert!(resolve_orphan_artifact(&sessions_dir, "bucket/orphan").is_err());
        std::fs::remove_dir_all(&root).ok();
    }
}
