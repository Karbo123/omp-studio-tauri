// 会话文件的共用增量读取：一个文件一个读取器，读一遍、每行 JSON.parse 一次，同时喂给几个累加器：
// token 合计和按模型用量（features/history/usage.rs）、每轮脚注（session-extras）、会话标题、备用模型、订阅账号、SVG 图源码。
// 任务 runner 和会话信息的 IPC 查的是同一个文件时共用它，不各读各的。
// 只读 omp 的会话文件（JSONL），只读上次读到的位置之后追加的字节；omp 会重写文件（如第一行的标题头）：
// 文件变短、或上次读到的位置之前的最后几十字节变了，就清空累加器从头读。写到一半的最后一行留到下次读。
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

use serde::Serialize;
use serde_json::{Map, Value};

use crate::features::history::usage::{SessionModelUsage, SessionUsageAccumulator};
use crate::tsp::figures::{figure_signature, split_svg_fences};

const CHUNK_BYTES: usize = 1024 * 1024;
/// 判断文件是否被重写时比对的字节数（上次读到的位置之前）。
const ANCHOR_BYTES: usize = 64;
/// ReaderCache 默认最多留几个文件的读取器。
const CACHED_READERS: usize = 4;

/// 按文件顺序接收会话文件的每条记录；文件被重写时 reset 后从第一条重新接收。
pub trait SessionEntryConsumer {
    fn entry(&mut self, entry: &Map<String, Value>);
    fn reset(&mut self);
    /// 一行不是合法 JSON（写到一半的最后一行，或文件坏了）；不关心的累加器不用实现。
    fn invalid(&mut self) {}
}

fn text_of(entry: &Map<String, Value>, key: &str) -> Option<String> {
    entry.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn number(value: Option<&Value>) -> f64 {
    value
        .and_then(Value::as_f64)
        .filter(|value| value.is_finite())
        .unwrap_or(0.0)
}

// ───── 标题 / 备用模型 / 订阅账号 ─────

/// omp 记下的会话标题：每次定标题都在文件末尾追加一条 `title_change`，同时重写文件开头的标题槽；
/// 增量读只看追加的部分，所以以最后一条 `title_change` 为准，没有时用标题槽、再用会话头。
#[derive(Default)]
pub struct SessionTitleTracker {
    changed: Option<String>,
    slot: Option<String>,
    header: Option<String>,
}

impl SessionTitleTracker {
    /// 原文（可能带图标字形）；还没有标题为 None。
    pub fn current(&self) -> Option<String> {
        self.changed
            .clone()
            .or_else(|| self.slot.clone())
            .or_else(|| self.header.clone())
    }
}

impl SessionEntryConsumer for SessionTitleTracker {
    fn entry(&mut self, entry: &Map<String, Value>) {
        let Some(title) = text_of(entry, "title") else {
            return;
        };
        match entry.get("type").and_then(Value::as_str) {
            Some("title_change") => self.changed = Some(title),
            Some("title") => self.slot = Some(title),
            Some("session") => self.header = Some(title),
            _ => {}
        }
    }

    fn reset(&mut self) {
        self.changed = None;
        self.slot = None;
        self.header = None;
    }
}

/// omp 的 retry fallback（`retry.fallbackChains`）：出错换模型时追加
/// `{"type":"model_change","model":"<provider/id>","role":"fallback","resolvedModelIsFallback":true}`。
/// 冷却过后换回原模型时不追加 `model_change`，只是之后的回复换成了原模型：fallback 那条之后，有一条不是错误的助手回复
/// 来自别的模型就算换回去了；用户自己换模型（普通 model_change）也清掉。
#[derive(Default)]
pub struct ModelFallbackTracker {
    model: Option<String>,
}

impl ModelFallbackTracker {
    /// 在用的备用模型 `provider/id`；没在用为 None。
    pub fn current(&self) -> Option<String> {
        self.model.clone()
    }
}

impl SessionEntryConsumer for ModelFallbackTracker {
    fn entry(&mut self, entry: &Map<String, Value>) {
        if entry.get("type").and_then(Value::as_str) == Some("model_change") {
            let model = entry.get("model").and_then(Value::as_str);
            let fallback = entry.get("role").and_then(Value::as_str) == Some("fallback")
                || entry
                    .get("resolvedModelIsFallback")
                    .and_then(Value::as_bool)
                    == Some(true);
            self.model = if fallback {
                model.map(str::to_owned)
            } else {
                None
            };
            return;
        }
        let Some(current) = &self.model else {
            return;
        };
        if entry.get("type").and_then(Value::as_str) != Some("message") {
            return;
        }
        let Some(message) = entry.get("message").and_then(Value::as_object) else {
            return;
        };
        if message.get("role").and_then(Value::as_str) != Some("assistant")
            || message.get("stopReason").and_then(Value::as_str) == Some("error")
        {
            return;
        }
        let provider = message.get("provider").and_then(Value::as_str);
        let model = message.get("model").and_then(Value::as_str);
        let (Some(provider), Some(model)) = (provider, model) else {
            return;
        };
        if format!("{provider}/{model}") != *current {
            self.model = None;
        }
    }

    fn reset(&mut self) {
        self.model = None;
    }
}

/// omp 这个会话在用哪个订阅账号：换账号时追加 `{"type":"credential_pin","provider","hash"}`，
/// 按文件顺序取每个 provider 最后一条。
#[derive(Default)]
pub struct CredentialPinTracker {
    pins: std::collections::BTreeMap<String, String>,
}

impl CredentialPinTracker {
    /// provider → 在用账号的 hash。
    pub fn current(&self) -> &std::collections::BTreeMap<String, String> {
        &self.pins
    }
}

impl SessionEntryConsumer for CredentialPinTracker {
    fn entry(&mut self, entry: &Map<String, Value>) {
        if entry.get("type").and_then(Value::as_str) != Some("credential_pin") {
            return;
        }
        let provider = entry.get("provider").and_then(Value::as_str);
        let hash = entry.get("hash").and_then(Value::as_str);
        let (Some(provider), Some(hash)) = (provider, hash) else {
            return;
        };
        if self.pins.get(provider).map(String::as_str) != Some(hash) {
            self.pins.insert(provider.to_string(), hash.to_string());
        }
    }

    fn reset(&mut self) {
        self.pins.clear();
    }
}

/// 当前分支上 omp 会选的模型：规则照 omp 恢复会话，每个 role 取分支上最后一条 `model_change`；
/// 最后一条的 role 是 `default` / `fallback` 就用 `default` 的，否则用那个 role 的。
#[derive(Default)]
pub struct SessionCurrentModel {
    by_id: HashMap<String, ModelEntry>,
    leaf_id: Option<String>,
    last_self: Option<ModelEntry>,
}

#[derive(Clone)]
struct ModelEntry {
    id: String,
    parent_id: Option<String>,
    key: Option<(String, String)>,
    role: String,
}

fn model_key_of(value: Option<&Value>) -> Option<(String, String)> {
    let text = value?.as_str()?;
    let slash = text.find('/')?;
    if slash == 0 || slash + 1 >= text.len() {
        return None;
    }
    Some((text[..slash].to_string(), text[slash + 1..].to_string()))
}

impl SessionCurrentModel {
    fn branch(&self) -> Vec<ModelEntry> {
        let mut branch = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut current = match &self.leaf_id {
            None => None,
            Some(id) => self
                .by_id
                .get(id)
                .cloned()
                .or_else(|| self.last_self.clone()),
        };
        while let Some(entry) = current {
            if !seen.insert(entry.id.clone()) {
                break;
            }
            current = entry
                .parent_id
                .as_ref()
                .and_then(|parent| self.by_id.get(parent).cloned());
            branch.push(entry);
        }
        branch.reverse();
        branch
    }

    pub fn current(&self) -> Option<String> {
        let mut by_role: HashMap<String, (String, String)> = HashMap::new();
        let mut last_role: Option<String> = None;
        for entry in self.branch() {
            let Some(key) = entry.key else {
                continue;
            };
            by_role.insert(entry.role.clone(), key);
            last_role = Some(entry.role);
        }
        let role = match last_role.as_deref() {
            None | Some("fallback") => "default",
            Some(role) => role,
        };
        by_role
            .get(role)
            .or_else(|| by_role.get("default"))
            .map(|(provider, model)| format!("{provider}/{model}"))
    }
}

impl SessionEntryConsumer for SessionCurrentModel {
    fn entry(&mut self, entry: &Map<String, Value>) {
        let Some(id) = entry.get("id").and_then(Value::as_str) else {
            return;
        };
        let model = if entry.get("type").and_then(Value::as_str) == Some("model_change") {
            ModelEntry {
                id: id.to_string(),
                parent_id: text_of(entry, "parentId"),
                key: model_key_of(entry.get("model")),
                role: text_of(entry, "role").unwrap_or_else(|| "default".into()),
            }
        } else {
            ModelEntry {
                id: id.to_string(),
                parent_id: text_of(entry, "parentId"),
                key: None,
                role: "default".into(),
            }
        };
        self.by_id.insert(id.to_string(), model.clone());
        match entry.get("activeLeafId") {
            None => {
                self.leaf_id = Some(id.to_string());
                self.last_self = Some(model);
            }
            Some(value) => {
                self.leaf_id = value.as_str().map(str::to_owned);
            }
        }
    }

    fn reset(&mut self) {
        self.by_id.clear();
        self.leaf_id = None;
        self.last_self = None;
    }
}

// ───── 每次助手调用的模型与思考档位 ─────

/// 会话文件里一次助手 API 调用（当前分支，按发生顺序）。TSP 的助手列带 message.timestamp（`at`），
/// 工具卡带 toolCall.id（`p.key`），两边都能对到这里的同一条记录。
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AssistantCall {
    pub provider: String,
    pub model: String,
    /// 这次调用实际用的思考档位（`thinking_level_change.thinkingLevel`；auto 模式下是 omp 解析出的档位）。
    pub thinking_level: Option<String>,
    /// assistant message 的 `timestamp`（ms，和 TSP 助手列的 `at` 一致）。
    pub timestamp: Option<f64>,
    pub tool_call_ids: Vec<String>,
}

#[derive(Clone, Default)]
struct CallEntry {
    id: String,
    parent_id: Option<String>,
    thinking: Option<String>,
    assistant: Option<AssistantCall>,
}

/// 沿当前分支记住每次 `thinking_level_change` 和 assistant 消息；快照时把每个助手消息和它当时的档位配对。
#[derive(Default)]
pub struct SessionCallIndex {
    by_id: HashMap<String, CallEntry>,
    leaf_id: Option<String>,
    last_self: Option<String>,
}

fn assistant_call_of(entry: &Map<String, Value>) -> Option<AssistantCall> {
    if entry.get("type").and_then(Value::as_str) != Some("message") {
        return None;
    }
    let message = entry.get("message")?.as_object()?;
    if message.get("role").and_then(Value::as_str) != Some("assistant") {
        return None;
    }
    let provider = text_of(message, "provider").unwrap_or_default();
    let model = text_of(message, "model").unwrap_or_default();
    let timestamp = message
        .get("timestamp")
        .and_then(Value::as_f64)
        .filter(|value| value.is_finite());
    let mut tool_call_ids = Vec::new();
    if let Some(parts) = message.get("content").and_then(Value::as_array) {
        for block in parts {
            let Some(block) = block.as_object() else {
                continue;
            };
            if block.get("type").and_then(Value::as_str) != Some("toolCall") {
                continue;
            }
            if let Some(id) = block.get("id").and_then(Value::as_str) {
                if !id.is_empty() {
                    tool_call_ids.push(id.to_string());
                }
            }
        }
    }
    if provider.is_empty() && model.is_empty() && tool_call_ids.is_empty() {
        return None;
    }
    Some(AssistantCall {
        provider,
        model,
        thinking_level: None,
        timestamp,
        tool_call_ids,
    })
}

impl SessionCallIndex {
    fn branch(&self) -> Vec<CallEntry> {
        let mut branch = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut current = match &self.leaf_id {
            None => None,
            Some(id) => self.by_id.get(id).cloned().or_else(|| {
                self.last_self
                    .as_ref()
                    .and_then(|last| self.by_id.get(last).cloned())
            }),
        };
        while let Some(entry) = current {
            if !seen.insert(entry.id.clone()) {
                break;
            }
            current = entry
                .parent_id
                .as_ref()
                .and_then(|parent| self.by_id.get(parent).cloned());
            branch.push(entry);
        }
        branch.reverse();
        branch
    }

    pub fn result(&self) -> Vec<AssistantCall> {
        let mut thinking: Option<String> = None;
        let mut calls = Vec::new();
        for entry in self.branch() {
            if entry.thinking.is_some() {
                thinking = entry.thinking;
            }
            if let Some(assistant) = entry.assistant {
                let mut call = assistant;
                call.thinking_level = thinking.clone();
                calls.push(call);
            }
        }
        calls
    }
}

impl SessionEntryConsumer for SessionCallIndex {
    fn entry(&mut self, entry: &Map<String, Value>) {
        let Some(id) = entry.get("id").and_then(Value::as_str) else {
            return;
        };
        let kind = entry.get("type").and_then(Value::as_str);
        let thinking = if kind == Some("thinking_level_change") {
            entry
                .get("thinkingLevel")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .or_else(|| {
                    entry
                        .get("configured")
                        .and_then(Value::as_str)
                        .filter(|configured| *configured != "auto")
                        .map(str::to_owned)
                })
        } else {
            None
        };
        let assistant = assistant_call_of(entry);
        let stored = CallEntry {
            id: id.to_string(),
            parent_id: text_of(entry, "parentId"),
            thinking,
            assistant,
        };
        self.by_id.insert(id.to_string(), stored);
        match entry.get("activeLeafId") {
            None => {
                self.leaf_id = Some(id.to_string());
                self.last_self = Some(id.to_string());
            }
            Some(value) => {
                self.leaf_id = value.as_str().map(str::to_owned);
            }
        }
    }

    fn reset(&mut self) {
        self.by_id.clear();
        self.leaf_id = None;
        self.last_self = None;
    }
}

// ───── 每轮用量脚注 ─────

/// 一轮回答下方用量脚注里的数字（omp 恢复会话时不重发，从会话文件补）。
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnFooter {
    pub elapsed_ms: Option<i64>,
    pub completed_at: Option<i64>,
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
    pub cache_write: f64,
    pub cost: f64,
}

/// 统计口径照抄 omp 的 TurnUsageAggregator：非 agent 的用户消息（和合成的 developer 消息）清零累计，
/// assistant 消息累计 input+cacheWrite（+orchestration.input）、output（+orchestration.output）、cost.total，
/// 遇到 stopReason 不是 toolUse 的消息结算（被打断、出错的消息也结算）；耗时 = completedAt − 开这一轮的用户消息 timestamp。
#[derive(Default)]
pub struct SessionExtrasAccumulator {
    turns: Vec<Option<TurnFooter>>,
    user_at: Option<f64>,
    input: f64,
    output: f64,
    cost: f64,
    cache_read: f64,
    cache_write: f64,
}

impl SessionExtrasAccumulator {
    fn clear_turn(&mut self) {
        self.input = 0.0;
        self.output = 0.0;
        self.cost = 0.0;
        self.cache_read = 0.0;
        self.cache_write = 0.0;
    }

    /// 每个用户消息一项，从旧到新；那一轮没结束或没有用量时为 None。
    pub fn result(&self) -> Vec<Option<TurnFooter>> {
        self.turns.clone()
    }
}

impl SessionEntryConsumer for SessionExtrasAccumulator {
    fn entry(&mut self, entry: &Map<String, Value>) {
        if entry.get("type").and_then(Value::as_str) != Some("message") {
            return;
        }
        let Some(message) = entry.get("message").and_then(Value::as_object) else {
            return;
        };
        let timestamp = number(message.get("timestamp"));
        let role = message
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if role == "user" && message.get("attribution").and_then(Value::as_str) != Some("agent") {
            self.turns.push(None);
            self.user_at = (timestamp > 0.0).then_some(timestamp);
            self.clear_turn();
            return;
        }
        // 合成的 developer 消息（omp 的 chat-transcript-builder 同样清零）：用户发起的从它的时间戳起算，否则没有起点。
        if role == "developer" && message.get("synthetic").and_then(Value::as_bool) == Some(true) {
            self.user_at = (message.get("userInitiated").and_then(Value::as_bool) == Some(true)
                && timestamp > 0.0)
                .then_some(timestamp);
            self.clear_turn();
            return;
        }
        if role != "assistant" {
            return;
        }
        let usage = message.get("usage").and_then(Value::as_object);
        let orchestration = usage
            .and_then(|usage| usage.get("orchestration"))
            .and_then(Value::as_object);
        let usage_cost = usage
            .and_then(|usage| usage.get("cost"))
            .and_then(Value::as_object)
            .map(|cost| number(cost.get("total")))
            .unwrap_or(0.0);
        self.input += number(usage.and_then(|usage| usage.get("input")))
            + number(usage.and_then(|usage| usage.get("cacheWrite")))
            + number(orchestration.and_then(|usage| usage.get("input")));
        self.output += number(usage.and_then(|usage| usage.get("output")))
            + number(orchestration.and_then(|usage| usage.get("output")));
        self.cost += usage_cost;
        self.cache_read += number(usage.and_then(|usage| usage.get("cacheRead")));
        self.cache_write += number(usage.and_then(|usage| usage.get("cacheWrite")));
        if message.get("stopReason").and_then(Value::as_str) == Some("toolUse") {
            return;
        }
        if !self.turns.is_empty() && (self.input + self.output > 0.0 || self.cost > 0.0) {
            let completed_at = number(message.get("completedAt"));
            let elapsed = match (self.user_at, completed_at > 0.0) {
                (Some(user_at), true) => ((completed_at - user_at) as f64).round() as i64,
                _ => 0,
            };
            let footer = TurnFooter {
                elapsed_ms: (elapsed > 0).then_some(elapsed),
                completed_at: (completed_at > 0.0).then_some(completed_at as i64),
                input: self.input,
                output: self.output,
                cache_read: self.cache_read,
                cache_write: self.cache_write,
                cost: self.cost,
            };
            let last = self.turns.len() - 1;
            self.turns[last] = Some(footer);
        }
        self.clear_turn();
    }

    fn reset(&mut self) {
        self.turns.clear();
        self.user_at = None;
        self.clear_turn();
    }
}

// ───── 回复里的 ```svg 源码 ─────

/// 会话文件里助手回复的 ```svg 源码，按签名索引：TSP 里 omp 只发它栅格化好的 PNG，
/// 渲染进程拿签名来要源码，自己按 studio 的主题画。同一个签名对应不同的图时不给。
#[derive(Default)]
pub struct SessionFigureIndex {
    by_signature: HashMap<String, Option<Vec<String>>>,
}

impl SessionFigureIndex {
    /// 这段文字里的 svg 源码（按出现顺序）；会话文件里没有、或对应了不同的图时为 None。
    pub fn find(&self, signature: &str) -> Option<Vec<String>> {
        self.by_signature.get(signature).cloned().flatten()
    }
}

impl SessionEntryConsumer for SessionFigureIndex {
    fn entry(&mut self, entry: &Map<String, Value>) {
        if entry.get("type").and_then(Value::as_str) != Some("message") {
            return;
        }
        let Some(message) = entry.get("message").and_then(Value::as_object) else {
            return;
        };
        if message.get("role").and_then(Value::as_str) != Some("assistant") {
            return;
        }
        let Some(content) = message.get("content").and_then(Value::as_array) else {
            return;
        };
        for block in content {
            let Some(block) = block.as_object() else {
                continue;
            };
            if block.get("type").and_then(Value::as_str) != Some("text") {
                continue;
            }
            let Some(text) = block.get("text").and_then(Value::as_str) else {
                continue;
            };
            if !text.contains("```svg") && !text.contains("~~~svg") {
                continue;
            }
            let split = split_svg_fences(text);
            if split.svgs.is_empty() {
                continue;
            }
            let signature = figure_signature(&split.segments);
            match self.by_signature.get(&signature) {
                None => {
                    self.by_signature.insert(signature, Some(split.svgs));
                }
                Some(previous) => {
                    if let Some(previous) = previous {
                        if previous.join("\u{0}") != split.svgs.join("\u{0}") {
                            self.by_signature.insert(signature, None);
                        }
                    }
                }
            }
        }
    }

    fn reset(&mut self) {
        self.by_signature.clear();
    }
}

// ───── 增量读取 ─────

fn feed_line(line: &[u8], consumer: &mut dyn SessionEntryConsumer) {
    if line.iter().all(|byte| byte.is_ascii_whitespace()) {
        return;
    }
    match serde_json::from_slice::<Value>(line) {
        Ok(value) => {
            if let Some(entry) = value.as_object() {
                consumer.entry(entry);
            }
        }
        Err(_) => consumer.invalid(),
    }
}

/// `prev` 之后接上 `next` 的最后 ANCHOR_BYTES 字节。
fn last_bytes(prev: &[u8], next: &[u8]) -> Vec<u8> {
    if next.len() >= ANCHOR_BYTES {
        return next[next.len() - ANCHOR_BYTES..].to_vec();
    }
    let mut joined = prev.to_vec();
    joined.extend_from_slice(next);
    if joined.len() > ANCHOR_BYTES {
        joined[joined.len() - ANCHOR_BYTES..].to_vec()
    } else {
        joined
    }
}

/// 一个会话文件的增量读取器：update 把上次之后追加的完整行交给累加器。
pub struct SessionFileReader {
    file: PathBuf,
    /// 最后一个已消费的 `\n` 之后的字节位置。
    offset: u64,
    /// offset 之前的最后 ANCHOR_BYTES 字节：变了说明文件被重写。
    anchor: Vec<u8>,
}

impl SessionFileReader {
    fn new(file: PathBuf) -> Self {
        Self {
            file,
            offset: 0,
            anchor: Vec::new(),
        }
    }

    fn update(&mut self, consumer: &mut dyn SessionEntryConsumer) -> Result<(), String> {
        let metadata = match std::fs::metadata(&self.file) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                self.reset(consumer);
                return Ok(());
            }
            Err(error) => return Err(format!("reading {} failed: {error}", self.file.display())),
        };
        let size = metadata.len();
        if size < self.offset || !self.anchor_matches(size)? {
            self.reset(consumer);
        }
        if size == self.offset {
            return Ok(());
        }
        let mut handle = std::fs::File::open(&self.file)
            .map_err(|error| format!("reading {} failed: {error}", self.file.display()))?;
        handle
            .seek(SeekFrom::Start(self.offset))
            .map_err(|error| error.to_string())?;
        let mut position = self.offset;
        let mut before = self.anchor.clone();
        let mut rest: Vec<u8> = Vec::new();
        let mut buffer = vec![0u8; CHUNK_BYTES.min((size - self.offset) as usize)];
        while position < size {
            let want = (size - position).min(buffer.len() as u64) as usize;
            let read = handle
                .read(&mut buffer[..want])
                .map_err(|error| error.to_string())?;
            // 读的过程中文件变短了：下次 update 会发现并从头读。
            if read == 0 {
                break;
            }
            let view = &buffer[..read];
            let mut line_start = 0usize;
            let mut last_newline: Option<usize> = None;
            for (index, byte) in view.iter().enumerate() {
                if *byte != b'\n' {
                    continue;
                }
                if rest.is_empty() {
                    feed_line(&view[line_start..index], consumer);
                } else {
                    rest.extend_from_slice(&view[line_start..index]);
                    feed_line(&rest, consumer);
                    rest.clear();
                }
                last_newline = Some(index);
                line_start = index + 1;
            }
            if let Some(last) = last_newline {
                self.offset = position + last as u64 + 1;
                self.anchor = last_bytes(&before, &view[..=last]);
            }
            before = last_bytes(&before, view);
            if line_start < read {
                rest.extend_from_slice(&view[line_start..]);
            }
            position += read as u64;
        }
        Ok(())
    }

    fn anchor_matches(&self, size: u64) -> Result<bool, String> {
        let length = self.anchor.len() as u64;
        if length == 0 {
            return Ok(true);
        }
        if length > self.offset || self.offset > size {
            return Ok(false);
        }
        let mut handle = std::fs::File::open(&self.file)
            .map_err(|error| format!("reading {} failed: {error}", self.file.display()))?;
        handle
            .seek(SeekFrom::Start(self.offset - length))
            .map_err(|error| error.to_string())?;
        let mut current = vec![0u8; length as usize];
        handle
            .read_exact(&mut current)
            .map_err(|error| error.to_string())?;
        Ok(current == self.anchor)
    }

    fn reset(&mut self, consumer: &mut dyn SessionEntryConsumer) {
        if self.offset == 0 {
            return;
        }
        self.offset = 0;
        self.anchor.clear();
        consumer.reset();
    }
}

/// 一个会话文件到目前为止的全部累加器（同步取结果，不要跨 await 持有）。
pub struct SessionFileState {
    pub usage: SessionUsageAccumulator,
    pub extras: SessionExtrasAccumulator,
    pub title: SessionTitleTracker,
    pub fallback: ModelFallbackTracker,
    pub pins: CredentialPinTracker,
    pub figures: SessionFigureIndex,
    pub model: SessionCurrentModel,
    pub calls: SessionCallIndex,
    reader: SessionFileReader,
}

impl SessionFileState {
    fn new(file: PathBuf) -> Self {
        Self {
            usage: SessionUsageAccumulator::default(),
            extras: SessionExtrasAccumulator::default(),
            title: SessionTitleTracker::default(),
            fallback: ModelFallbackTracker::default(),
            pins: CredentialPinTracker::default(),
            figures: SessionFigureIndex::default(),
            model: SessionCurrentModel::default(),
            calls: SessionCallIndex::default(),
            reader: SessionFileReader::new(file),
        }
    }

    fn update(&mut self) -> Result<(), String> {
        let Self {
            usage,
            extras,
            title,
            fallback,
            pins,
            figures,
            model,
            calls,
            reader,
        } = self;
        reader.update(&mut Consumers {
            usage,
            extras,
            title,
            fallback,
            pins,
            figures,
            model,
            calls,
        })
    }
}

struct Consumers<'a> {
    usage: &'a mut SessionUsageAccumulator,
    extras: &'a mut SessionExtrasAccumulator,
    title: &'a mut SessionTitleTracker,
    fallback: &'a mut ModelFallbackTracker,
    pins: &'a mut CredentialPinTracker,
    figures: &'a mut SessionFigureIndex,
    model: &'a mut SessionCurrentModel,
    calls: &'a mut SessionCallIndex,
}

impl SessionEntryConsumer for Consumers<'_> {
    fn entry(&mut self, entry: &Map<String, Value>) {
        self.usage.entry(entry);
        self.extras.entry(entry);
        self.title.entry(entry);
        self.fallback.entry(entry);
        self.pins.entry(entry);
        self.figures.entry(entry);
        self.model.entry(entry);
        self.calls.entry(entry);
    }

    fn reset(&mut self) {
        *self.usage = SessionUsageAccumulator::default();
        self.extras.reset();
        self.title.reset();
        self.fallback.reset();
        self.pins.reset();
        self.figures.reset();
        self.model.reset();
        self.calls.reset();
    }

    fn invalid(&mut self) {
        self.extras.invalid();
        self.title.invalid();
        self.fallback.invalid();
        self.pins.invalid();
        self.figures.invalid();
        self.model.invalid();
        self.calls.invalid();
    }
}

// ───── 按文件缓存 ─────

struct CachedReader {
    state: Arc<Mutex<SessionFileState>>,
    holders: usize,
    last_used: u64,
}

#[derive(Default)]
struct ReaderCache {
    readers: HashMap<String, CachedReader>,
    tick: u64,
}

static CACHE: LazyLock<Mutex<ReaderCache>> = LazyLock::new(|| Mutex::new(ReaderCache::default()));

fn evict(cache: &mut ReaderCache) {
    while cache
        .readers
        .values()
        .filter(|reader| reader.holders == 0)
        .count()
        > CACHED_READERS
    {
        let oldest = cache
            .readers
            .iter()
            .filter(|(_, reader)| reader.holders == 0)
            .min_by_key(|(_, reader)| reader.last_used)
            .map(|(key, _)| key.clone());
        match oldest {
            Some(oldest) => {
                cache.readers.remove(&oldest);
            }
            None => break,
        }
    }
}

fn cached_state(file: &Path) -> Arc<Mutex<SessionFileState>> {
    let key = file.to_string_lossy().into_owned();
    let mut cache = CACHE.lock().unwrap_or_else(|poison| poison.into_inner());
    cache.tick += 1;
    let tick = cache.tick;
    if !cache.readers.contains_key(&key) {
        cache.readers.insert(
            key.clone(),
            CachedReader {
                state: Arc::new(Mutex::new(SessionFileState::new(file.to_path_buf()))),
                holders: 0,
                last_used: tick,
            },
        );
    }
    let state = {
        let entry = cache.readers.get_mut(&key).expect("reader just inserted");
        entry.last_used = tick;
        Arc::clone(&entry.state)
    };
    evict(&mut cache);
    state
}

/// 读一次会话文件新追加的部分，再把累加器交给调用方（同步取结果）。
pub fn with_session_file<T>(
    file: &Path,
    f: impl FnOnce(&SessionFileState) -> T,
) -> Result<T, String> {
    let state = cached_state(file);
    let mut state = state.lock().unwrap_or_else(|poison| poison.into_inner());
    state.update()?;
    Ok(f(&state))
}

/// 占住 `file` 的读取器（不被别的文件挤出缓存）；任务移除或换会话时释放。
#[must_use]
pub struct SessionFileHold {
    key: String,
}

impl Drop for SessionFileHold {
    fn drop(&mut self) {
        let mut cache = CACHE.lock().unwrap_or_else(|poison| poison.into_inner());
        if let Some(entry) = cache.readers.get_mut(&self.key) {
            entry.holders = entry.holders.saturating_sub(1);
        }
        evict(&mut cache);
    }
}

pub fn hold_session_file(file: &Path) -> SessionFileHold {
    let key = file.to_string_lossy().into_owned();
    drop(cached_state(file));
    let mut cache = CACHE.lock().unwrap_or_else(|poison| poison.into_inner());
    if let Some(entry) = cache.readers.get_mut(&key) {
        entry.holders += 1;
    }
    SessionFileHold { key }
}

/// 任务 runner 读会话文件时要的一次快照：标题、备用模型、订阅账号、用量、每轮脚注、当前分支的模型。
#[derive(Clone, Default)]
pub struct SessionFileSnapshot {
    pub title: Option<String>,
    pub fallback: Option<String>,
    pub pins: std::collections::BTreeMap<String, String>,
    pub usage: SessionModelUsage,
    pub extras: Vec<Option<TurnFooter>>,
    pub model: Option<String>,
    pub calls: Vec<AssistantCall>,
}

pub fn read_session_snapshot(file: &Path) -> Result<SessionFileSnapshot, String> {
    with_session_file(file, |state| SessionFileSnapshot {
        title: state.title.current(),
        fallback: state.fallback.current(),
        pins: state.pins.current().clone(),
        usage: state.usage.summary(),
        extras: state.extras.result(),
        model: state.model.current(),
        calls: state.calls.result(),
    })
}

/// 各模型合计的 token 分项和请求数：TSP 任务的 `sessionUsage`（omp 的 TSP 输入框卡片只给费用，token 和请求数从会话文件补）。
/// 分项和请求数的范围同 omp（最近一次压缩之后）；`whole_tokens` 是整个会话（当前分支，含压缩前）的 token 合计。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SessionTotals {
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
    pub cache_write: f64,
    pub total: f64,
    pub requests: u64,
    pub whole_tokens: f64,
}

/// 对应 Electron 版 history/session-usage.ts 的 `totalUsage`。
pub fn total_usage(usage: &SessionModelUsage) -> SessionTotals {
    let mut totals = SessionTotals::default();
    for row in &usage.models {
        totals.input += row.input;
        totals.output += row.output;
        totals.cache_read += row.cache_read;
        totals.cache_write += row.cache_write;
        totals.total += row.total;
        totals.requests += row.requests;
    }
    totals.whole_tokens = usage
        .whole
        .as_ref()
        .map(|whole| whole.total)
        .unwrap_or(totals.total);
    totals
}

/// 回复里 ```svg 图的源码（签名见 tsp/figures.rs）；会话文件里没有、对应了不同的图时为 None。
pub fn session_figure_sources(file: &Path, signature: &str) -> Result<Option<Vec<String>>, String> {
    with_session_file(file, |state| state.figures.find(signature))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn temp_file(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("omp-studio-session-files-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(name);
        let _ = std::fs::remove_file(&file);
        file
    }

    fn line(value: Value) -> String {
        format!("{value}\n")
    }

    #[test]
    fn reads_only_complete_lines_and_then_appends() {
        let file = temp_file("partial.jsonl");
        let user = json!({
            "type": "message", "id": "u1",
            "message": { "role": "user", "content": "hi", "timestamp": 1_000 }
        });
        let assistant = json!({
            "type": "message", "id": "a1", "parentId": "u1",
            "message": {
                "role": "assistant", "stopReason": "stop", "completedAt": 4_000,
                "usage": { "input": 10, "cacheWrite": 2, "output": 5, "cacheRead": 1, "cost": { "total": 0.25 } }
            }
        });
        std::fs::write(
            &file,
            line(user.clone()) + &serde_json::to_string(&assistant).unwrap(),
        )
        .unwrap();
        let snapshot = read_session_snapshot(&file).unwrap();
        // 最后一行还没换行：不算。
        assert_eq!(snapshot.extras.len(), 1);
        assert!(snapshot.extras[0].is_none());
        std::fs::write(
            &file,
            line(user) + &serde_json::to_string(&assistant).unwrap() + "\n",
        )
        .unwrap();
        let snapshot = read_session_snapshot(&file).unwrap();
        let footer = snapshot.extras[0].as_ref().expect("footer");
        assert_eq!(footer.elapsed_ms, Some(3_000));
        assert_eq!(footer.completed_at, Some(4_000));
        assert_eq!(footer.input, 12.0);
        assert_eq!(footer.output, 5.0);
        assert_eq!(footer.cache_read, 1.0);
        assert_eq!(footer.cost, 0.25);
        std::fs::remove_file(&file).ok();
    }

    #[test]
    fn tracks_title_fallback_and_pins() {
        let file = temp_file("meta.jsonl");
        let lines = [
            json!({ "type": "session", "title": "Header" }),
            json!({ "type": "title_change", "title": "Changed" }),
            json!({ "type": "model_change", "model": "p/f", "role": "fallback", "resolvedModelIsFallback": true }),
            json!({ "type": "credential_pin", "provider": "p", "hash": "abc" }),
        ];
        let mut text = String::new();
        for entry in lines {
            text.push_str(&line(entry));
        }
        std::fs::write(&file, text).unwrap();
        let snapshot = read_session_snapshot(&file).unwrap();
        assert_eq!(snapshot.title.as_deref(), Some("Changed"));
        assert_eq!(snapshot.fallback.as_deref(), Some("p/f"));
        assert_eq!(snapshot.pins.get("p").map(String::as_str), Some("abc"));
        // 用户换模型（普通 model_change）清掉备用模型。
        std::fs::write(
            &file,
            std::fs::read_to_string(&file).unwrap()
                + &line(json!({ "type": "model_change", "model": "p/m" })),
        )
        .unwrap();
        assert_eq!(read_session_snapshot(&file).unwrap().fallback, None);
        std::fs::remove_file(&file).ok();
    }

    #[test]
    fn resets_when_the_file_is_rewritten() {
        let file = temp_file("rewrite.jsonl");
        std::fs::write(
            &file,
            line(json!({ "type": "session", "title": "A" }))
                + &line(json!({ "type": "title", "title": "Slot A" })),
        )
        .unwrap();
        assert_eq!(
            read_session_snapshot(&file).unwrap().title.as_deref(),
            Some("Slot A")
        );
        // 文件变短且开头变了：从头读，旧标题不能留着。
        std::fs::write(&file, line(json!({ "type": "session", "title": "B" }))).unwrap();
        assert_eq!(
            read_session_snapshot(&file).unwrap().title.as_deref(),
            Some("B")
        );
        std::fs::remove_file(&file).ok();
    }

    #[test]
    fn indexes_assistant_calls_model_thinking_and_tool_ids_on_the_active_branch() {
        let file = temp_file("calls.jsonl");
        let lines = [
            json!({ "type": "session" }),
            json!({ "type": "thinking_level_change", "id": "t0", "parentId": null, "thinkingLevel": "high" }),
            json!({ "type": "message", "id": "u1", "parentId": "t0", "message": { "role": "user", "content": "hi" } }),
            json!({
                "type": "message", "id": "a1", "parentId": "u1",
                "message": {
                    "role": "assistant", "provider": "p", "model": "one", "timestamp": 1000,
                    "content": [
                        { "type": "text", "text": "hi" },
                        { "type": "toolCall", "id": "call_1", "name": "bash", "arguments": {} },
                        { "type": "toolCall", "id": "call_2", "name": "read", "arguments": {} }
                    ]
                }
            }),
            json!({ "type": "thinking_level_change", "id": "t1", "parentId": "a1", "thinkingLevel": "low" }),
            json!({
                "type": "message", "id": "a2", "parentId": "t1",
                "message": { "role": "assistant", "provider": "p", "model": "two", "timestamp": 2000, "content": [] }
            }),
            // 另一条分支：最后一条 metadata 的 activeLeafId 指回 a2，所以 b1/b2 不算。
            json!({ "type": "thinking_level_change", "id": "b1", "parentId": "u1", "thinkingLevel": "max" }),
            json!({
                "type": "message", "id": "b2", "parentId": "b1",
                "message": {
                    "role": "assistant", "provider": "q", "model": "three", "timestamp": 3000,
                    "content": [{ "type": "toolCall", "id": "call_b", "name": "bash", "arguments": {} }]
                }
            }),
            json!({ "type": "model_usage", "id": "leaf", "parentId": "b2", "activeLeafId": "a2" }),
        ];
        std::fs::write(
            &file,
            lines
                .iter()
                .map(|value| line(value.clone()))
                .collect::<String>(),
        )
        .unwrap();
        let snapshot = read_session_snapshot(&file).unwrap();
        assert_eq!(
            snapshot.calls,
            vec![
                AssistantCall {
                    provider: "p".into(),
                    model: "one".into(),
                    thinking_level: Some("high".into()),
                    timestamp: Some(1000.0),
                    tool_call_ids: vec!["call_1".into(), "call_2".into()],
                },
                AssistantCall {
                    provider: "p".into(),
                    model: "two".into(),
                    thinking_level: Some("low".into()),
                    timestamp: Some(2000.0),
                    tool_call_ids: Vec::new(),
                },
            ]
        );
        // 迟到 metadata 把叶子指到 b2：只留另一条分支的调用。
        std::fs::write(
            &file,
            lines.iter().map(|value| line(value.clone())).collect::<String>()
                + &line(json!({ "type": "model_usage", "id": "leaf2", "parentId": "leaf", "activeLeafId": "b2" })),
        )
        .unwrap();
        let snapshot = read_session_snapshot(&file).unwrap();
        assert_eq!(snapshot.calls.len(), 1);
        assert_eq!(snapshot.calls[0].model, "three");
        assert_eq!(snapshot.calls[0].thinking_level.as_deref(), Some("max"));
        assert_eq!(snapshot.calls[0].tool_call_ids, vec!["call_b".to_string()]);
        std::fs::remove_file(&file).ok();
    }

    #[test]
    fn resolves_the_current_model_by_role() {
        let file = temp_file("model.jsonl");
        let lines = [
            json!({ "type": "model_change", "id": "m1", "model": "a/one" }),
            json!({ "type": "message", "id": "u1", "parentId": "m1", "message": { "role": "user" } }),
            json!({ "type": "model_change", "id": "m2", "parentId": "u1", "model": "b/two", "role": "fallback" }),
        ];
        let mut text = String::new();
        for entry in lines {
            text.push_str(&line(entry));
        }
        std::fs::write(&file, text).unwrap();
        // 最后一条是 fallback：用 default 的。
        assert_eq!(
            read_session_snapshot(&file).unwrap().model.as_deref(),
            Some("a/one")
        );
        std::fs::remove_file(&file).ok();
    }

    #[test]
    fn totals_sum_every_model_row_and_fall_back_to_the_window_total() {
        let file = temp_file("totals.jsonl");
        let lines = [
            json!({ "type": "session" }),
            json!({
                "type": "message", "id": "a1", "parentId": null,
                "message": {
                    "role": "assistant", "provider": "p", "model": "one", "stopReason": "stop",
                    "usage": {
                        "input": 10, "output": 5, "cacheRead": 3, "cacheWrite": 2,
                        "totalTokens": 20, "cost": { "total": 0.5 }
                    }
                }
            }),
            json!({
                "type": "model_usage", "id": "m1", "parentId": "a1",
                "provider": "p", "model": "two",
                "usage": {
                    "input": 4, "output": 1, "cacheRead": 0, "cacheWrite": 0,
                    "totalTokens": 5, "cost": { "total": 0.25 }
                }
            }),
        ];
        let mut text = String::new();
        for entry in lines {
            text.push_str(&line(entry));
        }
        std::fs::write(&file, text).unwrap();
        let usage = read_session_snapshot(&file).unwrap().usage;
        let totals = total_usage(&usage);
        assert_eq!(totals.input, 14.0);
        assert_eq!(totals.output, 6.0);
        assert_eq!(totals.cache_read, 3.0);
        assert_eq!(totals.cache_write, 2.0);
        assert_eq!(totals.total, 25.0);
        assert_eq!(totals.requests, 2);
        // 没压缩：整个会话就是窗口内的合计。
        assert_eq!(totals.whole_tokens, 25.0);
        // 没有会话文件时是空表。
        assert_eq!(
            total_usage(&SessionModelUsage::default()),
            SessionTotals::default()
        );
        std::fs::remove_file(&file).ok();
    }
}
