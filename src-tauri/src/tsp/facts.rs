// 从 TSP 文档推出的任务事实：待办 HUD、输入框模式 / 扩展状态、上下文自动压缩。
// 对应 Electron 版 shared/tsp/todos.ts、composer-facts.ts、context-compaction.ts 里主进程用到的部分。
use serde_json::{json, Map, Value};

use super::composer::find_composer_card;
use super::document::{live_surfaces, plain_text, strip_icon_glyphs, tree_nodes, TspDocument};

const TODO_HUD_ROLE: &str = "omp.hud.todo";
const FACT_ROLE: &str = "omp.composer.fact";
const CONTEXT_ROLE: &str = "omp.composer.context";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ComposerFacts {
    pub composer: bool,
    /// 这一帧里看到了输入框卡片的上下文 meter。没有时 auto-compact 信息沿用上一次（和 TS 的 undefined 保留一致）。
    pub context: bool,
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
    let prefix_len: usize = title
        .chars()
        .take_while(|ch| "IVXLCDM".contains(*ch))
        .map(char::len_utf8)
        .sum();
    if prefix_len == 0 {
        return title.to_string();
    }
    let Some(rest) = title[prefix_len..].strip_prefix('.') else {
        return title.to_string();
    };
    if !rest.starts_with(char::is_whitespace) {
        return title.to_string();
    }
    rest.trim_start().to_string()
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
    let title = props
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if auto.is_none() {
        // 没有 marks 时标题里的 "Auto-compact at 90%" 也行（整数或小数，独占一行）。
        for line in title.lines() {
            let Some(rest) = line.strip_prefix("Auto-compact at ") else {
                continue;
            };
            let Some(number) = rest.strip_suffix('%') else {
                continue;
            };
            if number.is_empty() || !number.chars().all(|ch| ch.is_ascii_digit() || ch == '.') {
                continue;
            }
            if number.split('.').count() > 2 || number.starts_with('.') || number.ends_with('.') {
                continue;
            }
            if let Ok(value) = number.parse::<f64>() {
                auto = Some(value);
                break;
            }
        }
    }
    let auto = auto?;
    let summary = if title
        .lines()
        .any(|line| line == "Compaction summary in progress")
    {
        Some("running")
    } else if title.lines().any(|line| line == "Compaction summary ready") {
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

/// `^(?:(\d+)h)?(?:(\d+)m)?(?:(\d+)s)? left$` 里的一个单位；不是数字开头 / 单位不对为 None。
fn take_duration_unit<'a>(text: &'a str, unit: char) -> Option<(u64, &'a str)> {
    let digits_end = text
        .find(|ch: char| !ch.is_ascii_digit())
        .unwrap_or(text.len());
    if digits_end == 0 {
        return None;
    }
    let rest = text[digits_end..].strip_prefix(unit)?;
    let value = text[..digits_end].parse::<u64>().ok()?;
    Some((value, rest))
}

fn parse_loop_limit(text: &str) -> Option<Value> {
    if let Some((left, right)) = text.split_once('/') {
        let digits = |part: &str| !part.is_empty() && part.chars().all(|ch| ch.is_ascii_digit());
        if digits(left) && digits(right) {
            if let (Ok(remaining), Ok(initial)) = (left.parse::<u64>(), right.parse::<u64>()) {
                return Some(json!({
                    "kind": "iterations", "remaining": remaining, "initial": initial,
                }));
            }
        }
        return None;
    }
    let number = text.strip_suffix(" left")?;
    let (hours, rest) = take_duration_unit(number, 'h').unwrap_or((0, number));
    let (minutes, rest) = take_duration_unit(rest, 'm').unwrap_or((0, rest));
    let (seconds, rest) = take_duration_unit(rest, 's').unwrap_or((0, rest));
    if !rest.is_empty() {
        return None;
    }
    if hours == 0 && minutes == 0 && seconds == 0 && !number.chars().any(|ch| ch.is_ascii_digit()) {
        return None;
    }
    Some(json!({
        "kind": "duration",
        "secondsLeft": hours * 3600 + minutes * 60 + seconds,
    }))
}

fn parse_loop(text: &str) -> Option<Value> {
    let rest = text
        .strip_prefix("Loop: ")
        .or_else(|| text.strip_prefix("Loop "))?;
    let states = ["running", "paused", "next prompt repeats"];
    let (state, rest) = states.iter().find_map(|state| {
        if rest == *state {
            return Some((*state, ""));
        }
        rest.strip_prefix(state)
            .and_then(|tail| tail.strip_prefix(' '))
            .map(|tail| (*state, tail))
    })?;
    let state = if state == "next prompt repeats" {
        "waiting"
    } else {
        state
    };
    // `(?:^|\s)(until|while): (.*)$`：最早的一个条件，命令一直到行尾。
    let mut condition = None;
    let mut boundaries = vec![0usize];
    boundaries.extend(
        rest.char_indices()
            .filter(|(_, ch)| ch.is_whitespace())
            .map(|(index, ch)| index + ch.len_utf8()),
    );
    for index in boundaries {
        if index > rest.len() {
            continue;
        }
        if let Some(command) = rest[index..].strip_prefix("until: ") {
            condition = Some((true, index, command.to_string()));
            break;
        }
        if let Some(command) = rest[index..].strip_prefix("while: ") {
            condition = Some((false, index, command.to_string()));
            break;
        }
    }
    let limit_text = match &condition {
        Some((_, index, _)) => rest[..*index].trim(),
        None => rest.trim(),
    };
    let limit = if limit_text.is_empty() {
        None
    } else {
        parse_loop_limit(limit_text)
    };
    Some(json!({
        "kind": "loop",
        "state": state,
        "limit": limit,
        "condition": condition.map(|(until, _, command)| json!({ "until": until, "command": command })),
    }))
}

#[cfg(test)]
fn parse_mode(text: &str) -> Option<Value> {
    parse_mode_with_icon(text, None)
}

/// 和 `shared/tsp/composer-facts.ts parseModeText` 对齐：`Goal <已用>[/<预算>]` 也算一种模式（图标决定状态）。
/// 目标模式的细节由 `goal.rs` 从别的来源合并；这里保留事实形状，模式命令的"前后是否变了"才能跨目标模式判断。
fn parse_mode_with_icon(text: &str, icon: Option<&str>) -> Option<Value> {
    let text = text.trim();
    let mode = match text {
        "Plan" => Some(json!({ "kind": "plan", "paused": false })),
        "Plan (paused)" => Some(json!({ "kind": "plan", "paused": true })),
        "Prewalk" => Some(json!({ "kind": "prewalk" })),
        "Vibe" => Some(json!({ "kind": "vibe" })),
        _ => None,
    };
    if mode.is_some() {
        return mode;
    }
    if let Some(rest) = text.strip_prefix("Goal").filter(|rest| {
        rest.chars()
            .next()
            .is_none_or(|ch| !ch.is_alphanumeric() && ch != '_')
    }) {
        let mut parts = rest.trim().splitn(2, '/');
        let used = parts.next().unwrap_or_default().trim().to_string();
        let budget = parts
            .next()
            .map(str::trim)
            .filter(|budget| !budget.is_empty())
            .map(str::to_string);
        let status = match icon {
            Some("pause") => "paused",
            Some("warning") => "budget-limited",
            _ => "active",
        };
        return Some(json!({
            "kind": "goal",
            "fact": { "status": status, "usedLabel": used, "budgetLabel": budget },
        }));
    }
    parse_loop(text)
}

/// 模式命令（`/plan` `/plan-review` `/vibe` `/loop`）；它们是切换，发之前要知道现在是什么模式。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModeOp {
    Plan,
    PlanReview,
    Vibe,
    LoopStart,
    LoopStop,
}

fn mode_kind(mode: Option<&Value>) -> Option<&str> {
    mode.and_then(|mode| mode.get("kind"))
        .and_then(Value::as_str)
}

/// 发之前就知道不该发的原因（英文，直接当错误显示）；可以发为 None。
pub fn mode_command_blocker(op: ModeOp, before: Option<&Value>) -> Option<&'static str> {
    if op == ModeOp::LoopStart && mode_kind(before) == Some("loop") {
        return Some("loop mode is already on");
    }
    if op == ModeOp::LoopStop && mode_kind(before) != Some("loop") {
        return Some("loop mode is not on");
    }
    None
}

/// 命令生效了：模式变成预期的样子，或 omp 为它弹出了确认 / 评审弹窗（那是在等用户，不算失败）。
pub fn mode_command_done(
    op: ModeOp,
    before: Option<&Value>,
    now: Option<&Value>,
    modal_open: bool,
) -> bool {
    match op {
        ModeOp::PlanReview => modal_open,
        ModeOp::LoopStart => mode_kind(now) == Some("loop"),
        ModeOp::LoopStop => mode_kind(now) != Some("loop"),
        ModeOp::Plan | ModeOp::Vibe => modal_open || before != now,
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
            facts.context = true;
            facts.compaction = parse_compaction(&node.p);
            continue;
        }
        if role != Some(FACT_ROLE) || node.k != "seg" {
            continue;
        }
        let segment = node.id.rsplit('/').next().unwrap_or_default();
        if segment == "mode" {
            facts.mode = parse_mode_with_icon(
                &plain_text(node),
                node.p.get("icon").and_then(Value::as_str),
            );
        } else if segment.strip_prefix("hook-").is_some_and(|number| {
            !number.is_empty() && number.chars().all(|ch| ch.is_ascii_digit())
        }) {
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
        let compaction = parse_compaction(
            &serde_json::from_value(json!({
                "marks": [{ "at": 0.818, "icon": "context.speculation" }],
                "title": "Auto-compact at 90%"
            }))
            .unwrap(),
        )
        .unwrap();
        assert_eq!(compaction["autoAtPercent"], 90.0);
        assert_eq!(compaction["summaryStartsAtPercent"], 81.8);
    }

    #[test]
    fn parses_loop_limits_and_conditions() {
        let limit = |text: &str| parse_mode(text).unwrap()["limit"].clone();
        assert_eq!(limit("Loop: running 2/5")["kind"], "iterations");
        assert_eq!(limit("Loop: running 1h30m left")["secondsLeft"], 5400);
        assert_eq!(limit("Loop: running 45s left")["secondsLeft"], 45);
        assert_eq!(limit("Loop: running"), Value::Null);
        // 没有 limit 的条件（until / while 在开头）也要认出来。
        let mode = parse_mode("Loop: running until: npm test").unwrap();
        assert_eq!(mode["limit"], Value::Null);
        assert_eq!(
            mode["condition"],
            json!({ "until": true, "command": "npm test" })
        );
        let mode = parse_mode("Loop: paused while: make -q").unwrap();
        assert_eq!(mode["state"], "paused");
        assert_eq!(
            mode["condition"],
            json!({ "until": false, "command": "make -q" })
        );
        // 带 limit 的条件：limit 不能被命令的尾巴污染。
        let mode = parse_mode("Loop: running 2/5 until: npm test").unwrap();
        assert_eq!(mode["limit"]["remaining"], 2);
        assert_eq!(mode["limit"]["initial"], 5);
        assert_eq!(mode["condition"]["command"], "npm test");
        // omp 的 "next prompt repeats" 是等待状态。
        assert_eq!(
            parse_mode("Loop: next prompt repeats 1/3").unwrap()["state"],
            "waiting"
        );
    }

    #[test]
    fn parses_multiline_compaction_titles() {
        let props: Map<String, Value> = serde_json::from_value(json!({
            "title": "Context 12% used\n64K of 500K tokens\nAuto-compact at 92.5%\nCompaction summary ready"
        })).unwrap();
        let compaction = parse_compaction(&props).expect("compaction");
        assert_eq!(compaction["autoAtPercent"], 92.5);
        assert_eq!(compaction["summary"], "ready");
        let props: Map<String, Value> = serde_json::from_value(json!({
            "title": "Auto-compact at 90%\nCompaction summary in progress"
        }))
        .unwrap();
        assert_eq!(parse_compaction(&props).unwrap()["summary"], "running");
    }

    #[test]
    fn strips_phase_numerals_with_any_whitespace() {
        assert_eq!(strip_phase_numeral("II. Build"), "Build");
        assert_eq!(strip_phase_numeral("II.\t Build"), "Build");
        assert_eq!(strip_phase_numeral("II.Build"), "II.Build");
        assert_eq!(strip_phase_numeral("Build"), "Build");
    }

    #[test]
    fn parses_goal_mode_facts() {
        let goal = parse_mode_with_icon("Goal 1.2K/2.0K", Some("pause")).expect("goal");
        assert_eq!(goal["kind"], "goal");
        assert_eq!(goal["fact"]["status"], "paused");
        assert_eq!(goal["fact"]["usedLabel"], "1.2K");
        assert_eq!(goal["fact"]["budgetLabel"], "2.0K");
        let active = parse_mode_with_icon("Goal 1.2K", Some("warning")).expect("goal");
        assert_eq!(active["fact"]["status"], "budget-limited");
        assert_eq!(active["fact"]["budgetLabel"], Value::Null);
        assert!(parse_mode_with_icon("Goalpost", None).is_none());
        // 目标模式是模式事实，但界面上的 composerMode 不显示它（runner 过滤 goal）。
        assert_eq!(parse_mode("Goal 1.2K").expect("goal")["kind"], "goal");
    }

    #[test]
    fn guards_mode_commands() {
        let plan = json!({ "kind": "plan", "paused": false });
        let loop_mode = json!({ "kind": "loop" });
        assert_eq!(
            mode_command_blocker(ModeOp::LoopStart, Some(&loop_mode)),
            Some("loop mode is already on")
        );
        assert_eq!(
            mode_command_blocker(ModeOp::LoopStop, Some(&plan)),
            Some("loop mode is not on")
        );
        assert!(mode_command_blocker(ModeOp::LoopStart, Some(&plan)).is_none());
        assert!(mode_command_done(
            ModeOp::Plan,
            Some(&plan),
            Some(&json!({ "kind": "plan", "paused": true })),
            false
        ));
        assert!(mode_command_done(
            ModeOp::PlanReview,
            Some(&plan),
            Some(&plan),
            true
        ));
        assert!(!mode_command_done(
            ModeOp::Plan,
            Some(&plan),
            Some(&plan),
            false
        ));
        assert!(mode_command_done(
            ModeOp::LoopStop,
            Some(&loop_mode),
            None,
            false
        ));
    }
}
