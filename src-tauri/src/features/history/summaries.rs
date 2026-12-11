// 把索引项和任务池的项目/任务对上，得到界面用的 SessionSummary（对应 Electron 版 session-summaries.ts）。
// 纯函数，不碰文件系统和 electron。
use std::collections::{HashMap, HashSet};

use serde::Serialize;
use serde_json::Value;

use crate::tasks::registry::{path_key, Project};

use super::index::{IndexedSession, LastTurn};

#[derive(Clone, Debug, Default)]
pub struct SessionLink {
    pub id: String,
    pub session_file: Option<String>,
    pub archived: bool,
    /// 任务回溯（omp 19.2 起换新文件）时离开的会话文件：同一个任务的过去，不另列。
    pub left_session_files: Vec<String>,
}

/// 任务池 `list_session_links()` 的 JSON → 链接；形状不对的项跳过。
pub fn parse_links(links: &[Value]) -> Vec<SessionLink> {
    links
        .iter()
        .filter_map(|link| {
            let id = link.get("id")?.as_str()?.to_string();
            Some(SessionLink {
                id,
                session_file: link
                    .get("sessionFile")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                archived: link
                    .get("archived")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                left_session_files: link
                    .get("leftSessionFiles")
                    .and_then(Value::as_array)
                    .map(|files| {
                        files
                            .iter()
                            .filter_map(Value::as_str)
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
pub struct SessionSummary {
    pub id: String,
    pub title: Option<String>,
    pub first_prompt: Option<String>,
    pub last_turn: Option<LastTurn>,
    pub cwd: String,
    pub project_id: Option<String>,
    pub modified_at: i64,
    pub task_id: Option<String>,
    pub archived: bool,
    pub parent_id: Option<String>,
    pub pinned: bool,
}

/// `project_id` 为 None 时返回全部会话，否则只返回 cwd 等于该项目目录的会话。
/// 没有标题也没有任何用户消息的会话（刚启动就退出的空壳）不列出，和 omp 自己的会话选择器一致。
/// `pins`：omp 的 session-pins.json 里的会话 id。
/// parentId：会话头的 parentSession 是 id 或文件路径（omp 两种都写），在全部索引里按 id、再按路径找。
pub fn build_session_summaries(
    sessions: &[IndexedSession],
    projects: &[Project],
    links: &[SessionLink],
    project_id: Option<&str>,
    pins: &HashSet<String>,
) -> Vec<SessionSummary> {
    let mut project_by_cwd: HashMap<String, String> = HashMap::new();
    for project in projects {
        project_by_cwd.insert(path_key(&project.path), project.id.clone());
    }
    let mut link_by_file: HashMap<String, &SessionLink> = HashMap::new();
    for link in links {
        if let Some(file) = &link.session_file {
            link_by_file.insert(path_key(file), link);
        }
    }
    // 任务（含已归档的）回溯时离开的文件不列；任务删掉后不再有人引用，它们照常列出。
    let left: HashSet<String> = links
        .iter()
        .flat_map(|link| link.left_session_files.iter().map(|file| path_key(file)))
        .collect();
    let ids: HashSet<&str> = sessions.iter().map(|session| session.id.as_str()).collect();
    let id_by_file: HashMap<String, String> = sessions
        .iter()
        .map(|session| (path_key(&session.file), session.id.clone()))
        .collect();
    let parent_of = |parent: &Option<String>| -> Option<String> {
        let parent = parent.as_ref()?;
        if ids.contains(parent.as_str()) {
            return Some(parent.clone());
        }
        id_by_file.get(&path_key(parent)).cloned()
    };

    let wanted = match project_id {
        None => None,
        Some(id) => match projects.iter().find(|project| project.id == id) {
            Some(project) => Some(project),
            None => return Vec::new(),
        },
    };
    let wanted_key = wanted.map(|project| path_key(&project.path));

    let mut result = Vec::new();
    for session in sessions {
        if session.title.is_none() && session.first_prompt.is_none() {
            continue;
        }
        let cwd_key = path_key(&session.cwd);
        if wanted_key.as_deref().is_some_and(|key| key != cwd_key) {
            continue;
        }
        let file_key = path_key(&session.file);
        if left.contains(&file_key) && !link_by_file.contains_key(&file_key) {
            continue;
        }
        let link = link_by_file.get(&file_key);
        let parent_id = parent_of(&session.parent);
        result.push(SessionSummary {
            id: session.id.clone(),
            title: session.title.clone(),
            first_prompt: session.first_prompt.clone(),
            last_turn: session.last_turn,
            cwd: session.cwd.clone(),
            project_id: project_by_cwd.get(&cwd_key).cloned(),
            modified_at: session.modified_at,
            task_id: link
                .filter(|link| !link.archived)
                .map(|link| link.id.clone()),
            archived: link.is_some_and(|link| link.archived),
            parent_id: parent_id.filter(|parent| parent != &session.id),
            pinned: pins.contains(&session.id),
        });
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(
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
            last_turn: Some(LastTurn::Completed),
            modified_at: 1,
            size: 1,
        }
    }

    fn project(id: &str, path: &str) -> Project {
        Project {
            id: id.into(),
            path: path.into(),
            name: path.into(),
            hidden: false,
            extra: Default::default(),
        }
    }

    #[test]
    fn maps_projects_tasks_and_skips_empty_shells() {
        let sessions = vec![
            session("s1", "C:\\x y\\s1.jsonl", "E:\\Proj", Some("一"), None),
            session("s2", "C:\\x y\\s2.jsonl", "E:\\Other", None, Some("二")),
            session("s3", "C:\\x y\\s3.jsonl", "E:\\Proj", None, None),
        ];
        let projects = vec![project("pa", "E:\\PROJ"), project("pb", "E:\\Other")];
        let links = vec![
            SessionLink {
                id: "t1".into(),
                session_file: Some("c:\\X Y\\S1.JSONL".into()),
                archived: false,
                left_session_files: vec![],
            },
            SessionLink {
                id: "t2".into(),
                session_file: None,
                archived: false,
                left_session_files: vec![],
            },
        ];
        let pins: HashSet<String> = ["s2".to_string()].into_iter().collect();
        let result = build_session_summaries(&sessions, &projects, &links, None, &pins);
        assert_eq!(result.len(), 2);
        assert_eq!(result[0].id, "s1");
        assert_eq!(result[0].project_id.as_deref(), Some("pa"));
        assert_eq!(result[0].task_id.as_deref(), Some("t1"));
        assert!(!result[0].pinned);
        assert_eq!(result[1].id, "s2");
        assert!(result[1].pinned);
        assert_eq!(result[1].project_id.as_deref(), Some("pb"));

        let only_a = build_session_summaries(&sessions, &projects, &links, Some("pa"), &pins);
        assert_eq!(only_a.len(), 1);
        assert_eq!(only_a[0].id, "s1");
        assert!(
            build_session_summaries(&sessions, &projects, &links, Some("missing"), &pins)
                .is_empty()
        );
    }

    #[test]
    fn archived_and_left_files_are_not_listed_as_task_rows() {
        let sessions = vec![
            session("s1", "C:\\x\\s1.jsonl", "E:\\P", Some("一"), None),
            session("s2", "C:\\x\\s2.jsonl", "E:\\P", Some("二"), None),
        ];
        let projects = vec![project("pa", "E:\\P")];
        let links = vec![SessionLink {
            id: "t1".into(),
            session_file: Some("C:\\x\\s1.jsonl".into()),
            archived: true,
            left_session_files: vec!["C:\\x\\s2.jsonl".into()],
        }];
        let result = build_session_summaries(&sessions, &projects, &links, None, &HashSet::new());
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].id, "s1");
        assert!(result[0].task_id.is_none());
        assert!(result[0].archived);
    }

    #[test]
    fn parent_session_resolves_by_id_or_file_path_and_never_self() {
        let mut child = session("s2", "C:\\x\\s2.jsonl", "E:\\P", Some("二"), None);
        child.parent = Some("C:\\x\\s1.jsonl".into());
        let mut self_parent = session("s3", "C:\\x\\s3.jsonl", "E:\\P", Some("三"), None);
        self_parent.parent = Some("s3".into());
        let sessions = vec![
            session("s1", "C:\\x\\s1.jsonl", "E:\\P", Some("一"), None),
            child,
            self_parent,
        ];
        let result = build_session_summaries(&sessions, &[], &[], None, &HashSet::new());
        assert_eq!(result[1].parent_id.as_deref(), Some("s1"));
        assert_eq!(result[2].parent_id, None);
    }

    #[test]
    fn parses_links_from_pool_json() {
        let links = parse_links(&[
            serde_json::json!({
                "id": "t1",
                "sessionFile": "C:\\x\\s1.jsonl",
                "archived": false,
                "leftSessionFiles": ["C:\\x\\s0.jsonl"],
            }),
            serde_json::json!({ "id": "t2" }),
            serde_json::json!({ "noId": true }),
        ]);
        assert_eq!(links.len(), 2);
        assert_eq!(links[0].session_file.as_deref(), Some("C:\\x\\s1.jsonl"));
        assert_eq!(links[0].left_session_files.len(), 1);
        assert!(links[1].session_file.is_none());
        assert!(!links[1].archived);
    }
}
