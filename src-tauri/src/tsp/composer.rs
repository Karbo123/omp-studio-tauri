// 从 TSP 文档读 omp 输入框卡片（dock 里 role `omp.editor`）上的状态：模型名、思考强度、上下文用量、费用。
// 纯函数，任务运行时每次文档变化时调用。规则来自 Electron 版 src/shared/tsp/composer-state.ts（omp 18.12.3 录制）。
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use regex::Regex;
use serde_json::{json, Value};

use super::document::{
    find_node, live_surfaces, plain_text, tree_nodes, DocNode, DocSurface, TspDocument,
};

pub const COMPOSER_ROLE: &str = "omp.editor";
const MODEL_ROLE: &str = "omp.composer.model";
const EFFORT_ROLE: &str = "omp.composer.model.effort";
const CONTEXT_ROLE: &str = "omp.composer.context";
const USAGE_ROLE: &str = "omp.composer.usage";
const FAST_ICON: char = '\u{F0E7}';
const WORKING_ROLE: &str = "omp.working";
const QUEUE_ITEM_ROLE: &str = "omp.queue.item";
pub const CHIP_ROLE: &str = "omp.composer.chip";
const FOCUS_ROLE: &str = "omp.composer.focus";

/// 提问/审批把输入框换掉时，切模型、切思考强度、发命令都没有可操作的节点：主进程立刻用这条消息报错，
/// 渲染进程按 `composer_unavailable` 识别后给文案，不用等超时。
pub const TSP_COMPOSER_UNAVAILABLE: &str =
    "composer_unavailable: omp is waiting for an answer to its question or approval; answer it first";

/// omp 的 action 名：点模型胶囊、点思考强度。
pub const ACTION_PICK_MODEL: &str = "status.model";
pub const ACTION_CYCLE_THINKING: &str = "thinking.cycle";

/// composer 上能接收 action 的节点（`action` 事件的 sf / id）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComposerTargets {
    pub sf: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    /// 上下文 meter（`actions.click` 是 `status.context`，打开 omp 的 /context 报告）。
    pub context: Option<String>,
}

/// layer 里的选择器（omp 的模型选择器）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Picker {
    pub sf: String,
    pub id: String,
    /// `provider/model`。
    pub items: Vec<String>,
    pub current: Vec<String>,
}

/// 输入框里的编辑器节点（发送、空提交用）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComposerEditor {
    pub sf: String,
    pub id: String,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ContextInfo {
    pub percent: f64,
    pub tokens: Option<u64>,
    pub context_window: Option<u64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AiCredits {
    pub credits: f64,
    /// 有调用的账单还没回来：这是下限（omp 写 `1.25+ cr`）。
    pub partial: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ComposerInfo {
    pub model_name: Option<String>,
    pub effort: Option<String>,
    pub context: Option<ContextInfo>,
    pub cost: Option<f64>,
    pub subagent_cost: Option<f64>,
    pub ai_credits: Option<AiCredits>,
    pub fast: bool,
}

fn model_name_parts(node: &DocNode) -> (String, bool) {
    let Some(spans) = node.p.get("spans").and_then(Value::as_array) else {
        return (plain_text(node).trim().to_string(), false);
    };
    let mut name = String::new();
    let mut fast = false;
    for span in spans {
        let Some(text) = span.get("t").and_then(Value::as_str) else {
            continue;
        };
        let style = span.get("s").and_then(Value::as_str).unwrap_or_default();
        if style.split_whitespace().any(|word| word == "icon") {
            if text.contains(FAST_ICON) {
                fast = true;
            }
        } else {
            name.push_str(text);
        }
    }
    (name.trim().to_string(), fast)
}

pub fn parse_token_count(text: &str) -> Option<u64> {
    let re = Regex::new(r"(?i)^\s*([\d.,]+)\s*([kmb])?\s*$").ok()?;
    let caps = re.captures(text)?;
    let value: f64 = caps.get(1)?.as_str().replace(',', "").parse().ok()?;
    if !value.is_finite() {
        return None;
    }
    let scale = match caps
        .get(2)
        .map(|m| m.as_str().to_ascii_lowercase())
        .as_deref()
    {
        Some("k") => 1e3,
        Some("m") => 1e6,
        Some("b") => 1e9,
        _ => 1.0,
    };
    Some((value * scale).round() as u64)
}

fn parse_context(props: &serde_json::Map<String, Value>) -> Option<ContextInfo> {
    let value = props.get("value").and_then(Value::as_f64)?;
    if !value.is_finite() {
        return None;
    }
    let title = props
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let re = Regex::new(r"(?i)([\d.,]+\s*[kmb]?)\s+of\s+([\d.,]+\s*[kmb]?)\s+tokens").ok()?;
    let (tokens, context_window) = match re.captures(title) {
        Some(caps) => (
            caps.get(1).and_then(|m| parse_token_count(m.as_str())),
            caps.get(2).and_then(|m| parse_token_count(m.as_str())),
        ),
        None => (None, None),
    };
    let total = props
        .get("total")
        .and_then(Value::as_str)
        .and_then(parse_token_count);
    Some(ContextInfo {
        percent: (value * 100.0).clamp(0.0, 100.0),
        tokens,
        context_window: context_window.or(total),
    })
}

fn strip_cost_noise(text: &str) -> String {
    let brackets = Regex::new(r"\[[^\]]*\]").expect("static regex");
    // 和 TS 的 AI_CREDITS 一致：`1.25 cr` / `1.25+ cr`，小写、单个空格。
    let credits = Regex::new(r"[\d,]*\d\.\d+\+? cr\b").expect("static regex");
    credits
        .replace_all(&brackets.replace_all(text, ""), "")
        .to_string()
}

fn parse_cost(text: &str) -> Option<f64> {
    let own = strip_cost_noise(text);
    // TS 是负向后行断言 `(?<![\d(+])`；regex crate 不支持后行断言，用"前一个字符不能是数字 / ( / +"来模拟。
    let re = Regex::new(r"(?:^|[^0-9(+])([\d,]*\d\.\d+)").expect("static regex");
    if let Some(caps) = re.captures(&own) {
        let value: f64 = caps.get(1)?.as_str().replace(',', "").parse().ok()?;
        return value.is_finite().then_some(value);
    }
    if own.contains("(sub)") || own != text {
        Some(0.0)
    } else {
        None
    }
}

/// 本会话用掉的 AI 额度（`$0.42 1.25+ cr [$3.10 9.00 cr]` 里的 `1.25 cr`；方括号里分叉前的不算）。
fn parse_ai_credits(text: &str) -> Option<AiCredits> {
    let brackets = Regex::new(r"\[[^\]]*\]").expect("static regex");
    let re = Regex::new(r"([\d,]*\d\.\d+)(\+?) cr\b").expect("static regex");
    let without_baseline = brackets.replace_all(text, "");
    let caps = re.captures(&without_baseline)?;
    let credits: f64 = caps.get(1)?.as_str().replace(',', "").parse().ok()?;
    credits.is_finite().then_some(AiCredits {
        credits,
        partial: caps.get(2)?.as_str() == "+",
    })
}

fn parse_subagent_cost(text: &str) -> f64 {
    let re = Regex::new(r"\(\+([\d,]*\d(?:\.\d+)?)\)").expect("static regex");
    re.captures(text)
        .and_then(|caps| caps.get(1))
        .and_then(|m| m.as_str().replace(',', "").parse::<f64>().ok())
        .filter(|value| value.is_finite())
        .unwrap_or(0.0)
}

/// 文档里的 omp 输入框卡片：dock 里 role `omp.editor` 的节点。composer 被提问/审批替换时没有。
pub(crate) fn find_composer_card<'a>(
    doc: &'a TspDocument,
) -> Option<(&'a DocSurface, &'a DocNode)> {
    for surface in live_surfaces(doc) {
        if !surface.nodes.contains_key("dock") {
            continue;
        }
        if let Some(card) = find_node(surface, "dock", |node| node.role() == Some(COMPOSER_ROLE)) {
            return Some((surface, card));
        }
    }
    None
}

/// 输入框卡片上的状态；composer 当前不在文档里（还没出现、被提问/审批替换）时为 None。
pub fn derive_composer_info(doc: &TspDocument) -> Option<ComposerInfo> {
    let (surface, card) = find_composer_card(doc)?;
    let model_node = find_node(surface, &card.id, |node| node.role() == Some(MODEL_ROLE));
    let name_node = model_node.and_then(|model| {
        find_node(surface, &model.id, |node| {
            node.k == "text" && node.id != model.id
        })
    });
    let effort = find_node(surface, &card.id, |node| node.role() == Some(EFFORT_ROLE))
        .and_then(|node| node.p.get("level"))
        .and_then(Value::as_str)
        .map(ToString::to_string);
    let context = find_node(surface, &card.id, |node| node.role() == Some(CONTEXT_ROLE))
        .and_then(|node| parse_context(&node.p));
    let usage = find_node(surface, &card.id, |node| node.role() == Some(USAGE_ROLE)).map(|node| {
        let text = plain_text(node);
        if !text.is_empty() {
            text
        } else {
            node.p
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        }
    });
    let (name, fast) = name_node
        .map(model_name_parts)
        .unwrap_or((String::new(), false));
    let cost = usage.as_deref().and_then(parse_cost);
    Some(ComposerInfo {
        model_name: (!name.is_empty()).then_some(name),
        effort,
        context,
        cost,
        subagent_cost: usage.as_deref().map(parse_subagent_cost),
        ai_credits: usage.as_deref().and_then(parse_ai_credits),
        fast,
    })
}

/// 输入框卡片被提问 / 审批暂时换掉的那几帧：沿用上一次的值、只合并这一帧读到的字段（`fast` 除外，它是布尔）。
/// 对应 Electron 版 tsp-composer-observer.ts 的 `syncComposer`。
pub fn merge_composer_info(
    previous: Option<&ComposerInfo>,
    next: Option<ComposerInfo>,
) -> Option<ComposerInfo> {
    let Some(next) = next else {
        return previous.cloned();
    };
    let Some(previous) = previous else {
        return Some(next);
    };
    Some(ComposerInfo {
        model_name: next.model_name.or_else(|| previous.model_name.clone()),
        effort: next.effort.or_else(|| previous.effort.clone()),
        context: next.context.or_else(|| previous.context.clone()),
        cost: next.cost.or(previous.cost),
        subagent_cost: next.subagent_cost.or(previous.subagent_cost),
        ai_credits: next.ai_credits.or(previous.ai_credits.clone()),
        fast: next.fast,
    })
}

/// TaskState.contextUsage：窗口优先用最新模型目录里的（providers 设置改了上下文窗口后，运行中的 omp 卡片标题还是旧值），
/// 目录没有时回退卡片标题里的；token 缺失时按百分比推算。窗口变了就用绝对 token 重算百分比。
pub fn context_usage(context: Option<&ContextInfo>, model_window: Option<u64>) -> Option<Value> {
    let context = context?;
    let reported_window = context.context_window;
    let window = model_window.or(reported_window)?;
    let base_window = reported_window.unwrap_or(window);
    let tokens = context
        .tokens
        .unwrap_or_else(|| (context.percent / 100.0 * base_window as f64).round() as u64);
    let percent = if reported_window.is_some_and(|old| old != window) && window > 0 {
        ((tokens as f64 / window as f64) * 100.0).clamp(0.0, 100.0)
    } else {
        context.percent
    };
    Some(json!({
        "tokens": tokens,
        "contextWindow": window,
        "percent": percent,
    }))
}

/// 界面上的思考档位顺序：auto（omp 每轮自选）在前，然后 off，再从弱到强。
pub const TASK_THINKING_LEVELS: [&str; 8] = [
    "auto", "off", "minimal", "low", "medium", "high", "xhigh", "max",
];

/// omp 显示的档位原文 → TaskState 的档位；认不出（含 `inherit`）为 None。
pub fn to_task_thinking_level(value: Option<&str>) -> Option<&'static str> {
    let value = value?;
    TASK_THINKING_LEVELS
        .iter()
        .copied()
        .find(|level| *level == value)
}

/// 模型目录里这一档模型能选的思考档位：没有 `thinkingEfforts` 为 `[]`，否则 `auto` + `off` + 目录里的档位。
pub fn catalog_thinking_levels(model: &Value) -> Value {
    let Some(efforts) = model.get("thinkingEfforts").and_then(Value::as_array) else {
        return Value::Array(Vec::new());
    };
    let mut levels = vec![json!("auto"), json!("off")];
    levels.extend(efforts.iter().cloned());
    Value::Array(levels)
}

/// omp 的状态栏去掉了 "Claude " 前缀；目录里是 "Claude Opus 5.5"，卡片上是 "Opus 5.5"。
pub fn shown_name_matches(catalog: &str, shown: &str) -> bool {
    catalog == shown
        || catalog
            .strip_prefix("Claude ")
            .is_some_and(|rest| rest == shown)
}

/// 模型胶囊和思考强度节点（给 `action` 事件用）；composer 不在文档里为 None。
pub fn find_composer_targets(doc: &TspDocument) -> Option<ComposerTargets> {
    let (surface, card) = find_composer_card(doc)?;
    let target = |role: &str| {
        find_node(surface, &card.id, |node| node.role() == Some(role)).map(|node| node.id.clone())
    };
    Some(ComposerTargets {
        sf: surface.id.clone(),
        model: target(MODEL_ROLE),
        effort: target(EFFORT_ROLE),
        context: target(CONTEXT_ROLE),
    })
}

/// layer 里的选择器（omp 的模型选择器）；没有为 None。
pub fn find_picker(doc: &TspDocument) -> Option<Picker> {
    for surface in live_surfaces(doc) {
        if !surface.nodes.contains_key("layer") {
            continue;
        }
        let Some(node) = find_node(surface, "layer", |node| node.k == "picker") else {
            continue;
        };
        let items = node
            .p
            .get("items")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.get("id").and_then(Value::as_str))
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let current = node
            .p
            .get("current")
            .and_then(Value::as_array)
            .map(|current| {
                current
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        return Some(Picker {
            sf: surface.id.clone(),
            id: node.id.clone(),
            items,
            current,
        });
    }
    None
}

/// layer / main 里 omp 的状态 toast（role `omp.toast*`）的文字；切模型成功时是 "Session-only model: <id>. …"。
/// 只读节点（和参考版 `statusToastTexts` 一致）；状态行另走 `status_note_occurrences`，按出现序号读新的。
pub fn status_toast_texts(doc: &TspDocument) -> Vec<String> {
    let mut texts = Vec::new();
    for surface in live_surfaces(doc) {
        for node in tree_nodes(surface, &surface.id) {
            if node.k == "toast"
                && node
                    .role()
                    .is_some_and(|role| role.starts_with("omp.toast"))
            {
                texts.push(plain_text(node));
            }
        }
    }
    texts
}

/// 文档里状态行的（出现序号, 文字）：`merge_status_notes` 只在新增 / 改文字（或按钮）时换号，
/// 主进程据此只读新出现的那些（参考版 `#seenNotes` 的 WeakSet）。
pub fn status_note_occurrences(doc: &TspDocument) -> Vec<(u64, String)> {
    live_surfaces(doc)
        .into_iter()
        .flat_map(|surface| {
            surface
                .status_notes
                .iter()
                .map(|note| (note.occurrence, note.text.clone()))
        })
        .collect()
}

/// dock 里的 `omp.working` 行正在压缩上下文（有一个 `progress` 子节点）：切模型时 omp 先压缩再换。
pub fn compaction_in_progress(doc: &TspDocument) -> bool {
    for surface in live_surfaces(doc) {
        if !surface.nodes.contains_key("dock") {
            continue;
        }
        for node in tree_nodes(surface, "dock") {
            if node.role() != Some(WORKING_ROLE) {
                continue;
            }
            if tree_nodes(surface, &node.id)
                .iter()
                .any(|child| child.k == "progress")
            {
                return true;
            }
        }
    }
    false
}

/// 有没有还活着的全屏 surface（`mode: "screen"`，如 `/settings`）。
pub fn live_screen_open(doc: &TspDocument) -> bool {
    live_surfaces(doc)
        .iter()
        .any(|surface| surface.mode == "screen")
}

/// Agent Hub 的列表（layer 里带 `agents` 页的 picker）：开着时输入框不是发送目标。
pub fn agent_hub_open(doc: &TspDocument) -> bool {
    for surface in live_surfaces(doc) {
        if !surface.nodes.contains_key("layer") {
            continue;
        }
        let hub = find_node(surface, "layer", |node| {
            node.k == "picker"
                && node
                    .p
                    .get("tabs")
                    .and_then(Value::as_array)
                    .is_some_and(|tabs| {
                        tabs.iter()
                            .any(|tab| tab.get("id").and_then(Value::as_str) == Some("agents"))
                    })
        });
        if hub.is_some() {
            return true;
        }
    }
    false
}

/// 扩展的自绘界面（`ctx.ui.custom` 返回 `{ render, handleInput }` 的那种）：omp 画成一个 `rows` 节点，键盘归它。
/// - `{ overlay: true }`：layer 里一个 modal 的 `overlay`（`layer/extension`），`rows` 是它的子节点；
/// - 不带 overlay：`rows` 换掉 dock 里 omp 输入框卡片所在的那一列（`dock/composer`）里的卡片。
const EXTENSION_COMPOSER_COLUMN: &str = "dock/composer";

fn is_extension_view(node: &DocNode, parent: &DocNode) -> bool {
    if node.k != "rows" {
        return false;
    }
    (parent.k == "overlay" && parent.p.get("modal").and_then(Value::as_bool) == Some(true))
        || parent.id == EXTENSION_COMPOSER_COLUMN
}

/// 只看可能的两处父节点（layer 下的弹窗、dock 的输入框列），不扫整棵对话树。
pub fn has_extension_view(doc: &TspDocument) -> bool {
    for surface in live_surfaces(doc) {
        let mut parents: Vec<&DocNode> = Vec::new();
        if let Some(column) = surface.nodes.get(EXTENSION_COMPOSER_COLUMN) {
            parents.push(column);
        }
        if let Some(layer) = surface.nodes.get("layer") {
            for id in &layer.c {
                if let Some(child) = surface.nodes.get(id) {
                    parents.push(child);
                }
            }
        }
        for parent in parents {
            for id in &parent.c {
                if let Some(child) = surface.nodes.get(id) {
                    if is_extension_view(child, parent) {
                        return true;
                    }
                }
            }
        }
    }
    false
}

/// 有 omp 的面板盖在会话上（全屏 surface、Agent Hub、扩展的自绘界面）：这时往主会话的输入框发话会变成插话。
pub fn has_blocking_panel(doc: &TspDocument) -> bool {
    live_screen_open(doc) || agent_hub_open(doc) || has_extension_view(doc)
}

/// 发一句话该往哪发；对应 Electron 版 shared/tsp/gate.ts 的 `findMessageTarget`。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MessageTarget {
    /// 可以发：`send` 事件的目标；`approval` = 有审批在等，这条消息会拒绝它。
    Ready {
        sf: String,
        id: String,
        approval: bool,
    },
    /// 提问把输入框换掉了。
    Ask,
    /// 有全屏面板、Agent Hub 或扩展的自绘界面开着。
    Panel,
    /// 输入框还没出现（启动中）。
    Pending,
}

pub fn find_message_target(doc: &TspDocument) -> MessageTarget {
    if has_blocking_panel(doc) {
        return MessageTarget::Panel;
    }
    let ask = crate::tsp::task_status::derive_task_status(doc).ask;
    if ask.as_ref().is_some_and(|ask| !ask.approval) {
        return MessageTarget::Ask;
    }
    for surface in live_surfaces(doc) {
        if !surface.nodes.contains_key("dock") {
            continue;
        }
        let Some(card) = find_node(surface, "dock", |node| node.role() == Some(COMPOSER_ROLE))
        else {
            continue;
        };
        let editor = find_node(surface, &card.id, |node| {
            node.k == "editor" && node.p.get("sendable").and_then(Value::as_bool) == Some(true)
        });
        if let Some(editor) = editor {
            return MessageTarget::Ready {
                sf: surface.id.clone(),
                id: editor.id.clone(),
                approval: ask.is_some(),
            };
        }
    }
    MessageTarget::Pending
}

/// 输入框的编辑器节点：dock 下 role `omp.editor` 的卡片里可发送（`sendable`）的 `editor`。
pub fn find_composer_editor(doc: &TspDocument) -> Option<ComposerEditor> {
    let (surface, card) = find_composer_card(doc)?;
    let editor = find_node(surface, &card.id, |node| {
        node.k == "editor" && node.p.get("sendable").and_then(Value::as_bool) == Some(true)
    })?;
    Some(ComposerEditor {
        sf: surface.id.clone(),
        id: editor.id.clone(),
        text: editor
            .p
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
    })
}

/// 输入框的编辑器节点，不要求 `sendable`：审批卡插在输入框前面时照样能读、能清（回溯、Esc 取回排队消息）。
pub fn find_composer_editor_any(doc: &TspDocument) -> Option<ComposerEditor> {
    let (surface, card) = find_composer_card(doc)?;
    let editor = find_node(surface, &card.id, |node| node.k == "editor")?;
    Some(ComposerEditor {
        sf: surface.id.clone(),
        id: editor.id.clone(),
        text: editor
            .p
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
    })
}

/// omp 输入框里现在的文字（非空才算）；输入框没有、或是空的为 None。
pub fn foreign_editor_text(doc: &TspDocument) -> Option<ComposerEditor> {
    find_composer_editor_any(doc).filter(|editor| !editor.text.is_empty())
}

/// 清空 omp 输入框的 `edit` 事件（整段替换成空）；长度用 UTF-16 单位，和 omp 的 JS 端一致。
pub fn clear_editor_event(editor: &ComposerEditor) -> Value {
    let len = editor.text.encode_utf16().count();
    json!({
        "ev": "edit",
        "sf": editor.sf,
        "id": editor.id,
        "from": 0,
        "to": len,
        "text": "",
        "cursor": 0,
        "len": len,
    })
}

/// 界面操作对 omp 输入框的占用：studio 自己在读 / 写输入框时，通用回填（`sync_editor_prefill`）让开。
/// 对应 Electron 版 tsp-runner.ts 的 `#editorClaims` / `#takingEditor`。
#[derive(Default)]
pub struct EditorClaims {
    claims: AtomicUsize,
    taking: AtomicBool,
}

pub struct EditorClaim<'a>(&'a EditorClaims);

impl Drop for EditorClaim<'_> {
    fn drop(&mut self) {
        self.0.claims.fetch_sub(1, Ordering::SeqCst);
    }
}

pub struct TakingEditor<'a>(&'a EditorClaims);

impl Drop for TakingEditor<'_> {
    fn drop(&mut self) {
        self.0.taking.store(false, Ordering::SeqCst);
    }
}

impl EditorClaims {
    pub fn new() -> Self {
        Self::default()
    }

    /// 一个自己要读 / 写输入框的界面操作开始：期间通用回填不动输入框。
    pub fn claim(&self) -> EditorClaim<'_> {
        self.claims.fetch_add(1, Ordering::SeqCst);
        EditorClaim(self)
    }

    /// 通用回填正在取走 omp 输入框里的文字（取走 → 清空确认之间不重复触发）；已经有别处在取时为 None。
    pub fn take(&self) -> Option<TakingEditor<'_>> {
        self.taking
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .ok()
            .map(|_| TakingEditor(self))
    }

    /// 有界面操作占着输入框，或通用回填正在取走文字。
    pub fn busy(&self) -> bool {
        self.claims.load(Ordering::SeqCst) > 0 || self.taking.load(Ordering::SeqCst)
    }
}

/// 活文档里的用户消息卡片数量（跨 active surface）：主对话和聚焦的子代理会话都会增加它。
/// 发送确认用它判断 omp 是否真的接受了这条消息，而不是只在排队区 / 输入框里消失。
pub fn user_message_count(doc: &TspDocument) -> usize {
    live_surfaces(doc)
        .into_iter()
        .map(|surface| {
            surface
                .nodes
                .values()
                .filter(|node| node.role() == Some("omp.user"))
                .count()
        })
        .sum()
}

/// 发送一条聊天消息后，文档里出现新的用户消息卡片或排队条目：omp 真的接受了这条消息。
/// 发送确认和子代理插话共用同一个口径，避免"输入框清空但消息丢掉"。
pub fn message_delivery_observed(
    doc: &TspDocument,
    users_before: usize,
    queued_before: usize,
) -> bool {
    user_message_count(doc) > users_before || super::queue::queue_items(doc).len() > queued_before
}

/// omp 的排队区里现在有没有等着发的消息（dock 下 role `omp.queue.item`）。
pub fn has_queued_messages(doc: &TspDocument) -> bool {
    for surface in live_surfaces(doc) {
        if !surface.nodes.contains_key("dock") {
            continue;
        }
        if find_node(surface, "dock", |node| node.role() == Some(QUEUE_ITEM_ROLE)).is_some() {
            return true;
        }
    }
    false
}

/// 排队区里有没有 follow-up（`After yield`）消息：omp 把它退回输入框时额外加 `=> ` 前缀，
/// 和 Steering 不同；Esc 取回队列时要按这个区分是否清理前缀（见 runner 的 take_editor_text）。
pub fn has_queued_follow_up_messages(doc: &TspDocument) -> bool {
    for surface in live_surfaces(doc) {
        if !surface.nodes.contains_key("dock") {
            continue;
        }
        for node in tree_nodes(surface, &surface.id) {
            if node.role() != Some(QUEUE_ITEM_ROLE) {
                continue;
            }
            if node.p.get("title").and_then(Value::as_str) == Some("After yield")
                || find_node(surface, &node.id, |child| {
                    child.role() == Some("omp.queue.icon.follow-up")
                })
                .is_some()
            {
                return true;
            }
        }
    }
    false
}

/// 输入框上方挂着的待发送图片数（dock 里带 `image` 子节点的 `omp.composer.chip`）。
pub fn pending_image_count(doc: &TspDocument) -> usize {
    let mut count = 0;
    for surface in live_surfaces(doc) {
        if !surface.nodes.contains_key("dock") {
            continue;
        }
        for node in tree_nodes(surface, &surface.id) {
            if node.role() == Some(CHIP_ROLE)
                && find_node(surface, &node.id, |child| child.k == "image").is_some()
            {
                count += 1;
            }
        }
    }
    count
}

/// 输入框正聚焦在某个子代理上（`omp.composer.focus` 行）：空提交会落到那个子代理，不提交。
pub fn composer_focused(doc: &TspDocument) -> bool {
    let Some((surface, card)) = find_composer_card(doc) else {
        return false;
    };
    find_node(surface, &card.id, |node| node.role() == Some(FOCUS_ROLE)).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tsp::document::DocMessage;

    fn replay_lines(jsonl: &str, lines: usize) -> TspDocument {
        let mut document = TspDocument::new();
        for line in jsonl.lines().take(lines) {
            let Ok(value) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            let Some(body) = value.get("body").cloned() else {
                continue;
            };
            match value.get("verb").and_then(Value::as_str) {
                Some("o") => {
                    document.apply(&DocMessage::Open(body));
                }
                Some("f") => {
                    document.apply(&DocMessage::Frame(body));
                }
                Some("x") => {
                    document.apply(&DocMessage::Close(body));
                }
                _ => {}
            }
        }
        document
    }

    fn replay(jsonl: &str) -> TspDocument {
        replay_lines(jsonl, usize::MAX)
    }

    const PICKER: &str = include_str!("../../../fixtures/tsp/picker.jsonl");
    const SWITCH_COMPACT: &str = include_str!("../../../fixtures/tsp/switch-compact.jsonl");
    const INTERRUPTED: &str = include_str!("../../../fixtures/tsp/composer-interrupted.jsonl");

    #[test]
    fn parses_token_counts() {
        assert_eq!(parse_token_count("8.7K"), Some(8700));
        assert_eq!(parse_token_count("1M"), Some(1_000_000));
        assert_eq!(parse_token_count("1,234"), Some(1234));
        assert_eq!(parse_token_count("x"), None);
    }

    #[test]
    fn parses_cost_and_subagent() {
        assert_eq!(parse_cost("$0.00 (+0.02) ↓"), Some(0.0));
        assert_eq!(parse_cost("$1.25 (+0.02)"), Some(1.25));
        assert_eq!(parse_cost("(sub)"), Some(0.0));
        // 图标紧贴金额、没有空白也要取到（TS 用负向后行断言；这里用前一个字符的字符类模拟）。
        assert_eq!(parse_cost("\u{F0E7}0.44"), Some(0.44));
        assert_eq!(parse_subagent_cost("$0.00 (+0.02) ↓"), 0.02);
        assert_eq!(parse_subagent_cost("$0.00"), 0.0);
        assert_eq!(
            parse_ai_credits("$0.42 1.25+ cr [$3.10 9.00 cr]"),
            Some(AiCredits {
                credits: 1.25,
                partial: true,
            })
        );
        assert_eq!(
            parse_ai_credits("$0.42 2.00 cr"),
            Some(AiCredits {
                credits: 2.0,
                partial: false,
            })
        );
        assert_eq!(parse_ai_credits("$0.42"), None);
    }

    #[test]
    fn parses_context_title() {
        let mut props = serde_json::Map::new();
        props.insert("value".into(), serde_json::json!(0.01));
        props.insert(
            "title".into(),
            serde_json::json!("Context 1% used\n8.7K of 1M tokens\nAuto-compact at 90%"),
        );
        let context = parse_context(&props).expect("context");
        assert_eq!(context.percent, 1.0);
        assert_eq!(context.tokens, Some(8700));
        assert_eq!(context.context_window, Some(1_000_000));
    }

    #[test]
    fn matches_claude_display_names() {
        assert!(shown_name_matches(
            "DeepSeek V4.1 Flash",
            "DeepSeek V4.1 Flash"
        ));
        assert!(shown_name_matches("Claude Opus 5.5", "Opus 5.5"));
        assert!(!shown_name_matches("Claude Opus 5.5", "Opus"));
    }

    #[test]
    fn reads_composer_targets_from_picker_fixture() {
        let document = replay_lines(PICKER, 17);
        let targets = find_composer_targets(&document).expect("composer");
        assert_eq!(targets.sf, "s:1");
        assert!(targets.model.is_some());
        assert!(targets.effort.is_some());
        assert!(targets.context.is_some());
        let info = derive_composer_info(&document).expect("composer info");
        assert_eq!(info.effort.as_deref(), Some("high"));
        assert!(info.model_name.is_some());
    }

    #[test]
    fn reads_and_closes_picker() {
        let open = replay_lines(PICKER, 17);
        let picker = find_picker(&open).expect("picker");
        assert_eq!(picker.id, "p");
        assert_eq!(picker.sf, "s:1");
        assert!(picker
            .items
            .iter()
            .any(|item| item == "deepseek/deepseek-v4-flash"));
        assert_eq!(
            picker.current,
            vec!["deepseek/deepseek-v4-flash".to_string()]
        );

        let closed = replay(PICKER);
        assert!(find_picker(&closed).is_none());
        let toasts = status_toast_texts(&closed);
        assert!(toasts
            .iter()
            .any(|text| text.contains("Session-only model: deepseek/deepseek-v4-flash")));
    }

    #[test]
    fn tracks_compaction_progress() {
        let compacting = replay_lines(SWITCH_COMPACT, 17);
        assert!(compaction_in_progress(&compacting));
        let switched = replay(SWITCH_COMPACT);
        assert!(!compaction_in_progress(&switched));
    }

    #[test]
    fn only_sendable_editors_are_targets() {
        assert!(find_composer_editor(&replay_lines(INTERRUPTED, 6)).is_none());
        let ready = replay(INTERRUPTED);
        let editor = find_composer_editor(&ready).expect("sendable editor");
        assert_eq!(editor.sf, "s:1");
        assert!(editor.text.is_empty());
    }

    #[test]
    fn merges_composer_fields_when_a_gate_hides_the_card() {
        let previous = ComposerInfo {
            model_name: Some("M".into()),
            effort: Some("high".into()),
            context: Some(ContextInfo {
                percent: 10.0,
                tokens: Some(1),
                context_window: Some(2),
            }),
            cost: Some(0.5),
            subagent_cost: Some(0.1),
            ai_credits: Some(AiCredits {
                credits: 1.5,
                partial: false,
            }),
            fast: true,
        };
        assert_eq!(
            merge_composer_info(Some(&previous), None),
            Some(previous.clone())
        );
        let next = ComposerInfo {
            model_name: None,
            effort: None,
            context: None,
            cost: None,
            subagent_cost: None,
            ai_credits: None,
            fast: false,
        };
        let merged = merge_composer_info(Some(&previous), Some(next)).expect("merged");
        assert_eq!(merged.model_name.as_deref(), Some("M"));
        assert_eq!(merged.effort.as_deref(), Some("high"));
        assert_eq!(merged.cost, Some(0.5));
        assert!(!merged.fast);
        assert!(merge_composer_info(None, None).is_none());
    }

    #[test]
    fn derives_context_usage_from_percent_and_window() {
        let context = ContextInfo {
            percent: 12.5,
            tokens: None,
            context_window: None,
        };
        let usage = context_usage(Some(&context), Some(200_000)).expect("usage");
        assert_eq!(usage["tokens"], 25_000);
        assert_eq!(usage["contextWindow"], 200_000);
        assert_eq!(usage["percent"], 12.5);
        assert!(context_usage(Some(&context), None).is_none());
    }

    #[test]
    fn fresh_model_window_overrides_stale_omp_report() {
        let context = ContextInfo {
            percent: 50.0,
            tokens: Some(100_000),
            context_window: Some(200_000),
        };
        let usage = context_usage(Some(&context), Some(400_000)).expect("usage");
        assert_eq!(usage["tokens"], 100_000);
        assert_eq!(usage["contextWindow"], 400_000);
        assert_eq!(usage["percent"], 25.0);

        let no_tokens = ContextInfo {
            percent: 50.0,
            tokens: None,
            context_window: Some(200_000),
        };
        let usage = context_usage(Some(&no_tokens), Some(400_000)).expect("usage");
        assert_eq!(usage["tokens"], 100_000);
        assert_eq!(usage["contextWindow"], 400_000);
        assert_eq!(usage["percent"], 25.0);

        // 目录没有窗口时仍用 omp 报的窗口 / 百分比。
        let unchanged = context_usage(Some(&context), None).expect("usage");
        assert_eq!(unchanged["contextWindow"], 200_000);
        assert_eq!(unchanged["percent"], 50.0);
    }

    #[test]
    fn normalises_thinking_levels() {
        assert_eq!(to_task_thinking_level(Some("xhigh")), Some("xhigh"));
        assert_eq!(to_task_thinking_level(Some("inherit")), None);
        assert_eq!(catalog_thinking_levels(&json!({})), json!([]));
        assert_eq!(
            catalog_thinking_levels(&json!({ "thinkingEfforts": ["low", "high"] })),
            json!(["auto", "off", "low", "high"])
        );
    }

    #[test]
    fn editor_claims_block_generic_prefill() {
        let claims = EditorClaims::new();
        assert!(!claims.busy());
        let claim = claims.claim();
        assert!(claims.busy());
        drop(claim);
        assert!(!claims.busy());
        let taking = claims.take().expect("take");
        assert!(claims.busy());
        assert!(claims.take().is_none());
        drop(taking);
        assert!(!claims.busy());
    }
}
