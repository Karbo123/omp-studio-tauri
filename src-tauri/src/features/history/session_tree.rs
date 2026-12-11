// TSP 任务的会话树：只读 omp 的会话文件（jsonl，每行一个条目，`id` / `parentId` 串成树），不写它
// （对应 Electron 版 src/main/tsp/session-tree-file.ts + src/main/tasks/session-tree.ts）。
// 叶子 = 文件里最后一个消息 / compaction / 标签 / 分支摘要；model_change、session_exit 等元数据可能追加在消息之后，
// 不能拿它们当叶子。树、回溯、标签只读用户消息、压缩点、分支摘要、标签条目的内容：其余条目（助手消息、工具结果）
// 只留 type / id / parentId（助手消息再留 message.role 和正常文本块），缓存住的条目不占几十 MB。
use std::collections::{HashMap, HashSet};
use std::path::Path;

use serde::Serialize;
use serde_json::{Map, Value};

use super::session_file::read_session_text;

const MAX_TEXT_CHARS: usize = 200;

#[derive(Clone, Debug)]
pub struct SessionEntry {
    pub id: String,
    pub parent_id: Option<String>,
    pub raw: Map<String, Value>,
}

/// 文件里叶子被 `/tree` 移到了别处、但还没有新条目的那段空档：
/// 文件最后一个条目还是 `after_entry_id` 时，叶子算 `leaf_id`。
#[derive(Clone, Debug, Default)]
pub struct LeafOverride {
    pub after_entry_id: String,
    pub leaf_id: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionTreeNode {
    pub entry_id: String,
    pub kind: String,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub full_text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_entry_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_entry_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tokens_before: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub parent: Option<String>,
    pub indent: usize,
    pub on_current_branch: bool,
    pub current: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PreCompactionNode {
    pub entry_id: String,
    pub kind: String,
    pub text: String,
    pub timestamp: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tokens_before: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kept: Option<bool>,
}

fn is_record(value: Option<&Value>) -> Option<&Map<String, Value>> {
    value.and_then(Value::as_object)
}

/// 条目里的正常文本块（字符串内容也算），用换行连起来；不是消息或没有内容时为空。
fn text_blocks(entry: &Map<String, Value>) -> String {
    if entry.get("type").and_then(Value::as_str) != Some("message") {
        return String::new();
    }
    let Some(message) = is_record(entry.get("message")) else {
        return String::new();
    };
    match message.get("content") {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|block| {
                let block = block.as_object()?;
                if block.get("type").and_then(Value::as_str) != Some("text") {
                    return None;
                }
                block.get("text").and_then(Value::as_str).map(str::to_owned)
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// 助手消息里的正常文本块（去掉 thinking / toolCall 等）；没有文本时为空数组。
fn assistant_text_blocks(entry: &Map<String, Value>) -> Vec<String> {
    if entry.get("type").and_then(Value::as_str) != Some("message") {
        return Vec::new();
    }
    let Some(message) = is_record(entry.get("message")) else {
        return Vec::new();
    };
    match message.get("content") {
        Some(Value::String(text)) => {
            if text.is_empty() {
                Vec::new()
            } else {
                vec![text.clone()]
            }
        }
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|block| {
                let block = block.as_object()?;
                if block.get("type").and_then(Value::as_str) != Some("text") {
                    return None;
                }
                block.get("text").and_then(Value::as_str).map(str::to_owned)
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// 用户消息的完整正文（不含 omp 注入的 attribution=agent 消息）；不是用户消息返回 None。
pub fn user_entry_full_text(entry: &Map<String, Value>) -> Option<String> {
    if entry.get("type").and_then(Value::as_str) != Some("message") {
        return None;
    }
    let message = is_record(entry.get("message"))?;
    if message.get("role").and_then(Value::as_str) != Some("user")
        || message.get("attribution").and_then(Value::as_str) == Some("agent")
    {
        return None;
    }
    Some(text_blocks(entry))
}

/// 用户消息的第一行预览；不是用户消息返回 None。
pub fn user_entry_text(entry: &Map<String, Value>) -> Option<String> {
    let full = user_entry_full_text(entry)?;
    let first_line = full
        .split('\n')
        .find(|line| !line.trim().is_empty())
        .unwrap_or("")
        .trim();
    Some(super::index::truncate_chars(first_line, MAX_TEXT_CHARS))
}

fn is_assistant_message(entry: &Map<String, Value>) -> bool {
    entry.get("type").and_then(Value::as_str) == Some("message")
        && is_record(entry.get("message"))
            .and_then(|message| message.get("role"))
            .and_then(Value::as_str)
            == Some("assistant")
}

/// 条目 id 是不是能打标签的节点：用户消息、助手消息、压缩点、分支摘要
/// （和 Electron 版 session-tree-file.ts 的 isLabellableEntry 一致）。
pub fn is_labellable_entry(entries: &[SessionEntry], entry_id: &str) -> bool {
    let Some(entry) = entries.iter().find(|candidate| candidate.id == entry_id) else {
        return false;
    };
    let kind = entry.raw.get("type").and_then(Value::as_str);
    kind == Some("compaction")
        || kind == Some("branch_summary")
        || user_entry_full_text(&entry.raw).is_some()
        || is_assistant_message(&entry.raw)
}

/// 助手消息的正常文本回答：只看 text 块；没有文字返回 None。
fn assistant_entry_text(entry: &Map<String, Value>) -> Option<String> {
    if entry.get("type").and_then(Value::as_str) != Some("message") {
        return None;
    }
    let message = is_record(entry.get("message"))?;
    if message.get("role").and_then(Value::as_str) != Some("assistant") {
        return None;
    }
    let text = text_blocks(entry).trim().to_string();
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

/// 预览文字：取第一个非空行，截断到 200 字；完整文字另放 fullText。
fn preview_text(full: &str) -> String {
    let line = full
        .split('\n')
        .find(|candidate| !candidate.trim().is_empty())
        .unwrap_or("")
        .trim();
    super::index::truncate_chars(line, MAX_TEXT_CHARS)
}

fn strip_prefix<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let rest = text.trim_start();
    rest.strip_prefix(prefix)
}

/// 摘要预览：去掉 omp 固定的开头、Markdown 标题和列表符号，取第一句有内容的话。
fn summary_preview(summary: &str) -> String {
    let mut body = summary;
    if let Some(rest) = strip_prefix(
        body,
        "User explored another conversation branch, then returned here.",
    ) {
        body = rest.trim_start();
    }
    if let Some(rest) = strip_prefix(body, "Exploration summary:") {
        body = rest.trim_start();
    }
    let lines: Vec<&str> = body
        .split('\n')
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    let content = lines
        .iter()
        .find(|line| !line.starts_with('#'))
        .copied()
        .or_else(|| lines.first().copied())
        .unwrap_or("");
    let mut line = content;
    let hashes = line.chars().take_while(|c| *c == '#').count();
    if (1..=6).contains(&hashes) {
        line = line[hashes..].trim_start();
    }
    let first = line.chars().next();
    if matches!(first, Some('-') | Some('*')) {
        let rest = &line[1..];
        if rest.starts_with(char::is_whitespace) {
            line = rest.trim_start();
            if let Some(rest) = line.strip_prefix('[') {
                let mut chars = rest.chars();
                let checked = matches!(chars.next(), Some(' ') | Some('x'));
                if checked && matches!(chars.next(), Some(']')) {
                    let rest = chars.as_str();
                    if rest.starts_with(char::is_whitespace) {
                        line = rest.trim_start();
                    }
                }
            }
        }
    }
    super::index::truncate_chars(line, MAX_TEXT_CHARS)
}

#[derive(Clone, Debug)]
struct Display {
    kind: &'static str,
    text: String,
    full_text: Option<String>,
    tokens_before: Option<f64>,
}

/// 条目 → 面板里的节点种类和文字；不直接显示的条目返回 None。
fn display_of(entry: &Map<String, Value>) -> Option<Display> {
    if let Some(full_text) = user_entry_full_text(entry) {
        return Some(Display {
            kind: "user",
            text: preview_text(&full_text),
            full_text: Some(full_text),
            tokens_before: None,
        });
    }
    match entry.get("type").and_then(Value::as_str) {
        Some("compaction") => Some(Display {
            kind: "compaction",
            text: String::new(),
            full_text: None,
            tokens_before: entry
                .get("tokensBefore")
                .and_then(Value::as_f64)
                .filter(|value| value.is_finite()),
        }),
        Some("branch_summary") => Some(Display {
            kind: "branch_summary",
            text: entry
                .get("summary")
                .and_then(Value::as_str)
                .map(summary_preview)
                .unwrap_or_default(),
            full_text: None,
            tokens_before: None,
        }),
        _ => None,
    }
}

#[derive(Default)]
struct EntriesAccumulator {
    entries: Vec<SessionEntry>,
    /// 刚读到一行坏行：后面再有内容就是文件坏了。
    pending_invalid: bool,
    corrupt: bool,
}

impl EntriesAccumulator {
    fn entry(&mut self, raw: &Map<String, Value>) {
        if self.pending_invalid {
            self.corrupt = true;
        }
        let kind = raw.get("type").and_then(Value::as_str);
        if matches!(kind, Some("session" | "title")) {
            return;
        }
        let Some(id) = raw.get("id").and_then(Value::as_str) else {
            return;
        };
        let parent_id = raw
            .get("parentId")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let kept = if matches!(kind, Some("compaction" | "branch_summary" | "label"))
            || user_entry_text(raw).is_some()
        {
            raw.clone()
        } else if kind == Some("message")
            && is_record(raw.get("message"))
                .and_then(|message| message.get("role"))
                .and_then(Value::as_str)
                == Some("assistant")
        {
            let mut kept = Map::new();
            if let Some(kind) = kind {
                kept.insert("type".into(), Value::String(kind.to_string()));
            }
            kept.insert("id".into(), Value::String(id.to_string()));
            kept.insert(
                "parentId".into(),
                parent_id.clone().map(Value::String).unwrap_or(Value::Null),
            );
            if let Some(timestamp) = raw.get("timestamp").and_then(Value::as_str) {
                kept.insert("timestamp".into(), Value::String(timestamp.to_string()));
            }
            let content: Vec<Value> = assistant_text_blocks(raw)
                .into_iter()
                .map(|text| {
                    let mut block = Map::new();
                    block.insert("type".into(), Value::String("text".into()));
                    block.insert("text".into(), Value::String(text));
                    Value::Object(block)
                })
                .collect();
            let mut message = Map::new();
            message.insert("role".into(), Value::String("assistant".into()));
            message.insert("content".into(), Value::Array(content));
            kept.insert("message".into(), Value::Object(message));
            kept
        } else {
            let mut kept = Map::new();
            if let Some(kind) = kind {
                kept.insert("type".into(), Value::String(kind.to_string()));
            }
            kept.insert("id".into(), Value::String(id.to_string()));
            kept.insert(
                "parentId".into(),
                parent_id.clone().map(Value::String).unwrap_or(Value::Null),
            );
            kept
        };
        self.entries.push(SessionEntry {
            id: id.to_string(),
            parent_id,
            raw: kept,
        });
    }

    fn invalid(&mut self) {
        if self.pending_invalid {
            self.corrupt = true;
        }
        self.pending_invalid = true;
    }

    fn into_entries(self) -> Result<Vec<SessionEntry>, String> {
        if self.corrupt {
            return Err("session file has a line that is not valid JSON before its end".into());
        }
        Ok(self.entries)
    }
}

/// 会话文件内容 → 条目（按文件顺序），规则见 EntriesAccumulator。
pub fn parse_session_entries(text: &str) -> Result<Vec<SessionEntry>, String> {
    let mut accumulator = EntriesAccumulator::default();
    for line in text.split('\n') {
        if line.trim().is_empty() {
            continue;
        }
        match serde_json::from_str::<Value>(line) {
            Ok(value) => {
                if let Some(entry) = value.as_object() {
                    accumulator.entry(entry);
                }
            }
            Err(_) => accumulator.invalid(),
        }
    }
    accumulator.into_entries()
}

/// 读会话文件的条目（只读）。文件还不存在时为空。
pub fn read_session_entries(file: &Path) -> Result<Vec<SessionEntry>, String> {
    let Some(text) = read_session_text(file)? else {
        return Ok(Vec::new());
    };
    parse_session_entries(&text)
}

/// 文件的叶子：最后一个消息 / compaction / 标签 / 分支摘要（有 override 且文件还没往下长时用它）。
pub fn file_leaf_id(
    entries: &[SessionEntry],
    override_value: Option<&LeafOverride>,
) -> Option<String> {
    let last = entries.last()?;
    if let Some(override_value) = override_value {
        if override_value.after_entry_id == last.id {
            return override_value.leaf_id.clone();
        }
    }
    for entry in entries.iter().rev() {
        if matches!(
            entry.raw.get("type").and_then(Value::as_str),
            Some("message" | "compaction" | "label" | "branch_summary")
        ) {
            return Some(entry.id.clone());
        }
    }
    None
}

struct RawNode {
    entry: Map<String, Value>,
    children: Vec<usize>,
}

#[derive(Clone, Debug)]
struct ListedNode {
    entry_id: String,
    kind: &'static str,
    text: String,
    full_text: Option<String>,
    first_entry_id: Option<String>,
    last_entry_id: Option<String>,
    tokens_before: Option<f64>,
    label: Option<String>,
    parent: i32,
    children: Vec<usize>,
}

#[derive(Clone, Debug)]
struct LabelEntry {
    at: i64,
    label: Option<String>,
}

fn timestamp_millis(value: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(value)
        .ok()
        .map(|time| time.timestamp_millis())
}

/// 条目 → `{entry, children}` 嵌套；没有父的和父不在文件里的当根。
fn link_entries(entries: &[SessionEntry]) -> (Vec<RawNode>, Vec<usize>) {
    let mut nodes: Vec<RawNode> = entries
        .iter()
        .map(|entry| RawNode {
            entry: entry.raw.clone(),
            children: Vec::new(),
        })
        .collect();
    let mut by_id: HashMap<&str, usize> = HashMap::new();
    for (index, entry) in entries.iter().enumerate() {
        by_id.insert(entry.id.as_str(), index);
    }
    let mut roots = Vec::new();
    for entry in entries {
        let node_index = *by_id.get(entry.id.as_str()).unwrap_or(&0);
        let parent = entry
            .parent_id
            .as_deref()
            .filter(|parent| *parent != entry.id)
            .and_then(|parent| by_id.get(parent).copied());
        match parent {
            Some(parent) => nodes[parent].children.push(node_index),
            None => roots.push(node_index),
        }
    }
    (nodes, roots)
}

/// 先序（兄弟按会话文件里的先后）展开用户消息、合并后的 AI Output、压缩点和分支摘要。
pub fn build_session_tree(entries: &[SessionEntry], leaf_id: Option<&str>) -> Vec<SessionTreeNode> {
    let (nodes, roots) = link_entries(entries);

    let mut parent_of: HashMap<String, Option<String>> = HashMap::new();
    let mut listed: Vec<ListedNode> = Vec::new();
    let mut labels: HashMap<String, LabelEntry> = HashMap::new();
    let mut assistant_by_user: HashMap<String, Vec<(String, String)>> = HashMap::new();
    let mut user_listed_index: HashMap<String, usize> = HashMap::new();

    let mut stack: Vec<(usize, i32, Option<String>)> =
        roots.iter().rev().map(|root| (*root, -1, None)).collect();
    while let Some((node_index, listed_parent, owner_user)) = stack.pop() {
        let node = &nodes[node_index];
        let id = node
            .entry
            .get("id")
            .and_then(Value::as_str)
            .map(str::to_owned);
        if let Some(id) = &id {
            parent_of.insert(
                id.clone(),
                node.entry
                    .get("parentId")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            );
        }
        let shown = id.as_ref().and_then(|_| display_of(&node.entry));
        let mut next_parent = listed_parent;
        let mut next_owner = owner_user.clone();
        if let (Some(id), Some(shown)) = (&id, &shown) {
            let index = listed.len();
            listed.push(ListedNode {
                entry_id: id.clone(),
                kind: shown.kind,
                text: shown.text.clone(),
                full_text: shown.full_text.clone(),
                first_entry_id: None,
                last_entry_id: None,
                tokens_before: shown.tokens_before,
                label: None,
                parent: listed_parent,
                children: Vec::new(),
            });
            if listed_parent >= 0 {
                listed[listed_parent as usize].children.push(index);
            }
            next_parent = index as i32;
            if shown.kind == "user" {
                user_listed_index.insert(id.clone(), index);
                next_owner = Some(id.clone());
            }
        }
        if let (Some(id), Some(owner)) = (&id, &next_owner) {
            if let Some(answer) = assistant_entry_text(&node.entry) {
                assistant_by_user
                    .entry(owner.clone())
                    .or_default()
                    .push((answer, id.clone()));
            }
        }
        if node.entry.get("type").and_then(Value::as_str) == Some("label") {
            if let Some(target) = node.entry.get("targetId").and_then(Value::as_str) {
                let at = node
                    .entry
                    .get("timestamp")
                    .and_then(Value::as_str)
                    .and_then(timestamp_millis)
                    .unwrap_or(0);
                let label = node
                    .entry
                    .get("label")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|label| !label.is_empty())
                    .map(str::to_owned);
                let replace = labels
                    .get(target)
                    .map(|previous| at >= previous.at)
                    .unwrap_or(true);
                if replace {
                    labels.insert(target.to_string(), LabelEntry { at, label });
                }
            }
        }
        for child in node.children.iter().rev() {
            let child_owner = if shown.as_ref().is_some_and(|shown| shown.kind == "user") {
                id.clone().or_else(|| next_owner.clone())
            } else {
                next_owner.clone()
            };
            stack.push((*child, next_parent, child_owner));
        }
    }

    // 每个用户节点后面插入一个合并后的 AI Output。
    let mut ai_old_index: HashSet<usize> = HashSet::new();
    for (user_entry_id, user_index) in &user_listed_index {
        if assistant_by_user.contains_key(user_entry_id) {
            ai_old_index.insert(*user_index);
        }
    }
    let mut old_to_new: HashMap<usize, usize> = HashMap::new();
    let mut merged: Vec<ListedNode> = Vec::new();
    let mut ai_new_index: HashMap<usize, usize> = HashMap::new();
    for old_index in 0..listed.len() {
        let old = listed[old_index].clone();
        let parent_old = old.parent;
        let mut parent = if parent_old >= 0 {
            old_to_new
                .get(&(parent_old as usize))
                .copied()
                .map(|value| value as i32)
                .unwrap_or(-1)
        } else {
            -1
        };
        if parent_old >= 0 {
            if let Some(ai) = ai_new_index.get(&(parent_old as usize)) {
                parent = *ai as i32;
            }
        }
        let index = merged.len();
        old_to_new.insert(old_index, index);
        merged.push(ListedNode {
            parent,
            ..old.clone()
        });
        if old.kind == "user" && ai_old_index.contains(&old_index) {
            let bucket = assistant_by_user
                .get(&old.entry_id)
                .cloned()
                .unwrap_or_default();
            let full_text = bucket
                .iter()
                .map(|(text, _)| text.as_str())
                .collect::<Vec<_>>()
                .join("\n\n");
            let mut label: Option<String> = None;
            let mut label_at = -1i64;
            for (_, entry_id) in &bucket {
                if let Some(candidate) = labels.get(entry_id) {
                    if candidate.label.is_some() && candidate.at >= label_at {
                        label = candidate.label.clone();
                        label_at = candidate.at;
                    }
                }
            }
            let ai_index = merged.len();
            ai_new_index.insert(old_index, ai_index);
            let first_entry_id = bucket.first().map(|(_, id)| id.clone());
            let last_entry_id = bucket.last().map(|(_, id)| id.clone());
            merged.push(ListedNode {
                entry_id: last_entry_id.clone().unwrap_or_default(),
                kind: "assistant",
                text: preview_text(&full_text),
                full_text: Some(full_text),
                first_entry_id,
                last_entry_id,
                tokens_before: None,
                label,
                parent: index as i32,
                children: Vec::new(),
            });
        }
    }

    let mut children: Vec<Vec<usize>> = vec![Vec::new(); merged.len()];
    for (index, item) in merged.iter().enumerate() {
        if item.parent >= 0 {
            children[item.parent as usize].push(index);
        }
    }
    for (index, item) in merged.iter_mut().enumerate() {
        item.children = children[index].clone();
    }

    let mut on_branch: HashSet<String> = HashSet::new();
    let mut current = leaf_id.map(str::to_owned);
    while let Some(id) = current {
        if !on_branch.insert(id.clone()) {
            break;
        }
        current = parent_of.get(&id).cloned().flatten();
    }

    let mut indents = vec![0usize; merged.len()];
    let mut result = Vec::with_capacity(merged.len());
    for (index, item) in merged.iter().enumerate() {
        let parent = if item.parent >= 0 {
            Some(&merged[item.parent as usize])
        } else {
            None
        };
        let indent = match parent {
            None => 0,
            Some(parent) => indents[item.parent as usize] + usize::from(parent.children.len() > 1),
        };
        indents[index] = indent;
        let here = on_branch.contains(&item.entry_id);
        let label = labels
            .get(&item.entry_id)
            .and_then(|entry| entry.label.clone())
            .or_else(|| item.label.clone());
        let current = here
            && !item
                .children
                .iter()
                .any(|child| on_branch.contains(&merged[*child].entry_id));
        result.push(SessionTreeNode {
            entry_id: item.entry_id.clone(),
            kind: item.kind.to_string(),
            text: item.text.clone(),
            full_text: item.full_text.clone(),
            first_entry_id: item.first_entry_id.clone(),
            last_entry_id: item.last_entry_id.clone(),
            tokens_before: item.tokens_before,
            label,
            parent: parent.map(|parent| parent.entry_id.clone()),
            indent,
            on_current_branch: here,
            current,
        });
    }
    result
}

/// 条目 → 会话树面板的节点（先序展开的用户消息）。
pub fn build_tree_from_entries(
    entries: &[SessionEntry],
    override_value: Option<&LeafOverride>,
) -> Vec<SessionTreeNode> {
    let leaf = file_leaf_id(entries, override_value);
    build_session_tree(entries, leaf.as_deref())
}

/// 从 `leaf_id` 沿 parentId 走到根的条目（叶子在前）；`leaf_id` 为 None 或不在文件里时为空。
fn branch_from<'a>(
    by_id: &HashMap<&str, &'a SessionEntry>,
    leaf_id: Option<&str>,
) -> Vec<&'a SessionEntry> {
    let mut branch = Vec::new();
    let mut seen = HashSet::new();
    let mut current = leaf_id.and_then(|id| by_id.get(id).copied());
    while let Some(entry) = current {
        if !seen.insert(entry.id.clone()) {
            break;
        }
        branch.push(entry);
        current = entry
            .parent_id
            .as_deref()
            .and_then(|parent| by_id.get(parent).copied());
    }
    branch
}

fn entry_timestamp(raw: &Map<String, Value>) -> Option<i64> {
    raw.get("timestamp")
        .and_then(Value::as_str)
        .and_then(timestamp_millis)
}

/// 压缩前历史里的一条：用户消息、正常 AI 文本回复、压缩点或分支摘要。
fn pre_compaction_node_of(entry: &SessionEntry) -> Option<PreCompactionNode> {
    let raw = &entry.raw;
    let kind = raw.get("type").and_then(Value::as_str);
    let timestamp = entry_timestamp(raw);
    if kind == Some("message") {
        if let Some(user) = user_entry_full_text(raw) {
            if user.trim().is_empty() {
                return None;
            }
            return Some(PreCompactionNode {
                entry_id: entry.id.clone(),
                kind: "user".into(),
                text: user,
                timestamp,
                tokens_before: None,
                kept: None,
            });
        }
        let text = assistant_text_blocks(raw).join("\n\n");
        let text = text.trim();
        if text.is_empty() {
            return None;
        }
        return Some(PreCompactionNode {
            entry_id: entry.id.clone(),
            kind: "assistant".into(),
            text: text.to_string(),
            timestamp,
            tokens_before: None,
            kept: None,
        });
    }
    if matches!(kind, Some("compaction" | "branch_summary")) {
        let summary = raw
            .get("summary")
            .and_then(Value::as_str)
            .or_else(|| raw.get("shortSummary").and_then(Value::as_str))
            .unwrap_or("");
        let tokens_before = raw
            .get("tokensBefore")
            .and_then(Value::as_f64)
            .filter(|value| value.is_finite());
        return Some(PreCompactionNode {
            entry_id: entry.id.clone(),
            kind: kind.unwrap_or_default().to_string(),
            text: summary.to_string(),
            timestamp,
            tokens_before,
            kept: None,
        });
    }
    None
}

/// 当前分支上最后一次压缩之前的历史（getPreCompactionHistory 的数据）。
pub fn pre_compaction_entries(
    entries: &[SessionEntry],
    override_value: Option<&LeafOverride>,
) -> Vec<PreCompactionNode> {
    let by_id: HashMap<&str, &SessionEntry> = entries
        .iter()
        .map(|entry| (entry.id.as_str(), entry))
        .collect();
    let leaf = file_leaf_id(entries, override_value);
    let branch: Vec<&SessionEntry> = branch_from(&by_id, leaf.as_deref())
        .into_iter()
        .rev()
        .collect();
    let Some(latest) = branch
        .iter()
        .rposition(|entry| entry.raw.get("type").and_then(Value::as_str) == Some("compaction"))
    else {
        return Vec::new();
    };
    let compaction = branch[latest];
    let kept_index = compaction
        .raw
        .get("firstKeptEntryId")
        .and_then(Value::as_str)
        .and_then(|kept| branch.iter().position(|entry| entry.id == kept));
    let cut = kept_index.unwrap_or(latest);
    let mut nodes: Vec<PreCompactionNode> = Vec::new();
    for entry in &branch[..cut] {
        let Some(node) = pre_compaction_node_of(entry) else {
            continue;
        };
        // 同一轮里连续多条助手文本拼成一条；用户消息是轮次边界。
        if node.kind == "assistant" {
            if let Some(previous) = nodes.last_mut() {
                if previous.kind == "assistant" {
                    if previous.text.is_empty() {
                        previous.text = node.text;
                    } else {
                        previous.text = format!("{}\n\n{}", previous.text, node.text);
                    }
                    continue;
                }
            }
        }
        nodes.push(node);
    }
    if let Some(kept_index) = kept_index {
        for entry in &branch[kept_index..latest] {
            let Some(text) = user_entry_full_text(&entry.raw) else {
                continue;
            };
            if text.trim().is_empty() {
                continue;
            }
            nodes.push(PreCompactionNode {
                entry_id: entry.id.clone(),
                kind: "user".into(),
                text,
                timestamp: entry_timestamp(&entry.raw),
                tokens_before: None,
                kept: Some(true),
            });
        }
    }
    if let Some(marker) = pre_compaction_node_of(compaction) {
        nodes.push(marker);
    }
    nodes
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINEAR: &str = include_str!("../../../../fixtures/omp-session/linear.jsonl");
    const BRANCHED: &str = include_str!("../../../../fixtures/omp-session/branched.jsonl");
    const COMPACTED: &str = include_str!("../../../../fixtures/omp-session/compacted.jsonl");
    const LABELED: &str = include_str!("../../../../fixtures/omp-session/labeled.jsonl");
    const SUMMARIZED: &str = include_str!("../../../../fixtures/omp-session/summarized.jsonl");

    #[test]
    fn linear_fixture_is_one_unindented_chain() {
        let entries = parse_session_entries(LINEAR).unwrap();
        let nodes = build_tree_from_entries(&entries, None);
        assert_eq!(
            nodes
                .iter()
                .map(|node| (
                    node.entry_id.as_str(),
                    node.kind.as_str(),
                    node.indent,
                    node.on_current_branch,
                    node.current
                ))
                .collect::<Vec<_>>(),
            vec![
                ("beac8e08", "user", 0, true, false),
                ("42095935", "assistant", 0, true, false),
                ("b772c2f5", "user", 0, true, false),
                ("b05cb500", "assistant", 0, true, true),
            ]
        );
        assert_eq!(nodes[0].text, "Reply with exactly: ALPHA. No tools.");
        assert_eq!(nodes[1].first_entry_id.as_deref(), Some("42095935"));
        assert_eq!(nodes[1].last_entry_id.as_deref(), Some("42095935"));
    }

    #[test]
    fn branched_fixture_indents_the_branch_that_is_not_current() {
        let entries = parse_session_entries(BRANCHED).unwrap();
        let nodes = build_tree_from_entries(&entries, None);
        assert_eq!(
            nodes
                .iter()
                .map(|node| (
                    node.entry_id.as_str(),
                    node.indent,
                    node.on_current_branch,
                    node.current
                ))
                .collect::<Vec<_>>(),
            vec![
                ("beac8e08", 0, true, false),
                ("42095935", 0, true, false),
                ("b772c2f5", 1, false, false),
                ("b05cb500", 1, false, false),
                ("47b8e31d", 1, true, false),
                ("a395f03a", 1, true, true),
            ]
        );
    }

    #[test]
    fn compacted_fixture_ends_with_compaction_and_pre_compaction_history() {
        let entries = parse_session_entries(COMPACTED).unwrap();
        let nodes = build_tree_from_entries(&entries, None);
        assert_eq!(nodes.len(), 5);
        assert_eq!(nodes[4].kind, "compaction");
        assert_eq!(nodes[4].text, "");
        assert_eq!(nodes[4].tokens_before, Some(8934.0));
        assert!(nodes[4].current);
        assert!(nodes[4].on_current_branch);

        let history = pre_compaction_entries(&entries, None);
        let kinds: Vec<(&str, &str)> = history
            .iter()
            .map(|node| (node.kind.as_str(), node.text.as_str()))
            .collect();
        assert_eq!(kinds[0].0, "user");
        assert!(kinds[0].1.contains("ALPHA"));
        assert_eq!(kinds[1].0, "assistant");
        assert_eq!(kinds[2].0, "user");
        assert_eq!(kinds.last().unwrap().0, "compaction");
        assert_eq!(history.last().unwrap().tokens_before, Some(8934.0));
        assert!(history.iter().all(|node| node.kept.is_none()));
    }

    #[test]
    fn labeled_fixture_attaches_label_to_user_node() {
        let entries = parse_session_entries(LABELED).unwrap();
        let nodes = build_tree_from_entries(&entries, None);
        assert_eq!(nodes[0].entry_id, "93021031");
        assert_eq!(nodes[0].label.as_deref(), Some("my label"));
        assert_eq!(nodes[1].label, None);
    }

    #[test]
    fn summarized_fixture_has_branch_summary_as_current_node() {
        let entries = parse_session_entries(SUMMARIZED).unwrap();
        let nodes = build_tree_from_entries(&entries, None);
        let summary = nodes.last().unwrap();
        assert_eq!(summary.kind, "branch_summary");
        assert!(summary.current);
        assert!(summary.on_current_branch);
        assert_eq!(summary.indent, 1);
        // 摘要和 BETA 的回答都是 u2 的子节点：两个都缩进一级，回答不在当前分支。
        let answer = &nodes[3];
        assert_eq!(answer.kind, "assistant");
        assert!(!answer.on_current_branch);
    }

    #[test]
    fn leaf_override_wins_until_the_file_grows() {
        let entries = parse_session_entries(LINEAR).unwrap();
        let last_id = entries.last().unwrap().id.clone();
        let override_value = LeafOverride {
            after_entry_id: last_id,
            leaf_id: Some("b772c2f5".into()),
        };
        let nodes = build_tree_from_entries(&entries, Some(&override_value));
        assert!(
            nodes
                .iter()
                .find(|node| node.entry_id == "b772c2f5")
                .unwrap()
                .current
        );
        assert!(!nodes.last().unwrap().current);

        let stale = LeafOverride {
            after_entry_id: "gone".into(),
            leaf_id: Some("b772c2f5".into()),
        };
        assert!(
            build_tree_from_entries(&entries, Some(&stale))
                .last()
                .unwrap()
                .current
        );
    }

    #[test]
    fn invalid_line_before_the_end_marks_the_file_corrupt() {
        let text = "{\"type\":\"message\",\"id\":\"u1\",\"parentId\":null,\"message\":{\"role\":\"user\",\"content\":\"hi\"}}\n{broken\n{\"type\":\"message\",\"id\":\"a1\",\"parentId\":\"u1\",\"message\":{\"role\":\"assistant\",\"content\":\"ok\"}}\n";
        assert!(parse_session_entries(text).is_err());
        // 写到一半的最后一行（没有换行结尾）跳过。
        let text = "{\"type\":\"message\",\"id\":\"u1\",\"parentId\":null,\"message\":{\"role\":\"user\",\"content\":\"hi\"}}\n{\"type\":\"mess";
        assert_eq!(parse_session_entries(text).unwrap().len(), 1);
    }

    #[test]
    fn user_messages_injected_by_omp_are_not_tree_nodes() {
        let text = "{\"type\":\"message\",\"id\":\"u1\",\"parentId\":null,\"message\":{\"role\":\"user\",\"content\":\"hi\",\"attribution\":\"agent\"}}\n{\"type\":\"message\",\"id\":\"u2\",\"parentId\":\"u1\",\"message\":{\"role\":\"user\",\"content\":[{\"type\":\"text\",\"text\":\"real\"}]}}\n";
        let entries = parse_session_entries(text).unwrap();
        let nodes = build_tree_from_entries(&entries, None);
        assert_eq!(nodes.len(), 1);
        assert_eq!(nodes[0].entry_id, "u2");
    }

    #[test]
    fn summary_preview_strips_omp_fixed_headers_and_markdown() {
        assert_eq!(
            summary_preview("User explored another conversation branch, then returned here.\n\n## Goal\n- do it"),
            "do it"
        );
        assert_eq!(
            summary_preview("Exploration summary:\n# Heading\n- [x] done thing"),
            "done thing"
        );
        assert_eq!(summary_preview("- plain item"), "plain item");
        assert_eq!(summary_preview("## Only heading"), "Only heading");
    }
}

/// 会话条目里的消息角色（`message.role`）；不是消息为 None。
pub fn message_role(entry: &SessionEntry) -> Option<&str> {
    entry
        .raw
        .get("message")
        .and_then(Value::as_object)
        .and_then(|message| message.get("role"))
        .and_then(Value::as_str)
}

/// omp 注入的用户消息（message.attribution: "agent"）不算用户消息。
pub fn is_user_entry(entry: &SessionEntry) -> bool {
    user_entry_full_text(&entry.raw).is_some()
}

pub fn is_assistant_entry(entry: &SessionEntry) -> bool {
    message_role(entry) == Some("assistant")
}

pub fn entry_text(entry: &SessionEntry) -> String {
    text_blocks(&entry.raw)
}

fn path_to<'a>(entries: &'a [SessionEntry], leaf: &str) -> Vec<&'a SessionEntry> {
    let by_id: HashMap<&str, &SessionEntry> = entries
        .iter()
        .map(|entry| (entry.id.as_str(), entry))
        .collect();
    let mut path = Vec::new();
    let mut current = by_id.get(leaf).copied();
    while let Some(entry) = current {
        path.push(entry);
        current = entry
            .parent_id
            .as_deref()
            .and_then(|parent| by_id.get(parent).copied());
    }
    path.reverse();
    path
}

/// 当前分支上最后一条用户消息。
pub fn last_user_on_branch<'a>(
    entries: &'a [SessionEntry],
    leaf: &str,
) -> Option<&'a SessionEntry> {
    path_to(entries, leaf)
        .into_iter()
        .rev()
        .find(|entry| is_user_entry(entry))
}

/// 任意树节点的回溯落点：停在 entryId 本身（include）或它之前。
pub struct EntryTargetInfo {
    pub entry_id: String,
    /// 落点已经是文件最后一个条目：`--fork` 起的新进程不用再移叶子。
    pub at_file_leaf: bool,
    pub last_entry_id: Option<String>,
    /// 用户消息“不包含”时回填 studio 输入框的完整文字。
    pub text: String,
}

/// 用户消息“包含”没有原生 leaf=user 入口，落到它的第一条消息子条目；没有子条目时报参考版的原话。
pub fn entry_target_info(
    entries: &[SessionEntry],
    entry_id: &str,
    include: bool,
) -> Result<EntryTargetInfo, String> {
    let entry = entries
        .iter()
        .find(|entry| entry.id == entry_id)
        .ok_or_else(|| "that entry is not in this session".to_string())?;
    let user = is_user_entry(entry);
    let leaf_id = if include {
        if user {
            entries
                .iter()
                .find(|candidate| {
                    candidate.parent_id.as_deref() == Some(entry_id)
                        && candidate.raw.get("type").and_then(Value::as_str) == Some("message")
                })
                .map(|candidate| candidate.id.clone())
                .ok_or_else(|| "that user message has no following entry to include".to_string())?
        } else {
            entry.id.clone()
        }
    } else {
        entry
            .parent_id
            .clone()
            .ok_or_else(|| "that point is before the first session entry".to_string())?
    };
    let last_entry_id = entries.last().map(|entry| entry.id.clone());
    Ok(EntryTargetInfo {
        at_file_leaf: last_entry_id.as_deref() == Some(leaf_id.as_str()),
        entry_id: leaf_id,
        last_entry_id,
        text: if user && !include {
            entry_text(entry)
        } else {
            String::new()
        },
    })
}

pub fn entry_target(
    entries: &[SessionEntry],
    entry_id: &str,
    include: bool,
) -> Result<(String, String), String> {
    let target = entry_target_info(entries, entry_id, include)?;
    Ok((target.entry_id, target.text))
}

/// 回答的分叉点（`after-answer`）：这一轮到下一条用户消息之前最后一条助手消息。
pub struct AnswerTarget {
    pub entry_id: String,
    /// 回答已经在文件最后一个条目（之间只有 session_exit 之类的标记）：不用再移叶子。
    pub at_file_leaf: bool,
    pub last_entry_id: Option<String>,
}

fn find_answer_target_from_leaf(
    entries: &[SessionEntry],
    user_id: &str,
    leaf: &str,
) -> Option<AnswerTarget> {
    let path = path_to(entries, leaf);
    let start = path.iter().position(|entry| entry.id == user_id)?;
    if !is_user_entry(path[start]) {
        return None;
    }
    let mut answer = None;
    for entry in &path[start + 1..] {
        if is_user_entry(entry) {
            break;
        }
        if is_assistant_entry(entry) {
            answer = Some(entry.id.clone());
        }
    }
    let last_entry_id = entries.last().map(|entry| entry.id.clone());
    let by_id: HashMap<&str, &SessionEntry> = entries
        .iter()
        .map(|entry| (entry.id.as_str(), entry))
        .collect();
    let mut at_file_leaf = false;
    let mut current = last_entry_id
        .as_deref()
        .and_then(|id| by_id.get(id).copied());
    while let Some(entry) = current {
        if Some(&entry.id) == answer.as_ref() {
            at_file_leaf = true;
            break;
        }
        if entry.raw.get("type").and_then(Value::as_str) == Some("message") {
            break;
        }
        current = entry
            .parent_id
            .as_deref()
            .and_then(|parent| by_id.get(parent).copied());
    }
    Some(AnswerTarget {
        entry_id: answer?,
        at_file_leaf,
        last_entry_id,
    })
}

pub fn find_answer_target(
    entries: &[SessionEntry],
    user_id: &str,
    override_value: Option<&LeafOverride>,
) -> Option<AnswerTarget> {
    let leaf = file_leaf_id(entries, override_value)?;
    find_answer_target_from_leaf(entries, user_id, &leaf)
}

/// 当前分支上一条用户消息的回答条目（叶子由调用方给出）。
pub fn find_answer_entry<'a>(
    entries: &'a [SessionEntry],
    user_id: &str,
    leaf: &str,
) -> Option<&'a SessionEntry> {
    let target = find_answer_target_from_leaf(entries, user_id, leaf)?;
    entries.iter().find(|entry| entry.id == target.entry_id)
}

pub struct ForkPoint {
    pub target: String,
    pub text: String,
    /// `after-answer` / `at-entry` 已经停在文件叶子上：新进程不用再发 `/tree`。
    pub at_file_leaf: bool,
    pub last_entry_id: Option<String>,
}

/// 校验分叉点：entryId 为 null 时取当前分支最后一条用户消息。
pub fn prepare_fork(
    entries: &[SessionEntry],
    entry_id: Option<&str>,
    mode: &str,
    leaf: &str,
) -> Result<ForkPoint, String> {
    let entry = match entry_id {
        Some(id) => entries
            .iter()
            .find(|entry| entry.id == id)
            .ok_or_else(|| "that message is not in the session file".to_string())?,
        None => last_user_on_branch(entries, leaf)
            .ok_or_else(|| "this session has no user message".to_string())?,
    };
    let last_entry_id = entries.last().map(|entry| entry.id.clone());
    match mode {
        "after-answer" => {
            if !is_user_entry(entry) {
                return Err("after-answer needs a user message".into());
            }
            let answer = find_answer_target_from_leaf(entries, &entry.id, leaf)
                .ok_or_else(|| "that message has no answer on the current branch".to_string())?;
            Ok(ForkPoint {
                target: answer.entry_id,
                text: String::new(),
                at_file_leaf: answer.at_file_leaf,
                last_entry_id: answer.last_entry_id,
            })
        }
        "before-user" => {
            if !is_user_entry(entry) {
                return Err("before-user needs a user message".into());
            }
            Ok(ForkPoint {
                target: entry.id.clone(),
                text: entry_text(entry),
                at_file_leaf: false,
                last_entry_id,
            })
        }
        "before-entry" | "at-entry" => {
            let target = entry_target_info(entries, &entry.id, mode == "at-entry")?;
            Ok(ForkPoint {
                target: target.entry_id,
                text: target.text,
                at_file_leaf: target.at_file_leaf,
                last_entry_id: target.last_entry_id,
            })
        }
        other => Err(format!("unknown fork mode {other}")),
    }
}

#[cfg(test)]
mod fork_tests {
    use super::*;

    fn entry(id: &str, parent: Option<&str>, role: &str, text: &str) -> SessionEntry {
        let mut raw = Map::new();
        raw.insert("type".into(), Value::String("message".into()));
        raw.insert(
            "message".into(),
            serde_json::json!({ "role": role, "content": [{ "type": "text", "text": text }] }),
        );
        SessionEntry {
            id: id.into(),
            parent_id: parent.map(str::to_owned),
            raw,
        }
    }

    fn tree() -> Vec<SessionEntry> {
        vec![
            entry("a", None, "user", "ALPHA"),
            entry("a1", Some("a"), "assistant", "answer A"),
            entry("b", Some("a1"), "user", "BETA"),
            entry("b1", Some("b"), "assistant", "answer B"),
        ]
    }

    #[test]
    fn finds_answers_and_last_user() {
        let entries = tree();
        assert_eq!(last_user_on_branch(&entries, "b1").unwrap().id, "b");
        assert_eq!(find_answer_entry(&entries, "a", "b1").unwrap().id, "a1");
        assert_eq!(find_answer_entry(&entries, "b", "b1").unwrap().id, "b1");
        assert!(find_answer_entry(&entries, "a1", "b1").is_none());
    }

    #[test]
    fn prepares_fork_points() {
        let entries = tree();
        let before = prepare_fork(&entries, Some("a"), "before-user", "b1").unwrap();
        assert_eq!(before.target, "a");
        assert_eq!(before.text, "ALPHA");
        let after = prepare_fork(&entries, Some("a"), "after-answer", "b1").unwrap();
        assert_eq!(after.target, "a1");
        assert_eq!(after.text, "");
        let last = prepare_fork(&entries, None, "before-user", "b1").unwrap();
        assert_eq!(last.target, "b");
        assert!(prepare_fork(&entries, Some("b1"), "before-user", "b1").is_err());
    }
}
