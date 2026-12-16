// 项目级 Chat Graph：把一个文件夹下所有未归档会话拼成一张跨会话的分叉图
// （对应 Electron 版 src/main/history/project-chat-graph.ts）。
// 每个节点是一条用户消息轮次（用户提问 + 它后面的工具调用和 AI 回答，直到下一条用户消息之前）；压缩点 / 分支摘要是树里的
// 分隔节点，不单独画，它们所属的轮次仍然是最靠近的那条用户消息。跨会话连边优先读会话头的 `parentSession`；
// 计划审核的 “Approve and execute” 会开一个没有 `parentSession` 的新会话，此时按新会话里的 `approvedPlanFilePath`
// 找到同项目里仍保存着这份 plan 文件的会话（plan 源会话）并把新会话画成它的分支。
// 没有 user 消息的会话也参与（例如构建会话在收到用户输入前只有思考链 / 工具调用）：有助手文本按正常 AI Output 画，
// 没有任何可画节点时从原始会话文件取最后一条助手活动造一个 AI Output 节点，免得侧栏有会话而图里没有这条线。
// `omp --fork` 会整份复制父会话文件：子会话里和父会话重名的条目是复制来的共享前缀，不画，只画子会话自己新产生的
// 消息并挂到父会话真实的分叉点上；父会话自己把锚点当共享前缀去掉了就到更上面的祖先会话里找宿主（三级及以上分叉）。
// 单个会话文件坏掉时跳过（计入 skippedSessions），其余会话照常返回。
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::rc::Rc;

use indexmap::IndexMap;
use serde_json::{json, Value};

use crate::tasks::registry::path_key;

use super::index::IndexedSession;
use super::session_header;
use super::session_tree::{
    build_tree_from_entries, read_session_entries, LeafOverride, SessionEntry, SessionTreeNode,
};
use super::summaries::SessionLink;

fn session_started_pattern() -> &'static regex::Regex {
    static PATTERN: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    PATTERN.get_or_init(|| {
        regex::Regex::new(r"(\d{4}-\d{2}-\d{2})T(\d{2})-(\d{2})-(\d{2})-(\d{3})Z")
            .expect("session start timestamp pattern")
    })
}

fn session_started_at(file: &str) -> Option<i64> {
    let name = Path::new(file).file_name()?.to_str()?;
    let captures = session_started_pattern().captures(name)?;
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
    /// 会话被明确回溯到第一条消息之前（叶子为 null）：图里不要再兜底点亮末尾节点。
    rewound_to_root: bool,
    tree: Vec<SessionTreeNode>,
    /// 树里能画成图节点的节点下标（user / 合并后的 AI Output / compaction / branch_summary），先序。
    displayed: Vec<usize>,
    /// 树里的用户节点下标，先序；按时间找锚点时用。
    users: Vec<usize>,
    /// 这个会话是从哪份 plan 文件 “Approve and execute” 开的（`local://` 路径，去掉前缀）；不是这种会话为 None。
    approved_plan: Option<String>,
    raw_by_id: HashMap<String, serde_json::Map<String, Value>>,
    children_by_parent: HashMap<String, Vec<String>>,
    /// 条目 id → 树节点下标；合并 AI 节点的每个 entryIds 都指向同一个节点。
    displayed_by_id: HashMap<String, usize>,
    /// 树节点 entryId → 最近的可画祖先 entryId（跳过压缩点 / 分支摘要）。
    parent_by_id: HashMap<String, Option<String>>,
}

/// 这个会话目录里有没有同一份 plan 文件（`<会话文件去掉 .jsonl>/local/<plan>`）。
fn session_has_plan(file: &str, plan: &str) -> bool {
    let Some(dir) = file.strip_suffix(".jsonl") else {
        return false;
    };
    Path::new(dir).join("local").join(plan).is_file()
}

/// 一条没有任何用户消息 / 助手正式文本的会话（例如 “Approve and execute” 刚开的构建会话，只有思考链和工具调用）：
/// 取最后一条有内容的助手活动造一个 AI Output 节点，保证侧栏里的会话在会话图里也有自己的线；还没有助手消息时退到开发者消息。
fn activity_text(raw: &serde_json::Map<String, Value>, role: &str) -> Option<String> {
    if raw.get("type").and_then(Value::as_str) != Some("message") {
        return None;
    }
    let message = raw.get("message")?.as_object()?;
    if message.get("role").and_then(Value::as_str) != Some(role) {
        return None;
    }
    match message.get("content")? {
        Value::String(text) => (!text.trim().is_empty()).then(|| text.clone()),
        Value::Array(parts) => {
            let mut texts: Vec<String> = Vec::new();
            let mut thoughts: Vec<String> = Vec::new();
            let mut tools: Vec<String> = Vec::new();
            for part in parts {
                let Some(block) = part.as_object() else {
                    continue;
                };
                match block.get("type").and_then(Value::as_str) {
                    Some("text") => {
                        if let Some(text) = block.get("text").and_then(Value::as_str) {
                            if !text.trim().is_empty() {
                                texts.push(text.to_string());
                            }
                        }
                    }
                    Some("thinking") => {
                        if let Some(text) = block.get("thinking").and_then(Value::as_str) {
                            if !text.trim().is_empty() {
                                thoughts.push(text.to_string());
                            }
                        }
                    }
                    Some("toolCall") => {
                        if let Some(name) = block.get("name").and_then(Value::as_str) {
                            if !name.trim().is_empty() {
                                tools.push(name.to_string());
                            }
                        }
                    }
                    _ => {}
                }
            }
            if !texts.is_empty() {
                Some(texts.join("\n\n"))
            } else if !thoughts.is_empty() {
                Some(thoughts.join("\n\n"))
            } else if !tools.is_empty() {
                Some(format!("tool call: {}", tools.join(", ")))
            } else {
                None
            }
        }
        _ => None,
    }
}

fn activity_node(file: &Path) -> Option<SessionTreeNode> {
    use std::io::{BufRead, BufReader};
    let handle = std::fs::File::open(file).ok()?;
    let mut assistant: Option<(String, String)> = None;
    let mut developer: Option<(String, String)> = None;
    for line in BufReader::new(handle).lines().flatten() {
        let Ok(value) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let Some(raw) = value.as_object() else {
            continue;
        };
        let Some(id) = raw.get("id").and_then(Value::as_str) else {
            continue;
        };
        if let Some(text) = activity_text(raw, "assistant") {
            assistant = Some((id.to_string(), text));
        } else if let Some(text) = activity_text(raw, "developer") {
            developer = Some((id.to_string(), text));
        }
    }
    let (entry_id, raw_text, include_full) = match assistant {
        Some((id, text)) => (id, text, true),
        None => match developer {
            Some((id, text)) => (id, text, false),
            None => return None,
        },
    };
    let text = super::image_refs::normalize_image_refs(&raw_text);
    Some(SessionTreeNode {
        entry_id: entry_id.clone(),
        kind: "assistant".to_string(),
        text: super::session_tree::preview_text(&text),
        full_text: include_full.then_some(text),
        first_entry_id: Some(entry_id.clone()),
        last_entry_id: Some(entry_id.clone()),
        entry_ids: Some(vec![entry_id]),
        tokens_before: None,
        label: None,
        parent: None,
        indent: 0,
        on_current_branch: true,
        current: true,
    })
}

fn built_session(
    session: &IndexedSession,
    task_id: Option<String>,
    override_value: Option<&LeafOverride>,
) -> Result<Option<BuiltSession>, String> {
    let entries: Vec<SessionEntry> = read_session_entries(Path::new(&session.file))?;
    let approved_plan =
        session_header::read_approved_plan(Path::new(&session.file)).map(|plan| plan.relative);
    let mut tree = build_tree_from_entries(&entries, override_value);
    if !tree.iter().any(|node| {
        matches!(
            node.kind.as_str(),
            "user" | "assistant" | "compaction" | "branch_summary"
        )
    }) {
        if let Some(node) = activity_node(Path::new(&session.file)) {
            tree.push(node);
        }
    }
    let users: Vec<usize> = tree
        .iter()
        .enumerate()
        .filter(|(_, node)| node.kind == "user")
        .map(|(index, _)| index)
        .collect();
    let mut raw_by_id: HashMap<String, serde_json::Map<String, Value>> = HashMap::new();
    let mut children_by_parent: HashMap<String, Vec<String>> = HashMap::new();
    for entry in &entries {
        raw_by_id.insert(entry.id.clone(), entry.raw.clone());
        if let Some(parent) = &entry.parent_id {
            children_by_parent
                .entry(parent.clone())
                .or_default()
                .push(entry.id.clone());
        }
    }
    // 压缩点把此前这条分支上的消息都收进摘要：图上只保留概要节点（以及压缩后新产生的消息），
    // 不再同时画压缩前的 user / AI 节点；更早的压缩 / 分支摘要也被新摘要取代。
    let index_by_id: HashMap<&str, usize> = tree
        .iter()
        .enumerate()
        .map(|(index, node)| (node.entry_id.as_str(), index))
        .collect();
    let mut hidden_by_compaction: HashSet<String> = HashSet::new();
    for node in &tree {
        if node.kind != "compaction" {
            continue;
        }
        let mut current = node.parent.clone();
        let mut seen: HashSet<String> = HashSet::new();
        while let Some(parent_id) = current {
            if !seen.insert(parent_id.clone()) {
                break;
            }
            let Some(&parent_index) = index_by_id.get(parent_id.as_str()) else {
                break;
            };
            let parent_node = &tree[parent_index];
            if matches!(
                parent_node.kind.as_str(),
                "user" | "assistant" | "compaction" | "branch_summary"
            ) {
                hidden_by_compaction.insert(parent_id.clone());
            }
            current = parent_node.parent.clone();
        }
    }
    let mut displayed: Vec<usize> = Vec::new();
    let mut displayed_by_id: HashMap<String, usize> = HashMap::new();
    for (index, node) in tree.iter().enumerate() {
        if !matches!(
            node.kind.as_str(),
            "user" | "assistant" | "compaction" | "branch_summary"
        ) || hidden_by_compaction.contains(&node.entry_id)
        {
            continue;
        }
        displayed.push(index);
        match &node.entry_ids {
            Some(entry_ids) => {
                for entry_id in entry_ids {
                    displayed_by_id.insert(entry_id.clone(), index);
                }
            }
            None => {
                displayed_by_id.insert(node.entry_id.clone(), index);
            }
        }
    }
    let parent_by_id = tree
        .iter()
        .map(|node| (node.entry_id.clone(), node.parent.clone()))
        .collect();
    Ok(Some(BuiltSession {
        session: session.clone(),
        parent: None,
        task_id,
        started_at: session_started_at(&session.file),
        rewound_to_root: override_value.is_some_and(|value| value.leaf_id.is_none()),
        tree,
        displayed,
        users,
        approved_plan,
        raw_by_id,
        children_by_parent,
        displayed_by_id,
        parent_by_id,
    }))
}

fn node_key(session_id: &str, entry_id: &str) -> String {
    format!("{session_id}:{entry_id}")
}

/// 一个会话里要画的节点：entryId → 同会话父条目 / 跨会话锚点。
#[derive(Clone, Debug)]
struct PlannedNode {
    parent_entry_id: Option<String>,
    /// 真正画出锚点的那个祖先会话 id + 条目 id。
    cross_session: Option<(String, String)>,
}

type SessionPlan = IndexMap<String, PlannedNode>;

/// 会话的计划；父会话先算（父链不该有环，坏数据靠 computing 兜底）。
fn plan_of(
    built: &[BuiltSession],
    plans: &mut [Option<Rc<SessionPlan>>],
    computing: &mut [bool],
    index: usize,
) -> Rc<SessionPlan> {
    if let Some(plan) = &plans[index] {
        return Rc::clone(plan);
    }
    if computing[index] {
        return Rc::new(SessionPlan::new());
    }
    computing[index] = true;
    let plan = Rc::new(compute_plan(built, plans, computing, index));
    plans[index] = Some(Rc::clone(&plan));
    computing[index] = false;
    plan
}

/// 会话要画哪些节点。父会话里同名的条目是 `omp --fork` 复制来的共享前缀，一律不画：
/// 只画它自己新产生的消息，挂到父会话里真实的分叉点上。这样即使面对没裁剪过的旧 fork 文件，
/// 图上也不会重复画 A→K 前缀，更不会把继承来的废弃分支（C→N）当成子会话自己的分支。
fn compute_plan(
    built: &[BuiltSession],
    plans: &mut [Option<Rc<SessionPlan>>],
    computing: &mut [bool],
    index: usize,
) -> SessionPlan {
    let session = &built[index];
    let mut plan = SessionPlan::new();
    let parent_index = session.parent;
    let parent_plan = match parent_index {
        Some(parent) => Some(plan_of(built, plans, computing, parent)),
        None => None,
    };

    let Some(parent_index) = parent_index else {
        for node_index in session.displayed.iter().copied() {
            let entry_id = session.tree[node_index].entry_id.clone();
            let link = parent_link_of(built, plans, computing, index, node_index);
            plan.insert(entry_id, link);
        }
        return plan;
    };
    let parent = &built[parent_index];

    // 复制来的共享前缀（父会话里同名的条目）不画；剩下的才是子会话自己新产生的消息。
    let own: Vec<usize> = session
        .displayed
        .iter()
        .copied()
        .filter(|node_index| {
            !parent
                .displayed_by_id
                .contains_key(&session.tree[*node_index].entry_id)
        })
        .collect();
    if own.is_empty() {
        // 刚 fork 出来还没发新消息：只画当前分支最后一条当锚点，不复制整段前缀。
        let leaf = session
            .displayed
            .iter()
            .rev()
            .copied()
            .find(|node_index| session.tree[*node_index].on_current_branch)
            .or_else(|| session.displayed.last().copied());
        if let Some(leaf_index) = leaf {
            let leaf_id = session.tree[leaf_index].entry_id.clone();
            // 这条消息本身在某个祖先会话里画着，就直接挂到它自己；否则按时间挑父会话的落点。
            if let Some((session_id, entry_id)) =
                find_ancestor_owner(built, plans, computing, parent_index, &leaf_id)
            {
                plan.insert(
                    leaf_id,
                    PlannedNode {
                        parent_entry_id: None,
                        cross_session: Some((session_id, entry_id)),
                    },
                );
            } else if let Some(anchor) = time_anchor(built, index, parent_plan.as_deref()) {
                plan.insert(
                    leaf_id,
                    PlannedNode {
                        parent_entry_id: None,
                        cross_session: Some((parent.session.id.clone(), anchor)),
                    },
                );
            }
        }
        return plan;
    }
    for node_index in &own {
        let entry_id = session.tree[*node_index].entry_id.clone();
        let link = parent_link_of(built, plans, computing, index, *node_index);
        plan.insert(entry_id, link);
    }
    if !plan.values().any(|link| link.cross_session.is_some()) {
        // 和父会话没有共同条目：首条用户消息按时间挂到父会话的分叉点上，其余保持同会话父子链。
        let anchor = time_anchor(built, index, parent_plan.as_deref());
        let first = own
            .iter()
            .copied()
            .find(|node_index| session.tree[*node_index].kind == "user")
            .or_else(|| own.first().copied());
        if let (Some(anchor), Some(first_index)) = (anchor, first) {
            let first_id = session.tree[first_index].entry_id.clone();
            plan.insert(
                first_id,
                PlannedNode {
                    parent_entry_id: None,
                    cross_session: Some((parent.session.id.clone(), anchor)),
                },
            );
        }
    }
    plan
}

/// 最近的可画祖先：同会话里继续画它，还是挂到某个祖先会话已经画出来的节点上。
fn parent_link_of(
    built: &[BuiltSession],
    plans: &mut [Option<Rc<SessionPlan>>],
    computing: &mut [bool],
    index: usize,
    node_index: usize,
) -> PlannedNode {
    let session = &built[index];
    let parent_index = session.parent;
    let parent_display = parent_index.map(|parent| &built[parent].displayed_by_id);
    let mut current = session.tree[node_index].parent.clone();
    let mut seen: HashSet<String> = HashSet::new();
    while let Some(entry_id) = current {
        if !seen.insert(entry_id.clone()) {
            break;
        }
        let Some(listed_index) = session.displayed_by_id.get(&entry_id).copied() else {
            current = session.parent_by_id.get(&entry_id).cloned().flatten();
            continue;
        };
        // 合并 AI 节点的 entryId 是这一轮最后一条助手消息；中间条目的 parent 也要落到同一个图节点上。
        let canonical = session.tree[listed_index].entry_id.clone();
        if parent_display.is_none() || !parent_display.unwrap().contains_key(&entry_id) {
            return PlannedNode {
                parent_entry_id: Some(canonical),
                cross_session: None,
            };
        }
        // 父会话也画了它才算锚点；父会话自己把它当共享前缀去掉了，就到更上面的会话里找真正画它的那个
        // （三级及以上分叉 S1 → S2 → S3：S3 从 S2 去重掉的 S1 节点分叉）。
        let owner = match parent_index {
            Some(parent) => find_ancestor_owner(built, plans, computing, parent, &canonical),
            None => None,
        };
        if let Some((session_id, entry_id)) = owner {
            return PlannedNode {
                parent_entry_id: None,
                cross_session: Some((session_id, entry_id)),
            };
        }
        current = session.tree[listed_index].parent.clone();
    }
    PlannedNode {
        parent_entry_id: None,
        cross_session: None,
    }
}

/// `entry_id` 实际画在哪个祖先会话里：直接父会话可能把它当共享前缀去重掉了（三级分叉 S1 → S2 → S3），
/// 再往上的会话才是它真正的宿主。整条祖先链都没画它时返回 None。
fn find_ancestor_owner(
    built: &[BuiltSession],
    plans: &mut [Option<Rc<SessionPlan>>],
    computing: &mut [bool],
    start: usize,
    entry_id: &str,
) -> Option<(String, String)> {
    let mut seen: HashSet<usize> = HashSet::new();
    let mut ancestor = Some(start);
    while let Some(index) = ancestor {
        if !seen.insert(index) {
            break;
        }
        // 合并 AI Output 的中间条目在展示层归到最后一条助手消息；祖先计划里也只有那个 id。
        let canonical = built[index]
            .displayed_by_id
            .get(entry_id)
            .map(|node_index| built[index].tree[*node_index].entry_id.clone())
            .unwrap_or_else(|| entry_id.to_string());
        if plan_of(built, plans, computing, index).contains_key(&canonical) {
            return Some((built[index].session.id.clone(), canonical));
        }
        ancestor = built[index].parent;
    }
    None
}

/// 两份文件没有任何共同条目（手造夹具 / 重放的会话）时，按时间挑父会话最后一个已画的用户消息当锚点。
fn time_anchor(
    built: &[BuiltSession],
    index: usize,
    parent_plan: Option<&SessionPlan>,
) -> Option<String> {
    let session = &built[index];
    let parent_index = session.parent?;
    let parent_plan = parent_plan?;
    let parent = &built[parent_index];
    let cutoff = session.started_at;
    let mut best: Option<String> = None;
    for node_index in &parent.users {
        let node = &parent.tree[*node_index];
        if !parent_plan.contains_key(&node.entry_id) {
            continue;
        }
        let time = timestamp_of(parent.raw_by_id.get(&node.entry_id));
        if cutoff.is_some() && time.is_some() && time > cutoff {
            continue;
        }
        best = Some(node.entry_id.clone());
    }
    if best.is_some() {
        return best;
    }
    parent.users.iter().rev().find_map(|node_index| {
        let node = &parent.tree[*node_index];
        parent_plan
            .contains_key(&node.entry_id)
            .then(|| node.entry_id.clone())
    })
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
    // 参考版 project-chat-graph.ts 用 readConcurrency = 8 并行读会话文件；分块保持输入顺序。
    struct Candidate<'a> {
        session: &'a IndexedSession,
        task_id: Option<String>,
        leaf: Option<&'a LeafOverride>,
    }
    let candidates: Vec<Candidate> = sessions
        .iter()
        .filter(|session| path_key(&session.cwd) == wanted)
        // 和侧栏会话列表同口径：既没标题也没有用户消息的空壳文件不参与。
        .filter(|session| session.title.is_some() || session.first_prompt.is_some())
        .filter(|session| {
            let file_key = path_key(&session.file);
            // 已归档任务不画；任务回溯时离开的旧文件也不画。
            !link_by_file
                .get(&file_key)
                .is_some_and(|link| link.archived)
                && !(left.contains(&file_key) && !link_by_file.contains_key(&file_key))
        })
        .map(|session| Candidate {
            session,
            task_id: link_by_file
                .get(&path_key(&session.file))
                .map(|link| link.id.clone()),
            leaf: leaf_overrides.get(&path_key(&session.file)),
        })
        .collect();
    let chunk = candidates.len().div_ceil(8).max(1);
    let results = std::thread::scope(|scope| {
        let handles: Vec<_> = candidates
            .chunks(chunk)
            .map(|part| {
                scope.spawn(move || {
                    part.iter()
                        .map(|candidate| {
                            built_session(
                                candidate.session,
                                candidate.task_id.clone(),
                                candidate.leaf,
                            )
                            .map_err(|error| (candidate.session.file.clone(), error))
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|handle| handle.join().expect("chat graph reader"))
            .collect::<Vec<_>>()
    });
    for result in results {
        match result {
            Ok(Some(session)) => built.push(session),
            Ok(None) => {}
            Err((file, error)) => {
                log::warn!("skipping unreadable session file {file}: {error}");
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
    // 计划审核 “Approve and execute” 新开的会话头里没有 parentSession；同一份 plan 文件还留在源会话目录里，
    // 用它在项目内按时间找最近的源会话，把 build 会话画成 plan 会话的分支（跨任务也成立）。
    let approved: Vec<Option<String>> = built
        .iter()
        .map(|session| session.approved_plan.clone())
        .collect();
    for index in 0..built.len() {
        if built[index].parent.is_some() {
            continue;
        }
        let Some(plan) = approved[index].clone() else {
            continue;
        };
        let started = built[index].started_at;
        let mut best: Option<usize> = None;
        for candidate in 0..built.len() {
            if candidate == index
                // 从同一份 plan 再次 build 出来的会话也带着这个路径，它不是源会话。
                || approved[candidate].as_deref() == Some(plan.as_str())
                || !session_has_plan(&built[candidate].session.file, &plan)
            {
                continue;
            }
            let candidate_started = built[candidate].started_at;
            if let (Some(child_started), Some(candidate_started)) = (started, candidate_started) {
                if candidate_started >= child_started {
                    continue;
                }
            }
            // 候选会话的祖先链里不能有这个会话（坏数据兜底，避免画成环）。
            let mut cursor = built[candidate].parent;
            let mut seen: HashSet<usize> = HashSet::new();
            let mut cycles = false;
            while let Some(parent) = cursor {
                if parent == index {
                    cycles = true;
                    break;
                }
                if !seen.insert(parent) {
                    break;
                }
                cursor = built[parent].parent;
            }
            if cycles {
                continue;
            }
            let replace = match best {
                None => true,
                Some(current) => {
                    candidate_started.unwrap_or(0) > built[current].started_at.unwrap_or(0)
                }
            };
            if replace {
                best = Some(candidate);
            }
        }
        if let Some(candidate) = best {
            built[index].parent = Some(candidate);
        }
    }

    let mut plans: Vec<Option<Rc<SessionPlan>>> = vec![None; built.len()];
    let mut computing = vec![false; built.len()];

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

    for (index, entry) in built.iter().enumerate() {
        let mut row = json!({
            "id": entry.session.id,
            "taskId": entry.task_id,
            "title": entry.session.title.clone().or_else(|| entry.session.first_prompt.clone()),
            "file": entry.session.file,
            "cwd": entry.session.cwd,
            "modifiedAt": entry.session.modified_at,
            "startedAt": entry.started_at,
            "parentId": entry.parent.map(|parent| built[parent].session.id.clone()),
            "lastTurn": entry.session.last_turn,
        });
        if entry.rewound_to_root {
            row["rewoundToRoot"] = Value::Bool(true);
        }
        session_rows.push(row);

        let plan = plan_of(&built, &mut plans, &mut computing, index);
        for (entry_id, link) in plan.iter() {
            let Some(&message_index) = entry.displayed_by_id.get(entry_id) else {
                continue;
            };
            let message = &entry.tree[message_index];
            let is_summary = message.kind == "compaction" || message.kind == "branch_summary";
            if !is_summary && message.kind != "user" && message.kind != "assistant" {
                continue;
            }
            let key = node_key(&entry.session.id, entry_id);
            if let Some(parent_entry_id) = &link.parent_entry_id {
                add_edge(
                    node_key(&entry.session.id, parent_entry_id),
                    key.clone(),
                    false,
                    &mut edges,
                );
            } else if let Some((session_id, cross_entry_id)) = &link.cross_session {
                add_edge(
                    node_key(session_id, cross_entry_id),
                    key.clone(),
                    true,
                    &mut edges,
                );
            }
            let raw = entry.raw_by_id.get(entry_id);
            let mut text = message.text.clone();
            let mut full_text = message.full_text.clone();
            if is_summary {
                let summary_full = raw
                    .and_then(|raw| raw.get("summary").and_then(Value::as_str))
                    .map(str::trim)
                    .filter(|text| !text.is_empty())
                    .map(str::to_owned);
                let short = raw
                    .and_then(|raw| raw.get("shortSummary").and_then(Value::as_str))
                    .map(str::trim)
                    .filter(|text| !text.is_empty())
                    .map(str::to_owned)
                    .or_else(|| summary_full.clone());
                if text.trim().is_empty() {
                    if let Some(short) = short.as_ref() {
                        text = super::image_refs::normalize_image_refs(short);
                        text = super::index::truncate_chars(
                            &text.split_whitespace().collect::<Vec<_>>().join(" "),
                            200,
                        );
                    }
                }
                if let Some(summary_full) = summary_full {
                    full_text = Some(super::image_refs::normalize_image_refs(&summary_full));
                }
            }
            let kind = if is_summary {
                "summary"
            } else {
                message.kind.as_str()
            };
            let has_reply = if is_summary {
                false
            } else {
                message.kind == "assistant"
                    || has_assistant_reply(entry_id, &entry.children_by_parent, &entry.raw_by_id)
            };
            let mut node = json!({
                "nodeKey": key,
                "sessionId": entry.session.id,
                "taskId": entry.task_id,
                "entryId": entry_id,
                "kind": kind,
                "timestamp": timestamp_of(raw),
                "text": text,
                "label": message.label,
                "parentEntryId": link.parent_entry_id,
                "crossSessionFrom": link.cross_session.as_ref().map(|(_, entry_id)| entry_id.clone()),
                "onCurrentBranch": message.on_current_branch,
                "current": message.current,
                "hasReply": has_reply,
                "lastTurn": entry.session.last_turn,
            });
            let object = node.as_object_mut().expect("node object");
            if let Some(full_text) = &full_text {
                object.insert("fullText".into(), Value::String(full_text.clone()));
            }
            if let Some(first_entry_id) = &message.first_entry_id {
                object.insert("firstEntryId".into(), Value::String(first_entry_id.clone()));
            }
            if let Some(last_entry_id) = &message.last_entry_id {
                object.insert("lastEntryId".into(), Value::String(last_entry_id.clone()));
            }
            if is_summary {
                object.insert("summarySource".into(), Value::String(message.kind.clone()));
                if let Some(method) = raw
                    .and_then(|raw| raw.get("method").and_then(Value::as_str))
                    .map(str::trim)
                    .filter(|method| !method.is_empty())
                {
                    object.insert("compactionMethod".into(), Value::String(method.to_string()));
                }
                for field in ["tokensBefore", "tokensAfter"] {
                    if let Some(value) = raw
                        .and_then(|raw| raw.get(field).and_then(Value::as_f64))
                        .filter(|value| value.is_finite())
                    {
                        object.insert(field.into(), json!(value));
                    }
                }
            }
            nodes.push(node);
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
    use std::path::PathBuf;

    const BRANCHED: &str = include_str!("../../../../fixtures/omp-session/branched.jsonl");

    fn temp_sessions() -> (PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!("omp-studio-graph-{}", uuid::Uuid::new_v4()));
        let bucket = dir.join("sessions").join("bucket");
        std::fs::create_dir_all(&bucket).unwrap();
        (dir, bucket)
    }

    fn session_line(id: &str, parent: Option<&str>, timestamp: &str) -> String {
        let parent = parent
            .map(|parent| format!(",\"parentSession\":\"{parent}\""))
            .unwrap_or_default();
        format!(
            "{{\"type\":\"session\",\"version\":3,\"id\":\"{id}\",\"timestamp\":\"{timestamp}\",\"cwd\":\"C:/work/project\"{parent}}}\n"
        )
    }

    fn message(id: &str, parent: Option<&str>, role: &str, text: &str, timestamp: &str) -> String {
        let parent = parent
            .map(|parent| format!("\"{parent}\""))
            .unwrap_or_else(|| "null".into());
        format!(
            "{{\"type\":\"message\",\"id\":\"{id}\",\"parentId\":{parent},\"timestamp\":\"{timestamp}\",\"message\":{{\"role\":\"{role}\",\"content\":[{{\"type\":\"text\",\"text\":\"{text}\"}}]}}}}\n"
        )
    }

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
    fn approved_plan_links_the_build_session_to_its_plan_session() {
        let (dir, bucket) = temp_sessions();
        let parent = bucket.join("2026-12-12T15-50-52-147Z_plan.jsonl");
        std::fs::write(
            &parent,
            format!(
                "{}{}{}",
                session_line("plan", None, "2026-12-12T15:50:52.147Z"),
                message(
                    "p1",
                    None,
                    "user",
                    "Write the plan",
                    "2026-12-12T15:51:00.000Z"
                ),
                message(
                    "p2",
                    Some("p1"),
                    "assistant",
                    "plan ready",
                    "2026-12-12T15:52:00.000Z"
                ),
            ),
        )
        .unwrap();
        let child = bucket.join("2026-12-12T18-55-48-606Z_build.jsonl");
        std::fs::write(
            &child,
            format!(
                "{}{}{}{}",
                session_line("build", None, "2026-12-12T18:55:48.606Z"),
                "{\"type\":\"mode_change\",\"id\":\"m1\",\"parentId\":null,\"timestamp\":\"2026-12-12T18:55:49.000Z\",\"data\":{\"approvedPlanFilePath\":\"local://plan.md\"}}\n",
                message("b1", None, "user", "Build it", "2026-12-12T18:56:00.000Z"),
                message("b2", Some("b1"), "assistant", "done", "2026-12-12T18:57:00.000Z"),
            ),
        )
        .unwrap();
        let parent_dir = parent.with_extension("");
        std::fs::create_dir_all(parent_dir.join("local")).unwrap();
        std::fs::write(parent_dir.join("local").join("plan.md"), "the plan").unwrap();
        let child_dir = child.with_extension("");
        std::fs::create_dir_all(child_dir.join("local")).unwrap();
        std::fs::write(child_dir.join("local").join("plan.md"), "the plan").unwrap();

        let scan = scan_sessions(&dir.join("sessions"));
        let graph =
            build_project_chat_graph("C:/work/project", &scan.sessions, &[], &HashMap::new());
        let sessions = graph["sessions"].as_array().unwrap();
        let plan = sessions.iter().find(|row| row["id"] == "plan").unwrap();
        let build = sessions.iter().find(|row| row["id"] == "build").unwrap();
        assert_eq!(build["parentId"], plan["id"]);
        let edges = graph["edges"].as_array().unwrap();
        assert!(
            edges.iter().any(|edge| {
                edge["crossSession"] == true
                    && edge["source"]
                        .as_str()
                        .is_some_and(|source| source.starts_with("plan:"))
                    && edge["target"]
                        .as_str()
                        .is_some_and(|target| target.starts_with("build:"))
            }),
            "the build session should branch from the plan session: {edges:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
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
        assert!(!parent.as_object().unwrap().contains_key("rewoundToRoot"));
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

    #[test]
    fn shared_prefix_is_deduped_against_the_parent_session() {
        let (dir, bucket) = temp_sessions();
        let parent = session_line("s1", None, "2026-10-21T18:00:00.000Z")
            + &message("u1", None, "user", "one", "2026-10-21T18:00:01.000Z")
            + &message(
                "a1",
                Some("u1"),
                "assistant",
                "answer one",
                "2026-10-21T18:00:02.000Z",
            )
            + &message("u2", Some("a1"), "user", "two", "2026-10-21T18:00:03.000Z")
            + &message(
                "a2",
                Some("u2"),
                "assistant",
                "answer two",
                "2026-10-21T18:00:04.000Z",
            );
        let child = session_line("s2", Some("s1"), "2026-10-21T19:00:00.000Z")
            + &message("u1", None, "user", "one", "2026-10-21T18:00:01.000Z")
            + &message(
                "a1",
                Some("u1"),
                "assistant",
                "answer one",
                "2026-10-21T18:00:02.000Z",
            )
            + &message("u2", Some("a1"), "user", "two", "2026-10-21T18:00:03.000Z")
            + &message(
                "a2",
                Some("u2"),
                "assistant",
                "answer two",
                "2026-10-21T18:00:04.000Z",
            )
            + &message(
                "u3",
                Some("a2"),
                "user",
                "three",
                "2026-10-21T19:00:01.000Z",
            )
            + &message(
                "a3",
                Some("u3"),
                "assistant",
                "answer three",
                "2026-10-21T19:00:02.000Z",
            );
        std::fs::write(bucket.join("2026-10-21T18-00-00-000Z_s1.jsonl"), parent).unwrap();
        std::fs::write(bucket.join("2026-10-21T19-00-00-000Z_s2.jsonl"), child).unwrap();

        let scan = scan_sessions(&dir.join("sessions"));
        let graph =
            build_project_chat_graph("C:/work/project", &scan.sessions, &[], &HashMap::new());
        let nodes = graph["nodes"].as_array().unwrap();
        let child_ids: Vec<&str> = nodes
            .iter()
            .filter(|node| node["sessionId"] == "s2")
            .map(|node| node["entryId"].as_str().unwrap())
            .collect();
        // 复制来的 u1/a1/u2/a2 不再画，只画子会话自己的 u3/a3。
        assert_eq!(child_ids, ["u3", "a3"]);
        let u3 = nodes
            .iter()
            .find(|node| node["nodeKey"] == "s2:u3")
            .unwrap();
        assert_eq!(u3["parentEntryId"], Value::Null);
        assert_eq!(u3["crossSessionFrom"], "a2");
        let cross: Vec<&Value> = graph["edges"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|edge| edge["crossSession"] == true)
            .collect();
        assert_eq!(cross.len(), 1);
        assert_eq!(cross[0]["source"], "s1:a2");
        assert_eq!(cross[0]["target"], "s2:u3");
        assert_eq!(graph["edges"].as_array().unwrap().len(), 5);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn third_level_fork_anchors_to_the_session_that_draws_the_node() {
        let (dir, bucket) = temp_sessions();
        let s1 = session_line("s1", None, "2026-10-21T18:00:00.000Z")
            + &message("u1", None, "user", "one", "2026-10-21T18:00:01.000Z")
            + &message(
                "a1",
                Some("u1"),
                "assistant",
                "answer one",
                "2026-10-21T18:00:02.000Z",
            )
            + &message("u2", Some("a1"), "user", "two", "2026-10-21T18:00:03.000Z")
            + &message(
                "a2",
                Some("u2"),
                "assistant",
                "answer two",
                "2026-10-21T18:00:04.000Z",
            );
        let prefix = message("u1", None, "user", "one", "2026-10-21T18:00:01.000Z")
            + &message(
                "a1",
                Some("u1"),
                "assistant",
                "answer one",
                "2026-10-21T18:00:02.000Z",
            )
            + &message("u2", Some("a1"), "user", "two", "2026-10-21T18:00:03.000Z")
            + &message(
                "a2",
                Some("u2"),
                "assistant",
                "answer two",
                "2026-10-21T18:00:04.000Z",
            );
        // S2 从 S1 的 a1 处分叉，但它整份复制了 S1（u2/a2 是继承来的废弃分支，去重掉）。
        let s2 = session_line("s2", Some("s1"), "2026-10-21T19:00:00.000Z")
            + &prefix
            + &message(
                "u3",
                Some("a1"),
                "user",
                "three",
                "2026-10-21T19:00:01.000Z",
            )
            + &message(
                "a3",
                Some("u3"),
                "assistant",
                "answer three",
                "2026-10-21T19:00:02.000Z",
            );
        // S3 从 S2 复制的 a1 处分叉：a1 在 S2 里是共享前缀，真正画它的是 S1。
        let s3 = session_line("s3", Some("s2"), "2026-10-21T20:00:00.000Z")
            + &prefix
            + &message(
                "u3",
                Some("a1"),
                "user",
                "three",
                "2026-10-21T19:00:01.000Z",
            )
            + &message(
                "a3",
                Some("u3"),
                "assistant",
                "answer three",
                "2026-10-21T19:00:02.000Z",
            )
            + &message("u4", Some("a1"), "user", "four", "2026-10-21T20:00:01.000Z")
            + &message(
                "a4",
                Some("u4"),
                "assistant",
                "answer four",
                "2026-10-21T20:00:02.000Z",
            );
        std::fs::write(bucket.join("2026-10-21T18-00-00-000Z_s1.jsonl"), s1).unwrap();
        std::fs::write(bucket.join("2026-10-21T19-00-00-000Z_s2.jsonl"), s2).unwrap();
        std::fs::write(bucket.join("2026-10-21T20-00-00-000Z_s3.jsonl"), s3).unwrap();

        let scan = scan_sessions(&dir.join("sessions"));
        let graph =
            build_project_chat_graph("C:/work/project", &scan.sessions, &[], &HashMap::new());
        let nodes = graph["nodes"].as_array().unwrap();
        let u3 = nodes
            .iter()
            .find(|node| node["nodeKey"] == "s2:u3")
            .unwrap();
        assert_eq!(u3["crossSessionFrom"], "a1");
        let u4 = nodes
            .iter()
            .find(|node| node["nodeKey"] == "s3:u4")
            .unwrap();
        assert_eq!(u4["parentEntryId"], Value::Null);
        assert_eq!(u4["crossSessionFrom"], "a1");
        let cross_sources: HashSet<&str> = graph["edges"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|edge| edge["crossSession"] == true)
            .map(|edge| edge["source"].as_str().unwrap())
            .collect();
        assert_eq!(cross_sources, HashSet::from(["s1:a1"]));
        // 前缀不重复画：S1 4 个节点 + S2 2 个 + S3 2 个。
        assert_eq!(nodes.len(), 8);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn time_anchor_uses_the_last_parent_user_before_the_fork() {
        let (dir, bucket) = temp_sessions();
        let parent = session_line("s1", None, "2026-10-21T18:00:00.000Z")
            + &message("u1", None, "user", "one", "2026-10-21T18:00:01.000Z")
            + &message(
                "a1",
                Some("u1"),
                "assistant",
                "answer one",
                "2026-10-21T18:00:02.000Z",
            )
            + &message("u2", Some("a1"), "user", "two", "2026-10-21T20:00:00.000Z")
            + &message(
                "a2",
                Some("u2"),
                "assistant",
                "answer two",
                "2026-10-21T20:00:01.000Z",
            );
        // 子会话和父会话没有共同条目；文件时间落在 u1 和 u2 之间，锚点应停在 u1。
        let child = session_line("s2", Some("s1"), "2026-10-21T19:00:00.000Z")
            + &message("u3", None, "user", "three", "2026-10-21T19:00:01.000Z")
            + &message(
                "a3",
                Some("u3"),
                "assistant",
                "answer three",
                "2026-10-21T19:00:02.000Z",
            );
        // 文件时间早于父会话全部消息：按时间没有落点，退回父会话最后一个已画的用户消息。
        let early = session_line("s3", Some("s1"), "2026-10-21T17:00:00.000Z")
            + &message("u4", None, "user", "four", "2026-10-21T17:00:01.000Z")
            + &message(
                "a4",
                Some("u4"),
                "assistant",
                "answer four",
                "2026-10-21T17:00:02.000Z",
            );
        std::fs::write(bucket.join("2026-10-21T18-00-00-000Z_s1.jsonl"), parent).unwrap();
        std::fs::write(bucket.join("2026-10-21T19-00-00-000Z_s2.jsonl"), child).unwrap();
        std::fs::write(bucket.join("2026-10-21T17-00-00-000Z_s3.jsonl"), early).unwrap();

        let scan = scan_sessions(&dir.join("sessions"));
        let graph =
            build_project_chat_graph("C:/work/project", &scan.sessions, &[], &HashMap::new());
        let nodes = graph["nodes"].as_array().unwrap();
        let u3 = nodes
            .iter()
            .find(|node| node["nodeKey"] == "s2:u3")
            .unwrap();
        assert_eq!(u3["crossSessionFrom"], "u1");
        let u4 = nodes
            .iter()
            .find(|node| node["nodeKey"] == "s3:u4")
            .unwrap();
        assert_eq!(u4["crossSessionFrom"], "u2");
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn rewound_to_root_marks_the_session_row() {
        let (dir, bucket) = temp_sessions();
        let file = bucket.join("2026-10-21T18-00-00-000Z_s1.jsonl");
        std::fs::write(
            &file,
            session_line("s1", None, "2026-10-21T18:00:00.000Z")
                + &message("u1", None, "user", "one", "2026-10-21T18:00:01.000Z")
                + &message(
                    "a1",
                    Some("u1"),
                    "assistant",
                    "answer one",
                    "2026-10-21T18:00:02.000Z",
                ),
        )
        .unwrap();
        let scan = scan_sessions(&dir.join("sessions"));

        let plain =
            build_project_chat_graph("C:/work/project", &scan.sessions, &[], &HashMap::new());
        let row = &plain["sessions"].as_array().unwrap()[0];
        assert!(!row.as_object().unwrap().contains_key("rewoundToRoot"));

        let key = path_key(&file.to_string_lossy());
        let overrides = HashMap::from([(
            key,
            LeafOverride {
                after_entry_id: "a1".into(),
                leaf_id: None,
            },
        )]);
        let rewound = build_project_chat_graph("C:/work/project", &scan.sessions, &[], &overrides);
        let row = &rewound["sessions"].as_array().unwrap()[0];
        assert_eq!(row["rewoundToRoot"], true);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn merged_ai_node_tracks_the_current_branch_through_entry_ids() {
        let (dir, bucket) = temp_sessions();
        // 叶子是 t2（工具结果），它属于合并后的 AI 节点：a1 → t1 → a2 → t2 是一条直线，合成一个节点。
        let text = session_line("s1", None, "2026-10-21T18:00:00.000Z")
            + &message("u1", None, "user", "one", "2026-10-21T18:00:01.000Z")
            + &message(
                "a1",
                Some("u1"),
                "assistant",
                "first",
                "2026-10-21T18:00:02.000Z",
            )
            + &message(
                "t1",
                Some("a1"),
                "toolResult",
                "tool output",
                "2026-10-21T18:00:03.000Z",
            )
            + &message(
                "a2",
                Some("t1"),
                "assistant",
                "second",
                "2026-10-21T18:00:04.000Z",
            )
            + &message(
                "t2",
                Some("a2"),
                "toolResult",
                "late tool output",
                "2026-10-21T18:00:05.000Z",
            );
        std::fs::write(bucket.join("2026-10-21T18-00-00-000Z_s1.jsonl"), text).unwrap();

        let scan = scan_sessions(&dir.join("sessions"));
        let graph =
            build_project_chat_graph("C:/work/project", &scan.sessions, &[], &HashMap::new());
        let nodes = graph["nodes"].as_array().unwrap();
        let ai = nodes
            .iter()
            .find(|node| node["sessionId"] == "s1" && node["kind"] == "assistant")
            .unwrap();
        // 合并节点的 canonical entryId 是最后一条助手消息，但活跃态看的是整段 entryIds。
        assert_eq!(ai["entryId"], "a2");
        assert_eq!(ai["onCurrentBranch"], true);
        assert_eq!(ai["current"], true);
        std::fs::remove_dir_all(dir).ok();
    }

    fn approval_pair(bucket: &Path, build_body: &str) {
        let parent = bucket.join("2026-12-12T15-50-52-147Z_plan.jsonl");
        std::fs::write(
            &parent,
            format!(
                "{}{}{}",
                session_line("plan", None, "2026-12-12T15:50:52.147Z"),
                message(
                    "p1",
                    None,
                    "user",
                    "Write the plan",
                    "2026-12-12T15:51:00.000Z"
                ),
                message(
                    "p2",
                    Some("p1"),
                    "assistant",
                    "plan ready",
                    "2026-12-12T15:52:00.000Z"
                ),
            ),
        )
        .unwrap();
        let child = bucket.join("2026-12-12T18-55-48-606Z_build.jsonl");
        std::fs::write(
            &child,
            format!(
                "{}\n{}\n",
                "{\"type\":\"title\",\"title\":\"Build from approved plan\"}", build_body
            ),
        )
        .unwrap();
        let parent_dir = parent.with_extension("");
        std::fs::create_dir_all(parent_dir.join("local")).unwrap();
        std::fs::write(parent_dir.join("local").join("plan.md"), "the plan").unwrap();
        let child_dir = child.with_extension("");
        std::fs::create_dir_all(child_dir.join("local")).unwrap();
        std::fs::write(child_dir.join("local").join("plan.md"), "the plan").unwrap();
    }

    #[test]
    fn plan_approval_build_session_with_only_assistant_text_is_in_graph() {
        let (dir, bucket) = temp_sessions();
        let build_body = session_line("build", None, "2026-12-12T18:55:48.606Z")
            + "{\"type\":\"mode_change\",\"id\":\"m1\",\"parentId\":null,\"timestamp\":\"2026-12-12T18:55:49.000Z\",\"data\":{\"approvedPlanFilePath\":\"local://plan.md\"}}\n"
            + &message(
                "b1",
                Some("m1"),
                "assistant",
                "Executing the plan",
                "2026-12-12T18:56:00.000Z",
            );
        approval_pair(&bucket, &build_body);

        let scan = scan_sessions(&dir.join("sessions"));
        let graph =
            build_project_chat_graph("C:/work/project", &scan.sessions, &[], &HashMap::new());
        let sessions = graph["sessions"].as_array().unwrap();
        assert_eq!(sessions.len(), 2);
        let build = sessions.iter().find(|row| row["id"] == "build").unwrap();
        assert_eq!(build["parentId"], "plan");
        let nodes = graph["nodes"].as_array().unwrap();
        let node = nodes
            .iter()
            .find(|node| node["nodeKey"] == "build:b1")
            .unwrap();
        assert_eq!(node["kind"], "assistant");
        assert_eq!(node["text"], "Executing the plan");
        assert_eq!(node["current"], true);
        let cross = graph["edges"]
            .as_array()
            .unwrap()
            .iter()
            .find(|edge| edge["crossSession"] == true && edge["target"] == "build:b1")
            .unwrap();
        assert_eq!(cross["source"], "plan:p1");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn plan_approval_build_session_with_only_thinking_and_tools_gets_activity_node() {
        let (dir, bucket) = temp_sessions();
        let build_body = session_line("build", None, "2026-12-12T18:55:48.606Z")
            + "{\"type\":\"mode_change\",\"id\":\"m1\",\"parentId\":null,\"timestamp\":\"2026-12-12T18:55:49.000Z\",\"data\":{\"approvedPlanFilePath\":\"local://plan.md\"}}\n"
            + &message(
                "d1",
                Some("m1"),
                "developer",
                "Plan approved.",
                "2026-12-12T18:55:50.000Z",
            )
            + "{\"type\":\"message\",\"id\":\"a1\",\"parentId\":\"d1\",\"timestamp\":\"2026-12-12T18:56:00.000Z\",\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"thinking\",\"thinking\":\"Working through the plan\"},{\"type\":\"toolCall\",\"id\":\"c1\",\"name\":\"read\",\"arguments\":{}}]}}\n"
            + "{\"type\":\"message\",\"id\":\"t1\",\"parentId\":\"a1\",\"timestamp\":\"2026-12-12T18:56:01.000Z\",\"message\":{\"role\":\"toolResult\",\"content\":[{\"type\":\"text\",\"text\":\"ok\"}]}}\n";
        approval_pair(&bucket, &build_body);

        let scan = scan_sessions(&dir.join("sessions"));
        let graph =
            build_project_chat_graph("C:/work/project", &scan.sessions, &[], &HashMap::new());
        assert_eq!(graph["sessions"].as_array().unwrap().len(), 2);
        let nodes = graph["nodes"].as_array().unwrap();
        let node = nodes
            .iter()
            .find(|node| node["sessionId"] == "build")
            .unwrap();
        assert_eq!(node["nodeKey"], "build:a1");
        assert_eq!(node["kind"], "assistant");
        assert_eq!(node["text"], "Working through the plan");
        assert_eq!(node["fullText"], "Working through the plan");
        assert_eq!(node["current"], true);
        let cross = graph["edges"]
            .as_array()
            .unwrap()
            .iter()
            .find(|edge| edge["crossSession"] == true && edge["target"] == "build:a1")
            .unwrap();
        assert_eq!(cross["source"], "plan:p1");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn compacted_session_is_drawn_as_a_summary_node_only() {
        let (dir, bucket) = temp_sessions();
        let compacted = include_str!("../../../../fixtures/omp-session/compacted.jsonl");
        std::fs::write(bucket.join("2026-10-21T18-31-34-200Z_s1.jsonl"), compacted).unwrap();
        let scan = scan_sessions(&dir.join("sessions"));
        let graph =
            build_project_chat_graph("C:/work/project", &scan.sessions, &[], &HashMap::new());
        let nodes = graph["nodes"].as_array().unwrap();
        assert_eq!(nodes.len(), 1);
        let node = &nodes[0];
        assert_eq!(node["kind"], "summary");
        assert_eq!(node["summarySource"], "compaction");
        assert_eq!(node["compactionMethod"], "soft");
        assert_eq!(node["tokensBefore"], 8934.0);
        assert!(node["text"].as_str().unwrap().contains("BETA"));
        assert!(node["fullText"].as_str().unwrap().contains("Goal"));
        assert_eq!(node["parentEntryId"], Value::Null);
        assert_eq!(node["current"], true);
        assert!(graph["edges"].as_array().unwrap().is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn branch_summary_is_a_summary_node_while_history_stays() {
        let (dir, bucket) = temp_sessions();
        let summarized = include_str!("../../../../fixtures/omp-session/summarized.jsonl");
        std::fs::write(bucket.join("2026-10-21T18-39-44-423Z_s1.jsonl"), summarized).unwrap();
        let scan = scan_sessions(&dir.join("sessions"));
        let graph =
            build_project_chat_graph("C:/work/project", &scan.sessions, &[], &HashMap::new());
        let nodes = graph["nodes"].as_array().unwrap();
        let summary = nodes
            .iter()
            .find(|node| node["kind"] == "summary")
            .expect("branch summary node");
        assert_eq!(summary["summarySource"], "branch_summary");
        assert!(!summary["text"].as_str().unwrap().is_empty());
        assert!(nodes.iter().any(|node| node["kind"] == "user"));
        std::fs::remove_dir_all(&dir).ok();
    }
}
