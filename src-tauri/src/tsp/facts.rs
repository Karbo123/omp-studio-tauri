// 从 TSP 文档推出的任务事实：待办 HUD、输入框模式 / 扩展状态、上下文自动压缩。
// 对应 Electron 版 shared/tsp/todos.ts、composer-facts.ts、context-compaction.ts 里主进程用到的部分。
use serde_json::{json, Map, Value};

use super::composer::find_composer_card;
use super::document::{find_node, live_surfaces, plain_text, strip_icon_glyphs, tree_nodes, TspDocument};

const TODO_HUD_ROLE: &str = "omp.hud.todo";
const FACT_ROLE: &str = "omp.composer.fact";
const CONTEXT_ROLE: &str = "omp.composer.context";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ComposerFacts {
    pub composer: bool,
    pub mode: Option<Value>,
    pub ext_statuses: Vec<String>,
    pub compaction: Option<Value>,
}

fn plain(value: Option<&Value>) -> String {
    let Some(value) = value else {
        return String::new();
    };
    if let Some(text) = value.as_str() {
        return text.to_string();
    }
    value
        .as_array()
        .map(|spans| {
            spans
                .iter()
                .filter_map(|span| span.get("t").and_then(Value::as_str))
                .collect::<String>()
        })
        .unwrap_or_default()
}

fn strip_phase_numeral(title: &str) -> String {
    let mut rest = title;
    let prefix: String = rest.chars().take_while(|ch| "IVXLCDM".contains(*ch)).collect();
    if !prefix.is_empty() {
        rest = &rest[prefix.len()..];
        if let Some(after) = rest.strip_prefix(". ") {
            return after.to_string();
        }
    }
    title.to_string()
}

fn todo_status(value: &str) -> Option<&'static str> {
    match value {
        "pending" | "blocked" => Some("pending"),
        "active" => Some("in_progress"),
        "done" => Some("completed"),
        "dropped" => Some("abandoned"),
        _ => None,
    }
}

fn phases_of(phases: Option<&Value>) -> Vec<Value> {
    let Some(items) = phases.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for phase in items {
        let Some(phase) = phase.as_object() else {
            continue;
        };
        let Some(tasks) = phase.get("items").and_then(Value::as_array) else {
            continue;
        };
        let mut converted = Vec::new();
        for task in tasks {
            let Some(task) = task.as_object() else {
                continue;
            };
            let Some(status) = task
                .get("status")
                .and_then(Value::as_str)
                .and_then(todo_status)
            else {
                continue;
            };
            let note = plain(task.get("note"));
            let mut item = Map::new();
            item.insert("content".into(), Value::String(plain(task.get("text"))));
            item.insert("status".into(), Value::String(status.into()));
            if !note.is_empty() {
                item.insert("notes".into(), json!([note]));
            }
            converted.push(Value::Object(item));
        }
        out.push(json!({
            "name": strip_phase_numeral(&plain(phase.get("title"))),
            "tasks": converted,
        }));
    }
    out
}

/// dock 里的待办 HUD；没有（还没写过 / 已被 omp 清理）返回空数组。
pub fn todo_phases(doc: &TspDocument) -> Vec<Value> {
    let mut found = None;
    for surface in live_surfaces(doc) {
        for node in tree_nodes(surface, &surface.id) {
            if node.k == "checklist" && node.role() == Some(TODO_HUD_ROLE) {
                found = node.p.get("phases");
            }
        }
    }
    phases_of(found)
}

fn percent_of(value: Option<&Value>) -> Option<f64> {
    let value = value?.as_f64()?;
    if !value.is_finite() {
        return None;
    }
    Some((value.clamp(0.0, 1.0) * 1000.0).round() / 10.0)
}

fn parse_compaction(props: &Map<String, Value>) -> Option<Value> {
    let mut auto = None;
    let mut summary_starts = None;
    if let Some(marks) = props.get("marks").and_then(Value::as_array) {
        for mark in marks {
            match mark.get("icon").and_then(Value::as_str) {
                Some("context.compaction") => auto = percent_of(mark.get("at")),
                Some("context.speculation") => summary_starts = percent_of(mark.get("at")),
                _ => {}
            }
        }
    }
    let title = props.get("title").and_then(Value::as_str).unwrap_or_default();
    if auto.is_none() {
        if let Some(rest) = title.strip_prefix("Auto-compact at ") {
            if let Some(number) = rest.strip_suffix('%') {
                auto = number.trim().parse::<f64>().ok();
            }
        }
    }
    let auto = auto?;
    let summary = if title.lines().any(|line| line.trim() == "Compaction summary in progress") {
        Some("running")
    } else if title.lines().any(|line| line.trim() == "Compaction summary ready") {
        Some("ready")
    } else {
        None
    };
    Some(json!({
        "autoAtPercent": auto,
        "summaryStartsAtPercent": summary_starts,
        "summary": summary,
    }))
}

fn parse_loop(text: &str) -> Option<Value> {
    let rest = text.strip_prefix("Loop: ").or_else(|| text.strip_prefix("Loop "))?;
    let (state, rest) = if let Some(rest) = rest.strip_prefix("running") {
        ("running", rest)
    } else if let Some(rest) = rest.strip_prefix("paused") {
        ("paused", rest)
    } else if let Some(rest) = rest.strip_prefix("next prompt repeats") {
        ("waiting", rest)
    } else {
        return None;
    };
    let rest = rest.trim();
    let condition = rest.find(" until: ").map(|index| (true, rest[index + 8..].to_string()))
        .or_else(|| rest.find(" while: ").map(|index| (false, rest[index + 8..].to_string())));
    let limit_text = condition
        .as_ref()
        .and_then(|(_, command)| rest.strip_suffix(command.as_str()))
        .map(str::trim)
        .unwrap_or(rest);
    let limit = if let Some((left, right)) = limit_text.split_once('/') {
        match (left.trim().parse::<u64>(), right.trim().parse::<u64>()) {
            (Ok(remaining), Ok(initial)) => Some(json!({
                "kind": "iterations", "remaining": remaining, "initial": initial,
            })),
            _ => None,
        }
    } else if let Some(number) = limit_text.strip_suffix(" left") {
        let mut seconds = 0u64;
        for part in number.split_whitespace() {
            if let Some(hours) = part.strip_suffix('h') {
                seconds += hours.parse::<u64>().ok()? * 3600;
            } else if let Some(minutes) = part.strip_suffix('m') {
                seconds += minutes.parse::<u64>().ok()? * 60;
            } else if let Some(seconds_part) = part.strip_suffix('s') {
                seconds += seconds_part.parse::<u64>().ok()?;
            }
        }
        Some(json!({ "kind": "duration", "secondsLeft": seconds }))
    } else {
        None
    };
    Some(json!({
        "kind": "loop",
        "state": state,
        "limit": limit,
        "condition": condition.map(|(until, command)| json!({ "until": until, "command": command })),
    }))
}

fn parse_mode(text: &str) -> Option<Value> {
    let text = text.trim();
    match text {
        "Plan" => Some(json!({ "kind": "plan", "paused": false })),
        "Plan (paused)" => Some(json!({ "kind": "plan", "paused": true })),
        "Prewalk" => Some(json!({ "kind": "prewalk" })),
        "Vibe" => Some(json!({ "kind": "vibe" })),
        _ => parse_loop(text),
    }
}

/// 输入框卡片和状态区里主进程要记住的事实；卡片不在时沿用上一次的值（调用方保留旧值）。
pub fn composer_facts(doc: &TspDocument) -> ComposerFacts {
    let mut facts = ComposerFacts::default();
    let Some((surface, card)) = find_composer_card(doc) else {
        return facts;
    };
    facts.composer = true;
    for node in tree_nodes(surface, &card.id) {
        let role = node.role();
        if role == Some(CONTEXT_ROLE) {
            facts.compaction = parse_compaction(&node.p);
            continue;
        }
        if role != Some(FACT_ROLE) || node.k != "seg" {
            continue;
        }
        let segment = node.id.rsplit('/').next().unwrap_or_default();
        if segment == "mode" {
            facts.mode = parse_mode(&plain_text(node));
        } else if segment
            .strip_prefix("hook-")
            .is_some_and(|number| !number.is_empty() && number.chars().all(|ch| ch.is_ascii_digit()))
        {
            let text = strip_icon_glyphs(&plain_text(node));
            if !text.is_empty() {
                facts.ext_statuses.push(text);
            }
        }
    }
    facts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_todo_statuses_and_strips_numerals() {
        let phases = json!([{
            "title": "II. Build",
            "items": [
                { "text": "write", "status": "active" },
                { "text": "ship", "status": "done", "note": [{ "t": "after tests" }] },
                { "text": "skip", "status": "weird" }
            ]
        }]);
        let out = phases_of(Some(&phases));
        assert_eq!(out[0]["name"], "Build");
        assert_eq!(out[0]["tasks"][0]["status"], "in_progress");
        assert_eq!(out[0]["tasks"][1]["status"], "completed");
        assert_eq!(out[0]["tasks"][1]["notes"][0], "after tests");
        assert_eq!(out[0]["tasks"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn parses_modes_and_compaction() {
        assert_eq!(parse_mode("Plan (paused)").unwrap()["paused"], true);
        assert_eq!(parse_mode("Loop: running 2/5").unwrap()["kind"], "loop");
        let compaction = parse_compaction(&serde_json::from_value(json!({
            "marks": [{ "at": 0.818, "icon": "context.speculation" }],
            "title": "Auto-compact at 90%"
        })).unwrap()).unwrap();
        assert_eq!(compaction["autoAtPercent"], 90.0);
        assert_eq!(compaction["summaryStartsAtPercent"], 81.8);
    }
}
