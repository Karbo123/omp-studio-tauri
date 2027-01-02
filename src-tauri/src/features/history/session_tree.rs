// TSP 任务的会话树：只读 omp 的会话文件（jsonl，每行一个条目，`id` / `parentId` 串成树），不写它
// （对应 Electron 版 src/main/tsp/session-tree-file.ts + src/main/tasks/session-tree.ts）。
// 叶子 = 文件里最后一个消息 / compaction / 标签 / 分支摘要；model_change、session_exit 等元数据可能追加在消息之后，
// 不能拿它们当叶子。树、回溯、标签只读用户消息、压缩点、分支摘要、标签条目的内容：其余条目（助手消息、工具结果）
// 只留 type / id / parentId（助手消息再留 message.role 和正常文本块），缓存住的条目不占几十 MB。
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

use parking_lot::Mutex;
use serde::Serialize;
use serde_json::{Map, Value};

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
    /// 合并 AI Output 覆盖的所有会话条目（助手消息、工具调用 / 结果）；活跃态和跨会话对齐都看它。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entry_ids: Option<Vec<String>>,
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
    /// 压缩前助手回答的模型 / 思考档位（和主对话的模型胶囊同一份口径）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thinking_level: Option<String>,
}

/// 沿分支更新当前思考档位；`thinking_level_change` 的 `thinkingLevel` 是实际档位（auto 模式下是解析后的），
/// 没有它时退回 configured（auto 不算实际档位）。
fn thinking_change_of(raw: &Map<String, Value>) -> Option<String> {
    if raw.get("type").and_then(Value::as_str) != Some("thinking_level_change") {
        return None;
    }
    raw.get("thinkingLevel")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| {
            raw.get("configured")
                .and_then(Value::as_str)
                .filter(|configured| *configured != "auto")
                .map(str::to_owned)
        })
}

/// 给压缩前的助手节点补上那次调用的 provider / model / 实际思考档位；用户消息、压缩点原样不动。
fn stamp_pre_compaction_call(
    node: &mut PreCompactionNode,
    entry: &SessionEntry,
    thinking: Option<&str>,
) {
    if node.kind != "assistant" {
        return;
    }
    if let Some(message) = entry.raw.get("message").and_then(Value::as_object) {
        let provider = message
            .get("provider")
            .and_then(Value::as_str)
            .filter(|provider| !provider.is_empty())
            .map(str::to_owned);
        let model = message
            .get("model")
            .and_then(Value::as_str)
            .filter(|model| !model.is_empty())
            .map(str::to_owned);
        node.provider = provider;
        node.model = model;
    }
    node.thinking_level = thinking.map(str::to_owned);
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
    let full = super::image_refs::normalize_image_refs(&user_entry_full_text(entry)?);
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
pub(super) fn preview_text(full: &str) -> String {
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
        // 纯文字出口（会话树 / 会话图）：`<IMG>` 占位换成 #N，不把原始 HTML 给界面看。
        let full_text = super::image_refs::normalize_image_refs(&full_text);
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
            // 压缩前历史补模型胶囊时要 provider / model；只多留这两个短字符串，不把整条消息缓存住。
            for key in ["provider", "model"] {
                if let Some(value) = raw
                    .get("message")
                    .and_then(Value::as_object)
                    .and_then(|message| message.get(key))
                    .and_then(Value::as_str)
                {
                    message.insert(key.into(), Value::String(value.to_string()));
                }
            }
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
            if kind == Some("thinking_level_change") {
                for key in ["thinkingLevel", "configured"] {
                    if let Some(value) = raw.get(key) {
                        kept.insert(key.into(), value.clone());
                    }
                }
            }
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

    fn reset(&mut self) {
        self.entries.clear();
        self.pending_invalid = false;
        self.corrupt = false;
    }

    fn result(&self) -> Result<Vec<SessionEntry>, String> {
        if self.corrupt {
            return Err("session file has a line that is not valid JSON before its end".into());
        }
        Ok(self.entries.clone())
    }

    #[cfg(test)]
    fn into_entries(self) -> Result<Vec<SessionEntry>, String> {
        if self.corrupt {
            return Err("session file has a line that is not valid JSON before its end".into());
        }
        Ok(self.entries)
    }
}

/// 会话文件内容 → 条目（按文件顺序），规则见 EntriesAccumulator。运行时走 `read_session_entries` 的增量读取，
/// 这个整段版本给夹具 / 分叉测试用。
#[cfg(test)]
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

/// 增量读取器：只读上次读到的位置之后追加的完整行（参考版 session-file-reader.ts）。
/// 文件变短、或上次位置前的 64 字节变了（标题槽重写）就清空重读。
struct ReaderState {
    /// 最后一个已消费的 `\n` 之后的字节位置。
    offset: u64,
    /// `offset` 之前的最后 ANCHOR_BYTES 字节。
    anchor: Vec<u8>,
    accumulator: EntriesAccumulator,
    last_used: u64,
}

const ANCHOR_BYTES: usize = 64;
const READER_CACHE_MAX: usize = 16;

static READERS: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<ReaderState>>>>> = OnceLock::new();
static READER_CLOCK: AtomicU64 = AtomicU64::new(0);

fn reader_state(file: &Path) -> Arc<Mutex<ReaderState>> {
    let readers = READERS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut readers = readers.lock();
    if let Some(existing) = readers.get(file) {
        return existing.clone();
    }
    if readers.len() >= READER_CACHE_MAX {
        if let Some(oldest) = readers
            .iter()
            .min_by_key(|(_, state)| state.lock().last_used)
            .map(|(path, _)| path.clone())
        {
            readers.remove(&oldest);
        }
    }
    let state = Arc::new(Mutex::new(ReaderState {
        offset: 0,
        anchor: Vec::new(),
        accumulator: EntriesAccumulator::default(),
        last_used: READER_CLOCK.fetch_add(1, Ordering::Relaxed),
    }));
    readers.insert(file.to_path_buf(), state.clone());
    state
}

fn extend_anchor(anchor: &mut Vec<u8>, complete: &[u8]) {
    if complete.len() >= ANCHOR_BYTES {
        anchor.clear();
        anchor.extend_from_slice(&complete[complete.len() - ANCHOR_BYTES..]);
        return;
    }
    let keep = ANCHOR_BYTES.saturating_sub(complete.len());
    let mut next = Vec::with_capacity(ANCHOR_BYTES);
    next.extend_from_slice(&anchor[anchor.len().saturating_sub(keep)..]);
    next.extend_from_slice(complete);
    *anchor = next;
}

/// 读会话文件的条目（只读）。文件还不存在时为空。
pub fn read_session_entries(file: &Path) -> Result<Vec<SessionEntry>, String> {
    let metadata = match std::fs::metadata(file) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(format!("reading {} failed: {error}", file.display())),
    };
    let len = metadata.len();
    let state = reader_state(file);
    let mut state = state.lock();
    state.last_used = READER_CLOCK.fetch_add(1, Ordering::Relaxed);
    if len < state.offset {
        state.accumulator.reset();
        state.offset = 0;
        state.anchor.clear();
    }
    if len > state.offset || state.offset > 0 {
        let mut handle = File::open(file)
            .map_err(|error| format!("reading {} failed: {error}", file.display()))?;
        // 文件被重写（标题槽原地更新、恢复旧文件等）：上次位置前的字节变了就从头读；长度没变也要查。
        if state.offset > 0 {
            let mut before = vec![0u8; state.anchor.len()];
            handle
                .seek(SeekFrom::Start(state.offset - state.anchor.len() as u64))
                .and_then(|_| handle.read_exact(&mut before))
                .map_err(|error| format!("reading {} failed: {error}", file.display()))?;
            if before != state.anchor {
                state.accumulator.reset();
                state.offset = 0;
                state.anchor.clear();
            }
        }
        if len > state.offset {
            handle
                .seek(SeekFrom::Start(state.offset))
                .map_err(|error| format!("reading {} failed: {error}", file.display()))?;
            // 逐行流式读，不把整个会话文件读进内存：会话文件轻松超过 256MB（尤其是工具结果带图的大会话），
            // 整份读取会让压缩前历史 / 会话树在超过上限后直接读失败。
            let mut reader = BufReader::with_capacity(256 * 1024, handle);
            let mut line = Vec::new();
            loop {
                line.clear();
                let read = reader
                    .read_until(b'\n', &mut line)
                    .map_err(|error| format!("reading {} failed: {error}", file.display()))?;
                if read == 0 {
                    break;
                }
                // 只消费到最后一个 `\n`：omp 正在写的最后一行留到下次。
                if line.last() != Some(&b'\n') {
                    break;
                }
                let text = String::from_utf8_lossy(&line);
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    match serde_json::from_str::<Value>(trimmed) {
                        Ok(value) => {
                            if let Some(entry) = value.as_object() {
                                state.accumulator.entry(entry);
                            }
                        }
                        Err(_) => state.accumulator.invalid(),
                    }
                }
                extend_anchor(&mut state.anchor, &line);
                state.offset += read as u64;
            }
        }
    }
    state.accumulator.result()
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
    /// 合并 AI Output 覆盖的所有会话条目（助手消息、工具调用 / 结果）。
    entry_ids: Option<Vec<String>>,
    tokens_before: Option<f64>,
    parent: i32,
    children: Vec<usize>,
}

#[derive(Clone, Debug)]
struct LabelRecord {
    at: Option<i64>,
    order: usize,
    label: Option<String>,
}

/// 同一个目标的标签记录哪个更新：有真实时间戳的优先；同时间（或都没有）时后来出现的赢。
fn is_newer_label(next: &LabelRecord, current: Option<&LabelRecord>) -> bool {
    let Some(current) = current else {
        return true;
    };
    if let Some(next_at) = next.at {
        let Some(current_at) = current.at else {
            return true;
        };
        if next_at != current_at {
            return next_at > current_at;
        }
    } else if current.at.is_some() {
        return false;
    }
    next.order >= current.order
}

struct Frame {
    node: usize,
    listed_parent: i32,
    /// 当前线性路径上正在合并的 AI Output 在 `listed` 里的下标；分叉、用户消息、压缩点之后为 None。
    segment: Option<usize>,
    /// 这一轮里第一条助手文本之前出现的消息条目（工具调用 / 结果），并进随后创建的 AI Output。
    pending: Vec<String>,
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
///
/// AI Output 按线性路径合并：一条直线上的助手正常文本拼成一个节点，工具调用 / 工具结果也记进 `entryIds`；
/// 一个节点有多个孩子（retry、`/tree` 回溯出的另一条回答）时每条分支各自一段，不把兄弟分支揉进同一个节点。
/// 标签按 `targetId` 打在节点上：同一目标时间最晚的算（时间相同按遍历顺序），空标签负责清除；
/// 合并节点的标签从所有 `entryIds` 里取。
pub fn build_session_tree(entries: &[SessionEntry], leaf_id: Option<&str>) -> Vec<SessionTreeNode> {
    let (nodes, roots) = link_entries(entries);

    let mut parent_of: HashMap<String, Option<String>> = HashMap::new();
    let mut listed: Vec<ListedNode> = Vec::new();
    let mut labels: HashMap<String, LabelRecord> = HashMap::new();
    let mut label_order = 0usize;

    let mut stack: Vec<Frame> = roots
        .iter()
        .rev()
        .map(|root| Frame {
            node: *root,
            listed_parent: -1,
            segment: None,
            pending: Vec::new(),
        })
        .collect();
    while let Some(frame) = stack.pop() {
        let node = &nodes[frame.node];
        let Frame {
            listed_parent,
            segment,
            mut pending,
            ..
        } = frame;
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
        let mut next_parent = listed_parent;
        let mut next_segment = segment;
        let shown = id.as_ref().and_then(|_| display_of(&node.entry));
        let has_display = shown.is_some();
        if let (Some(id), Some(shown)) = (id.as_deref(), shown) {
            let index = listed.len();
            listed.push(ListedNode {
                entry_id: id.to_string(),
                kind: shown.kind,
                text: shown.text,
                full_text: shown.full_text,
                first_entry_id: None,
                last_entry_id: None,
                entry_ids: None,
                tokens_before: shown.tokens_before,
                parent: listed_parent,
                children: Vec::new(),
            });
            next_parent = index as i32;
            // 用户消息、压缩点、分支摘要都结束上一段 AI Output。
            next_segment = None;
            pending.clear();
        }
        let answer = id.as_ref().and_then(|_| assistant_entry_text(&node.entry));
        if let (Some(id), Some(answer)) = (id.as_deref(), answer) {
            match next_segment {
                None => {
                    let index = listed.len();
                    let mut entry_ids = std::mem::take(&mut pending);
                    entry_ids.push(id.to_string());
                    listed.push(ListedNode {
                        entry_id: id.to_string(),
                        kind: "assistant",
                        text: preview_text(&answer),
                        full_text: Some(answer),
                        first_entry_id: Some(id.to_string()),
                        last_entry_id: Some(id.to_string()),
                        entry_ids: Some(entry_ids),
                        tokens_before: None,
                        parent: listed_parent,
                        children: Vec::new(),
                    });
                    next_parent = index as i32;
                    next_segment = Some(index);
                }
                Some(target_index) => {
                    let target = &mut listed[target_index];
                    target.entry_id = id.to_string();
                    target.last_entry_id = Some(id.to_string());
                    let full_text = target.full_text.get_or_insert_with(String::new);
                    if !full_text.is_empty() {
                        full_text.push_str("\n\n");
                    }
                    full_text.push_str(&answer);
                    target.text = preview_text(full_text.as_str());
                    if let Some(entry_ids) = &mut target.entry_ids {
                        entry_ids.push(id.to_string());
                    }
                    next_parent = target_index as i32;
                }
            }
            pending.clear();
        } else if let Some(id) = id.as_deref() {
            if !has_display && node.entry.get("type").and_then(Value::as_str) == Some("message") {
                match next_segment {
                    Some(target_index) => {
                        // 工具调用 / 工具结果也在这一轮 AI Output 里；活跃态要能看到停在它们上面的叶子。
                        if let Some(entry_ids) = &mut listed[target_index].entry_ids {
                            entry_ids.push(id.to_string());
                        }
                    }
                    None => pending.push(id.to_string()),
                }
            }
        }
        if node.entry.get("type").and_then(Value::as_str) == Some("label") {
            label_order += 1;
            if let Some(target) = node.entry.get("targetId").and_then(Value::as_str) {
                let record = LabelRecord {
                    at: node
                        .entry
                        .get("timestamp")
                        .and_then(Value::as_str)
                        .and_then(timestamp_millis),
                    order: label_order,
                    label: node
                        .entry
                        .get("label")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|label| !label.is_empty())
                        .map(str::to_owned),
                };
                if is_newer_label(&record, labels.get(target)) {
                    labels.insert(target.to_string(), record);
                }
            }
        }
        // 一个节点有多个孩子 = 这里分叉：每条分支各自一段 AI Output。
        let branches = node.children.len() > 1;
        if branches {
            for child in node.children.iter().rev() {
                stack.push(Frame {
                    node: *child,
                    listed_parent: next_parent,
                    segment: None,
                    pending: Vec::new(),
                });
            }
        } else if let Some(child) = node.children.first() {
            stack.push(Frame {
                node: *child,
                listed_parent: next_parent,
                segment: next_segment,
                pending,
            });
        }
    }

    let mut merged = listed;
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); merged.len()];
    for (index, item) in merged.iter().enumerate() {
        if item.parent >= 0 {
            children[item.parent as usize].push(index);
        }
    }
    for (index, item) in merged.iter_mut().enumerate() {
        std::mem::swap(&mut item.children, &mut children[index]);
    }

    let mut on_branch: HashSet<String> = HashSet::new();
    let mut current = leaf_id.map(str::to_owned);
    while let Some(id) = current {
        if !on_branch.insert(id.clone()) {
            break;
        }
        current = parent_of.get(&id).cloned().flatten();
    }
    // 合并节点只要任意一条所属条目在当前分支上，它就在；停在工具调用 / 工具结果上的叶子也算。
    let item_on_branch: Vec<bool> = merged
        .iter()
        .map(|item| match &item.entry_ids {
            Some(entry_ids) => entry_ids.iter().any(|id| on_branch.contains(id)),
            None => on_branch.contains(&item.entry_id),
        })
        .collect();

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
        let mut label_record: Option<&LabelRecord> = None;
        let entry_ids: &[String] = match &item.entry_ids {
            Some(entry_ids) => entry_ids.as_slice(),
            None => std::slice::from_ref(&item.entry_id),
        };
        for entry_id in entry_ids {
            let Some(candidate) = labels.get(entry_id) else {
                continue;
            };
            if is_newer_label(candidate, label_record) {
                label_record = Some(candidate);
            }
        }
        let label = label_record.and_then(|record| record.label.clone());
        let emitted_entry_ids = item
            .entry_ids
            .as_ref()
            .filter(|entry_ids| entry_ids.len() > 1)
            .cloned();
        result.push(SessionTreeNode {
            entry_id: item.entry_id.clone(),
            kind: item.kind.to_string(),
            text: item.text.clone(),
            full_text: item.full_text.clone(),
            first_entry_id: item.first_entry_id.clone(),
            last_entry_id: item.last_entry_id.clone(),
            entry_ids: emitted_entry_ids,
            tokens_before: item.tokens_before,
            label,
            parent: parent.map(|parent| parent.entry_id.clone()),
            indent,
            on_current_branch: item_on_branch[index],
            current: item_on_branch[index]
                && !item.children.iter().any(|child| item_on_branch[*child]),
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
                provider: None,
                model: None,
                thinking_level: None,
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
            provider: None,
            model: None,
            thinking_level: None,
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
            provider: None,
            model: None,
            thinking_level: None,
        });
    }
    None
}

/// 按时间顺序追加一条历史节点；同一轮里连续多条助手文本拼成一条（用户消息是轮次边界），
/// 合并后的回答指向最后一条助手文本，历史区“从这里分叉”落在整段回答之后。
fn push_pre_compaction_node(nodes: &mut Vec<PreCompactionNode>, node: PreCompactionNode) {
    if node.kind == "assistant" {
        if let Some(previous) = nodes.last_mut() {
            if previous.kind == "assistant" {
                if previous.text.is_empty() {
                    previous.text = node.text;
                } else {
                    previous.text = format!("{}\n\n{}", previous.text, node.text);
                }
                previous.entry_id = node.entry_id;
                previous.timestamp = node.timestamp;
                if node.provider.is_some() {
                    previous.provider = node.provider;
                }
                if node.model.is_some() {
                    previous.model = node.model;
                }
                if node.thinking_level.is_some() {
                    previous.thinking_level = node.thinking_level;
                }
                return;
            }
        }
    }
    nodes.push(node);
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
    let mut levels: HashMap<&str, Option<String>> = HashMap::new();
    let mut level: Option<String> = None;
    for entry in &branch {
        if let Some(next) = thinking_change_of(&entry.raw) {
            level = Some(next);
        }
        levels.insert(entry.id.as_str(), level.clone());
    }
    let compaction = branch[latest];
    let kept_index = compaction
        .raw
        .get("firstKeptEntryId")
        .and_then(Value::as_str)
        .and_then(|kept| branch.iter().position(|entry| entry.id == kept));
    let cut = kept_index.unwrap_or(latest);
    let mut nodes: Vec<PreCompactionNode> = Vec::new();
    for entry in &branch[..cut] {
        if let Some(mut node) = pre_compaction_node_of(entry) {
            stamp_pre_compaction_call(
                &mut node,
                entry,
                levels
                    .get(entry.id.as_str())
                    .and_then(|level| level.as_deref()),
            );
            push_pre_compaction_node(&mut nodes, node);
        }
    }
    if let Some(kept_index) = kept_index {
        // omp 重新打开会话时从保留区间里的第一条用户消息开始重画；`firstKeptEntryId`
        // 指向助手消息（/handoff、mid-turn 压缩）时，它到第一条保留用户消息之间的
        // AI 文本既不会出现在主对话，也不该消失，补进历史区（紧跟在前面的用户问题之后）。
        let first_kept_user = branch[kept_index..latest]
            .iter()
            .position(|entry| {
                user_entry_full_text(&entry.raw).is_some_and(|text| !text.trim().is_empty())
            })
            .map(|offset| kept_index + offset)
            .unwrap_or(latest);
        for entry in &branch[kept_index..first_kept_user] {
            if let Some(mut node) = pre_compaction_node_of(entry) {
                stamp_pre_compaction_call(
                    &mut node,
                    entry,
                    levels
                        .get(entry.id.as_str())
                        .and_then(|level| level.as_deref()),
                );
                push_pre_compaction_node(&mut nodes, node);
            }
        }
        // 第一条保留用户消息起，omp 会把保留的 AI 回复和用户卡片一起画在主对话里；
        // 这里只补历史侧缺少的用户消息，渲染层会按原文与主对话去重。
        for entry in &branch[first_kept_user..latest] {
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
                provider: None,
                model: None,
                thinking_level: None,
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
    fn reads_appended_lines_incrementally() {
        use std::io::Write;
        let dir = std::env::temp_dir().join(format!("omp-session-reader-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("s.jsonl");
        let entry = |id: &str| {
            format!(
                "{{\"type\":\"message\",\"id\":\"{id}\",\"parentId\":null,\"message\":{{\"role\":\"user\",\"content\":\"{id}\"}}}}\n"
            )
        };
        std::fs::write(&file, entry("a")).unwrap();
        assert_eq!(read_session_entries(&file).unwrap().len(), 1);

        let mut handle = std::fs::OpenOptions::new()
            .append(true)
            .open(&file)
            .unwrap();
        handle.write_all(entry("b").as_bytes()).unwrap();
        handle.flush().unwrap();
        let entries = read_session_entries(&file).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[1].id, "b");

        // 最后一行还没写完：先不算，补上换行后才读进来。
        handle
            .write_all(b"{\"type\":\"message\",\"id\":\"c\"")
            .unwrap();
        handle.flush().unwrap();
        assert_eq!(read_session_entries(&file).unwrap().len(), 2);
        handle
            .write_all(b",\"parentId\":null,\"message\":{\"role\":\"user\",\"content\":\"c\"}}\n")
            .unwrap();
        handle.flush().unwrap();
        let entries = read_session_entries(&file).unwrap();
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[2].id, "c");

        // 文件被重写（变短）：清空重读。
        drop(handle);
        std::fs::write(&file, entry("z")).unwrap();
        let entries = read_session_entries(&file).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].id, "z");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn streams_lines_longer_than_the_read_buffer() {
        let dir = std::env::temp_dir().join(format!("omp-session-long-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("s.jsonl");
        let long = "图".repeat(120_000); // ~360KB UTF-8，超过 BufReader 的 256KB 缓冲
        let first = serde_json::json!({
            "type": "message", "id": "u1", "parentId": null,
            "message": { "role": "user", "content": long }
        })
        .to_string();
        let second = serde_json::json!({
            "type": "message", "id": "a1", "parentId": "u1",
            "message": { "role": "assistant", "content": [{ "type": "text", "text": "done" }] }
        })
        .to_string();
        std::fs::write(&file, format!("{first}\n{second}\n")).unwrap();
        let entries = read_session_entries(&file).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].id, "u1");
        assert_eq!(
            entries[0].raw["message"]["content"].as_str().map(str::len),
            Some(long.len())
        );
        assert_eq!(entries[1].id, "a1");
        assert_eq!(
            entries[1].raw["message"]["content"][0]["text"],
            Value::String("done".into())
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn streaming_reader_keeps_compaction_model_and_pre_history() {
        let dir = std::env::temp_dir().join(format!("omp-session-compact-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("s.jsonl");
        std::fs::write(&file, COMPACTED).unwrap();
        let entries = read_session_entries(&file).unwrap();
        let history = pre_compaction_entries(&entries, None);
        let answer = history.iter().find(|node| node.kind == "assistant").unwrap();
        assert_eq!(answer.provider.as_deref(), Some("deepseek"));
        assert_eq!(answer.model.as_deref(), Some("deepseek-v4-flash"));
        assert_eq!(answer.thinking_level.as_deref(), Some("high"));
        assert_eq!(
            history.last().map(|node| (node.kind.as_str(), node.tokens_before)),
            Some(("compaction", Some(8934.0)))
        );
        std::fs::remove_dir_all(&dir).ok();
    }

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
        let answer = &history[1];
        assert_eq!(answer.provider.as_deref(), Some("deepseek"));
        assert_eq!(answer.model.as_deref(), Some("deepseek-v4-flash"));
        assert_eq!(answer.thinking_level.as_deref(), Some("high"));
        assert_eq!(kinds[2].0, "user");
        assert_eq!(kinds.last().unwrap().0, "compaction");
        assert_eq!(history.last().unwrap().tokens_before, Some(8934.0));
        assert!(history.iter().all(|node| node.kept.is_none()));
    }

    #[test]
    fn handoff_compaction_keeps_assistant_answer_before_first_kept_user() {
        let entries = rows(&[
            user_row("u1", None, "question"),
            message_row(
                "a1",
                Some("u1"),
                "assistant",
                serde_json::json!([
                    { "type": "thinking", "thinking": "plan" },
                    { "type": "toolCall", "id": "t1", "name": "bash" }
                ]),
            ),
            message_row(
                "r1",
                Some("a1"),
                "toolResult",
                serde_json::json!([{ "type": "text", "text": "tool output" }]),
            ),
            reply_row("a2", "r1", "answer"),
            user_row("u2", Some("a2"), "next"),
            reply_row("a3", "u2", "live answer"),
            serde_json::json!({
                "type": "compaction",
                "id": "c1",
                "parentId": "a3",
                "firstKeptEntryId": "a1",
                "summary": "summary",
                "tokensBefore": 42,
            }),
        ]);
        let history = pre_compaction_entries(&entries, None);
        assert_eq!(
            history
                .iter()
                .map(|node| (node.kind.as_str(), node.entry_id.as_str()))
                .collect::<Vec<_>>(),
            vec![
                ("user", "u1"),
                ("assistant", "a2"),
                ("user", "u2"),
                ("compaction", "c1")
            ]
        );
        assert_eq!(history[1].text, "answer");
        assert_eq!(history[2].kept, Some(true));
    }

    #[test]
    fn kept_prefix_without_user_keeps_leading_assistant_text() {
        let entries = rows(&[
            user_row("u1", None, "question"),
            message_row(
                "a1",
                Some("u1"),
                "assistant",
                serde_json::json!([{ "type": "toolCall", "id": "t1", "name": "bash" }]),
            ),
            reply_row("a2", "a1", "answer"),
            serde_json::json!({
                "type": "compaction",
                "id": "c1",
                "parentId": "a2",
                "firstKeptEntryId": "a1",
                "summary": "summary",
            }),
        ]);
        let history = pre_compaction_entries(&entries, None);
        assert_eq!(
            history
                .iter()
                .map(|node| (node.kind.as_str(), node.entry_id.as_str()))
                .collect::<Vec<_>>(),
            vec![("user", "u1"), ("assistant", "a2"), ("compaction", "c1")]
        );
    }

    #[test]
    fn merged_assistant_history_points_at_last_entry_for_fork() {
        let entries = rows(&[
            user_row("u1", None, "question"),
            reply_row("a1", "u1", "first"),
            reply_row("a2", "a1", "second"),
            serde_json::json!({
                "type": "compaction",
                "id": "c1",
                "parentId": "a2",
                "summary": "summary",
                "tokensBefore": 42,
            }),
        ]);
        let history = pre_compaction_entries(&entries, None);
        assert_eq!(
            history
                .iter()
                .map(|node| (node.kind.as_str(), node.entry_id.as_str()))
                .collect::<Vec<_>>(),
            vec![("user", "u1"), ("assistant", "a2"), ("compaction", "c1")]
        );
        assert_eq!(history[1].text, "first\n\nsecond");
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
    fn image_placeholders_stay_raw_for_fork_but_display_as_number() {
        let img = "<IMG id=\"1\" size=\"10x20\" path=\"C:/tmp/a.webp\"/> 如图";
        let entries = rows(&[user_row("u1", None, img), reply_row("a1", "u1", "好")]);
        let nodes = build_tree_from_entries(&entries, None);
        assert_eq!(nodes[0].text, "#1 如图");
        assert_eq!(nodes[0].full_text.as_deref(), Some("#1 如图"));
        // 分叉 / 回溯把原文带回输入框，渲染层再恢复成图片附件。
        assert_eq!(entry_text(&entries[0]), img);
        let fork = prepare_fork(&entries, Some("u1"), "before-user", None).unwrap();
        assert_eq!(fork.text, img);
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

    fn rows(values: &[Value]) -> Vec<SessionEntry> {
        let text = values
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        parse_session_entries(&text).unwrap()
    }

    fn message_row(id: &str, parent: Option<&str>, role: &str, content: Value) -> Value {
        serde_json::json!({
            "type": "message",
            "id": id,
            "parentId": parent,
            "message": { "role": role, "content": content },
        })
    }

    fn text_content(text: &str) -> Value {
        serde_json::json!([{ "type": "text", "text": text }])
    }

    fn user_row(id: &str, parent: Option<&str>, text: &str) -> Value {
        message_row(id, parent, "user", text_content(text))
    }

    fn reply_row(id: &str, parent: &str, text: &str) -> Value {
        message_row(id, Some(parent), "assistant", text_content(text))
    }

    fn label_row(
        id: &str,
        parent: &str,
        target: &str,
        label: &str,
        timestamp: Option<&str>,
    ) -> Value {
        let mut value = serde_json::json!({
            "type": "label",
            "id": id,
            "parentId": parent,
            "targetId": target,
            "label": label,
        });
        if let Some(timestamp) = timestamp {
            value["timestamp"] = Value::String(timestamp.to_string());
        }
        value
    }

    #[test]
    fn ai_output_merges_linear_replies_and_records_entry_ids() {
        let entries = rows(&[
            user_row("u1", None, "问"),
            reply_row("c", "u1", "C"),
            message_row(
                "d",
                Some("c"),
                "assistant",
                serde_json::json!([{ "type": "toolCall", "id": "t1", "name": "read" }]),
            ),
            message_row(
                "e",
                Some("d"),
                "assistant",
                serde_json::json!([
                    { "type": "thinking", "thinking": "hidden" },
                    { "type": "text", "text": "F" },
                ]),
            ),
            user_row("u2", Some("e"), "又问"),
        ]);
        let nodes = build_tree_from_entries(&entries, None);
        assert_eq!(
            nodes
                .iter()
                .map(|node| (node.entry_id.as_str(), node.kind.as_str()))
                .collect::<Vec<_>>(),
            vec![("u1", "user"), ("e", "assistant"), ("u2", "user")]
        );
        let answer = &nodes[1];
        assert_eq!(answer.text, "C");
        assert_eq!(answer.full_text.as_deref(), Some("C\n\nF"));
        assert_eq!(answer.first_entry_id.as_deref(), Some("c"));
        assert_eq!(answer.last_entry_id.as_deref(), Some("e"));
        assert_eq!(answer.parent.as_deref(), Some("u1"));
        let entry_ids: Vec<&str> = answer
            .entry_ids
            .as_ref()
            .unwrap()
            .iter()
            .map(String::as_str)
            .collect();
        assert_eq!(entry_ids, vec!["c", "d", "e"]);
        let serialized = serde_json::to_value(answer).unwrap();
        assert_eq!(serialized["entryIds"], serde_json::json!(["c", "d", "e"]));
        // 只有一条会话条目的节点不输出 entryIds。
        assert!(nodes[0].entry_ids.is_none());
        assert!(serde_json::to_value(&nodes[0])
            .unwrap()
            .get("entryIds")
            .is_none());
    }

    #[test]
    fn sibling_branches_each_get_their_own_ai_output() {
        let entries = rows(&[
            user_row("u1", None, "问"),
            reply_row("a1", "u1", "A"),
            reply_row("a2", "u1", "B"),
        ]);
        let nodes = build_tree_from_entries(&entries, None);
        assert_eq!(
            nodes
                .iter()
                .map(|node| (
                    node.entry_id.as_str(),
                    node.kind.as_str(),
                    node.text.as_str(),
                    node.parent.as_deref(),
                    node.indent,
                    node.current
                ))
                .collect::<Vec<_>>(),
            vec![
                ("u1", "user", "问", None, 0, false),
                ("a1", "assistant", "A", Some("u1"), 1, false),
                ("a2", "assistant", "B", Some("u1"), 1, true),
            ]
        );
        assert!(nodes[1].entry_ids.is_none());
        assert!(nodes[2].entry_ids.is_none());
    }

    #[test]
    fn leaf_on_a_tool_entry_keeps_the_merged_ai_output_on_the_branch() {
        let entries = rows(&[
            user_row("u1", None, "问"),
            message_row(
                "c",
                Some("u1"),
                "assistant",
                serde_json::json!([{ "type": "toolCall", "id": "t1", "name": "read" }]),
            ),
            message_row(
                "r",
                Some("c"),
                "toolResult",
                serde_json::json!([{ "type": "toolResult", "toolCallId": "t1", "content": [] }]),
            ),
            reply_row("a1", "r", "done"),
        ]);
        let nodes = build_session_tree(&entries, Some("r"));
        assert_eq!(nodes.len(), 2);
        let answer = &nodes[1];
        assert_eq!(answer.entry_id, "a1");
        assert_eq!(answer.kind, "assistant");
        assert!(answer.on_current_branch);
        assert!(answer.current);
        let entry_ids: Vec<&str> = answer
            .entry_ids
            .as_ref()
            .unwrap()
            .iter()
            .map(String::as_str)
            .collect();
        assert_eq!(entry_ids, vec!["c", "r", "a1"]);
    }

    #[test]
    fn labels_take_the_latest_timestamp_and_empty_clears_the_target() {
        let entries = rows(&[
            user_row("u1", None, "问"),
            reply_row("a1", "u1", "ok"),
            user_row("u2", Some("a1"), "又问"),
            label_row("l1", "u2", "u1", "旧标签", Some("2026-10-22T10:00:00.000Z")),
            label_row(
                "l2",
                "l1",
                "u1",
                " 新标签 ",
                Some("2026-10-22T11:00:00.000Z"),
            ),
            label_row("l3", "l2", "u2", "要清掉", Some("2026-10-22T11:00:00.000Z")),
            label_row("l4", "l3", "u2", "", Some("2026-10-22T12:00:00.000Z")),
            label_row("l5", "l4", "a1", "助手上的", None),
        ]);
        let nodes = build_tree_from_entries(&entries, None);
        assert_eq!(
            nodes
                .iter()
                .map(|node| (node.entry_id.as_str(), node.label.as_deref()))
                .collect::<Vec<_>>(),
            vec![
                ("u1", Some("新标签")),
                ("a1", Some("助手上的")),
                ("u2", None)
            ]
        );
        assert!(serde_json::to_value(&nodes[2])
            .unwrap()
            .get("label")
            .is_none());
    }

    #[test]
    fn labels_apply_to_every_entry_of_a_merged_ai_output() {
        let entries = rows(&[
            user_row("u1", None, "问"),
            reply_row("c", "u1", "C"),
            message_row(
                "d",
                Some("c"),
                "assistant",
                serde_json::json!([{ "type": "toolCall", "id": "t1", "name": "read" }]),
            ),
            reply_row("e", "d", "F"),
            user_row("u2", Some("e"), "又问"),
            label_row(
                "l1",
                "u2",
                "d",
                "工具上的",
                Some("2026-10-22T10:00:00.000Z"),
            ),
        ]);
        let nodes = build_tree_from_entries(&entries, None);
        assert_eq!(nodes[1].entry_id, "e");
        assert_eq!(nodes[1].label.as_deref(), Some("工具上的"));
    }

    #[test]
    fn label_clears_without_a_timestamp_do_not_override_a_dated_label() {
        let entries = rows(&[
            user_row("u1", None, "问"),
            reply_row("a1", "u1", "ok"),
            label_row("l1", "a1", "a1", "标签", Some("2026-10-22T11:00:00.000Z")),
            label_row("l2", "l1", "a1", "", None),
        ]);
        assert_eq!(
            build_tree_from_entries(&entries, None)[1].label.as_deref(),
            Some("标签")
        );
        let cleared = rows(&[
            user_row("u1", None, "问"),
            reply_row("a1", "u1", "ok"),
            label_row("l1", "a1", "a1", "标签", Some("2026-10-22T11:00:00.000Z")),
            label_row("l2", "l1", "a1", "", None),
            label_row("l3", "l2", "a1", "", Some("2026-10-22T12:00:00.000Z")),
        ]);
        assert!(build_tree_from_entries(&cleared, None)[1].label.is_none());
    }

    #[test]
    fn label_order_follows_timestamps_not_tree_traversal() {
        let entries = rows(&[
            user_row("u1", None, "问"),
            label_row("late", "u1", "u1", "晚", Some("2026-10-22T11:00:00.000Z")),
            label_row("early", "u1", "u1", "早", Some("2026-10-22T10:00:00.000Z")),
        ]);
        let nodes = build_session_tree(&entries, Some("early"));
        assert_eq!(nodes.len(), 1);
        assert_eq!(nodes[0].label.as_deref(), Some("晚"));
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

/// 任意可回溯 / 分叉节点的落点：停在 entryId 本身（include）或它之前。
pub struct EntryTargetInfo {
    pub entry_id: String,
    /// 落点已经是文件最后一个条目：`--fork` 起的新进程不用再移叶子。
    pub at_file_leaf: bool,
    pub last_entry_id: Option<String>,
}

/// AI Output 的“之前”要跳过整轮工具调用，停在对应的用户消息上；
/// 用户消息只有“之前”一种落点，由调用方单独处理。
pub fn entry_target_info(
    entries: &[SessionEntry],
    entry_id: &str,
    include: bool,
) -> Result<EntryTargetInfo, String> {
    let entry = entries
        .iter()
        .find(|entry| entry.id == entry_id)
        .ok_or_else(|| "that entry is not in this session".to_string())?;
    let leaf_id = if include {
        entry.id.clone()
    } else {
        before_turn_entry_id(entries, entry_id)
            .ok_or_else(|| "that point is before the first session entry".to_string())?
    };
    let last_entry_id = entries.last().map(|entry| entry.id.clone());
    Ok(EntryTargetInfo {
        at_file_leaf: last_entry_id.as_deref() == Some(leaf_id.as_str()),
        entry_id: leaf_id,
        last_entry_id,
    })
}

/// 回答的分叉点（`after-answer`）：这一轮到下一条用户消息之前最后一条助手消息。
pub struct AnswerTarget {
    pub entry_id: String,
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
    Some(AnswerTarget { entry_id: answer? })
}

pub fn find_answer_target(
    entries: &[SessionEntry],
    user_id: &str,
    override_value: Option<&LeafOverride>,
) -> Option<AnswerTarget> {
    let leaf = file_leaf_id(entries, override_value)?;
    find_answer_target_from_leaf(entries, user_id, &leaf)
}

/// 分叉点：新会话文件保留到哪一条。
#[derive(Debug)]
pub struct ForkPoint {
    /// 新会话文件的最后一个条目；None = 分叉点在第一条消息之前（只有标题槽和会话头）。
    pub leaf_id: Option<String>,
    /// `before-user`：回填到新任务输入框的用户消息原文；其它模式为空串。
    pub text: String,
}

/// 一轮回答之前的落点：从 `entry_id` 的父条目往上，跳过整轮的工具调用 / 工具结果 / 助手消息，
/// 停在用户消息或非消息条目上。直接取助手消息的 parentId 会在
/// `User → Assistant(toolCall) → toolResult → Assistant(text)` 这种轮次里停在 toolResult，
/// 新会话（或回溯后的历史）末尾留下悬空的工具结果。
pub fn before_turn_entry_id(entries: &[SessionEntry], entry_id: &str) -> Option<String> {
    let by_id: HashMap<&str, &SessionEntry> = entries
        .iter()
        .map(|entry| (entry.id.as_str(), entry))
        .collect();
    let mut current = by_id
        .get(entry_id)
        .and_then(|entry| entry.parent_id.clone());
    while let Some(id) = current {
        let Some(entry) = by_id.get(id.as_str()) else {
            return Some(id);
        };
        if entry.raw.get("type").and_then(Value::as_str) != Some("message") {
            return Some(id);
        }
        if user_entry_text(&entry.raw).is_some() {
            return Some(id);
        }
        current = entry.parent_id.clone();
    }
    None
}

/// 校验分叉点：`entry_id` 为 None 时取当前分支最后一条用户消息。
/// `before-user` = 那条消息之前（原文回输入框）；`after-answer` = 停在这条回答上；
/// `at-entry` / `before-entry` = 停在条目本身 / 它之前。
pub fn prepare_fork(
    entries: &[SessionEntry],
    entry_id: Option<&str>,
    mode: &str,
    leaf_override: Option<&LeafOverride>,
) -> Result<ForkPoint, String> {
    let mut tree: Option<Vec<SessionTreeNode>> = None;
    let id = match entry_id {
        Some(id) => id.to_string(),
        None => {
            let nodes = build_tree_from_entries(entries, leaf_override);
            let id = nodes
                .iter()
                .rev()
                .find(|node| node.kind == "user" && node.on_current_branch)
                .map(|node| node.entry_id.clone())
                .ok_or_else(|| "the session has no user message to fork from".to_string())?;
            tree = Some(nodes);
            id
        }
    };
    let user = entries
        .iter()
        .find(|entry| entry.id == id)
        .filter(|entry| is_user_entry(entry));
    if mode == "before-user" {
        let user = user.ok_or_else(|| "that is not a user message of this session".to_string())?;
        return Ok(ForkPoint {
            leaf_id: user.parent_id.clone(),
            text: entry_text(user),
        });
    }
    if mode == "after-answer" {
        user.ok_or_else(|| "that is not a user message of this session".to_string())?;
        let answer = find_answer_target(entries, &id, leaf_override)
            .ok_or_else(|| "that message has no answer on the current branch".to_string())?;
        return Ok(ForkPoint {
            leaf_id: Some(answer.entry_id),
            text: String::new(),
        });
    }
    // User 消息没有原生 leaf=user 入口，"停在它本身"只能落到下一条助手消息上，把 AI 回答带进新会话。
    if user.is_some() {
        return Err(
            "use before-user to fork a user message, or fork from the assistant reply to include the answer"
                .into(),
        );
    }
    if !entries.iter().any(|entry| entry.id == id) {
        return Err("that entry is not in this session".into());
    }
    if mode == "at-entry" {
        return Ok(ForkPoint {
            leaf_id: Some(id),
            text: String::new(),
        });
    }
    // 不含这轮回答：AI Output 是合并节点，`firstEntryId` 才是这轮第一条助手消息；
    // 从它沿 parentId 往上跳过工具结果 / 助手消息，停在用户消息或用户消息之后的非消息条目上。
    if mode == "before-entry" {
        let nodes = tree.unwrap_or_else(|| build_tree_from_entries(entries, leaf_override));
        let first_id = match nodes.iter().find(|node| node.entry_id == id) {
            Some(node) if node.kind == "assistant" => {
                node.first_entry_id.clone().unwrap_or_else(|| id.clone())
            }
            _ => id.clone(),
        };
        return Ok(ForkPoint {
            leaf_id: before_turn_entry_id(entries, &first_id),
            text: String::new(),
        });
    }
    Err(format!("unknown fork mode {mode}"))
}

// ───── 分叉：新会话文件（docs/architecture/session-tree.md）─────
// omp 的 `--fork` 整份复制父会话文件（含被放弃的分支），起出来的新会话在会话树 / 会话图里都带着那些废弃分支。
// 这里在起进程之前先按 `root → 分叉点` 的单链写一份新文件，再用 `--resume` 启动：新进程内存里没有任何旁支，
// 原父会话文件一个字节不碰。omp 的分叉头字段（parentSession / forkTrigger / forkedAt / branchOf /
// providerPromptCacheKey）照它自己的消息级分叉实测格式写（omp 19.4.8）。

/// 新会话文件的完整文本。
#[derive(Debug)]
pub struct PrunedSession {
    /// 每行一个 JSON，末尾带换行。
    pub text: String,
}

struct ForkLine {
    id: String,
    parent_id: Option<String>,
    line: String,
    value: Map<String, Value>,
}

struct FinalLabel {
    entry_index: usize,
    target: String,
    label: Option<String>,
    at: i64,
}

fn serialize_json(value: &Value) -> Result<String, String> {
    serde_json::to_string(value)
        .map_err(|error| format!("serializing session json failed: {error}"))
}

/// 会话文件文本 → 线性裁剪后的新会话文件文本：只留 `root → leaf_id` 这一条父链（模型切换、自定义条目这些
/// 挂在链上的非消息条目也要留，实测 omp 会把消息挂在 `model_usage` 下面），丢掉所有旁支。
/// 链上每一条都按原样输出，只把断链时第一条的 parentId 置空。
pub fn prune_session_for_fork(
    source_text: &str,
    new_id: &str,
    source_file: &str,
    leaf_id: Option<&str>,
    now_iso: &str,
) -> Result<PrunedSession, String> {
    let raw_lines: Vec<&str> = source_text.split('\n').collect();
    let last_content_index = raw_lines.iter().rposition(|line| !line.trim().is_empty());
    let mut slot: Option<(Map<String, Value>, usize)> = None;
    let mut header: Option<Map<String, Value>> = None;
    let mut entries: Vec<ForkLine> = Vec::new();
    for (index, raw_line) in raw_lines.iter().enumerate() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let value = match serde_json::from_str::<Value>(trimmed) {
            Ok(value) => value,
            Err(_) => {
                // 和 parse_session_entries 同一容错：只跳过写到一半的最后一行，中间的坏行说明文件坏了。
                if Some(index) == last_content_index {
                    break;
                }
                return Err("session file has a line that is not valid JSON".into());
            }
        };
        let Some(value) = value.as_object().cloned() else {
            return Err("session file has a line that is not a JSON object".into());
        };
        let is_title =
            header.is_none() && value.get("type").and_then(Value::as_str) == Some("title");
        if is_title {
            // 旧版文件没有标题槽；有就只认第一条（omp 也是只读第一行）。
            if slot.is_none() {
                slot = Some((value, trimmed.len()));
            }
            continue;
        }
        if header.is_none() {
            if value.get("type").and_then(Value::as_str) != Some("session") {
                return Err("session file does not start with a session header".into());
            }
            header = Some(value);
            continue;
        }
        let Some(id) = value.get("id").and_then(Value::as_str) else {
            continue;
        };
        let id = id.to_string();
        let parent_id = value
            .get("parentId")
            .and_then(Value::as_str)
            .map(str::to_owned);
        entries.push(ForkLine {
            id,
            parent_id,
            line: trimmed.to_string(),
            value,
        });
    }
    let header =
        header.ok_or_else(|| "session file does not start with a session header".to_string())?;
    let source_id = header
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| "session header has no id".to_string())?
        .to_string();

    let by_id: HashMap<&str, usize> = entries
        .iter()
        .enumerate()
        .map(|(index, entry)| (entry.id.as_str(), index))
        .collect();
    if let Some(leaf_id) = leaf_id {
        if !by_id.contains_key(leaf_id) {
            return Err("the fork point is not in this session".into());
        }
    }
    // 从分叉点沿 parentId 走到根：这条链就是新会话的全部历史。
    let mut keep: HashSet<String> = HashSet::new();
    let mut current = leaf_id.map(str::to_owned);
    while let Some(id) = current {
        if keep.contains(&id) {
            break;
        }
        let Some(&entry_index) = by_id.get(id.as_str()) else {
            break;
        };
        keep.insert(id);
        current = entries[entry_index].parent_id.clone();
    }
    let kept: Vec<&ForkLine> = entries
        .iter()
        .filter(|entry| keep.contains(&entry.id))
        .collect();
    let mut body: Vec<String> = Vec::with_capacity(kept.len());
    for (index, entry) in kept.iter().enumerate() {
        let broken_head = index == 0
            && entry
                .parent_id
                .as_deref()
                .is_some_and(|parent_id| !keep.contains(parent_id));
        if broken_head {
            // 断链（父条目不在文件里）：把链头接到 null，别让新文件一开头就指向不存在的条目。
            let mut value = entry.value.clone();
            value.insert("parentId".into(), Value::Null);
            body.push(serialize_json(&Value::Object(value))?);
            continue;
        }
        body.push(entry.line.clone());
    }

    // label 条目挂在打标当时的文件叶子上，不一定是 `root → leaf_id` 这条链上的条目：直接按 keep 过滤会丢掉
    // 分叉点之前给早期节点打的标签。按 buildSessionTree 的口径（时间戳晚者胜、同时间文件靠后者胜）算出每个
    // 目标的最终状态，把不在链上的最终 label 重接到链尾：新文件仍是一条闭合的单链，omp 和会话树都能恢复标签。
    let mut final_labels: HashMap<String, FinalLabel> = HashMap::new();
    for (index, entry) in entries.iter().enumerate() {
        if entry.value.get("type").and_then(Value::as_str) != Some("label") {
            continue;
        }
        let Some(target) = entry.value.get("targetId").and_then(Value::as_str) else {
            continue;
        };
        if !keep.contains(target) {
            continue;
        }
        let at = entry
            .value
            .get("timestamp")
            .and_then(Value::as_str)
            .and_then(timestamp_millis)
            .unwrap_or(0);
        let label = entry
            .value
            .get("label")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|label| !label.is_empty())
            .map(str::to_owned);
        let replace = final_labels
            .get(target)
            .map(|previous| at >= previous.at)
            .unwrap_or(true);
        if replace {
            final_labels.insert(
                target.to_string(),
                FinalLabel {
                    entry_index: index,
                    target: target.to_string(),
                    label,
                    at,
                },
            );
        }
    }
    let mut records: Vec<FinalLabel> = final_labels.into_values().collect();
    records.sort_by_key(|record| record.entry_index);
    let mut tail_id = kept.last().map(|entry| entry.id.clone());
    for record in records {
        let entry = &entries[record.entry_index];
        if keep.contains(&entry.id) {
            continue;
        }
        // 空标签只在链上还留着更早的非空标签时需要：它负责把那个标签清掉。否则追加一个清除条目没有意义。
        let clears_kept_label = record.label.is_none()
            && kept.iter().any(|kept_entry| {
                kept_entry.value.get("type").and_then(Value::as_str) == Some("label")
                    && kept_entry.value.get("targetId").and_then(Value::as_str)
                        == Some(record.target.as_str())
                    && kept_entry
                        .value
                        .get("label")
                        .and_then(Value::as_str)
                        .is_some_and(|label| !label.trim().is_empty())
            });
        if record.label.is_none() && !clears_kept_label {
            continue;
        }
        let mut value = entry.value.clone();
        value.insert(
            "parentId".into(),
            tail_id.clone().map(Value::String).unwrap_or(Value::Null),
        );
        body.push(serialize_json(&Value::Object(value))?);
        tail_id = Some(entry.id.clone());
    }

    let provider_prompt_cache_key =
        match header.get("providerPromptCacheKey").and_then(Value::as_str) {
            Some(value) => value.to_string(),
            None => source_id.clone(),
        };
    let mut header_value = header;
    header_value.insert("id".into(), Value::String(new_id.to_string()));
    header_value.insert("timestamp".into(), Value::String(now_iso.to_string()));
    header_value.insert(
        "parentSession".into(),
        Value::String(source_file.to_string()),
    );
    header_value.insert("forkTrigger".into(), Value::String("edit".into()));
    header_value.insert("branchOf".into(), Value::String(source_id));
    header_value.insert(
        "providerPromptCacheKey".into(),
        Value::String(provider_prompt_cache_key),
    );
    if let Some(leaf_id) = leaf_id {
        header_value.insert("forkedAt".into(), Value::String(leaf_id.to_string()));
    }

    let mut lines: Vec<String> = Vec::with_capacity(body.len() + 2);
    if let Some((value, bytes)) = slot {
        lines.push(rebuild_title_slot(&value, bytes, now_iso)?);
    }
    lines.push(serialize_json(&Value::Object(header_value))?);
    lines.extend(body);
    Ok(PrunedSession {
        text: format!("{}\n", lines.join("\n")),
    })
}

/// 重建标题槽：保留标题与来源，更新时间换成 now；只有原本就有 pad 或确实需要补齐宽度时才写 pad。
fn rebuild_title_slot(
    value: &Map<String, Value>,
    bytes: usize,
    now_iso: &str,
) -> Result<String, String> {
    let has_pad = value.contains_key("pad");
    let mut base = value.clone();
    base.insert("updatedAt".into(), Value::String(now_iso.to_string()));
    if has_pad {
        base.insert("pad".into(), Value::String(String::new()));
    }
    let base_text = serialize_json(&Value::Object(base.clone()))?;
    let pad = bytes.saturating_sub(base_text.len());
    if !has_pad && pad == 0 {
        return Ok(base_text);
    }
    base.insert("pad".into(), Value::String(" ".repeat(pad)));
    serialize_json(&Value::Object(base))
}

/// 新会话文件路径：和原父文件同目录、同 omp 命名（`<YYYY-MM-DDTHH-MM-SS-SSSZ>_<id>.jsonl`）。
pub fn fork_session_file_path(
    source_file: &str,
    id: &str,
    now_iso: &str,
) -> Result<String, String> {
    let stamp = now_iso.replace(':', "-").replace('.', "-");
    let name = format!("{stamp}_{id}.jsonl");
    let dir = Path::new(source_file)
        .parent()
        .unwrap_or_else(|| Path::new(""));
    Ok(dir.join(name).to_string_lossy().into_owned())
}

#[cfg(test)]
mod fork_tests {
    use super::*;

    fn entry(id: &str, parent: Option<&str>, role: &str, text: &str) -> SessionEntry {
        let mut raw = Map::new();
        raw.insert("type".into(), Value::String("message".into()));
        raw.insert("id".into(), Value::String(id.into()));
        raw.insert(
            "parentId".into(),
            parent
                .map(|parent| Value::String(parent.into()))
                .unwrap_or(Value::Null),
        );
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
    fn finds_answers_on_the_current_branch() {
        let entries = tree();
        assert_eq!(
            find_answer_target(&entries, "a", None).unwrap().entry_id,
            "a1"
        );
        assert_eq!(
            find_answer_target(&entries, "b", None).unwrap().entry_id,
            "b1"
        );
        assert!(find_answer_target(&entries, "a1", None).is_none());
    }

    #[test]
    fn after_answer_requires_an_answer_on_the_current_branch() {
        let entries = vec![
            entry("u1", None, "user", "ALPHA"),
            entry("u2", Some("u1"), "user", "BETA"),
        ];
        assert!(prepare_fork(&entries, Some("u1"), "after-answer", None)
            .unwrap_err()
            .contains("no answer on the current branch"));
    }

    #[test]
    fn prepares_fork_points() {
        let entries = tree();
        let root = prepare_fork(&entries, Some("a"), "before-user", None).unwrap();
        assert_eq!(root.leaf_id, None);
        assert_eq!(root.text, "ALPHA");

        let before = prepare_fork(&entries, Some("b"), "before-user", None).unwrap();
        assert_eq!(before.leaf_id.as_deref(), Some("a1"));
        assert_eq!(before.text, "BETA");

        let after = prepare_fork(&entries, Some("a"), "after-answer", None).unwrap();
        assert_eq!(after.leaf_id.as_deref(), Some("a1"));
        assert_eq!(after.text, "");

        let at = prepare_fork(&entries, Some("a1"), "at-entry", None).unwrap();
        assert_eq!(at.leaf_id.as_deref(), Some("a1"));
        assert_eq!(at.text, "");

        let before_entry = prepare_fork(&entries, Some("a1"), "before-entry", None).unwrap();
        assert_eq!(before_entry.leaf_id.as_deref(), Some("a"));
        assert_eq!(before_entry.text, "");

        let last = prepare_fork(&entries, None, "before-user", None).unwrap();
        assert_eq!(last.leaf_id.as_deref(), Some("a1"));
        assert_eq!(last.text, "BETA");

        assert!(prepare_fork(&entries, Some("a"), "at-entry", None)
            .unwrap_err()
            .contains("before-user"));
        assert!(prepare_fork(&entries, Some("a1"), "before-user", None)
            .unwrap_err()
            .contains("not a user message"));
        assert!(prepare_fork(&entries, Some("a1"), "after-answer", None)
            .unwrap_err()
            .contains("not a user message"));
        assert!(prepare_fork(&entries, Some("nope"), "at-entry", None)
            .unwrap_err()
            .contains("not in this session"));
        assert!(prepare_fork(&entries, None, "at-entry", None)
            .unwrap_err()
            .contains("before-user"));
    }

    #[test]
    fn before_entry_skips_the_tool_turn_to_the_user_message() {
        let entries = vec![
            entry("u1", None, "user", "hi"),
            entry("c", Some("u1"), "assistant", ""),
            entry("r", Some("c"), "toolResult", ""),
            entry("a1", Some("r"), "assistant", "done"),
        ];
        assert_eq!(before_turn_entry_id(&entries, "a1").as_deref(), Some("u1"));
        let at = prepare_fork(&entries, Some("a1"), "at-entry", None).unwrap();
        assert_eq!(at.leaf_id.as_deref(), Some("a1"));
        let before = prepare_fork(&entries, Some("a1"), "before-entry", None).unwrap();
        assert_eq!(before.leaf_id.as_deref(), Some("u1"));
        let target = entry_target_info(&entries, "a1", false).unwrap();
        assert_eq!(target.entry_id, "u1");
        assert!(!target.at_file_leaf);
        let included = entry_target_info(&entries, "a1", true).unwrap();
        assert_eq!(included.entry_id, "a1");
        assert!(included.at_file_leaf);
    }

    #[test]
    fn leaf_override_moves_the_default_user_and_answer() {
        let entries = vec![
            entry("u1", None, "user", "ALPHA"),
            entry("a1a", Some("u1"), "assistant", "A"),
            entry("a1b", Some("u1"), "assistant", "B"),
        ];
        let override_value = LeafOverride {
            after_entry_id: "a1b".into(),
            leaf_id: Some("a1a".into()),
        };
        let default_user =
            prepare_fork(&entries, None, "before-user", Some(&override_value)).unwrap();
        assert_eq!(default_user.leaf_id, None);
        assert_eq!(default_user.text, "ALPHA");
        let default_answer = prepare_fork(&entries, Some("u1"), "after-answer", None).unwrap();
        assert_eq!(default_answer.leaf_id.as_deref(), Some("a1b"));
        let override_answer =
            prepare_fork(&entries, Some("u1"), "after-answer", Some(&override_value)).unwrap();
        assert_eq!(override_answer.leaf_id.as_deref(), Some("a1a"));
    }
}

#[cfg(test)]
mod prune_tests {
    use super::*;
    use std::path::Path;

    const BRANCHED: &str = include_str!("../../../../fixtures/omp-session/branched.jsonl");
    const LABELED: &str = include_str!("../../../../fixtures/omp-session/labeled.jsonl");
    const SOURCE_FILE: &str = "C:/agent/sessions/--e2e--/2026-10-21T18-14-31-448Z_branched.jsonl";
    const SOURCE_ID: &str = "01a15fac-0518-70e8-83a4-c77fcf32657b";
    const NOW: &str = "2026-12-11T00:00:00.000Z";
    const NEW_ID: &str = "01a26aaa-1111-7000-8000-000000000000";

    fn prune(source_text: &str, leaf_id: Option<&str>) -> PrunedSession {
        prune_session_for_fork(source_text, NEW_ID, SOURCE_FILE, leaf_id, NOW).unwrap()
    }

    fn entry_ids(text: &str) -> Vec<String> {
        parse_session_entries(text)
            .unwrap()
            .into_iter()
            .map(|entry| entry.id)
            .collect()
    }

    fn entry_pairs(text: &str) -> Vec<(String, Option<String>)> {
        parse_session_entries(text)
            .unwrap()
            .into_iter()
            .map(|entry| (entry.id, entry.parent_id))
            .collect()
    }

    fn pair(id: &str, parent: Option<&str>) -> (String, Option<String>) {
        (id.to_string(), parent.map(str::to_owned))
    }

    #[test]
    fn keeps_only_the_root_to_leaf_chain() {
        let pruned = prune(BRANCHED, Some("a6b4e493"));
        assert_eq!(entry_ids(&pruned.text).len(), 6);
        assert_eq!(
            entry_ids(&pruned.text),
            vec!["c98d384e", "7013a55d", "beac8e08", "0ac1f5b8", "42095935", "a6b4e493"]
        );
        assert!(!pruned.text.contains("b772c2f5"));
        assert!(!pruned.text.contains("b05cb500"));
        assert!(!pruned.text.contains("47b8e31d"));
        assert!(pruned.text.ends_with('\n'));
    }

    #[test]
    fn preserves_the_title_slot_width_and_writes_the_fork_header() {
        let pruned = prune(BRANCHED, Some("a6b4e493"));
        let lines: Vec<&str> = pruned.text.trim_end().split('\n').collect();
        // omp 的"256 字节标题槽"含行尾换行：行本身 255 字节，裁剪后保持同一宽度。
        assert_eq!(lines[0].len(), 255);
        let slot: Value = serde_json::from_str(lines[0]).unwrap();
        assert_eq!(slot["type"].as_str(), Some("title"));
        assert_eq!(slot["v"].as_i64(), Some(1));
        assert_eq!(slot["title"].as_str(), Some(""));
        assert_eq!(slot["updatedAt"].as_str(), Some(NOW));
        let header: Value = serde_json::from_str(lines[1]).unwrap();
        assert_eq!(header["type"].as_str(), Some("session"));
        assert_eq!(header["version"].as_i64(), Some(3));
        assert_eq!(header["id"].as_str(), Some(NEW_ID));
        assert_eq!(header["timestamp"].as_str(), Some(NOW));
        assert_eq!(header["parentSession"].as_str(), Some(SOURCE_FILE));
        assert_eq!(header["forkTrigger"].as_str(), Some("edit"));
        assert_eq!(header["branchOf"].as_str(), Some(SOURCE_ID));
        assert_eq!(header["providerPromptCacheKey"].as_str(), Some(SOURCE_ID));
        assert_eq!(header["forkedAt"].as_str(), Some("a6b4e493"));
        assert_eq!(header["cwd"].as_str(), Some("C:/work/project"));
    }

    #[test]
    fn pruned_session_builds_a_single_line_tree() {
        let pruned = prune(BRANCHED, Some("b05cb500"));
        assert_eq!(entry_ids(&pruned.text).len(), 8);
        let entries = parse_session_entries(&pruned.text).unwrap();
        assert_eq!(entries.len(), 8);
        let tree = build_tree_from_entries(&entries, None);
        assert_eq!(
            tree.iter()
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
                ("b772c2f5", 0, true, false),
                ("b05cb500", 0, true, true),
            ]
        );
        assert!(!pruned.text.contains("d28e91a6"));
        assert!(!pruned.text.contains("47b8e31d"));
    }

    #[test]
    fn can_fork_before_the_first_message_or_at_the_root() {
        let pruned = prune(BRANCHED, Some("7013a55d"));
        assert_eq!(entry_ids(&pruned.text).len(), 2);
        assert_eq!(entry_ids(&pruned.text), vec!["c98d384e", "7013a55d"]);

        let bare = prune(BRANCHED, None);
        assert!(entry_ids(&bare.text).is_empty());
        assert_eq!(bare.text.trim_end().split('\n').count(), 2);
        assert!(parse_session_entries(&bare.text).unwrap().is_empty());
        let header: Value = serde_json::from_str(bare.text.lines().nth(1).unwrap()).unwrap();
        assert!(header.get("forkedAt").is_none());
    }

    #[test]
    fn breaks_a_dangling_chain_head_and_rejects_bad_leaf_ids() {
        let header = serde_json::json!({
            "type": "session",
            "version": 3,
            "id": "s",
            "timestamp": NOW,
            "cwd": "C:/p",
        })
        .to_string();
        let message = serde_json::json!({
            "type": "message",
            "id": "u1",
            "parentId": "ghost",
            "message": { "role": "user", "content": "hi" },
        })
        .to_string();
        let pruned = prune(&format!("{header}\n{message}"), Some("u1"));
        assert_eq!(entry_pairs(&pruned.text), vec![pair("u1", None)]);
        assert!(
            prune_session_for_fork(BRANCHED, NEW_ID, SOURCE_FILE, Some("nope"), NOW)
                .unwrap_err()
                .contains("not in this session")
        );
        assert!(
            prune_session_for_fork("not json", NEW_ID, SOURCE_FILE, None, NOW)
                .unwrap_err()
                .contains("session header")
        );
    }

    #[test]
    fn skips_a_torn_last_line_but_rejects_a_broken_middle_line() {
        let header = serde_json::json!({
            "type": "session",
            "version": 3,
            "id": "s",
            "timestamp": NOW,
            "cwd": "C:/p",
        })
        .to_string();
        let message = serde_json::json!({
            "type": "message",
            "id": "u1",
            "parentId": null,
            "message": { "role": "user", "content": "hi" },
        })
        .to_string();
        let torn = prune(
            &format!("{header}\n{message}\n{{\"type\":\"mess"),
            Some("u1"),
        );
        assert_eq!(entry_ids(&torn.text), vec!["u1"]);

        let broken = format!(
            "{header}\n{message}\n{{not json\n{}",
            message.replace("\"u1\"", "\"u2\"")
        );
        assert!(
            prune_session_for_fork(&broken, NEW_ID, SOURCE_FILE, Some("u2"), NOW)
                .unwrap_err()
                .contains("not valid JSON")
        );
    }

    #[test]
    fn leaves_an_old_title_without_pad_narrow() {
        let title = serde_json::json!({ "type": "title", "title": "旧标题" }).to_string();
        let header = serde_json::json!({
            "type": "session",
            "version": 3,
            "id": "s",
            "timestamp": NOW,
            "cwd": "C:/p",
        })
        .to_string();
        let message = serde_json::json!({
            "type": "message",
            "id": "u1",
            "parentId": null,
            "message": { "role": "user", "content": "hi" },
        })
        .to_string();
        let pruned = prune(&format!("{title}\n{header}\n{message}"), Some("u1"));
        let first = pruned.text.lines().next().unwrap();
        let slot: Value = serde_json::from_str(first).unwrap();
        assert!(slot.get("pad").is_none());
        assert_eq!(slot["title"].as_str(), Some("旧标题"));
        assert_eq!(slot["updatedAt"].as_str(), Some(NOW));
    }

    #[test]
    fn reattaches_labels_that_are_not_on_the_chain() {
        let pruned = prune(LABELED, Some("75661b9c"));
        assert_eq!(
            entry_pairs(&pruned.text),
            vec![
                pair("a3840a79", None),
                pair("3044fbb4", Some("a3840a79")),
                pair("93021031", Some("3044fbb4")),
                pair("8537bc1c", Some("93021031")),
                pair("75661b9c", Some("8537bc1c")),
                // label 挂在打标当时的叶子 75661b9c 下，不在祖先链上：追加到链尾，父链不断。
                pair("78e6f270", Some("75661b9c")),
            ]
        );
        let tree = build_tree_from_entries(&parse_session_entries(&pruned.text).unwrap(), None);
        assert_eq!(
            tree.iter()
                .find(|node| node.entry_id == "93021031")
                .unwrap()
                .label
                .as_deref(),
            Some("my label")
        );

        // 分叉点比标签还早：标签照样追加在裁剪后的链尾。
        let early = prune(LABELED, Some("93021031"));
        assert_eq!(
            entry_pairs(&early.text),
            vec![
                pair("a3840a79", None),
                pair("3044fbb4", Some("a3840a79")),
                pair("93021031", Some("3044fbb4")),
                pair("78e6f270", Some("93021031")),
            ]
        );
        let tree = build_tree_from_entries(&parse_session_entries(&early.text).unwrap(), None);
        assert_eq!(
            tree.iter()
                .find(|node| node.entry_id == "93021031")
                .unwrap()
                .label
                .as_deref(),
            Some("my label")
        );
    }

    #[test]
    fn carries_clearing_labels_only_when_a_kept_label_needs_clearing() {
        let clear = serde_json::json!({
            "type": "label",
            "id": "label-clear",
            "parentId": "78e6f270",
            "targetId": "93021031",
            "label": "",
            "timestamp": "2026-10-23T15:41:00.000Z",
        })
        .to_string();
        let source = format!("{}\n{clear}\n", LABELED.trim_end());

        // 空标签和旧标签都不在链上：两个都不追加，新文件里没有这个目标的标签。
        let dropped = prune(&source, Some("75661b9c"));
        assert!(!dropped.text.contains("78e6f270"));
        assert!(!dropped.text.contains("label-clear"));
        let tree = build_tree_from_entries(&parse_session_entries(&dropped.text).unwrap(), None);
        assert!(tree
            .iter()
            .find(|node| node.entry_id == "93021031")
            .unwrap()
            .label
            .is_none());

        // 旧标签本身在链上（分叉点就是它）：追加清除条目，树里不再带标签。
        let cleared = prune(&source, Some("78e6f270"));
        assert!(cleared.text.contains("label-clear"));
        let tree = build_tree_from_entries(&parse_session_entries(&cleared.text).unwrap(), None);
        assert!(tree
            .iter()
            .find(|node| node.entry_id == "93021031")
            .unwrap()
            .label
            .is_none());
    }

    #[test]
    fn derives_the_new_file_name_from_the_timestamp() {
        let path = fork_session_file_path(SOURCE_FILE, NEW_ID, NOW).unwrap();
        assert_eq!(Path::new(&path).parent(), Path::new(SOURCE_FILE).parent());
        let name = Path::new(&path)
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        assert_eq!(name, format!("2026-12-11T00-00-00-000Z_{}.jsonl", NEW_ID));
    }
}
