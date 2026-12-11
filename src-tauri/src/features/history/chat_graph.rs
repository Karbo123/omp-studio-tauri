// 项目级 Chat Graph：把一个文件夹下所有未归档会话拼成一张跨会话的分叉图
// （对应 Electron 版 src/main/history/project-chat-graph.ts）。
// 每个节点是一条用户消息轮次（用户提问 + 它后面的工具调用和 AI 回答，直到下一条用户消息之前）；压缩点 / 分支摘要是树里的
// 分隔节点，不单独画，它们所属的轮次仍然是最靠近的那条用户消息。跨会话连边只读会话头的 `parentSession`。
// 单个会话文件坏掉时跳过（计入 skippedSessions），其余会话照常返回。
use std::collections::{HashMap, HashSet};
use std::path::Path;

use serde_json::{json, Value};

use crate::tasks::registry::path_key;

use super::index::IndexedSession;
use super::session_tree::{
    build_tree_from_entries, read_session_entries, LeafOverride, SessionEntry, SessionTreeNode,
};
use super::summaries::SessionLink;

fn session_started_at(file: &str) -> Option<i64> {
    let name = Path::new(file).file_name()?.to_str()?;
    let pattern =
        regex::Regex::new(r"(\d{4}-\d{2}-\d{2})T(\d{2})-(\d{2})-(\d{2})-(\d{3})Z").ok()?;
    let captures = pattern.captures(name)?;
    let text = format!(
        "{}T{}:{}:{}.{}Z",
        captures.get(1)?.as_str(),
        captures.get(2)?.as_str(),
        captures.get(3)?.as_str(),
        captures.get(4)?.as_str(),
        captures.get(5)?.as_str()
    );
    chrono::DateTime::parse_from_rfc3339(&text)
        .ok()
        .map(|time| time.timestamp_millis())
}

fn timestamp_of(raw: Option<&serde_json::Map<String, Value>>) -> Option<i64> {
    raw.and_then(|raw| raw.get("timestamp"))
        .and_then(Value::as_str)
        .and_then(|text| chrono::DateTime::parse_from_rfc3339(text).ok())
        .map(|time| time.timestamp_millis())
}

fn has_assistant_reply(
    start_id: &str,
    children_by_parent: &HashMap<String, Vec<String>>,
    raw_by_id: &HashMap<String, serde_json::Map<String, Value>>,
) -> bool {
    let mut stack: Vec<String> = children_by_parent
        .get(start_id)
        .cloned()
        .unwrap_or_default();
    let mut seen: HashSet<String> = HashSet::new();
    while let Some(id) = stack.pop() {
        if !seen.insert(id.clone()) {
            continue;
        }
        let role = raw_by_id
            .get(&id)
            .and_then(|raw| raw.get("message"))
            .and_then(Value::as_object)
            .and_then(|message| message.get("role"))
            .and_then(Value::as_str);
        if role == Some("user") {
            continue;
        }
        if role == Some("assistant") {
            return true;
        }
        stack.extend(children_by_parent.get(&id).cloned().unwrap_or_default());
    }
    false
}

struct BuiltSession {
    session: IndexedSession,
    parent: Option<usize>,
    task_id: Option<String>,
    started_at: Option<i64>,
    tree: Vec<SessionTreeNode>,
    users: Vec<SessionTreeNode>,
    raw_by_id: HashMap<String, serde_json::Map<String, Value>>,
    children_by_parent: HashMap<String, Vec<String>>,
    user_ids: HashSet<String>,
}

fn built_session(
    session: &IndexedSession,
    task_id: Option<String>,
    override_value: Option<&LeafOverride>,
) -> Result<Option<BuiltSession>, String> {
    let entries: Vec<SessionEntry> = read_session_entries(Path::new(&session.file))?;
    let tree = build_tree_from_entries(&entries, override_value);
    let users: Vec<SessionTreeNode> = tree
        .iter()
        .filter(|node| node.kind == "user")
        .cloned()
        .collect();
    if users.is_empty() {
        return Ok(None);
    }
    let mut raw_by_id: HashMap<String, serde_json::Map<String, Value>> = HashMap::new();
    let mut children_by_parent: HashMap<String, Vec<String>> = HashMap::new();
    for entry in &entries {
        if entry.raw.get("type").and_then(Value::as_str) == Some("message") {
            raw_by_id.insert(entry.id.clone(), entry.raw.clone());
        }
        if let Some(parent) = &entry.parent_id {
            children_by_parent
                .entry(parent.clone())
                .or_default()
                .push(entry.id.clone());
        }
    }
    let user_ids = users.iter().map(|node| node.entry_id.clone()).collect();
    Ok(Some(BuiltSession {
        session: session.clone(),
        parent: None,
        task_id,
        started_at: session_started_at(&session.file),
        tree,
        users,
        raw_by_id,
        children_by_parent,
        user_ids,
    }))
}

fn node_key(session_id: &str, entry_id: &str) -> String {
    format!("{session_id}:{entry_id}")
}

/// 会话索引 + 条目读取 → 项目会话图。`project_cwd` 必须和会话头里的 cwd 完全一致（大小写、分隔符按 pathKey 归一）。
pub fn build_project_chat_graph(
    project_cwd: &str,
    sessions: &[IndexedSession],
    links: &[SessionLink],
    leaf_overrides: &HashMap<String, LeafOverride>,
) -> Value {
    let wanted = path_key(project_cwd);
    let mut link_by_file: HashMap<String, &SessionLink> = HashMap::new();
    for link in links {
        if let Some(file) = &link.session_file {
            link_by_file.insert(path_key(file), link);
        }
    }
    let left: HashSet<String> = links
        .iter()
        .flat_map(|link| link.left_session_files.iter().map(|file| path_key(file)))
        .collect();

    let mut skipped_sessions = 0usize;
    let mut built: Vec<BuiltSession> = Vec::new();
    for session in sessions {
        if path_key(&session.cwd) != wanted {
            continue;
        }
        let file_key = path_key(&session.file);
        // 已归档任务不画；任务回溯时离开的旧文件也不画。
        if link_by_file
            .get(&file_key)
            .is_some_and(|link| link.archived)
        {
            continue;
        }
        if left.contains(&file_key) && !link_by_file.contains_key(&file_key) {
            continue;
        }
        let task_id = link_by_file.get(&file_key).map(|link| link.id.clone());
        let override_value = leaf_overrides.get(&file_key);
        match built_session(session, task_id, override_value) {
            Ok(Some(session)) => built.push(session),
            Ok(None) => {}
            Err(error) => {
                log::warn!("skipping unreadable session file {}: {error}", session.file);
                skipped_sessions += 1;
            }
        }
    }

    let mut by_id: HashMap<String, usize> = HashMap::new();
    let mut by_file: HashMap<String, usize> = HashMap::new();
    for (index, session) in built.iter().enumerate() {
        by_id.insert(session.session.id.clone(), index);
        by_file.insert(path_key(&session.session.file), index);
    }
    for index in 0..built.len() {
        let parent = built[index].session.parent.clone();
        let Some(parent) = parent else { continue };
        let found = by_id
            .get(&parent)
            .copied()
            .or_else(|| by_file.get(&path_key(&parent)).copied());
        built[index].parent = found.filter(|found| *found != index);
    }

    // 子会话第一轮连到父会话的哪个用户节点：父会话文件路径（回溯出的新文件）优先用两份文件共有的最后一条用户消息。
    let fork_source = |session: &BuiltSession| -> Option<String> {
        let parent_index = session.parent?;
        let parent = &built[parent_index];
        let source = session.session.parent.clone();
        if let Some(source) = source {
            if source.contains('/') || source.contains('\\') || source.ends_with(".jsonl") {
                for entry in session.users.iter().rev() {
                    if parent.user_ids.contains(&entry.entry_id) {
                        return Some(entry.entry_id.clone());
                    }
                }
            }
        }
        let cutoff = session.started_at;
        let mut fallback: Option<String> = None;
        for node in &parent.users {
            let time = timestamp_of(parent.raw_by_id.get(&node.entry_id));
            if cutoff.is_some() && time.is_some() && time > cutoff {
                continue;
            }
            fallback = Some(node.entry_id.clone());
        }
        fallback.or_else(|| parent.users.last().map(|node| node.entry_id.clone()))
    };

    let mut session_rows: Vec<Value> = Vec::new();
    let mut nodes: Vec<Value> = Vec::new();
    let mut edges: Vec<Value> = Vec::new();
    let mut edge_keys: HashSet<String> = HashSet::new();
    let mut add_edge =
        |source: String, target: String, cross_session: bool, edges: &mut Vec<Value>| {
            let key = format!("{source}>{target}");
            if edge_keys.insert(key) {
                edges.push(json!({
                    "source": source,
                    "target": target,
                    "crossSession": cross_session,
                }));
            }
        };

    for entry in &built {
        let cross_from = fork_source(entry);
        session_rows.push(json!({
            "id": entry.session.id,
            "taskId": entry.task_id,
            "title": entry.session.title.clone().or_else(|| entry.session.first_prompt.clone()),
            "file": entry.session.file,
            "cwd": entry.session.cwd,
            "modifiedAt": entry.session.modified_at,
            "startedAt": entry.started_at,
            "parentId": entry.parent.map(|parent| built[parent].session.id.clone()),
            "lastTurn": entry.session.last_turn,
        }));
        let first_user = entry.users.first();
        let displayed_by_id: HashMap<&str, &SessionTreeNode> = entry
            .tree
            .iter()
            .filter(|node| node.kind == "user" || node.kind == "assistant")
            .map(|node| (node.entry_id.as_str(), node))
            .collect();
        let parent_by_id: HashMap<&str, Option<String>> = entry
            .tree
            .iter()
            .map(|node| (node.entry_id.as_str(), node.parent.clone()))
            .collect();
        for message in &entry.tree {
            if message.kind != "user" && message.kind != "assistant" {
                continue;
            }
            // 压缩点 / 摘要不是图节点；边接到最近的可画祖先。
            let mut parent_entry_id = message.parent.clone();
            while let Some(parent) = parent_entry_id.clone() {
                if displayed_by_id.contains_key(parent.as_str()) {
                    break;
                }
                parent_entry_id = parent_by_id.get(parent.as_str()).cloned().flatten();
            }
            let key = node_key(&entry.session.id, &message.entry_id);
            if let Some(parent) = &parent_entry_id {
                add_edge(
                    node_key(&entry.session.id, parent),
                    key.clone(),
                    false,
                    &mut edges,
                );
            }
            let cross_session_from = match (&cross_from, first_user) {
                (Some(from), Some(first))
                    if message.kind == "user" && message.entry_id == first.entry_id =>
                {
                    Some(from.clone())
                }
                _ => None,
            };
            let mut node = json!({
                "nodeKey": key,
                "sessionId": entry.session.id,
                "taskId": entry.task_id,
                "entryId": message.entry_id,
                "kind": message.kind,
                "timestamp": timestamp_of(entry.raw_by_id.get(&message.entry_id)),
                "text": message.text,
                "label": message.label,
                "parentEntryId": parent_entry_id,
                "crossSessionFrom": cross_session_from,
                "onCurrentBranch": message.on_current_branch,
                "current": message.current,
                "hasReply": message.kind == "assistant"
                    || has_assistant_reply(&message.entry_id, &entry.children_by_parent, &entry.raw_by_id),
                "lastTurn": entry.session.last_turn,
            });
            let object = node.as_object_mut().expect("node object");
            if let Some(full_text) = &message.full_text {
                object.insert("fullText".into(), Value::String(full_text.clone()));
            }
            if let Some(first_entry_id) = &message.first_entry_id {
                object.insert("firstEntryId".into(), Value::String(first_entry_id.clone()));
            }
            if let Some(last_entry_id) = &message.last_entry_id {
                object.insert("lastEntryId".into(), Value::String(last_entry_id.clone()));
            }
            nodes.push(node);
        }
        if let (Some(from), Some(parent), Some(first)) = (&cross_from, entry.parent, first_user) {
            add_edge(
                node_key(&built[parent].session.id, from),
                node_key(&entry.session.id, &first.entry_id),
                true,
                &mut edges,
            );
        }
    }

    json!({
        "cwd": project_cwd,
        "sessions": session_rows,
        "nodes": nodes,
        "edges": edges,
        "skippedSessions": skipped_sessions,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::history::index::scan_sessions;

    const BRANCHED: &str = include_str!("../../../../fixtures/omp-session/branched.jsonl");

    #[test]
    fn session_started_at_reads_the_file_name() {
        let file = "C:\\sessions\\--x--\\2026-12-09T09-49-08-343Z_01a2.jsonl";
        assert_eq!(
            session_started_at(file),
            chrono::DateTime::parse_from_rfc3339("2026-12-09T09:49:08.343Z")
                .ok()
                .map(|time| time.timestamp_millis())
        );
        assert_eq!(session_started_at("C:\\sessions\\no-time.jsonl"), None);
    }

    #[test]
    fn graph_links_messages_and_cross_session_forks() {
        let dir = std::env::temp_dir().join(format!("omp-studio-graph-{}", uuid::Uuid::new_v4()));
        let bucket = dir.join("sessions").join("bucket");
        std::fs::create_dir_all(&bucket).unwrap();
        std::fs::write(
            bucket.join("2026-10-21T18-14-31-448Z_parent.jsonl"),
            BRANCHED,
        )
        .unwrap();
        let child = format!(
            "{}{}{}",
            "{\"type\":\"session\",\"version\":3,\"id\":\"child\",\"timestamp\":\"2026-10-22T00:00:00.000Z\",\"cwd\":\"C:/work/project\",\"parentSession\":\"01a15fac-0518-70e8-83a4-c77fcf32657b\"}\n",
            "{\"type\":\"message\",\"id\":\"c1\",\"parentId\":null,\"timestamp\":\"2026-10-22T00:00:01.000Z\",\"message\":{\"role\":\"user\",\"content\":[{\"type\":\"text\",\"text\":\"child first\"}]}}\n",
            "{\"type\":\"message\",\"id\":\"c2\",\"parentId\":\"c1\",\"timestamp\":\"2026-10-22T00:00:02.000Z\",\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"text\",\"text\":\"child answer\"}]}}\n"
        );
        std::fs::write(bucket.join("2026-10-22T00-00-00-000Z_child.jsonl"), child).unwrap();

        let scan = scan_sessions(&dir.join("sessions"));
        assert_eq!(scan.sessions.len(), 2);
        let graph =
            build_project_chat_graph("c:/WORK/project", &scan.sessions, &[], &HashMap::new());
        assert_eq!(graph["skippedSessions"], 0);
        assert_eq!(graph["sessions"].as_array().unwrap().len(), 2);
        assert_eq!(graph["nodes"].as_array().unwrap().len(), 8);
        assert_eq!(graph["edges"].as_array().unwrap().len(), 7);

        let sessions = graph["sessions"].as_array().unwrap();
        let parent = sessions
            .iter()
            .find(|session| session["id"] == "01a15fac-0518-70e8-83a4-c77fcf32657b")
            .unwrap();
        assert_eq!(parent["parentId"], Value::Null);
        let child = sessions
            .iter()
            .find(|session| session["id"] == "child")
            .unwrap();
        assert_eq!(child["parentId"], "01a15fac-0518-70e8-83a4-c77fcf32657b");
        assert_eq!(child["startedAt"], 1792627200000i64);

        let nodes = graph["nodes"].as_array().unwrap();
        let child_first = nodes
            .iter()
            .find(|node| node["nodeKey"] == "child:c1")
            .unwrap();
        assert_eq!(child_first["crossSessionFrom"], "47b8e31d");
        assert_eq!(child_first["hasReply"], true);
        assert_eq!(child_first["parentEntryId"], Value::Null);
        let parent_root = nodes
            .iter()
            .find(|node| node["nodeKey"] == "01a15fac-0518-70e8-83a4-c77fcf32657b:beac8e08")
            .unwrap();
        assert_eq!(parent_root["hasReply"], true);
        assert_eq!(parent_root["text"], "Reply with exactly: ALPHA. No tools.");

        let cross = graph["edges"]
            .as_array()
            .unwrap()
            .iter()
            .find(|edge| edge["crossSession"] == true)
            .unwrap();
        assert_eq!(
            cross["source"],
            "01a15fac-0518-70e8-83a4-c77fcf32657b:47b8e31d"
        );
        assert_eq!(cross["target"], "child:c1");
        std::fs::remove_dir_all(dir).ok();
    }
}
