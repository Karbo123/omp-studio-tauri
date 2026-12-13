// 提示词优化：用 `omp -p` 跑一次性的模型调用改写草稿；只发草稿、风格和用户勾选的轻量上下文。
// 参考 Electron 版 src/main/prompt-enhance/：最近 2 轮对话与 git 改动文件是可选的只读上下文；
// 每个输入框同时只有一次请求，流式预览经 `studio:event:promptEnhanceStream` 推送。
use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use regex::Regex;
use serde_json::{json, Value};

use crate::state::AppState;

const TIMEOUT: Duration = Duration::from_secs(90);
const STREAM_THROTTLE: Duration = Duration::from_millis(30);
const MAX_CHARS: usize = 32_000;
const CUSTOM_MAX_CHARS: usize = 1_000;
const REQUEST_ID_MAX_CHARS: usize = 128;

const MAX_RECENT_TURNS: usize = 2;
const MAX_USER_CHARS: usize = 300;
const MAX_ASSISTANT_CHARS: usize = 400;
const MAX_HISTORY_CHARS: usize = 1_500;
const MAX_GIT_FILES: usize = 30;
const MAX_GIT_CHARS: usize = 1_000;

const STYLES: [&str; 5] = ["polish", "spec", "debug", "concise", "custom"];

static MARKER_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\[(?:Image|Paste|File) #[1-9][0-9]*(?:,[^\]\n]*)?\]").unwrap());
static INLINE_CODE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"`[^`\n]*`").unwrap());
static RUN_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[A-Za-z0-9_./\\@:-]+").unwrap());
static BAD_RUN_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[./\\_@:0-9]|[a-z][A-Z]").unwrap());
static LETTER_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\p{L}").unwrap());
static HAN_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\p{Han}").unwrap());
static THINK_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(concat!(r"(?i)<think[\s\S]*?</think", r">\s*")).unwrap());
static CONDENSE_THINK_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(concat!(r"(?i)<think[\s\S]*?</think", ">")).unwrap());
static THINK_OPEN_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)<think").unwrap());
static CODE_BLOCK_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)```[^\n]*\n.*?```").unwrap());
static BLANK_LINES_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\n{3,}").unwrap());
static FENCED_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)^```[^\n]*\n(.*?)\n```$").unwrap());
static DRAFT_BLOCK_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)^<draft>\n?(.*?)\n?</draft>$").unwrap());
static ERROR_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^(Agent )?error:").unwrap());
static ANSI_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)",
        r"|\x1b\[[0-?]*[ -/]*[@-~]",
        r"|\x1b(?:[@-Z]|[\\\]\^_])"
    ))
    .unwrap()
});

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// 按 UTF-16 长度（JS 的 `.length`）截断，落在字符边界上。
fn truncate_utf16(text: &str, max: usize) -> &str {
    let mut units = 0usize;
    for (index, ch) in text.char_indices() {
        let width = ch.len_utf16();
        if units + width > max {
            return &text[..index];
        }
        units += width;
    }
    text
}

fn parse_string(
    value: &Value,
    name: &str,
    max_chars: usize,
    allow_empty: bool,
) -> Result<String, String> {
    let text = value
        .as_str()
        .ok_or_else(|| format!("{name} 必须是字符串"))?;
    if utf16_len(text) > max_chars {
        return Err(format!("{name} 超过 {max_chars} 个字符"));
    }
    if !allow_empty && text.is_empty() {
        return Err(format!("{name} 不能为空"));
    }
    Ok(text.to_string())
}

fn parse_boolean(value: &Value, name: &str) -> Result<bool, String> {
    value
        .as_bool()
        .ok_or_else(|| format!("{name} 必须是布尔值"))
}

fn parse_one_of(value: &Value, name: &str, allowed: &[&str]) -> Result<String, String> {
    if let Some(text) = value.as_str() {
        if allowed.contains(&text) {
            return Ok(text.to_string());
        }
    }
    Err(format!("{name} 必须是 {} 之一", allowed.join(" | ")))
}

struct ModelKey {
    provider: String,
    model_id: String,
}

fn parse_fallback(value: &Value) -> Result<Option<ModelKey>, String> {
    if value.is_null() {
        return Ok(None);
    }
    let record = value.as_object().ok_or("model 必须是对象")?;
    let provider = parse_string(
        record.get("provider").unwrap_or(&Value::Null),
        "model.provider",
        200,
        false,
    )?;
    let model_id = parse_string(
        record.get("modelId").unwrap_or(&Value::Null),
        "model.modelId",
        500,
        false,
    )?;
    if provider.starts_with('-') {
        return Err("model.provider 不能以 - 开头".into());
    }
    Ok(Some(ModelKey { provider, model_id }))
}

fn choose_model(
    roles: Option<&serde_json::Map<String, Value>>,
    fallback: Option<&ModelKey>,
) -> String {
    let configured = |role: &str| {
        roles
            .and_then(|roles| roles.get(role))
            .and_then(Value::as_str)
            .is_some_and(|model| !model.is_empty())
    };
    match (roles, fallback) {
        (Some(_), Some(fallback)) if !configured("smol") && !configured("default") => {
            format!("{}/{}", fallback.provider, fallback.model_id)
        }
        _ => "@smol".into(),
    }
}

struct ParsedTarget {
    task_id: Option<String>,
    project_id: Option<String>,
    json: Value,
    key: String,
}

fn parse_target(value: &Value) -> Result<ParsedTarget, String> {
    let record = value.as_object().ok_or("target 必须是对象")?;
    match record.get("kind").and_then(Value::as_str) {
        Some("task") => {
            let task_id = parse_string(
                record.get("taskId").unwrap_or(&Value::Null),
                "taskId",
                200,
                false,
            )?;
            Ok(ParsedTarget {
                json: json!({ "kind": "task", "taskId": task_id.clone() }),
                key: format!("task:{task_id}"),
                task_id: Some(task_id),
                project_id: None,
            })
        }
        Some("draft") => {
            let project_id = match record.get("projectId") {
                Some(Value::Null) => None,
                Some(value) => Some(parse_string(value, "projectId", 200, false)?),
                None => return Err("projectId 必须是字符串".into()),
            };
            Ok(ParsedTarget {
                json: json!({ "kind": "draft", "projectId": project_id.clone() }),
                key: format!("draft:{}", project_id.clone().unwrap_or_default()),
                task_id: None,
                project_id,
            })
        }
        _ => Err("target.kind 必须是 task | draft 之一".into()),
    }
}

#[derive(Default)]
struct EnhanceOptions {
    request_id: Option<String>,
    style: Option<String>,
    custom_instruction: Option<String>,
    include_history: Option<bool>,
    include_git: Option<bool>,
}

fn parse_options(value: &Value) -> Result<EnhanceOptions, String> {
    if value.is_null() {
        return Ok(EnhanceOptions::default());
    }
    let record = value.as_object().ok_or("options 必须是对象")?;
    let mut options = EnhanceOptions::default();
    if let Some(value) = record.get("requestId") {
        options.request_id = Some(parse_string(
            value,
            "options.requestId",
            REQUEST_ID_MAX_CHARS,
            false,
        )?);
    }
    if let Some(value) = record.get("style") {
        options.style = Some(parse_one_of(value, "options.style", &STYLES)?);
    }
    if let Some(value) = record.get("customInstruction") {
        options.custom_instruction = Some(parse_string(
            value,
            "options.customInstruction",
            CUSTOM_MAX_CHARS,
            true,
        )?);
    }
    if let Some(value) = record.get("includeHistory") {
        options.include_history = Some(parse_boolean(value, "options.includeHistory")?);
    }
    if let Some(value) = record.get("includeGit") {
        options.include_git = Some(parse_boolean(value, "options.includeGit")?);
    }
    Ok(options)
}

fn target_env(state: &AppState, target: &ParsedTarget) -> Result<(String, Option<String>), String> {
    if let Some(task_id) = target.task_id.as_deref() {
        let pool = crate::commands::pool(state)?;
        let cwd = pool.task_cwd(task_id)?;
        let session_file = pool.session_file_of(task_id)?;
        return Ok((cwd, session_file));
    }
    let cwd = match target.project_id.as_deref() {
        Some(project_id) => crate::commands::pool(state)?.project_path(project_id)?,
        None => crate::features::omp_config::service_cwd(state)?
            .to_string_lossy()
            .into_owned(),
    };
    Ok((cwd, None))
}

/// 去掉终端转义序列（颜色、光标、OSC 标题/超链接），和 Electron 版 shared/ansi.ts 一致。
fn strip_ansi(text: &str) -> String {
    ANSI_RE.replace_all(text, "").into_owned()
}

fn strip_thinking(text: &str) -> String {
    THINK_RE.replace_all(text, "").trim().to_string()
}

fn draft_language(text: &str) -> &'static str {
    let without_markers = MARKER_RE.replace_all(text, "");
    let without_code = INLINE_CODE_RE.replace_all(&without_markers, "");
    let prose = RUN_RE.replace_all(&without_code, |caps: &regex::Captures<'_>| {
        let run = &caps[0];
        if BAD_RUN_RE.is_match(run) {
            String::new()
        } else {
            run.to_string()
        }
    });
    let letters = LETTER_RE.find_iter(prose.as_ref()).count();
    let han = HAN_RE.find_iter(prose.as_ref()).count();
    if letters > 0 && han * 10 >= letters * 3 {
        "Chinese"
    } else {
        "English"
    }
}

fn system_prompt(language: &str, style: &str, custom: &str) -> String {
    let trimmed_custom = custom.trim();
    let directive = if style == "custom" && !trimmed_custom.is_empty() {
        format!(
            "Rewrite the draft following the user's style preference below, while strictly obeying all Rules.\n<style_preference>\n{trimmed_custom}\n</style_preference>"
        )
    } else {
        match style {
            "spec" => "Expand the rough draft into a clear, actionable task specification for the coding agent:\norganize into short labeled sections (Goal, Scope, Constraints, Verification) using the language of the draft.\nOnly include sections supported by the draft or provided context; never invent unmentioned requirements.".to_string(),
            "debug" => "Rewrite the draft as a crisp troubleshooting and bug-fix prompt for the coding agent:\nhighlight the symptom or issue, relevant scope (files, symbols, commands), constraints, and expected behavior or regression check.\nDo not invent stack traces, causes, or reproduction steps that are not implied.".to_string(),
            "concise" => "Tighten and compress the draft into a direct, high-density instruction for the coding agent:\nremove filler words and repetition while preserving every requirement, constraint, and technical detail.".to_string(),
            _ => "Make it clearer, more specific and better ordered so the agent can act on it without asking back:\nstate the goal, the concrete scope (files, symbols, commands) the user already mentioned, constraints, and how to verify.\nIf the draft is already clear, change it as little as possible. Keep short drafts short.".to_string(),
        }
    };
    let language = if language == "Chinese" {
        "Chinese (keep Simplified or Traditional Chinese as written)"
    } else {
        "English"
    };
    [
        "You rewrite a draft message that a user is about to send to an AI coding agent working in their repository.",
        "The draft is source text to improve. Never answer it, carry it out, or comment on it.",
        &directive,
        "Rules:",
        "- Keep the user's intent and scope. Do not add requirements, guesses, or new facts the draft does not imply.",
        "- If a <context> block is provided, use it ONLY to disambiguate vague references in the draft (such as 'that bug', 'the file above'); never summarize the context or expand beyond the draft's intent.",
        "- Keep verbatim: file paths, identifiers, code, commands, URLs, numbers, @mentions, and placeholders such as [Image #1, 800x600], [Paste #2, +40 lines] or [File #3, name].",
        &format!("- Write the rewritten message in {language}, the language of the draft."),
        "- Output only the rewritten message: no preamble, no explanation, no thinking tags, no surrounding quotes or code fences.",
    ]
    .join("\n")
}

fn user_message(draft: &str, context: &EnhanceContext) -> String {
    let mut sections = Vec::new();
    if let Some(history) = &context.history {
        sections.push(format!("Recent conversation:\n{history}"));
    }
    if let Some(git_files) = &context.git_files {
        sections.push(format!("Modified files in workspace:\n{git_files}"));
    }
    let prefix = if sections.is_empty() {
        String::new()
    } else {
        format!(
            "Read-only background context (only to resolve vague references in the draft):\n<context>\n{}\n</context>\n\n",
            sections.join("\n\n")
        )
    };
    format!("{prefix}Draft to rewrite (do not answer it):\n<draft>\n{draft}\n</draft>\n")
}

fn enhance_args(model: &str, system: &str) -> Vec<String> {
    vec![
        "-p".into(),
        "--no-session".into(),
        "--tools=".into(),
        "--no-lsp".into(),
        "--no-skills".into(),
        "--no-rules".into(),
        "--no-context-files".into(),
        "--no-title".into(),
        "--model".into(),
        model.into(),
        "--system-prompt".into(),
        system.into(),
    ]
}

fn clean_output(stdout: &str) -> String {
    let stripped = strip_ansi(stdout);
    let normalized = stripped.replace("\r\n", "\n");
    let mut text = strip_thinking(normalized.trim());
    if let Some(captures) = FENCED_RE.captures(&text) {
        text = captures
            .get(1)
            .map(|inner| inner.as_str().trim().to_string())
            .unwrap_or_default();
    }
    if let Some(captures) = DRAFT_BLOCK_RE.captures(&text) {
        text = captures
            .get(1)
            .map(|inner| inner.as_str().trim().to_string())
            .unwrap_or_default();
    }
    for (open, close) in [("\"", "\""), ("'", "'"), ("“", "”"), ("「", "」")] {
        if text.starts_with(open) && text.ends_with(close) && text.len() >= open.len() + close.len()
        {
            let inner = &text[open.len()..text.len() - close.len()];
            if !inner.contains(open) && !inner.contains(close) {
                text = inner.trim().to_string();
            }
            break;
        }
    }
    text
}

fn clean_streaming_preview(raw: &str) -> String {
    let mut text = strip_ansi(raw).replace("\r\n", "\n");
    text = THINK_RE.replace_all(&text, "").into_owned();
    if let Some(open) = THINK_OPEN_RE.find(&text) {
        text.truncate(open.start());
    }
    let mut text = text.trim_start().to_string();
    if text.starts_with("```") {
        if let Some(at) = text.find('\n') {
            text = text[at + 1..].to_string();
        }
    }
    if let Some(rest) = text.strip_prefix("<draft>") {
        text = rest.strip_prefix('\n').unwrap_or(rest).to_string();
    }
    if let Some(rest) = text.strip_suffix("```") {
        if let Some(before) = rest.strip_suffix('\n') {
            text = before.to_string();
        }
    }
    if let Some(rest) = text.strip_suffix("</draft>") {
        if let Some(before) = rest.strip_suffix('\n') {
            text = before.to_string();
        }
    }
    while text.ends_with('\n') {
        text.pop();
    }
    text
}

fn draft_markers(text: &str) -> Vec<String> {
    MARKER_RE
        .find_iter(text)
        .map(|marker| marker.as_str().to_string())
        .collect()
}

fn missing_markers(draft: &str, result: &str) -> bool {
    let mut left = draft_markers(result);
    for marker in draft_markers(draft) {
        if let Some(at) = left.iter().position(|candidate| candidate == &marker) {
            left.remove(at);
        } else {
            return true;
        }
    }
    false
}

fn error_line(stderr: &str) -> String {
    let cleaned = strip_ansi(stderr);
    let lines: Vec<&str> = cleaned
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && *line != "Working...")
        .collect();
    let picked = lines
        .iter()
        .find(|line| ERROR_RE.is_match(line))
        .or_else(|| lines.last())
        .copied()
        .unwrap_or_default();
    truncate_utf16(picked, 500).to_string()
}

#[derive(Default)]
struct EnhanceContext {
    history: Option<String>,
    git_files: Option<String>,
}

struct TurnMessage {
    id: String,
    parent_id: Option<String>,
    role: Option<&'static str>,
    text: String,
}

fn extract_text_content(content: Option<&Value>) -> String {
    match content {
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

fn condense_message(raw: &str, limit: usize) -> String {
    let without_thinking = CONDENSE_THINK_RE.replace_all(raw, "");
    let compressed = CODE_BLOCK_RE.replace_all(&without_thinking, |caps: &regex::Captures<'_>| {
        if utf16_len(&caps[0]) > 160 {
            "[code block]".to_string()
        } else {
            caps[0].to_string()
        }
    });
    let normalized = compressed.replace("\r\n", "\n");
    let collapsed = BLANK_LINES_RE.replace_all(&normalized, "\n\n");
    let cleaned = collapsed.trim();
    if utf16_len(cleaned) <= limit {
        cleaned.to_string()
    } else {
        format!("{}…", truncate_utf16(cleaned, limit).trim_end())
    }
}

fn format_recent(items: &[TurnMessage]) -> Option<String> {
    let last = items.len().checked_sub(1)?;
    let mut by_id: HashMap<&str, usize> = HashMap::new();
    for (index, item) in items.iter().enumerate() {
        by_id.insert(item.id.as_str(), index);
    }
    let mut picked: Vec<(&'static str, String)> = Vec::new();
    let mut seen: HashSet<&str> = HashSet::new();
    let mut user_turns = 0usize;
    let mut cursor = Some(last);
    while let Some(index) = cursor {
        let item = &items[index];
        if !seen.insert(item.id.as_str()) {
            break;
        }
        if let Some(role) = item.role {
            if !item.text.is_empty() {
                // 同一轮里连续多条 assistant 只留最新的一条（最终回复）。
                let previous_assistant = picked
                    .last()
                    .map(|(role, _)| *role == "assistant")
                    .unwrap_or(false);
                if !(role == "assistant" && previous_assistant) {
                    picked.push((role, item.text.clone()));
                }
                if role == "user" {
                    user_turns += 1;
                    if user_turns >= MAX_RECENT_TURNS {
                        break;
                    }
                }
            }
        }
        cursor = item
            .parent_id
            .as_deref()
            .and_then(|parent| by_id.get(parent).copied());
    }
    if picked.is_empty() {
        return None;
    }
    picked.reverse();
    let lines: Vec<String> = picked
        .into_iter()
        .map(|(role, text)| {
            format!(
                "{}: {text}",
                if role == "user" { "User" } else { "Assistant" }
            )
        })
        .collect();
    let mut joined = lines.join("\n");
    if utf16_len(&joined) > MAX_HISTORY_CHARS {
        joined = format!("{}…", truncate_utf16(&joined, MAX_HISTORY_CHARS).trim_end());
    }
    Some(joined)
}

fn read_recent_turns(session_file: Option<&str>) -> Option<String> {
    let path = session_file?;
    let text = std::fs::read_to_string(path).ok()?;
    let mut items = Vec::new();
    for line in text.split('\n') {
        if line.trim().is_empty() {
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let Some(entry) = value.as_object() else {
            continue;
        };
        let kind = entry.get("type").and_then(Value::as_str);
        if matches!(kind, Some("session" | "title")) {
            continue;
        }
        let Some(id) = entry.get("id").and_then(Value::as_str) else {
            continue;
        };
        let parent_id = entry
            .get("parentId")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let Some(message) = entry.get("message").and_then(Value::as_object) else {
            items.push(TurnMessage {
                id: id.to_string(),
                parent_id,
                role: None,
                text: String::new(),
            });
            continue;
        };
        if kind != Some("message") {
            items.push(TurnMessage {
                id: id.to_string(),
                parent_id,
                role: None,
                text: String::new(),
            });
            continue;
        }
        match message.get("role").and_then(Value::as_str) {
            Some("user") if message.get("attribution").and_then(Value::as_str) != Some("agent") => {
                let text = condense_message(
                    &extract_text_content(message.get("content")),
                    MAX_USER_CHARS,
                );
                items.push(TurnMessage {
                    id: id.to_string(),
                    parent_id,
                    role: (!text.is_empty()).then_some("user"),
                    text,
                });
            }
            Some("assistant") => {
                let text = condense_message(
                    &extract_text_content(message.get("content")),
                    MAX_ASSISTANT_CHARS,
                );
                items.push(TurnMessage {
                    id: id.to_string(),
                    parent_id,
                    role: (!text.is_empty()).then_some("assistant"),
                    text,
                });
            }
            _ => items.push(TurnMessage {
                id: id.to_string(),
                parent_id,
                role: None,
                text: String::new(),
            }),
        }
    }
    format_recent(&items)
}

fn after_fields(entry: &str, count: usize) -> String {
    let mut from = 0usize;
    let mut index = None;
    for _ in 0..count {
        match entry[from..].find(' ') {
            Some(offset) => {
                let at = from + offset;
                index = Some(at);
                from = at + 1;
            }
            None => {
                index = None;
                break;
            }
        }
    }
    match index {
        Some(at) => entry[at + 1..].to_string(),
        None => String::new(),
    }
}

fn status_tag(staged: Option<u8>, unstaged: Option<u8>) -> char {
    // 和 status.ts 的 statusTag 一样：未暂存优先，其次暂存；T/M 等都画成 M。
    let code = match unstaged {
        Some(code) if code != b'.' => Some(code),
        _ => staged.filter(|code| *code != b'.'),
    };
    match code {
        Some(b'A') => 'A',
        Some(b'D') => 'D',
        Some(b'R') => 'R',
        Some(b'C') => 'C',
        Some(b'U') => 'U',
        Some(b'?') => '?',
        _ => 'M',
    }
}

fn parse_changed_files(text: &str) -> Vec<(String, char)> {
    let mut files = Vec::new();
    let mut parts = text.split('\0');
    while let Some(entry) = parts.next() {
        if entry.is_empty() || entry.starts_with("# ") {
            continue;
        }
        let bytes = entry.as_bytes();
        if entry.starts_with("1 ") {
            files.push((
                after_fields(entry, 8),
                status_tag(bytes.get(2).copied(), bytes.get(3).copied()),
            ));
        } else if entry.starts_with("2 ") {
            // 重命名/复制：原路径是下一段，这里只要新路径。
            let path = after_fields(entry, 9);
            let _old_path = parts.next();
            files.push((
                path,
                status_tag(bytes.get(2).copied(), bytes.get(3).copied()),
            ));
        } else if entry.starts_with("u ") {
            files.push((after_fields(entry, 10), 'U'));
        } else if entry.starts_with("? ") {
            files.push((entry[2..].to_string(), '?'));
        }
    }
    files
}

fn format_changed_files(files: &[(String, char)]) -> Option<String> {
    if files.is_empty() {
        return None;
    }
    let mut lines: Vec<String> = Vec::new();
    let mut chars = 0usize;
    for (path, tag) in files.iter().take(MAX_GIT_FILES) {
        let line = format!("{tag} {path}");
        let length = utf16_len(&line) + 1;
        if chars + length > MAX_GIT_CHARS && !lines.is_empty() {
            break;
        }
        lines.push(line);
        chars += length;
    }
    if files.len() > lines.len() {
        lines.push(format!("... (+{} more)", files.len() - lines.len()));
    }
    Some(lines.join("\n"))
}

fn read_changed_files(cwd: &str) -> Option<String> {
    use crate::features::git::exec::{find_repo, git, RepoLookup};
    let root = match find_repo(cwd) {
        Ok(RepoLookup::Ok { root }) => root,
        _ => return None,
    };
    let raw = git(
        &root,
        &[
            "status",
            "--porcelain=v2",
            "-z",
            "--branch",
            "--untracked-files=all",
        ],
    )
    .ok()?;
    let text = String::from_utf8_lossy(&raw);
    format_changed_files(&parse_changed_files(&text))
}

fn build_enhance_context(
    session_file: Option<&str>,
    cwd: &str,
    include_history: bool,
    include_git: bool,
) -> EnhanceContext {
    EnhanceContext {
        history: if include_history {
            read_recent_turns(session_file)
        } else {
            None
        },
        git_files: if include_git {
            read_changed_files(cwd)
        } else {
            None
        },
    }
}

pub fn cancel(state: &AppState, target: &Value) -> Result<(), String> {
    let target = parse_target(target)?;
    if let Some(flag) = state.enhance_cancels.lock().get(&target.key) {
        flag.store(true, Ordering::SeqCst);
    }
    Ok(())
}

/// 应用退出时取消全部进行中的优化（lib.rs 的退出链调用）。
pub fn cancel_all(state: &AppState) {
    for flag in state.enhance_cancels.lock().values() {
        flag.store(true, Ordering::SeqCst);
    }
}

struct ResolvedRequest {
    target: ParsedTarget,
    draft: String,
    fallback: Option<ModelKey>,
    style: String,
    custom_instruction: String,
    include_history: bool,
    include_git: bool,
    request_id: String,
}

pub fn enhance(
    app: &tauri::AppHandle,
    state: &AppState,
    target: &Value,
    draft: &Value,
    fallback: &Value,
    options: &Value,
) -> Result<Value, String> {
    let parsed_target = parse_target(target)?;
    let draft = parse_string(draft, "text", MAX_CHARS, false)?;
    let fallback = parse_fallback(fallback)?;
    let options = parse_options(options)?;
    let saved = state.settings.get().prompt_enhance;
    let style = options.style.unwrap_or(saved.style);
    let custom_instruction = options
        .custom_instruction
        .unwrap_or(saved.custom_instruction);
    let include_history =
        options.include_history.unwrap_or(saved.include_history) && parsed_target.task_id.is_some();
    let include_git = options.include_git.unwrap_or(saved.include_git);
    let request = ResolvedRequest {
        target: parsed_target,
        draft,
        fallback,
        style,
        custom_instruction,
        include_history,
        include_git,
        request_id: options.request_id.unwrap_or_default(),
    };
    let key = request.target.key.clone();
    let flag = Arc::new(AtomicBool::new(false));
    {
        // 同一个输入框再发起时先取消上一次。
        let mut cancels = state.enhance_cancels.lock();
        if let Some(previous) = cancels.insert(key.clone(), Arc::clone(&flag)) {
            previous.store(true, Ordering::SeqCst);
        }
    }
    let outcome = run_request(app, state, &request, &flag);
    {
        // 期间可能已有新请求占了同一个键：只移除自己的标志。
        let mut cancels = state.enhance_cancels.lock();
        if cancels
            .get(&key)
            .is_some_and(|current| Arc::ptr_eq(current, &flag))
        {
            cancels.remove(&key);
        }
    }
    outcome
}

fn run_request(
    app: &tauri::AppHandle,
    state: &AppState,
    request: &ResolvedRequest,
    flag: &Arc<AtomicBool>,
) -> Result<Value, String> {
    let (cwd, session_file) = target_env(state, &request.target)?;
    // 未打包的测试可以指向假 omp；坏 JSON 直接报错，不退回真实 omp。
    let (omp, prefix) = match crate::omp::test_command_override("STUDIO_TEST_ENHANCE_OMP")? {
        Some(over) => (over.command, over.args),
        None => (
            crate::features::omp_config::omp_ready(state)?.path,
            Vec::new(),
        ),
    };
    let roles_value =
        match crate::features::omp_config::model_roles::read_model_roles(state, Some(cwd.as_str()))
        {
            Ok(value) => Some(value),
            Err(error) => {
                log::warn!("prompt enhance: model roles unreadable: {error}");
                None
            }
        };
    let roles = roles_value.as_ref().and_then(Value::as_object);
    let model = choose_model(roles, request.fallback.as_ref());
    let context = build_enhance_context(
        session_file.as_deref(),
        &cwd,
        request.include_history,
        request.include_git,
    );
    if flag.load(Ordering::SeqCst) {
        return Ok(json!({ "kind": "cancelled" }));
    }
    let system = system_prompt(
        draft_language(&request.draft),
        &request.style,
        &request.custom_instruction,
    );
    let mut args = prefix;
    args.extend(enhance_args(&model, &system));
    let input = user_message(&request.draft, &context);
    let output = run_streaming(
        app,
        &request.target.json,
        &request.request_id,
        &omp,
        &args,
        &cwd,
        &input,
        flag,
    );
    let (code, stdout, stderr) = match output {
        Ok(output) => output,
        Err(error) if error == "cancelled" => return Ok(json!({ "kind": "cancelled" })),
        Err(error) if error == "timed out" => {
            return Ok(json!({ "kind": "failed", "message": "omp timed out" }))
        }
        Err(error) => return Err(error),
    };
    let stdout = String::from_utf8_lossy(&stdout);

    if code != 0 {
        let combined = format!("{stderr}\n{stdout}");
        if combined.to_lowercase().contains("no model available")
            || combined.to_lowercase().contains("no api key")
        {
            return Ok(json!({ "kind": "no_model" }));
        }
        let message = error_line(&stderr);
        return Ok(json!({
            "kind": "failed",
            "message": if message.is_empty() { format!("omp exited with code {code}") } else { message },
        }));
    }
    let text = clean_output(&stdout);
    if text.is_empty() {
        return Ok(json!({ "kind": "failed", "message": "omp returned no text" }));
    }
    if missing_markers(&request.draft, &text) {
        return Ok(json!({ "kind": "markers_lost" }));
    }
    Ok(json!({ "kind": "enhanced", "text": text }))
}

/// 跨 chunk 的 UTF-8 增量解码：不完整的尾字节留到下一次，坏字节换成替换符。
#[derive(Default)]
struct Utf8Stream {
    pending: Vec<u8>,
}

impl Utf8Stream {
    fn push(&mut self, bytes: &[u8]) -> String {
        self.pending.extend_from_slice(bytes);
        let mut out = String::new();
        loop {
            match std::str::from_utf8(&self.pending) {
                Ok(text) => {
                    out.push_str(text);
                    self.pending.clear();
                    break;
                }
                Err(error) => {
                    let valid = error.valid_up_to();
                    if valid > 0 {
                        if let Ok(text) = std::str::from_utf8(&self.pending[..valid]) {
                            out.push_str(text);
                        }
                    }
                    match error.error_len() {
                        Some(length) => {
                            out.push('\u{fffd}');
                            self.pending.drain(..valid + length);
                        }
                        None => {
                            self.pending.drain(..valid);
                            break;
                        }
                    }
                }
            }
        }
        out
    }

    fn finish(&mut self) -> String {
        let text = String::from_utf8_lossy(&self.pending).into_owned();
        self.pending.clear();
        text
    }
}

fn emit_stream(app: &tauri::AppHandle, target: &Value, request_id: &str, text: &str) {
    crate::events::emit(
        app,
        "promptEnhanceStream",
        json!({ "target": target, "requestId": request_id, "text": text }),
    );
}

fn terminate(child: &mut std::process::Child) {
    crate::tsp::session::kill_tree(child.id());
    let _ = child.kill();
    let _ = child.wait();
}

fn run_streaming(
    app: &tauri::AppHandle,
    target: &Value,
    request_id: &str,
    program: &str,
    args: &[String],
    cwd: &str,
    input: &str,
    cancel: &AtomicBool,
) -> Result<(i32, Vec<u8>, String), String> {
    if cancel.load(Ordering::SeqCst) {
        return Err("cancelled".into());
    }
    crate::startup_gate::spawns_ready();
    let mut command = Command::new(program);
    command
        .args(args)
        .current_dir(cwd)
        .env("PI_AUTO_QA", "0")
        .env("OMP_MCP_TIMEOUT_MS", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // 自己的进程组：看门狗按组收尾，不会连带 studio 自己。
        command.process_group(0);
    }
    let mut child = command
        .spawn()
        .map_err(|error| format!("failed to start omp: {error}"))?;
    // 和别的 omp 子进程一样归 studio 的 Job：主进程被强杀时随它退出。
    let _job = crate::tsp::session::assign_to_own_job(child.id());
    if let Some(mut stdin) = child.stdin.take() {
        let input = input.as_bytes().to_vec();
        std::thread::spawn(move || {
            let _ = stdin.write_all(&input);
        });
    }
    let stdout = child.stdout.take();
    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    std::thread::spawn(move || {
        let Some(mut stream) = stdout else { return };
        let mut chunk = [0u8; 8192];
        loop {
            match stream.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(read) => {
                    if tx.send(chunk[..read].to_vec()).is_err() {
                        break;
                    }
                }
            }
        }
    });
    let stderr = child.stderr.take();
    let stderr_thread = std::thread::spawn(move || {
        let mut text = String::new();
        if let Some(mut stream) = stderr {
            let mut chunk = [0u8; 8192];
            loop {
                match stream.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(read) => text.push_str(&String::from_utf8_lossy(&chunk[..read])),
                }
            }
        }
        text
    });

    let deadline = Instant::now() + TIMEOUT;
    let mut raw = Vec::new();
    let mut decoder = Utf8Stream::default();
    let mut stream_text = String::new();
    let mut last_candidate = String::new();
    let mut last_emitted = String::new();
    let mut pending: Option<String> = None;
    let mut last_sent: Option<Instant> = None;
    let mut stdout_done = false;

    loop {
        if cancel.load(Ordering::SeqCst) {
            terminate(&mut child);
            return Err("cancelled".into());
        }
        if !stdout_done {
            match rx.recv_timeout(Duration::from_millis(20)) {
                Ok(chunk) => {
                    raw.extend_from_slice(&chunk);
                    stream_text.push_str(&decoder.push(&chunk));
                    if !request_id.is_empty() {
                        let preview = clean_streaming_preview(&stream_text);
                        if !preview.is_empty() && preview != last_candidate {
                            last_candidate = preview.clone();
                            let due = last_sent.map_or(true, |at| at.elapsed() >= STREAM_THROTTLE);
                            if due {
                                emit_stream(app, target, request_id, &preview);
                                last_sent = Some(Instant::now());
                                last_emitted = preview;
                                pending = None;
                            } else {
                                pending = Some(preview);
                            }
                        }
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    stdout_done = true;
                    let tail = decoder.finish();
                    stream_text.push_str(&tail);
                }
            }
        } else {
            std::thread::sleep(Duration::from_millis(20));
        }
        if pending.is_some() && last_sent.map_or(true, |at| at.elapsed() >= STREAM_THROTTLE) {
            let preview = pending.take().unwrap_or_default();
            emit_stream(app, target, request_id, &preview);
            last_sent = Some(Instant::now());
            last_emitted = preview;
        }
        if Instant::now() >= deadline {
            terminate(&mut child);
            return Err("timed out".into());
        }
        match child.try_wait() {
            Ok(Some(_)) => {
                if !stdout_done {
                    // 进程退出后再收一会管道，避免丢掉最后一段。
                    let drain_deadline = Instant::now() + Duration::from_secs(2);
                    loop {
                        match rx.recv_timeout(Duration::from_millis(20)) {
                            Ok(chunk) => {
                                raw.extend_from_slice(&chunk);
                                stream_text.push_str(&decoder.push(&chunk));
                            }
                            Err(mpsc::RecvTimeoutError::Timeout) => {
                                if Instant::now() >= drain_deadline {
                                    break;
                                }
                            }
                            Err(mpsc::RecvTimeoutError::Disconnected) => break,
                        }
                    }
                }
                let tail = decoder.finish();
                stream_text.push_str(&tail);
                if !request_id.is_empty() {
                    let preview = clean_streaming_preview(&stream_text);
                    if !preview.is_empty() && preview != last_emitted {
                        emit_stream(app, target, request_id, &preview);
                    }
                }
                break;
            }
            Ok(None) => {}
            Err(_) => break,
        }
    }

    let status = child.wait().map_err(|error| error.to_string())?;
    let stderr = stderr_thread.join().unwrap_or_default();
    Ok((status.code().unwrap_or(-1), raw, stderr))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_model_output() {
        assert_eq!(clean_output("  ```\nhello\n```\n"), "hello");
        assert_eq!(clean_output("“hello”"), "hello");
        assert_eq!(clean_output("A<THINK>hidden</THINK>  hello  "), "Ahello");
        assert_eq!(
            clean_output("\u{1b}]0;title\u{7}\u{1b}[31mhello\u{1b}[0m"),
            "hello"
        );
        // 不成对的 <thinkx> 不是参考版认的思考块。
        assert_eq!(
            clean_output("<thinkx></thinkx>hello"),
            "<thinkx></thinkx>hello"
        );
    }

    #[test]
    fn detects_language_and_markers() {
        assert_eq!(draft_language("修复登录问题"), "Chinese");
        assert_eq!(draft_language("fix the login bug"), "English");
        assert_eq!(
            draft_language("看 src/main/index.ts 里的 createWindow"),
            "Chinese"
        );
        assert!(missing_markers("a [Image #1, 2x2]", "b"));
        assert!(!missing_markers("a [Image #1, 2x2]", "a [Image #1, 2x2]"));
        assert!(!missing_markers("a [Image #0]", "a [Image #0]"));
        assert_eq!(draft_markers("[Image #2, 3x3] [File #3, a.txt]").len(), 2);
    }

    #[test]
    fn recent_turns_follow_branch_and_dedupe_assistant() {
        let items = vec![
            TurnMessage {
                id: "u1".into(),
                parent_id: None,
                role: Some("user"),
                text: "hi".into(),
            },
            TurnMessage {
                id: "a1".into(),
                parent_id: Some("u1".into()),
                role: Some("assistant"),
                text: "hello".into(),
            },
            TurnMessage {
                id: "a2".into(),
                parent_id: Some("a1".into()),
                role: Some("assistant"),
                text: "final".into(),
            },
            TurnMessage {
                id: "u2".into(),
                parent_id: Some("a2".into()),
                role: Some("user"),
                text: "q2".into(),
            },
            TurnMessage {
                id: "a3".into(),
                parent_id: Some("u2".into()),
                role: Some("assistant"),
                text: "ok".into(),
            },
        ];
        assert_eq!(
            format_recent(&items).unwrap(),
            "User: hi\nAssistant: final\nUser: q2\nAssistant: ok"
        );
    }
}
