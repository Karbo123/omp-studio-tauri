// 提示词优化：用 `omp -p` 跑一次一次性模型调用改写草稿；只发草稿、风格和用户勾选的轻量上下文。
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};

use crate::state::AppState;

const TIMEOUT: Duration = Duration::from_secs(90);
const MAX_CHARS: usize = 32_000;

fn target_key(target: &Value) -> Result<String, String> {
    match target.get("kind").and_then(Value::as_str) {
        Some("task") => Ok(format!(
            "task:{}",
            target.get("taskId").and_then(Value::as_str).ok_or("target.taskId must be a string")?
        )),
        Some("draft") => Ok(format!(
            "draft:{}",
            target.get("projectId").and_then(Value::as_str).unwrap_or("")
        )),
        _ => Err("target.kind must be task or draft".into()),
    }
}

fn target_cwd(state: &AppState, target: &Value) -> Result<String, String> {
    match target.get("kind").and_then(Value::as_str) {
        Some("task") => {
            let task_id = target.get("taskId").and_then(Value::as_str).ok_or("target.taskId must be a string")?;
            crate::commands::pool(state)?.task_cwd(task_id)
        }
        Some("draft") => match target.get("projectId").and_then(Value::as_str) {
            Some(project_id) => crate::commands::pool(state)?.project_path(project_id),
            None => Ok(state.paths.chats_dir.to_string_lossy().into_owned()),
        },
        _ => Err("target.kind must be task or draft".into()),
    }
}

fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\u{1b}' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for next in chars.by_ref() {
                    if ('@'..='~').contains(&next) {
                        break;
                    }
                }
            }
            continue;
        }
        out.push(ch);
    }
    out
}

fn strip_thinking(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    loop {
        let lower = rest.to_lowercase();
        let Some(start) = lower.find("<think") else {
            out.push_str(rest);
            break;
        };
        out.push_str(&rest[..start]);
        let Some(close) = lower[start..].find("</think") else {
            break;
        };
        let after_close = start + close;
        let Some(gt) = rest[after_close..].find('>') else {
            break;
        };
        rest = &rest[after_close + gt + 1..];
    }
    out.trim().to_string()
}

fn clean_output(stdout: &str) -> String {
    let mut text = strip_thinking(&strip_ansi(stdout).replace("\r\n", "\n").trim().to_string());
    if text.starts_with("```") {
        if let Some(start) = text.find('\n') {
            if text.trim_end().ends_with("```") {
                text = text[start + 1..].trim_end_matches("```").trim().to_string();
            }
        }
    }
    if text.starts_with("<draft>") && text.trim_end().ends_with("</draft>") {
        text = text
            .trim_start_matches("<draft>")
            .trim_end_matches("</draft>")
            .trim()
            .to_string();
    }
    for (open, close) in [("\"", "\""), ("'", "'"), ("“", "”"), ("「", "」")] {
        if text.starts_with(open) && text.ends_with(close) && text.len() >= open.len() + close.len() {
            let inner = &text[open.len()..text.len() - close.len()];
            if !inner.contains(open) && !inner.contains(close) {
                text = inner.trim().to_string();
            }
            break;
        }
    }
    text
}

fn draft_language(text: &str) -> &'static str {
    let mut prose = String::new();
    let mut in_code = false;
    for ch in text.chars() {
        if ch == '`' {
            in_code = !in_code;
            continue;
        }
        if !in_code {
            prose.push(ch);
        }
    }
    // 去掉附件占位符，避免英文技术词把中文草稿判成英文。
    while let (Some(start), Some(end)) = (prose.find('['), prose.find(']')) {
        if end > start {
            let inner = &prose[start + 1..end];
            if inner.starts_with("Image #") || inner.starts_with("Paste #") || inner.starts_with("File #") {
                prose.replace_range(start..=end, "");
                continue;
            }
        }
        break;
    }
    let mut letters = 0usize;
    let mut han = 0usize;
    for word in prose.split_whitespace() {
        if word.contains(['/', '.', '_', '\\', '@', ':', '`']) || word.chars().any(|ch| ch.is_ascii_digit()) {
            continue;
        }
        for ch in word.chars().filter(|ch| ch.is_alphabetic()) {
            letters += 1;
            if ('\u{4e00}'..='\u{9fff}').contains(&ch) {
                han += 1;
            }
        }
    }
    if letters > 0 && han * 10 >= letters * 3 {
        "Chinese"
    } else {
        "English"
    }
}

fn system_prompt(language: &str, style: &str, custom: &str) -> String {
    let directive = if style == "custom" && !custom.trim().is_empty() {
        format!(
            "Rewrite the draft following the user's style preference below, while strictly obeying all Rules.\n<style_preference>\n{}\n</style_preference>",
            custom.trim()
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
        "- Keep verbatim: file paths, identifiers, code, commands, URLs, numbers, @mentions, and placeholders such as [Image #1, 800x600], [Paste #2, +40 lines] or [File #3, name].",
        &format!("- Write the rewritten message in {language}, the language of the draft."),
        "- Output only the rewritten message: no preamble, no explanation, no thinking tags, no surrounding quotes or code fences.",
    ]
    .join("\n")
}

fn user_message(draft: &str) -> String {
    format!("Draft to rewrite (do not answer it):\n<draft>\n{draft}\n</draft>\n")
}

fn markers(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find('[') {
        let Some(end) = rest[start..].find(']').map(|at| at + start) else {
            break;
        };
        let marker = &rest[start..=end];
        if marker.starts_with("[Image #") || marker.starts_with("[Paste #") || marker.starts_with("[File #") {
            out.push(marker.to_string());
        }
        rest = &rest[end + 1..];
    }
    out
}

fn missing_markers(draft: &str, result: &str) -> bool {
    let mut left = markers(result);
    for marker in markers(draft) {
        if let Some(at) = left.iter().position(|candidate| candidate == &marker) {
            left.remove(at);
        } else {
            return true;
        }
    }
    false
}

fn error_line(stderr: &str) -> String {
    let lines: Vec<String> = strip_ansi(stderr)
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && *line != "Working...")
        .map(str::to_string)
        .collect();
    let picked = lines
        .iter()
        .find(|line| line.to_lowercase().starts_with("error:") || line.to_lowercase().starts_with("agent error:"))
        .or(lines.last())
        .cloned()
        .unwrap_or_default();
    picked.chars().take(500).collect()
}

pub fn cancel(state: &AppState, target: &Value) -> Result<(), String> {
    let key = target_key(target)?;
    if let Some(flag) = state.enhance_cancels.lock().get(&key) {
        flag.store(true, Ordering::SeqCst);
    }
    Ok(())
}

pub fn enhance(state: &AppState, target: &Value, draft: &Value, options: &Value) -> Result<Value, String> {
    let draft = draft.as_str().ok_or("text must be a string")?;
    if draft.chars().count() > MAX_CHARS {
        return Err("text is too long".into());
    }
    let key = target_key(target)?;
    let cwd = target_cwd(state, target)?;
    let style = options.get("style").and_then(Value::as_str).unwrap_or("polish");
    if !matches!(style, "polish" | "spec" | "debug" | "concise" | "custom") {
        return Err("options.style is not a known style".into());
    }
    let custom = options.get("customInstruction").and_then(Value::as_str).unwrap_or("");
    let language = draft_language(draft);
    let system = system_prompt(language, style, custom);
    let omp = state
        .omp
        .read()
        .get("path")
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| "omp was not found on PATH".to_string())?;
    let flag = Arc::new(AtomicBool::new(false));
    state.enhance_cancels.lock().insert(key.clone(), Arc::clone(&flag));
    let output = crate::features::git::exec::run(crate::features::git::exec::RunOptions {
        program: &omp,
        args: vec![
            "-p".into(),
            "--no-session".into(),
            "--tools=".into(),
            "--no-lsp".into(),
            "--no-skills".into(),
            "--no-rules".into(),
            "--no-context-files".into(),
            "--no-title".into(),
            "--model".into(),
            "@smol".into(),
            "--system-prompt".into(),
            system,
        ],
        cwd: Some(&cwd),
        env: vec![("PI_AUTO_QA".into(), "0".into()), ("OMP_MCP_TIMEOUT_MS".into(), "1".into())],
        input: Some(user_message(draft).into_bytes()),
        timeout: TIMEOUT,
        stdout_cap: 1024 * 1024,
        cancel: Some(&flag),
    });
    state.enhance_cancels.lock().remove(&key);
    let output = match output {
        Ok(output) => output,
        Err(crate::features::git::exec::RunError::Cancelled) => return Ok(json!({ "kind": "cancelled" })),
        Err(crate::features::git::exec::RunError::TimedOut(_)) => {
            return Ok(json!({ "kind": "failed", "message": "omp timed out" }))
        }
        Err(error) => return Err(error.message()),
    };
    let stdout = String::from_utf8_lossy(&output.stdout);
    if output.code != 0 {
        let combined = format!("{}\n{}", output.stderr, stdout);
        if combined.to_lowercase().contains("no model available") || combined.to_lowercase().contains("no api key") {
            return Ok(json!({ "kind": "no_model" }));
        }
        let message = error_line(&output.stderr);
        return Ok(json!({
            "kind": "failed",
            "message": if message.is_empty() { format!("omp exited with code {}", output.code) } else { message },
        }));
    }
    let text = clean_output(&stdout);
    if text.is_empty() {
        return Ok(json!({ "kind": "failed", "message": "omp returned no text" }));
    }
    if missing_markers(draft, &text) {
        return Ok(json!({ "kind": "markers_lost" }));
    }
    Ok(json!({ "kind": "enhanced", "text": text }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_model_output() {
        assert_eq!(clean_output("  ```\nhello\n```\n"), "hello");
        assert_eq!(clean_output("“hello”"), "hello");
        assert_eq!(clean_output("<thinkx></thinkx>hello"), "hello");
    }

    #[test]
    fn detects_language_and_markers() {
        assert_eq!(draft_language("修复登录问题"), "Chinese");
        assert_eq!(draft_language("fix the login bug"), "English");
        assert!(missing_markers("a [Image #1, 2x2]", "b"));
        assert!(!missing_markers("a [Image #1, 2x2]", "a [Image #1, 2x2]"));
    }
}
