// Chat Graph 画布编辑的派生会话：合并 / 压缩都只在 omp 会话目录里新建一份线性派生文件，
// 不修改任何已有会话文件（和分叉同一套边界：只新增 `<时间戳>_<id>.jsonl`）。
// 派生文件把选中的分支从根到叶的条目连成单链；合并时按选择顺序拼接各分支，共享前缀只保留一份。
use std::collections::{HashMap, HashSet};
use std::path::Path;

use serde_json::{Map, Value};

use crate::tasks::registry::path_key;

use super::index::IndexedSession;
use super::session_tree::fork_session_file_path;

#[derive(Clone, Debug)]
pub struct GraphLineInput {
    pub session_id: String,
    pub leaf_entry_id: String,
    /// 合并时给第一条线；压缩时给每条线（不传则沿用源标题）。
    pub title: Option<String>,
}

#[derive(Clone, Debug)]
pub struct CreatedSession {
    pub id: String,
    pub file: String,
    pub title: String,
}

/// 校验并解析 IPC 的 lines 参数：`[{ sessionId, leafEntryId, title? }]`。
pub fn parse_lines(value: &Value) -> Result<Vec<GraphLineInput>, String> {
    parse_lines_with(value, 64, false)
}

/// 解析“保留线条”参数：允许为空数组，上限放宽到 4096 条未选中的分支。
pub fn parse_keep_lines(value: &Value) -> Result<Vec<GraphLineInput>, String> {
    parse_lines_with(value, 4096, true)
}

fn parse_lines_with(
    value: &Value,
    max_lines: usize,
    allow_empty: bool,
) -> Result<Vec<GraphLineInput>, String> {
    let items = value
        .as_array()
        .ok_or_else(|| "lines 必须是数组".to_string())?;
    if items.is_empty() && !allow_empty {
        return Err("至少选择一条线".to_string());
    }
    if items.len() > max_lines {
        return Err(format!("一次最多操作 {max_lines} 条线"));
    }
    let mut lines = Vec::with_capacity(items.len());
    for item in items {
        let object = item
            .as_object()
            .ok_or_else(|| "lines 的每一项必须是对象".to_string())?;
        let field = |name: &str| -> Result<String, String> {
            let text = object
                .get(name)
                .and_then(Value::as_str)
                .ok_or_else(|| format!("lines[].{name} 必须是字符串"))?;
            if text.trim().is_empty() || text.len() > 256 {
                return Err(format!("lines[].{name} 不能为空且不能超过 256 字节"));
            }
            Ok(text.to_string())
        };
        let title = object
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|title| !title.is_empty())
            .map(|title| super::index::truncate_chars(title, 160));
        lines.push(GraphLineInput {
            session_id: field("sessionId")?,
            leaf_entry_id: field("leafEntryId")?,
            title,
        });
    }
    Ok(lines)
}

pub fn parse_title(value: &Value) -> Result<Option<String>, String> {
    match value {
        Value::Null => Ok(None),
        Value::String(text) => {
            let title = text.trim();
            if title.is_empty() {
                Ok(None)
            } else {
                Ok(Some(super::index::truncate_chars(title, 160)))
            }
        }
        _ => Err("title 必须是字符串".to_string()),
    }
}

struct SourceFile {
    header: Map<String, Value>,
    entries: Vec<Map<String, Value>>,
}

fn parse_source_file(file: &Path) -> Result<SourceFile, String> {
    let text = super::session_file::read_session_text(file)?
        .ok_or_else(|| format!("会话文件不存在：{}", file.display()))?;
    let lines: Vec<&str> = text.split('\n').collect();
    let last_content = lines.iter().rposition(|line| !line.trim().is_empty());
    let mut header: Option<Map<String, Value>> = None;
    let mut entries: Vec<Map<String, Value>> = Vec::new();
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
        let Some(mut object) = value.as_object().cloned() else {
            return Err("会话文件里有不是对象的行".to_string());
        };
        if header.is_none() {
            match object.get("type").and_then(Value::as_str) {
                Some("title") => continue,
                Some("session") => {
                    header = Some(object);
                    continue;
                }
                _ => return Err("会话文件不是以 session 头开始".to_string()),
            }
        }
        if object.get("id").and_then(Value::as_str).is_some() {
            entries.push(std::mem::take(&mut object));
        }
    }
    let header = header.ok_or_else(|| "会话文件缺少 session 头".to_string())?;
    Ok(SourceFile { header, entries })
}

fn path_to_leaf(
    entries: &[Map<String, Value>],
    leaf_entry_id: &str,
) -> Result<Vec<Map<String, Value>>, String> {
    let by_id: HashMap<&str, usize> = entries
        .iter()
        .enumerate()
        .filter_map(|(index, entry)| {
            entry
                .get("id")
                .and_then(Value::as_str)
                .map(|id| (id, index))
        })
        .collect();
    let mut index = by_id
        .get(leaf_entry_id)
        .copied()
        .ok_or_else(|| "选中的线条终点不在源会话里".to_string())?;
    let mut chain = Vec::new();
    let mut seen = HashSet::new();
    loop {
        let entry = &entries[index];
        let id = entry
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| "会话条目缺少 id".to_string())?
            .to_string();
        if !seen.insert(id) {
            return Err("会话条目的父链有环".to_string());
        }
        chain.push(entry.clone());
        let Some(parent) = entry.get("parentId").and_then(Value::as_str) else {
            break;
        };
        let Some(&parent_index) = by_id.get(parent) else {
            // 父条目不在本文件里（旧文件被裁剪过）：到链头为止，头条目的 parentId 会在输出里置空。
            break;
        };
        index = parent_index;
    }
    chain.reverse();
    Ok(chain)
}

fn normalize_for_dedupe(entry: &Map<String, Value>) -> String {
    let mut clone = entry.clone();
    clone.remove("parentId");
    serde_json::to_string(&Value::Object(clone)).unwrap_or_default()
}

fn mapped_ref(
    entry: &Map<String, Value>,
    field: &str,
    id_map: &HashMap<String, String>,
) -> Result<Option<String>, ()> {
    match entry.get(field).and_then(Value::as_str) {
        None => Ok(None),
        Some(value) => id_map.get(value).cloned().map(Some).ok_or(()),
    }
}

fn fresh_entry_id(used_ids: &HashSet<String>) -> Result<String, String> {
    for _ in 0..16 {
        let raw_id = uuid::Uuid::new_v4().simple().to_string();
        let candidate = raw_id[..8].to_string();
        if !used_ids.contains(&candidate) {
            return Ok(candidate);
        }
    }
    Err("生成新的条目 id 失败".to_string())
}

#[derive(Clone)]
struct FinalLabel {
    entry_id: String,
    target_id: String,
    label: Option<String>,
    at: i64,
    entry_index: usize,
    raw: Map<String, Value>,
}

fn entry_timestamp_millis(entry: &Map<String, Value>) -> i64 {
    entry
        .get("timestamp")
        .and_then(Value::as_str)
        .and_then(|text| chrono::DateTime::parse_from_rfc3339(text).ok())
        .map(|time| time.timestamp_millis())
        .unwrap_or(0)
}

/// 整个源文件里每个被标记条目的最终 label（含清空标记）。label 条目在 omp 里通常挂在文件末尾、
/// 不是消息的父链节点；只按叶子的父链复制会话会丢掉这些标注，所以派生会话要在链尾补回。
fn final_labels(entries: &[Map<String, Value>]) -> Vec<FinalLabel> {
    let mut latest: HashMap<String, FinalLabel> = HashMap::new();
    for (entry_index, entry) in entries.iter().enumerate() {
        if entry.get("type").and_then(Value::as_str) != Some("label") {
            continue;
        }
        let Some(entry_id) = entry.get("id").and_then(Value::as_str) else {
            continue;
        };
        let Some(target_id) = entry.get("targetId").and_then(Value::as_str) else {
            continue;
        };
        let at = entry_timestamp_millis(entry);
        let label = entry
            .get("label")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_string);
        let record = FinalLabel {
            entry_id: entry_id.to_string(),
            target_id: target_id.to_string(),
            label,
            at,
            entry_index,
            raw: entry.clone(),
        };
        let replace = match latest.get(target_id) {
            Some(previous) => at >= previous.at,
            None => true,
        };
        if replace {
            latest.insert(target_id.to_string(), record);
        }
    }
    let mut records: Vec<FinalLabel> = latest.into_values().collect();
    records.sort_by_key(|record| (record.at, record.entry_index));
    records
}

/// 把若干条选中线合成一条线性派生会话文件并返回它的 id / 路径 / 标题。只新建文件，不改源会话。
pub fn create_derived_session(
    project_cwd: &str,
    sessions: &[IndexedSession],
    lines: &[GraphLineInput],
    title: Option<&str>,
) -> Result<CreatedSession, String> {
    if lines.is_empty() {
        return Err("至少选择一条线".to_string());
    }
    let wanted_cwd = path_key(project_cwd);
    let session_by_id: HashMap<&str, &IndexedSession> = sessions
        .iter()
        .filter(|session| path_key(&session.cwd) == wanted_cwd)
        .map(|session| (session.id.as_str(), session))
        .collect();
    let mut source_cache: HashMap<String, SourceFile> = HashMap::new();
    let mut line_chains: Vec<(String, Vec<Map<String, Value>>)> = Vec::new();
    for line in lines {
        let session = session_by_id
            .get(line.session_id.as_str())
            .copied()
            .ok_or_else(|| format!("会话 {} 不在这个项目里", line.session_id))?;
        let source = if let Some(source) = source_cache.get(&session.id) {
            source
        } else {
            let parsed = parse_source_file(Path::new(&session.file))?;
            source_cache.insert(session.id.clone(), parsed);
            source_cache.get(&session.id).expect("just inserted")
        };
        let chain = path_to_leaf(&source.entries, &line.leaf_entry_id)?;
        line_chains.push((session.id.clone(), chain));
    }
    let first_source = &line_chains[0];
    let first_session = session_by_id
        .get(first_source.0.as_str())
        .copied()
        .ok_or_else(|| "找不到第一条线的源会话".to_string())?;
    let first_file = parse_source_file(Path::new(&first_session.file))?;
    let fallback_title = first_session
        .title
        .clone()
        .or_else(|| first_session.first_prompt.clone())
        .unwrap_or_else(|| "Chat Graph".to_string());
    let derived_title = lines[0]
        .title
        .clone()
        .or_else(|| title.map(str::to_owned))
        .unwrap_or(fallback_title.clone());

    let mut output_entries: Vec<Map<String, Value>> = Vec::new();
    // (源 id, 规范化内容) → 输出 id：合并时共享前缀只保留一份；同 id 不同内容时换一个新 id，
    // 且换过之后另一条线仍带着旧的同内容条目时还要能认回原来那一份，不能按源 id 单值覆盖。
    let mut known: HashMap<(String, String), String> = HashMap::new();
    let mut used_ids: HashSet<String> = HashSet::new();
    let mut session_maps: HashMap<String, HashMap<String, String>> = HashMap::new();
    let mut included_entries: HashMap<String, HashSet<String>> = HashMap::new();
    for (session_id, chain) in &line_chains {
        let mut id_map: HashMap<String, String> = HashMap::new();
        for raw in chain {
            let old_id = raw
                .get("id")
                .and_then(Value::as_str)
                .ok_or_else(|| "会话条目缺少 id".to_string())?
                .to_string();
            let normalized = normalize_for_dedupe(raw);
            let known_key = (old_id.clone(), normalized);
            if let Some(output_id) = known.get(&known_key) {
                id_map.insert(old_id.clone(), output_id.clone());
                included_entries
                    .entry(session_id.clone())
                    .or_default()
                    .insert(old_id);
                continue;
            }
            let new_id = if !used_ids.contains(&old_id) {
                old_id.clone()
            } else {
                fresh_entry_id(&used_ids)?
            };
            let mut entry = raw.clone();
            let kind = entry
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            // 引用前面条目的字段跟着重命名后的 id 走；引用已丢失时丢弃这条元数据，避免写出坏链。
            match kind.as_str() {
                "label" => {
                    let Ok(Some(target)) = mapped_ref(&entry, "targetId", &id_map) else {
                        continue;
                    };
                    entry.insert("targetId".into(), Value::String(target));
                }
                "compaction" if entry.get("firstKeptEntryId").is_some() => {
                    let Ok(Some(kept)) = mapped_ref(&entry, "firstKeptEntryId", &id_map) else {
                        continue;
                    };
                    entry.insert("firstKeptEntryId".into(), Value::String(kept));
                }
                "branch_summary" if entry.get("fromId").is_some() => {
                    let Ok(Some(from)) = mapped_ref(&entry, "fromId", &id_map) else {
                        continue;
                    };
                    entry.insert("fromId".into(), Value::String(from));
                }
                _ => {}
            }
            entry.insert("id".into(), Value::String(new_id.clone()));
            entry.insert(
                "parentId".into(),
                output_entries
                    .last()
                    .and_then(|previous| previous.get("id").and_then(Value::as_str))
                    .map(|previous| Value::String(previous.to_string()))
                    .unwrap_or(Value::Null),
            );
            id_map.insert(old_id.clone(), new_id.clone());
            included_entries
                .entry(session_id.clone())
                .or_default()
                .insert(old_id);
            known.insert(known_key, new_id.clone());
            used_ids.insert(new_id);
            output_entries.push(entry);
        }
        session_maps
            .entry(session_id.clone())
            .or_default()
            .extend(id_map);
    }
    if output_entries.is_empty() {
        return Err("选中的线条没有可保留的会话条目".to_string());
    }

    let mut selected_sessions: Vec<String> = Vec::new();
    for (session_id, _) in &line_chains {
        if !selected_sessions.iter().any(|id| id == session_id) {
            selected_sessions.push(session_id.clone());
        }
    }
    struct PendingLabel {
        at: i64,
        order: usize,
        included: bool,
        label: Option<String>,
        raw: Map<String, Value>,
    }
    let mut labels_by_target: HashMap<String, PendingLabel> = HashMap::new();
    for (session_order, session_id) in selected_sessions.iter().enumerate() {
        let Some(source) = source_cache.get(session_id) else {
            continue;
        };
        let Some(mapping) = session_maps.get(session_id) else {
            continue;
        };
        let included = included_entries.get(session_id);
        for record in final_labels(&source.entries) {
            let Some(output_target) = mapping.get(&record.target_id) else {
                continue;
            };
            let order = session_order * 1_000_000 + record.entry_index;
            let candidate = PendingLabel {
                at: record.at,
                order,
                included: included.is_some_and(|set| set.contains(&record.entry_id)),
                label: record.label,
                raw: record.raw,
            };
            let replace = match labels_by_target.get(output_target) {
                Some(previous) => {
                    candidate.at > previous.at
                        || (candidate.at == previous.at && candidate.order >= previous.order)
                }
                None => true,
            };
            if replace {
                labels_by_target.insert(output_target.clone(), candidate);
            }
        }
    }
    let mut pending_labels: Vec<(String, PendingLabel)> = labels_by_target.into_iter().collect();
    pending_labels.sort_by_key(|(_, label)| (label.at, label.order));
    for (output_target, label) in pending_labels {
        if label.included {
            continue;
        }
        let has_visible_label = output_entries.iter().any(|entry| {
            entry.get("type").and_then(Value::as_str) == Some("label")
                && entry.get("targetId").and_then(Value::as_str) == Some(output_target.as_str())
                && entry
                    .get("label")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .is_some_and(|text| !text.is_empty())
        });
        if label.label.is_none() && !has_visible_label {
            continue;
        }
        let mut entry = label.raw;
        let old_id = entry
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let new_id = if !old_id.is_empty() && !used_ids.contains(&old_id) {
            old_id
        } else {
            fresh_entry_id(&used_ids)?
        };
        entry.insert("id".into(), Value::String(new_id.clone()));
        entry.insert("targetId".into(), Value::String(output_target));
        entry.insert(
            "parentId".into(),
            Value::String(
                output_entries
                    .last()
                    .and_then(|previous| previous.get("id").and_then(Value::as_str))
                    .ok_or_else(|| "派生会话缺少尾部条目".to_string())?
                    .to_string(),
            ),
        );
        used_ids.insert(new_id);
        output_entries.push(entry);
    }

    let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let new_id = uuid::Uuid::new_v4().to_string();
    let mut header = first_file.header;
    header.insert("type".into(), Value::String("session".into()));
    header.insert("id".into(), Value::String(new_id.clone()));
    header.insert("timestamp".into(), Value::String(now.clone()));
    header.insert("title".into(), Value::String(derived_title.clone()));
    header.insert("cwd".into(), Value::String(project_cwd.to_string()));
    header.remove("parentSession");
    header.remove("forkTrigger");
    header.remove("forkedAt");
    header.remove("branchOf");
    header.insert(
        "providerPromptCacheKey".into(),
        Value::String(new_id.clone()),
    );

    let file = fork_session_file_path(&first_session.file, &new_id, &now)?;
    let mut lines_out: Vec<String> = Vec::with_capacity(output_entries.len() + 1);
    lines_out.push(
        serde_json::to_string(&Value::Object(header))
            .map_err(|error| format!("serializing session header failed: {error}"))?,
    );
    for entry in output_entries {
        lines_out.push(
            serde_json::to_string(&Value::Object(entry))
                .map_err(|error| format!("serializing session entry failed: {error}"))?,
        );
    }
    crate::settings::write_text_atomic(Path::new(&file), &format!("{}\n", lines_out.join("\n")))
        .map_err(|error| error.to_string())?;
    Ok(CreatedSession {
        id: new_id,
        file,
        title: derived_title,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    const BRANCHED: &str = include_str!("../../../../fixtures/omp-session/branched.jsonl");

    fn temp_dir() -> (PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!("omp-graph-edit-{}", uuid::Uuid::new_v4()));
        let bucket = dir.join("sessions").join("bucket");
        std::fs::create_dir_all(&bucket).unwrap();
        (dir, bucket)
    }

    fn session(id: &str, parent: &str, file: &Path) -> IndexedSession {
        IndexedSession {
            id: id.to_string(),
            file: file.to_string_lossy().into_owned(),
            cwd: "C:/work/project".into(),
            title: Some("branched".into()),
            first_prompt: Some("prompt".into()),
            parent: Some(parent.to_string()),
            last_turn: None,
            modified_at: 0,
            size: 0,
        }
    }

    #[test]
    fn merge_dedupes_shared_prefix_and_links_selected_branches_linearly() {
        let (dir, bucket) = temp_dir();
        let source = bucket.join("2026-10-21T18-14-31-448Z_s1.jsonl");
        std::fs::write(&source, BRANCHED).unwrap();
        let sessions = vec![session("s1", "", &source)];
        let lines = vec![
            GraphLineInput {
                session_id: "s1".into(),
                leaf_entry_id: "b05cb500".into(),
                title: None,
            },
            GraphLineInput {
                session_id: "s1".into(),
                leaf_entry_id: "a395f03a".into(),
                title: None,
            },
        ];
        let created =
            create_derived_session("C:/work/project", &sessions, &lines, Some("merged")).unwrap();
        let text = std::fs::read_to_string(&created.file).unwrap();
        let mut values: Vec<Value> = text
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let header = values.remove(0);
        let entries = values;
        assert!(!entries.is_empty());
        let ids: Vec<String> = entries
            .iter()
            .map(|entry| entry["id"].as_str().unwrap().to_string())
            .collect();
        // 两条分支共享的前缀只出现一次，后一条分支的新条目接在前一条后面。
        assert_eq!(ids.iter().filter(|id| *id == "beac8e08").count(), 1);
        assert!(ids.contains(&"b05cb500".to_string()));
        assert!(ids.contains(&"a395f03a".to_string()));
        for pair in entries.windows(2) {
            assert_eq!(pair[1]["parentId"], pair[0]["id"]);
        }
        assert!(entries[0]["parentId"].is_null());
        assert_eq!(header["type"], "session");
        assert_eq!(header["title"], "merged");
        assert!(header.get("parentSession").is_none());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn dedupes_each_id_content_pair_independently_across_three_lines() {
        let (dir, bucket) = temp_dir();
        let write = |name: &str, id: &str, text: &str| {
            let file = bucket.join(name);
            let body = format!(
                "{{\"type\":\"session\",\"version\":3,\"id\":\"{id}\",\"timestamp\":\"2026-10-21T18:14:31.448Z\",\"cwd\":\"C:/work/project\"}}\n\
                 {{\"type\":\"message\",\"id\":\"u1\",\"parentId\":null,\"timestamp\":\"2026-10-21T18:14:32.000Z\",\"message\":{{\"role\":\"user\",\"content\":[{{\"type\":\"text\",\"text\":\"{text}\"}}]}}}}\n"
            );
            std::fs::write(&file, body).unwrap();
            file
        };
        let files = [
            write("a.jsonl", "a", "same"),
            write("b.jsonl", "b", "different"),
            write("c.jsonl", "c", "same"),
        ];
        let sessions: Vec<IndexedSession> = files
            .iter()
            .enumerate()
            .map(|(index, file)| session(["a", "b", "c"][index], "", file))
            .collect();
        let lines: Vec<GraphLineInput> = ["a", "b", "c"]
            .iter()
            .map(|id| GraphLineInput {
                session_id: (*id).into(),
                leaf_entry_id: "u1".into(),
                title: None,
            })
            .collect();
        let created = create_derived_session("C:/work/project", &sessions, &lines, None).unwrap();
        let text = std::fs::read_to_string(&created.file).unwrap();
        let entries: Vec<Value> = text
            .lines()
            .skip(1)
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(
            entries.len(),
            2,
            "the third line repeats the first id+content and must dedupe"
        );
        assert_ne!(entries[0]["id"], entries[1]["id"]);
        assert_eq!(entries[1]["parentId"], entries[0]["id"]);
        assert_eq!(entries[1]["message"]["content"][0]["text"], "different");
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn preserves_off_chain_message_labels_in_derived_session() {
        let (dir, bucket) = temp_dir();
        let source = bucket.join("2026-10-23T15-39-49-932Z_labeled.jsonl");
        std::fs::write(
            &source,
            include_str!("../../../../fixtures/omp-session/labeled.jsonl"),
        )
        .unwrap();
        let sessions = vec![session("labeled", "", &source)];
        let created = create_derived_session(
            "C:/work/project",
            &sessions,
            &[GraphLineInput {
                session_id: "labeled".into(),
                leaf_entry_id: "75661b9c".into(),
                title: None,
            }],
            None,
        )
        .unwrap();
        let text = std::fs::read_to_string(&created.file).unwrap();
        let entries: Vec<Value> = text
            .lines()
            .skip(1)
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let label = entries
            .iter()
            .find(|entry| entry["type"] == "label")
            .expect("off-chain message label should be preserved");
        assert_eq!(label["label"], "my label");
        assert_eq!(label["targetId"], "93021031");
        assert_eq!(
            label["parentId"],
            entries[entries.len() - 2]["id"],
            "re-attached label entry must continue the linear chain"
        );
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn remaps_compaction_kept_entry_in_derived_session() {
        let (dir, bucket) = temp_dir();
        let source = bucket.join("2026-10-21T18-31-34-200Z_compacted.jsonl");
        std::fs::write(
            &source,
            include_str!("../../../../fixtures/omp-session/compacted.jsonl"),
        )
        .unwrap();
        let sessions = vec![session("compacted", "", &source)];
        let created = create_derived_session(
            "C:/work/project",
            &sessions,
            &[GraphLineInput {
                session_id: "compacted".into(),
                leaf_entry_id: "7e4ee1fd".into(),
                title: None,
            }],
            None,
        )
        .unwrap();
        let text = std::fs::read_to_string(&created.file).unwrap();
        let entries: Vec<Value> = text
            .lines()
            .skip(1)
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let compaction = entries
            .iter()
            .find(|entry| entry["type"] == "compaction")
            .expect("compaction entry should stay in derived chain");
        let kept = compaction["firstKeptEntryId"].as_str().unwrap();
        assert!(
            entries.iter().any(|entry| entry["id"] == kept),
            "firstKeptEntryId must reference an entry kept in the derived session"
        );
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn rejects_unknown_session_or_leaf_without_writing() {
        let (dir, bucket) = temp_dir();
        let source = bucket.join("s.jsonl");
        std::fs::write(&source, BRANCHED).unwrap();
        let sessions = vec![session("s1", "", &source)];
        let error = create_derived_session(
            "C:/work/project",
            &sessions,
            &[GraphLineInput {
                session_id: "s1".into(),
                leaf_entry_id: "missing".into(),
                title: None,
            }],
            None,
        )
        .unwrap_err();
        assert!(error.contains("终点"));
        assert_eq!(std::fs::read_dir(&bucket).unwrap().count(), 1);
        std::fs::remove_dir_all(dir).ok();
    }
}
