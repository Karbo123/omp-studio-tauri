// TSP 文档模型：程序发来的 o / f / t / x / b 按规范应用到一份内存文档上。
// 和 Electron 版 src/shared/tsp/document.ts 逐条对齐；主进程是权威副本，快照和批次推给渲染进程。
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};

use indexmap::IndexMap;
use serde::Serialize;
use serde_json::{Map, Value};

pub const STATUS_TOAST_ROLE: &str = "omp.toast.status";
pub const TEXT_KINDS: [&str; 9] = [
    "text", "md", "code", "ansi", "math", "editor", "input", "shimmer", "doc",
];
const SCROLL_KEEP: usize = 32;
const SCROLL_BY: [&str; 6] = [
    "line-up",
    "line-down",
    "page-up",
    "page-down",
    "start",
    "end",
];

#[derive(Clone, Debug, Serialize)]
pub struct DocNode {
    pub id: String,
    pub k: String,
    pub p: Map<String, Value>,
    pub c: Vec<String>,
    pub parent: Option<String>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct StatusNoteAction {
    pub act: String,
    pub label: String,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct StatusNote {
    pub text: String,
    pub id: String,
    pub anchor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action: Option<StatusNoteAction>,
    /// 出现序号：omp 原地换文字时换新号。不序列化，只给主进程的增量读取用（参考版 `#seenNotes` 的 WeakSet）。
    #[serde(skip)]
    pub occurrence: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct Reveal {
    pub id: String,
    #[serde(rename = "where")]
    pub where_: String,
    pub seq: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct DocScroll {
    pub id: String,
    pub by: String,
    pub seq: u64,
}

#[derive(Clone, Debug)]
pub struct DocSurface {
    pub id: String,
    pub mode: String,
    pub title: Option<String>,
    pub role: Option<String>,
    pub nodes: IndexMap<String, DocNode>,
    pub focus: Option<String>,
    pub reveal: Option<Reveal>,
    pub scrolls: Vec<DocScroll>,
    pub suspended: bool,
    pub last_frame: i64,
    pub status_notes: Vec<StatusNote>,
    pub tools_expanded: bool,
}

#[derive(Clone, Debug)]
pub struct DocBlob {
    pub mime: Option<String>,
    pub data: String,
}

#[derive(Clone, Debug, Default)]
pub struct TspDocument {
    pub surfaces: IndexMap<String, DocSurface>,
    pub live: HashSet<String>,
    pub blobs: HashMap<String, DocBlob>,
    pub reveal_seq: u64,
}

#[derive(Clone, Debug)]
pub enum DocMessage {
    Open(Value),
    Frame(Value),
    Close(Value),
    Blob {
        id: String,
        mime: Option<String>,
        data: String,
    },
}

#[derive(Clone, Debug, Serialize)]
pub struct OpError {
    pub op: i64,
    pub msg: String,
}

#[derive(Clone, Debug, Default)]
pub struct ApplyResult {
    pub errors: Vec<OpError>,
    pub changed: HashMap<String, HashSet<String>>,
}

impl TspDocument {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn apply(&mut self, message: &DocMessage) -> ApplyResult {
        let mut result = ApplyResult::default();
        match message {
            DocMessage::Open(body) => self.open_surface(body, &mut result),
            DocMessage::Frame(body) => self.apply_frame(body, &mut result),
            DocMessage::Close(body) => self.close_surface(body, &mut result),
            DocMessage::Blob { id, mime, data } => {
                self.blobs.insert(
                    id.to_lowercase(),
                    DocBlob {
                        mime: mime.clone(),
                        data: data.clone(),
                    },
                );
            }
        }
        result
    }

    fn changed_set<'a>(result: &'a mut ApplyResult, surface: &str) -> &'a mut HashSet<String> {
        result.changed.entry(surface.to_string()).or_default()
    }

    fn open_surface(&mut self, open: &Value, result: &mut ApplyResult) {
        let Some(id) = open.get("id").and_then(Value::as_str) else {
            return;
        };
        if id.is_empty() {
            return;
        }
        if let Some(existing) = self.surfaces.get(id) {
            if open.get("adopt").and_then(Value::as_bool) == Some(true) {
                let _ = existing;
                self.live.insert(id.to_string());
                return;
            }
        }
        let mode = open.get("mode").and_then(Value::as_str).unwrap_or("inline");
        let title = open.get("title").and_then(Value::as_str).map(str::to_owned);
        let role = open.get("role").and_then(Value::as_str).map(str::to_owned);
        let mut nodes = IndexMap::new();
        nodes.insert(
            id.to_string(),
            DocNode {
                id: id.to_string(),
                k: "col".into(),
                p: Map::new(),
                c: Vec::new(),
                parent: None,
            },
        );
        self.surfaces.shift_remove(id);
        self.surfaces.insert(
            id.to_string(),
            DocSurface {
                id: id.to_string(),
                mode: mode.to_string(),
                title,
                role,
                nodes,
                focus: None,
                reveal: None,
                scrolls: Vec::new(),
                suspended: false,
                last_frame: 0,
                status_notes: Vec::new(),
                tools_expanded: false,
            },
        );
        self.live.insert(id.to_string());
        Self::changed_set(result, id).insert(id.to_string());
    }

    fn close_surface(&mut self, close: &Value, result: &mut ApplyResult) {
        let Some(id) = close.get("id").and_then(Value::as_str) else {
            return;
        };
        let Some(_surface) = self.surfaces.get(id) else {
            return;
        };
        self.live.remove(id);
        if close.get("keep").and_then(Value::as_bool) != Some(true) {
            self.surfaces.shift_remove(id);
            Self::changed_set(result, id).insert(id.to_string());
            return;
        }
        let changed = Self::changed_set(result, id);
        let surface = self.surfaces.get_mut(id).expect("surface exists");
        for region in ["dock", "layer"] {
            if surface.nodes.contains_key(region) {
                remove_subtree(surface, region, changed);
            }
        }
        surface.focus = None;
    }

    fn apply_frame(&mut self, frame: &Value, result: &mut ApplyResult) {
        let Some(sf) = frame.get("sf").and_then(Value::as_str) else {
            result.errors.push(OpError {
                op: -1,
                msg: format!(
                    "frame for unknown or closed surface {}",
                    display(frame.get("sf"))
                ),
            });
            return;
        };
        let Some(_) = self.surfaces.get(sf) else {
            result.errors.push(OpError {
                op: -1,
                msg: format!("frame for unknown or closed surface {sf}"),
            });
            return;
        };
        if !self.live.contains(sf) {
            result.errors.push(OpError {
                op: -1,
                msg: format!("frame for unknown or closed surface {sf}"),
            });
            return;
        }
        let Some(ops) = frame.get("ops").and_then(Value::as_array) else {
            result.errors.push(OpError {
                op: -1,
                msg: format!("frame for unknown or closed surface {sf}"),
            });
            return;
        };
        let s = frame.get("s").and_then(Value::as_i64).unwrap_or(0);
        let changed = Self::changed_set(result, sf).clone();
        let surface = self.surfaces.get_mut(sf).expect("surface exists");
        surface.last_frame = s;
        let mut changed = changed;
        for (index, op) in ops.iter().enumerate() {
            if let Some(error) = apply_op(&mut self.reveal_seq, surface, op, &mut changed) {
                result.errors.push(OpError {
                    op: index as i64,
                    msg: error,
                });
            }
        }
        result.changed.insert(sf.to_string(), changed);
        let notes = status_notes_in(surface, ops);
        if notes.is_empty() {
            return;
        }
        surface.status_notes = merge_status_notes(&surface.status_notes, &notes);
        if let Some(expanded) = tool_expansion_in(&notes) {
            surface.tools_expanded = expanded;
        }
    }
}

fn display(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(other) => other.to_string(),
        None => "undefined".into(),
    }
}

fn apply_op(
    reveal_seq: &mut u64,
    surface: &mut DocSurface,
    op: &Value,
    changed: &mut HashSet<String>,
) -> Option<String> {
    let Some(list) = op.as_array() else {
        return Some("malformed op".into());
    };
    let Some(verb) = list.first().and_then(Value::as_str) else {
        return Some("malformed op".into());
    };
    match verb {
        "add" => add_op(surface, list, changed),
        "set" => set_op(surface, list, changed),
        "text" => text_op(surface, list, changed),
        "splice" => splice_op(surface, list, changed),
        "move" => move_op(surface, list, changed),
        "del" => {
            let Some(id) = list.get(1).and_then(Value::as_str) else {
                return Some("malformed op".into());
            };
            if id == surface.id {
                return Some("can't delete the surface root".into());
            }
            if !surface.nodes.contains_key(id) {
                return Some(format!("unknown id {id}"));
            }
            remove_subtree(surface, id, changed);
            None
        }
        "settle" => {
            let Some(id) = list.get(1).and_then(Value::as_str) else {
                return Some("malformed op".into());
            };
            if surface.nodes.contains_key(id) {
                None
            } else {
                Some(format!("unknown id {id}"))
            }
        }
        "focus" => {
            let Some(value) = list.get(1) else {
                return Some("malformed op".into());
            };
            match value {
                Value::Null => {
                    surface.focus = None;
                    None
                }
                Value::String(id) => {
                    if !surface.nodes.contains_key(id) {
                        return Some(format!("unknown id {id}"));
                    }
                    surface.focus = Some(id.clone());
                    None
                }
                _ => Some("malformed op".into()),
            }
        }
        "reveal" => {
            let Some(id) = list.get(1).and_then(Value::as_str) else {
                return Some("malformed op".into());
            };
            if !surface.nodes.contains_key(id) {
                return Some(format!("unknown id {id}"));
            }
            *reveal_seq += 1;
            let where_ = list.get(2).and_then(Value::as_str).unwrap_or("nearest");
            let where_ = if where_ == "start" || where_ == "end" {
                where_
            } else {
                "nearest"
            };
            surface.reveal = Some(Reveal {
                id: id.to_string(),
                where_: where_.to_string(),
                seq: *reveal_seq,
            });
            None
        }
        "scroll" => {
            let Some(id) = list.get(1).and_then(Value::as_str) else {
                return Some("malformed op".into());
            };
            let Some(by) = list.get(2).and_then(Value::as_str) else {
                return Some("malformed op".into());
            };
            if !surface.nodes.contains_key(id) {
                return Some(format!("unknown id {id}"));
            }
            if !SCROLL_BY.contains(&by) {
                return Some(format!("unknown scroll {by}"));
            }
            *reveal_seq += 1;
            surface.scrolls.push(DocScroll {
                id: id.to_string(),
                by: by.to_string(),
                seq: *reveal_seq,
            });
            if surface.scrolls.len() > SCROLL_KEEP {
                let excess = surface.scrolls.len() - SCROLL_KEEP;
                surface.scrolls.drain(0..excess);
            }
            None
        }
        "suspend" => {
            surface.suspended = true;
            None
        }
        "resume" => {
            surface.suspended = false;
            None
        }
        other => Some(format!("unknown op {other}")),
    }
}

fn add_op(surface: &mut DocSurface, op: &[Value], changed: &mut HashSet<String>) -> Option<String> {
    let Some(id) = op.get(1).and_then(Value::as_str) else {
        return Some("malformed op".into());
    };
    let Some(parent_id) = op.get(2).and_then(Value::as_str) else {
        return Some("malformed op".into());
    };
    let Some(before) = op.get(3) else {
        return Some("malformed op".into());
    };
    let before = match before {
        Value::Null => None,
        Value::String(value) => Some(value.as_str()),
        _ => return Some("add: before must be a string or null".into()),
    };
    let Some(node) = op.get(4) else {
        return Some("malformed op".into());
    };
    if node.get("id").and_then(Value::as_str) != Some(id) {
        return Some("add: id must equal node.id".into());
    }
    let Some(parent) = surface.nodes.get(parent_id) else {
        return Some(format!("unknown parent {parent_id}"));
    };
    if let Some(before) = before {
        if !parent.c.iter().any(|child| child == before) {
            return Some(format!("before {before} is not a child of {parent_id}"));
        }
    }
    let mut flat = Vec::new();
    let mut seen = HashSet::new();
    if let Some(problem) = flatten(node, parent_id, surface, &mut seen, &mut flat) {
        return Some(problem);
    }
    for record in &flat {
        changed.insert(record.id.clone());
    }
    for record in flat {
        surface.nodes.insert(record.id.clone(), record);
    }
    let Some(parent) = surface.nodes.get(parent_id).cloned() else {
        return Some(format!("unknown parent {parent_id}"));
    };
    let mut children = parent.c.clone();
    let at = before.and_then(|before| children.iter().position(|child| child == before));
    match at {
        Some(index) => children.insert(index, id.to_string()),
        None => children.push(id.to_string()),
    }
    let updated = DocNode {
        c: children,
        ..parent
    };
    changed.insert(updated.id.clone());
    surface.nodes.insert(updated.id.clone(), updated);
    None
}

fn flatten(
    node: &Value,
    parent: &str,
    surface: &DocSurface,
    seen: &mut HashSet<String>,
    out: &mut Vec<DocNode>,
) -> Option<String> {
    let Some(id) = node.get("id").and_then(Value::as_str) else {
        return Some("node without an id".into());
    };
    if id.is_empty() {
        return Some("node without an id".into());
    }
    let Some(kind) = node.get("k").and_then(Value::as_str) else {
        return Some(format!("node {id} without a kind"));
    };
    if kind.is_empty() {
        return Some(format!("node {id} without a kind"));
    }
    if surface.nodes.contains_key(id) || seen.contains(id) {
        return Some(format!("duplicate id {id}"));
    }
    seen.insert(id.to_string());
    let children = node.get("c").and_then(Value::as_array);
    let child_ids: Vec<String> = children
        .map(|list| {
            list.iter()
                .filter_map(|child| child.get("id").and_then(Value::as_str).map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    out.push(DocNode {
        id: id.to_string(),
        k: kind.to_string(),
        p: drop_nulls(node.get("p")),
        c: child_ids,
        parent: Some(parent.to_string()),
    });
    if let Some(children) = children {
        for child in children {
            if let Some(problem) = flatten(child, id, surface, seen, out) {
                return Some(problem);
            }
        }
    }
    None
}

fn drop_nulls(props: Option<&Value>) -> Map<String, Value> {
    let Some(Value::Object(props)) = props else {
        return Map::new();
    };
    props
        .iter()
        .filter(|(_, value)| !value.is_null())
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect()
}

fn set_op(surface: &mut DocSurface, op: &[Value], changed: &mut HashSet<String>) -> Option<String> {
    let Some(id) = op.get(1).and_then(Value::as_str) else {
        return Some("malformed op".into());
    };
    let Some(node) = surface.nodes.get(id) else {
        return Some(format!("unknown id {id}"));
    };
    let Some(Value::Object(props)) = op.get(2) else {
        return Some("set: props must be an object".into());
    };
    let mut next = node.p.clone();
    for (key, value) in props {
        if value.is_null() {
            next.remove(key);
        } else {
            next.insert(key.clone(), value.clone());
        }
    }
    let updated = DocNode {
        p: next,
        ..node.clone()
    };
    changed.insert(id.to_string());
    surface.nodes.insert(id.to_string(), updated);
    None
}

fn text_op(
    surface: &mut DocSurface,
    op: &[Value],
    changed: &mut HashSet<String>,
) -> Option<String> {
    let Some(id) = op.get(1).and_then(Value::as_str) else {
        return Some("malformed op".into());
    };
    let mode = op.get(2).and_then(Value::as_str).unwrap_or("replace");
    let Some(text) = op.get(3).and_then(Value::as_str) else {
        return Some("text: string expected".into());
    };
    let Some(node) = surface.nodes.get(id) else {
        return Some(format!("unknown id {id}"));
    };
    if !TEXT_KINDS.contains(&node.k.as_str()) {
        return Some(format!("{} has no primary text", node.k));
    }
    let current = node.p.get("text").and_then(Value::as_str).unwrap_or("");
    let value = if mode == "append" {
        format!("{current}{text}")
    } else {
        text.to_string()
    };
    let mut props = node.p.clone();
    props.insert("text".into(), Value::String(value));
    let updated = DocNode {
        p: props,
        ..node.clone()
    };
    changed.insert(id.to_string());
    surface.nodes.insert(id.to_string(), updated);
    None
}

fn splice_op(
    surface: &mut DocSurface,
    op: &[Value],
    changed: &mut HashSet<String>,
) -> Option<String> {
    let Some(id) = op.get(1).and_then(Value::as_str) else {
        return Some("malformed op".into());
    };
    let Some(at) = op.get(2).and_then(Value::as_i64) else {
        return Some("splice: range outside the text".into());
    };
    let Some(del) = op.get(3).and_then(Value::as_i64) else {
        return Some("splice: range outside the text".into());
    };
    let Some(text) = op.get(4).and_then(Value::as_str) else {
        return Some("malformed op".into());
    };
    let Some(node) = surface.nodes.get(id) else {
        return Some(format!("unknown id {id}"));
    };
    if !TEXT_KINDS.contains(&node.k.as_str()) {
        return Some(format!("{} has no primary text", node.k));
    }
    let current = node.p.get("text").and_then(Value::as_str).unwrap_or("");
    let units: Vec<u16> = current.encode_utf16().collect();
    if at < 0 || del < 0 || (at + del) as usize > units.len() {
        return Some("splice: range outside the text".into());
    }
    let mut next: Vec<u16> = Vec::with_capacity(units.len() + text.len());
    next.extend_from_slice(&units[..at as usize]);
    next.extend(text.encode_utf16());
    next.extend_from_slice(&units[(at + del) as usize..]);
    let value = String::from_utf16_lossy(&next);
    let mut props = node.p.clone();
    props.insert("text".into(), Value::String(value));
    let updated = DocNode {
        p: props,
        ..node.clone()
    };
    changed.insert(id.to_string());
    surface.nodes.insert(id.to_string(), updated);
    None
}

fn move_op(
    surface: &mut DocSurface,
    op: &[Value],
    changed: &mut HashSet<String>,
) -> Option<String> {
    let Some(id) = op.get(1).and_then(Value::as_str) else {
        return Some("malformed op".into());
    };
    let Some(parent_id) = op.get(2).and_then(Value::as_str) else {
        return Some("malformed op".into());
    };
    let Some(before) = op.get(3) else {
        return Some("malformed op".into());
    };
    let before = match before {
        Value::Null => None,
        Value::String(value) => Some(value.as_str()),
        _ => return Some("move: before must be a string or null".into()),
    };
    let Some(node) = surface.nodes.get(id).cloned() else {
        return Some(format!("unknown id {id}"));
    };
    if id == surface.id {
        return Some("can't move the surface root".into());
    }
    let Some(parent) = surface.nodes.get(parent_id) else {
        return Some(format!("unknown parent {parent_id}"));
    };
    if before == Some(id) {
        return Some("move: before is the node itself".into());
    }
    if let Some(before) = before {
        if !parent.c.iter().any(|child| child == before) {
            return Some(format!("before {before} is not a child of {parent_id}"));
        }
    }
    let mut cursor = Some(parent_id.to_string());
    while let Some(current) = cursor {
        if current == id {
            return Some("move: into its own subtree".into());
        }
        cursor = surface
            .nodes
            .get(&current)
            .and_then(|node| node.parent.clone());
    }
    if let Some(old_parent_id) = node.parent.clone() {
        if let Some(old_parent) = surface.nodes.get(&old_parent_id).cloned() {
            let updated = DocNode {
                c: old_parent
                    .c
                    .iter()
                    .filter(|child| *child != id)
                    .cloned()
                    .collect(),
                ..old_parent
            };
            changed.insert(updated.id.clone());
            surface.nodes.insert(updated.id.clone(), updated);
        }
    }
    let Some(target) = surface.nodes.get(parent_id).cloned() else {
        return Some(format!("unknown parent {parent_id}"));
    };
    let mut children: Vec<String> = target
        .c
        .iter()
        .filter(|child| *child != id)
        .cloned()
        .collect();
    let at = before.and_then(|before| children.iter().position(|child| child == before));
    match at {
        Some(index) => children.insert(index, id.to_string()),
        None => children.push(id.to_string()),
    }
    let updated_target = DocNode {
        c: children,
        ..target
    };
    changed.insert(updated_target.id.clone());
    surface
        .nodes
        .insert(updated_target.id.clone(), updated_target);
    let updated_node = DocNode {
        parent: Some(parent_id.to_string()),
        ..node
    };
    changed.insert(id.to_string());
    surface.nodes.insert(id.to_string(), updated_node);
    None
}

fn remove_subtree(surface: &mut DocSurface, id: &str, changed: &mut HashSet<String>) {
    let Some(node) = surface.nodes.get(id).cloned() else {
        return;
    };
    let mut stack = vec![id.to_string()];
    while let Some(current) = stack.pop() {
        let Some(record) = surface.nodes.get(&current).cloned() else {
            continue;
        };
        stack.extend(record.c.iter().cloned());
        surface.nodes.shift_remove(&current);
        changed.insert(current.clone());
        if surface.focus.as_deref() == Some(current.as_str()) {
            surface.focus = None;
        }
    }
    if let Some(parent_id) = node.parent {
        if let Some(parent) = surface.nodes.get(&parent_id).cloned() {
            let updated = DocNode {
                c: parent
                    .c
                    .iter()
                    .filter(|child| *child != id)
                    .cloned()
                    .collect(),
                ..parent
            };
            changed.insert(updated.id.clone());
            surface.nodes.insert(updated.id.clone(), updated);
        }
    }
}

// ───── 状态行 ─────

fn action_label(act: &str) -> String {
    // 和 TS 的 `act.replace(/[-_]+/g, " ")` 一致：连续的分隔符折成一个空格。
    let mut words = String::with_capacity(act.len());
    for ch in act.chars() {
        if ch == '-' || ch == '_' {
            if !words.ends_with(' ') {
                words.push(' ');
            }
        } else {
            words.push(ch);
        }
    }
    let trimmed = words.trim();
    let mut chars = trimmed.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

fn note_action(props: &Map<String, Value>) -> Option<StatusNoteAction> {
    let act = props.get("action").and_then(Value::as_str)?;
    if act.is_empty() {
        return None;
    }
    let label = props
        .get("label")
        .and_then(Value::as_str)
        .filter(|label| !label.trim().is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| action_label(act));
    Some(StatusNoteAction {
        act: act.to_string(),
        label,
    })
}

fn status_notes_in(surface: &DocSurface, ops: &[Value]) -> Vec<StatusNote> {
    let mut notes = Vec::new();
    for op in ops {
        let Some(list) = op.as_array() else { continue };
        let Some(verb) = list.first().and_then(Value::as_str) else {
            continue;
        };
        if verb == "del" {
            let Some(id) = list.get(1).and_then(Value::as_str) else {
                continue;
            };
            if let Some(known) = surface
                .status_notes
                .iter()
                .find(|note| note.id == id && note.action.is_some())
            {
                if !surface.nodes.contains_key(&known.id) {
                    notes.push(StatusNote {
                        text: known.text.clone(),
                        id: known.id.clone(),
                        anchor: known.anchor.clone(),
                        action: None,
                        occurrence: 0,
                    });
                }
            }
            continue;
        }
        if verb != "add" && verb != "set" {
            continue;
        }
        let Some(id) = list.get(1).and_then(Value::as_str) else {
            continue;
        };
        let Some(node) = surface.nodes.get(id) else {
            continue;
        };
        if node.k != "toast" || node.parent.as_deref() != Some("main") {
            continue;
        }
        let text = node.p.get("text").and_then(Value::as_str).unwrap_or("");
        if node.p.get("role").and_then(Value::as_str) != Some(STATUS_TOAST_ROLE)
            || text.trim().is_empty()
        {
            continue;
        }
        let action = note_action(&node.p);
        let known = if verb == "set" {
            surface.status_notes.iter().find(|note| note.id == node.id)
        } else {
            None
        };
        if let Some(known) = known {
            let same = known.text == text
                && known.action.as_ref().map(|action| &action.act)
                    == action.as_ref().map(|action| &action.act)
                && known.action.as_ref().map(|action| &action.label)
                    == action.as_ref().map(|action| &action.label);
            if same {
                continue;
            }
            notes.push(StatusNote {
                text: text.to_string(),
                id: node.id.clone(),
                anchor: known.anchor.clone(),
                action,
                occurrence: 0,
            });
            continue;
        }
        let siblings = surface
            .nodes
            .get("main")
            .map(|main| main.c.clone())
            .unwrap_or_default();
        let Some(index) = siblings.iter().position(|child| child == &node.id) else {
            continue;
        };
        notes.push(StatusNote {
            text: text.to_string(),
            id: node.id.clone(),
            anchor: if index == 0 {
                None
            } else {
                Some(siblings[index - 1].clone())
            },
            action,
            occurrence: 0,
        });
    }
    notes
}

/// 状态行的出现序号（参考版 `#seenNotes` 的 WeakSet：改文字的那一条算新的）。
static NOTE_OCCURRENCE: AtomicU64 = AtomicU64::new(1);

fn next_note_occurrence() -> u64 {
    NOTE_OCCURRENCE.fetch_add(1, Ordering::Relaxed)
}

fn merge_status_notes(existing: &[StatusNote], added: &[StatusNote]) -> Vec<StatusNote> {
    let mut out = existing.to_vec();
    for note in added {
        // `status_notes_in` 只给出新增 / 改了文字（或按钮）的那些，所以每一条都是新出现：换新号。
        let mut note = note.clone();
        note.occurrence = next_note_occurrence();
        match out.iter().position(|old| old.id == note.id) {
            Some(index) => out[index] = note,
            None => out.push(note),
        }
    }
    out
}

fn tool_expansion_in(notes: &[StatusNote]) -> Option<bool> {
    // TS 的正则以 `\b` 结尾：`enabled.` 算，`enabledly` 不算。
    let starts_word = |rest: &str, prefix: &str| {
        rest.strip_prefix(prefix).is_some_and(|tail| {
            tail.chars()
                .next()
                .is_none_or(|ch| !(ch.is_ascii_alphanumeric() || ch == '_'))
        })
    };
    let mut expanded = None;
    for note in notes {
        if let Some(rest) = note.text.strip_prefix("Tool output expansion: ") {
            if starts_word(rest, "enabled") {
                expanded = Some(true);
            } else if starts_word(rest, "disabled") {
                expanded = Some(false);
            }
        }
    }
    expanded
}

// ───── 快照 ─────

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SurfaceSnapshot {
    pub id: String,
    pub mode: String,
    pub title: Option<String>,
    pub role: Option<String>,
    pub nodes: Vec<DocNode>,
    pub focus: Option<String>,
    pub reveal: Option<Reveal>,
    pub scrolls: Vec<DocScroll>,
    pub suspended: bool,
    pub last_frame: i64,
    pub status_notes: Vec<StatusNote>,
    pub tools_expanded: bool,
    pub live: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DocumentSnapshot {
    pub surfaces: Vec<SurfaceSnapshot>,
    pub blob_ids: Vec<String>,
    pub reveal_seq: u64,
}

impl TspDocument {
    pub fn snapshot(&self) -> DocumentSnapshot {
        DocumentSnapshot {
            surfaces: self
                .surfaces
                .values()
                .map(|surface| SurfaceSnapshot {
                    id: surface.id.clone(),
                    mode: surface.mode.clone(),
                    title: surface.title.clone(),
                    role: surface.role.clone(),
                    nodes: surface.nodes.values().cloned().collect(),
                    focus: surface.focus.clone(),
                    reveal: surface.reveal.clone(),
                    scrolls: surface.scrolls.clone(),
                    suspended: surface.suspended,
                    last_frame: surface.last_frame,
                    status_notes: surface.status_notes.clone(),
                    tools_expanded: surface.tools_expanded,
                    live: self.live.contains(&surface.id),
                })
                .collect(),
            blob_ids: self.blobs.keys().cloned().collect(),
            reveal_seq: self.reveal_seq,
        }
    }

    /// 渲染进程按 id 取 blob；没有时为 None。
    pub fn blob(&self, id: &str) -> Option<&DocBlob> {
        self.blobs.get(&id.to_lowercase())
    }

    /// 第一个活着的 surface（任务状态推导用）。
    pub fn live_surface(&self) -> Option<&DocSurface> {
        self.surfaces
            .values()
            .find(|surface| self.live.contains(&surface.id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn apply(doc: &mut TspDocument, message: DocMessage) -> ApplyResult {
        doc.apply(&message)
    }

    fn open(doc: &mut TspDocument) {
        apply(
            doc,
            DocMessage::Open(
                json!({"id":"s:1","mode":"inline","title":"omp","role":"omp.session"}),
            ),
        );
    }

    #[test]
    fn opens_surface_with_root() {
        let mut doc = TspDocument::new();
        open(&mut doc);
        let surface = doc.surfaces.get("s:1").unwrap();
        assert_eq!(surface.nodes.len(), 1);
        assert!(surface.nodes.contains_key("s:1"));
        assert!(doc.live.contains("s:1"));
        let snapshot = doc.snapshot();
        assert_eq!(snapshot.surfaces.len(), 1);
        assert!(snapshot.surfaces[0].live);
    }

    #[test]
    fn add_set_text_splice_del() {
        let mut doc = TspDocument::new();
        open(&mut doc);
        let result = apply(
            &mut doc,
            DocMessage::Frame(json!({
                "sf":"s:1","s":1,"ops":[
                    ["add","main","s:1",null,{"id":"main","k":"col"}],
                    ["add","t","main",null,{"id":"t","k":"text","p":{"text":"hello"}}],
                    ["set","t",{"wrap":"none"}],
                    ["text","t","append"," world"],
                    ["splice","t",0,5,"HI"]
                ]
            })),
        );
        assert!(result.errors.is_empty(), "{:?}", result.errors);
        let surface = doc.surfaces.get("s:1").unwrap();
        assert_eq!(
            surface.nodes.get("t").unwrap().p.get("text"),
            Some(&json!("HI world"))
        );
        assert_eq!(
            surface.nodes.get("t").unwrap().p.get("wrap"),
            Some(&json!("none"))
        );
        assert_eq!(surface.nodes.get("main").unwrap().c, vec!["t".to_string()]);
        apply(
            &mut doc,
            DocMessage::Frame(json!({"sf":"s:1","s":2,"ops":[["del","t"]]})),
        );
        assert!(!doc.surfaces.get("s:1").unwrap().nodes.contains_key("t"));
        assert!(doc
            .surfaces
            .get("s:1")
            .unwrap()
            .nodes
            .get("main")
            .unwrap()
            .c
            .is_empty());
    }

    #[test]
    fn splice_uses_utf16_offsets() {
        let mut doc = TspDocument::new();
        open(&mut doc);
        apply(
            &mut doc,
            DocMessage::Frame(json!({
                "sf":"s:1","s":1,"ops":[
                    ["add","main","s:1",null,{"id":"main","k":"col"}],
                    ["add","t","main",null,{"id":"t","k":"text","p":{"text":"a😀b"}}],
                    ["splice","t",1,2,"X"]
                ]
            })),
        );
        assert_eq!(
            doc.surfaces
                .get("s:1")
                .unwrap()
                .nodes
                .get("t")
                .unwrap()
                .p
                .get("text"),
            Some(&json!("aXb"))
        );
    }

    #[test]
    fn rejects_bad_ops_but_applies_others() {
        let mut doc = TspDocument::new();
        open(&mut doc);
        let result = apply(
            &mut doc,
            DocMessage::Frame(json!({
                "sf":"s:1","s":1,"ops":[
                    ["add","main","s:1",null,{"id":"main","k":"col"}],
                    ["del","nope"],
                    ["add","x","missing",null,{"id":"x","k":"text"}],
                    ["settle","main"],
                    "not-an-array",
                    [123],
                    ["del"],
                    ["text","main","append",42],
                    ["splice","main",1.5,1,"x"],
                    ["scroll","main"],
                    ["set","main",42]
                ]
            })),
        );
        assert_eq!(result.errors.len(), 9);
        assert!(doc.surfaces.get("s:1").unwrap().nodes.contains_key("main"));
    }

    #[test]
    fn status_notes_anchor_and_merge() {
        let mut doc = TspDocument::new();
        open(&mut doc);
        apply(
            &mut doc,
            DocMessage::Frame(json!({
                "sf":"s:1","s":1,"ops":[
                    ["add","main","s:1",null,{"id":"main","k":"col"}],
                    ["add","u","main",null,{"id":"u","k":"text","p":{"text":"user"}}],
                    ["add","w","main",null,{"id":"w","k":"toast","p":{"role":"omp.toast.status","text":"Fast mode enabled."}}]
                ]
            })),
        );
        let notes = &doc.surfaces.get("s:1").unwrap().status_notes;
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].anchor.as_deref(), Some("u"));
        let first = notes[0].occurrence;
        assert!(first > 0);
        // 没改文字的 set（ttl 之类）不算新出现：序号不变。
        apply(
            &mut doc,
            DocMessage::Frame(json!({
                "sf":"s:1","s":2,"ops":[["set","w",{"text":"Fast mode enabled."}]]
            })),
        );
        let notes = &doc.surfaces.get("s:1").unwrap().status_notes;
        assert_eq!(notes[0].occurrence, first);
        apply(
            &mut doc,
            DocMessage::Frame(json!({
                "sf":"s:1","s":3,"ops":[["set","w",{"text":"Thinking blocks: shown"}]]
            })),
        );
        let notes = &doc.surfaces.get("s:1").unwrap().status_notes;
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].text, "Thinking blocks: shown");
        assert_ne!(notes[0].occurrence, first);
    }

    #[test]
    fn close_keep_removes_dock_and_layer() {
        let mut doc = TspDocument::new();
        open(&mut doc);
        apply(
            &mut doc,
            DocMessage::Frame(json!({
                "sf":"s:1","s":1,"ops":[
                    ["add","main","s:1",null,{"id":"main","k":"col"}],
                    ["add","dock","s:1",null,{"id":"dock","k":"col"}],
                    ["add","layer","s:1",null,{"id":"layer","k":"col"}]
                ]
            })),
        );
        apply(&mut doc, DocMessage::Close(json!({"id":"s:1","keep":true})));
        let surface = doc.surfaces.get("s:1").unwrap();
        assert!(surface.nodes.contains_key("main"));
        assert!(!surface.nodes.contains_key("dock"));
        assert!(!surface.nodes.contains_key("layer"));
        assert!(!doc.live.contains("s:1"));
    }
}

// ───── 查询 ─────

impl DocNode {
    pub fn role(&self) -> Option<&str> {
        self.p.get("role").and_then(Value::as_str)
    }
}

/// `spans`（`{t}` 片段数组）拼成纯文字；字符串原样返回，其它为空串。
pub fn spans_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Array(spans) => spans
            .iter()
            .filter_map(|span| span.get("t").and_then(Value::as_str))
            .collect(),
        _ => String::new(),
    }
}

/// 节点的纯文字：`text` 属性，或把 `spans` 拼起来。
pub fn plain_text(node: &DocNode) -> String {
    if let Some(text) = node.p.get("text").and_then(Value::as_str) {
        return text.to_string();
    }
    node.p.get("spans").map(spans_text).unwrap_or_default()
}

/// `from` 下（含自己）按文档顺序（深度优先，子节点按显示顺序）的所有节点。
pub fn tree_nodes<'a>(surface: &'a DocSurface, from: &str) -> Vec<&'a DocNode> {
    let mut out = Vec::new();
    let mut stack = vec![from.to_string()];
    while let Some(current) = stack.pop() {
        let Some(node) = surface.nodes.get(&current) else {
            continue;
        };
        out.push(node);
        for child in node.c.iter().rev() {
            stack.push(child.clone());
        }
    }
    out
}

/// 活着的 surface，按打开顺序。
pub fn live_surfaces(doc: &TspDocument) -> Vec<&DocSurface> {
    doc.surfaces
        .values()
        .filter(|surface| doc.live.contains(&surface.id))
        .collect()
}

/// 从根往下深度优先找第一个满足条件的节点。
pub fn find_node<'a>(
    surface: &'a DocSurface,
    from: &str,
    predicate: impl Fn(&DocNode) -> bool,
) -> Option<&'a DocNode> {
    tree_nodes(surface, from)
        .into_iter()
        .find(|node| predicate(node))
}

/// omp 的标题里会带私用区图标字形，去掉并收掉首尾空白。
pub fn strip_icon_glyphs(text: &str) -> String {
    text.chars()
        .filter(|character| {
            let code = *character as u32;
            !((0xE000..=0xF8FF).contains(&code)
                || (0xF0000..=0xFFFFD).contains(&code)
                || (0x100000..=0x10FFFD).contains(&code))
        })
        .collect::<String>()
        .trim()
        .to_string()
}
