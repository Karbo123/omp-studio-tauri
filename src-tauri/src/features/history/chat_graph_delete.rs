// Chat Graph 精确删除：选中分支删除对应会话记录；如果同会话仍有其他线条，就原地原子重写
// 该会话文件（只移除选中分支独占的条目，保留共享前缀、其他分支及标签）；没有剩余线条时才删整份文件。
// 这里只做纯文本裁剪，文件删除 / 活会话检查 / 写盘由 history.rs 负责。
use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value};

#[derive(Debug)]
pub struct TrimmedSession {
    pub text: String,
    pub removed_entries: usize,
    pub kept_entries: usize,
}

struct RawEntry {
    id: String,
    parent_id: Option<String>,
    value: Map<String, Value>,
    raw_line: String,
}

fn parse_entries(source_text: &str) -> Result<(Option<String>, String, Vec<RawEntry>), String> {
    let lines: Vec<&str> = source_text.split('\n').collect();
    let last_content = lines.iter().rposition(|line| !line.trim().is_empty());
    let mut title_raw: Option<String> = None;
    let mut header_raw: Option<String> = None;
    let mut entries: Vec<RawEntry> = Vec::new();
    for (index, raw) in lines.iter().enumerate() {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let value = match serde_json::from_str::<Value>(trimmed) {
            Ok(value) => value,
            Err(_) if Some(index) == last_content => break,
            Err(_) => return Err("会话文件里有无法解析的行".to_string()),
        };
        let Some(object) = value.as_object() else {
            return Err("会话文件里有不是对象的行".to_string());
        };
        if header_raw.is_none() {
            match object.get("type").and_then(Value::as_str) {
                Some("title") if title_raw.is_none() => {
                    title_raw = Some(trimmed.to_string());
                    continue;
                }
                Some("session") => {
                    header_raw = Some(trimmed.to_string());
                    continue;
                }
                _ => return Err("会话文件不是以 session 头开始".to_string()),
            }
        }
        if let Some(id) = object.get("id").and_then(Value::as_str) {
            entries.push(RawEntry {
                id: id.to_string(),
                parent_id: object
                    .get("parentId")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                value: object.clone(),
                raw_line: trimmed.to_string(),
            });
        }
    }
    let header = header_raw.ok_or_else(|| "会话文件缺少 session 头".to_string())?;
    Ok((title_raw, header, entries))
}

fn chain_ids(
    leaves: &[String],
    by_id: &HashMap<&str, usize>,
    entries: &[RawEntry],
) -> Result<HashSet<String>, String> {
    let mut ids = HashSet::new();
    for leaf in leaves {
        let mut index = *by_id
            .get(leaf.as_str())
            .ok_or_else(|| format!("选中的线条终点不在源会话里：{leaf}"))?;
        let mut seen = HashSet::new();
        loop {
            let entry = &entries[index];
            if !seen.insert(entry.id.clone()) {
                return Err("会话条目的父链有环".to_string());
            }
            ids.insert(entry.id.clone());
            let Some(parent_id) = &entry.parent_id else {
                break;
            };
            match by_id.get(parent_id.as_str()) {
                Some(&parent_index) => index = parent_index,
                // 旧裁剪文件链头父条目可能不在本文件里：到链头为止。
                None => break,
            }
        }
    }
    Ok(ids)
}

fn nearest_live_parent(
    parent_id: &str,
    dead: &HashSet<String>,
    by_id: &HashMap<&str, usize>,
    entries: &[RawEntry],
) -> Option<String> {
    let mut current = Some(parent_id.to_string());
    let mut seen = HashSet::new();
    while let Some(id) = current {
        if !dead.contains(&id) && by_id.contains_key(id.as_str()) {
            return Some(id);
        }
        if !seen.insert(id.clone()) {
            break;
        }
        current = by_id
            .get(id.as_str())
            .and_then(|&index| entries[index].parent_id.clone());
    }
    None
}

/// 裁剪一份分支会话文件文本：只保留 keep_leaves 的父链，并移除 selected_leaves 独占的分支条目；
/// 选中分支上的后代（如尾部工具结果 / 元数据 / 指向被删条目的标签）一起移除，但指向保留内容的标签保留。
pub fn trim_session_text(
    source_text: &str,
    selected_leaves: &[String],
    keep_leaves: &[String],
) -> Result<TrimmedSession, String> {
    if selected_leaves.is_empty() {
        return Err("至少选择一条要删除的线".to_string());
    }
    if keep_leaves.is_empty() {
        return Err("没有剩余线条时应当整份删除会话文件".to_string());
    }
    let (title_raw, header_raw, entries) = parse_entries(source_text)?;
    let by_id: HashMap<&str, usize> = entries
        .iter()
        .enumerate()
        .map(|(index, entry)| (entry.id.as_str(), index))
        .collect();
    let keep_ids = chain_ids(keep_leaves, &by_id, &entries)?;
    let selected_ids = chain_ids(selected_leaves, &by_id, &entries)?;
    let mut dead: HashSet<String> = selected_ids.difference(&keep_ids).cloned().collect();

    let mut children: HashMap<String, Vec<usize>> = HashMap::new();
    for (index, entry) in entries.iter().enumerate() {
        if let Some(parent_id) = &entry.parent_id {
            children.entry(parent_id.clone()).or_default().push(index);
        }
    }
    let mut queue: Vec<usize> = entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| dead.contains(&entry.id))
        .map(|(index, _)| index)
        .collect();
    while let Some(index) = queue.pop() {
        let Some(children) = children.get(&entries[index].id) else {
            continue;
        };
        for &child in children {
            let entry = &entries[child];
            if keep_ids.contains(&entry.id) || dead.contains(&entry.id) {
                continue;
            }
            // 标签如果指向仍存活的条目，先保留；等 dead 集合稳定后再判断它的目标是否也被删掉。
            let label_target = entry
                .value
                .get("type")
                .and_then(Value::as_str)
                .filter(|kind| *kind == "label")
                .and_then(|_| entry.value.get("targetId").and_then(Value::as_str));
            if label_target.is_some_and(|target| {
                !dead.contains(target) && by_id.contains_key(target)
            }) {
                continue;
            }
            dead.insert(entry.id.clone());
            queue.push(child);
        }
    }
    // 任何指向被删条目的标签记录都移除；删除标签自身后，继续清理它可能留下的后代。
    loop {
        let mut changed = false;
        for entry in &entries {
            if dead.contains(&entry.id) || keep_ids.contains(&entry.id) {
                continue;
            }
            let is_label = entry.value.get("type").and_then(Value::as_str) == Some("label");
            if !is_label {
                continue;
            }
            let target_alive = entry
                .value
                .get("targetId")
                .and_then(Value::as_str)
                .is_some_and(|target| by_id.contains_key(target) && !dead.contains(target));
            if !target_alive {
                dead.insert(entry.id.clone());
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    // 保留条目里挂着的结构引用不能指向被删条目，否则宁可拒绝也不写出坏链。
    for entry in &entries {
        if dead.contains(&entry.id) {
            continue;
        }
        let kind = entry.value.get("type").and_then(Value::as_str).unwrap_or("");
        let field = match kind {
            "compaction" => Some("firstKeptEntryId"),
            "branch_summary" => Some("fromId"),
            _ => None,
        };
        if let Some(field) = field {
            if let Some(target) = entry.value.get(field).and_then(Value::as_str) {
                if dead.contains(target) {
                    return Err(format!(
                        "无法精确删除：保留的 {kind} 条目引用了被选中的条目 {target}"
                    ));
                }
            }
        }
    }

    let mut lines_out: Vec<String> = Vec::with_capacity(entries.len() + 2);
    if let Some(title) = title_raw {
        lines_out.push(title);
    }
    lines_out.push(header_raw);
    let mut removed_entries = 0usize;
    let mut kept_entries = 0usize;
    for entry in &entries {
        if dead.contains(&entry.id) {
            removed_entries += 1;
            continue;
        }
        kept_entries += 1;
        let Some(parent_id) = &entry.parent_id else {
            lines_out.push(entry.raw_line.clone());
            continue;
        };
        if !dead.contains(parent_id) {
            lines_out.push(entry.raw_line.clone());
            continue;
        }
        let parent = nearest_live_parent(parent_id, &dead, &by_id, &entries);
        let mut value = entry.value.clone();
        value.insert(
            "parentId".into(),
            parent.map(Value::String).unwrap_or(Value::Null),
        );
        lines_out.push(
            serde_json::to_string(&Value::Object(value))
                .map_err(|error| format!("serializing session entry failed: {error}"))?,
        );
    }
    Ok(TrimmedSession {
        text: format!("{}\n", lines_out.join("\n")),
        removed_entries,
        kept_entries,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(value: Value) -> String {
        serde_json::to_string(&value).unwrap()
    }

    fn entry(id: &str, parent: Option<&str>, role: &str, text: &str) -> String {
        line(serde_json::json!({
            "type": "message",
            "id": id,
            "parentId": parent,
            "timestamp": "2026-12-16T00:00:01.000Z",
            "message": { "role": role, "content": [{ "type": "text", "text": text }] }
        }))
    }

    fn branched_session() -> String {
        let mut lines = vec![
            line(serde_json::json!({ "type": "title", "title": "synthetic", "updatedAt": "2026-12-16T00:00:00.000Z" })),
            line(serde_json::json!({ "type": "session", "version": 3, "id": "s1", "timestamp": "2026-12-16T00:00:00.000Z", "cwd": "/work" })),
            line(serde_json::json!({ "type": "model_change", "id": "mc", "parentId": null })),
            entry("u1", Some("mc"), "user", "ALPHA"),
            entry("a1", Some("u1"), "assistant", "ALPHA answer"),
        ];
        for index in 1..=4 {
            let user = format!("b{index}u");
            let assistant = format!("b{index}a");
            lines.push(entry(&user, Some("a1"), "user", &format!("branch {index}")));
            lines.push(entry(&assistant, Some(&user), "assistant", &format!("branch {index} answer")));
        }
        lines.push(entry("m1u", Some("a1"), "user", "BETA"));
        lines.push(entry("m1a", Some("m1u"), "assistant", "BETA answer"));
        lines.push(line(serde_json::json!({
            "type": "label", "id": "label-main", "parentId": "m1a", "targetId": "m1a", "label": "keep"
        })));
        lines.push(line(serde_json::json!({
            "type": "label", "id": "label-branch", "parentId": "b1a", "targetId": "b1u", "label": "gone"
        })));
        lines.join("\n") + "\n"
    }

    #[test]
    fn trims_selected_dashed_branches_and_keeps_solid_branch_and_shared_prefix() {
        let text = branched_session();
        let selected = vec!["b1a".into(), "b2a".into(), "b3a".into(), "b4a".into()];
        let keep = vec!["m1a".into()];
        let trimmed = trim_session_text(&text, &selected, &keep).unwrap();
        assert_eq!(trimmed.removed_entries, 9); // 4 × (user + assistant) + branch label
        assert!(trimmed.text.contains("\"id\":\"u1\""));
        assert!(trimmed.text.contains("\"id\":\"a1\""));
        assert!(trimmed.text.contains("\"id\":\"m1u\""));
        assert!(trimmed.text.contains("\"id\":\"m1a\""));
        assert!(trimmed.text.contains("\"id\":\"label-main\""));
        assert!(!trimmed.text.contains("\"id\":\"b1u\""));
        assert!(!trimmed.text.contains("\"id\":\"b1a\""));
        assert!(!trimmed.text.contains("\"id\":\"label-branch\""));
        assert!(trimmed.text.lines().next().is_some_and(|line| line.contains("\"title\":\"synthetic\"")));
    }

    #[test]
    fn trimming_main_branch_keeps_all_dashed_branch_records() {
        let text = branched_session();
        let trimmed = trim_session_text(&text, &["m1a".into()], &["b1a".into(), "b2a".into(), "b3a".into(), "b4a".into()]).unwrap();
        assert!(trimmed.text.contains("\"id\":\"u1\""));
        assert!(trimmed.text.contains("\"id\":\"a1\""));
        assert!(!trimmed.text.contains("\"id\":\"m1u\""));
        assert!(!trimmed.text.contains("\"id\":\"m1a\""));
        assert!(trimmed.text.contains("\"id\":\"b1a\""));
        assert!(trimmed.text.contains("\"id\":\"b4a\""));
        assert!(trimmed.text.contains("\"id\":\"label-branch\""));
        assert!(!trimmed.text.contains("\"id\":\"label-main\""));
    }

    #[test]
    fn removes_trailing_descendants_of_selected_branch() {
        let mut lines: Vec<String> = branched_session().lines().map(str::to_string).collect();
        lines.push(entry("b1tail", Some("b1a"), "assistant", "late tool data"));
        let text = lines.join("\n") + "\n";
        let trimmed = trim_session_text(&text, &["b1a".into()], &["m1a".into()]).unwrap();
        assert!(!trimmed.text.contains("\"id\":\"b1tail\""));
        assert!(trimmed.text.contains("\"id\":\"m1a\""));
    }

    #[test]
    fn rejects_unknown_leaf_and_dangling_compaction_reference() {
        let text = branched_session();
        assert!(trim_session_text(&text, &["missing".into()], &["m1a".into()]).is_err());
        assert!(trim_session_text(&text, &["m1a".into()], &["missing".into()]).is_err());

        let mut lines: Vec<String> = branched_session().lines().map(str::to_string).collect();
        lines.push(line(serde_json::json!({
            "type": "compaction", "id": "c1", "parentId": "m1a", "firstKeptEntryId": "b1u", "summary": "s"
        })));
        let bad = lines.join("\n") + "\n";
        assert!(trim_session_text(&bad, &["b1a".into()], &["m1a".into()]).is_err());
    }
}
