// TSP 任务的目标模式（omp `/goal`）：输入框卡片的事实行 + 会话文件的 mode_change 记录 -> TaskState.goal。
// 事实行只给状态和用量；目标文字、id、时长在会话文件里（只读）。
use std::io::{Read, Seek, SeekFrom};
use std::sync::Mutex;

use serde_json::{json, Value};

use super::composer::find_composer_card;
use super::document::{plain_text, tree_nodes, TspDocument};

const FACT_ROLE: &str = "omp.composer.fact";
const TAIL_BYTES: u64 = 256 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub struct GoalFact {
    pub status: String,
    pub used_label: String,
    pub budget_label: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GoalRecord {
    pub id: String,
    pub objective: String,
    pub status: String,
    pub tokens_used: f64,
    pub token_budget: Option<f64>,
    pub time_used_seconds: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GoalSession {
    pub record: Option<GoalRecord>,
    pub cleared: bool,
}

impl GoalSession {
    /// 还挂着的目标记录：`cleared`（已用 `/goal` 清掉）和已完成 / 已放弃的记录都不能拿来填目标文字和时长。
    pub fn live_record(&self) -> Option<&GoalRecord> {
        if self.cleared {
            return None;
        }
        self.record
            .as_ref()
            .filter(|record| record.status != "complete" && record.status != "dropped")
    }

    /// 最后一次目标是完成（`/goal` 完成时 omp 写一条 `status: "complete"` 的记录，事实行随后消失）。
    pub fn completed_record(&self) -> Option<&GoalRecord> {
        self.record
            .as_ref()
            .filter(|record| record.status == "complete")
    }
}

/// omp 写"完成"记录和事实行消失几乎同时：隔这么久再读会话文件。
pub const GOAL_COMPLETE_SETTLE_MS: u64 = 400;

/// 目标完成的去重：同一个目标只通知一次（`TaskNotice { kind: "goal_complete" }`）。
#[derive(Default)]
pub struct GoalCompletionTracker {
    completed_id: Mutex<Option<String>>,
}

impl GoalCompletionTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// 事实行从有到无之后调用（先等 `GOAL_COMPLETE_SETTLE_MS`）：最后一条记录是新的 complete 时返回它的 id。
    pub fn check(&self, file: &str) -> Option<String> {
        let state = read_goal_session(file)?;
        let record = state.completed_record()?;
        let mut completed = self
            .completed_id
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if completed.as_deref() == Some(record.id.as_str()) {
            return None;
        }
        *completed = Some(record.id.clone());
        Some(record.id.clone())
    }

    /// 新进程 / 进程退出：目标是会话里的东西，从头读。
    pub fn reset(&self) {
        *self
            .completed_id
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = None;
    }
}

/// 输入框卡片上的目标事实；`None` = 卡片不在文档里（不知道，沿用上次），`Some(None)` = 卡片在、没有目标。
pub fn derive_goal_fact(doc: &TspDocument) -> Option<Option<GoalFact>> {
    let (surface, card) = find_composer_card(doc)?;
    let node = tree_nodes(surface, &card.id)
        .into_iter()
        .find(|node| node.role() == Some(FACT_ROLE) && node.id.ends_with("/mode"));
    let Some(node) = node else {
        return Some(None);
    };
    let text = plain_text(node).trim().to_string();
    // `^Goal\b`：词边界，扩展写的 "Goalkeeper" 之类的状态不算目标。
    let Some(rest) = text.strip_prefix("Goal") else {
        return Some(None);
    };
    if rest
        .chars()
        .next()
        .is_some_and(|ch| ch.is_ascii_alphanumeric() || ch == '_')
    {
        return Some(None);
    }
    Some(parse_goal_fact(&text, &node.p))
}

fn parse_goal_fact(text: &str, props: &serde_json::Map<String, Value>) -> Option<GoalFact> {
    let rest = text.strip_prefix("Goal")?.trim();
    let mut parts = rest.split('/').map(str::trim);
    let used = parts.next().unwrap_or_default().to_string();
    let budget = parts
        .next()
        .filter(|budget| !budget.is_empty())
        .map(str::to_owned);
    let icon = props
        .get("icon")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let status = match icon {
        "pause" => "paused",
        "warning" => "budget-limited",
        _ => "active",
    };
    Some(GoalFact {
        status: status.into(),
        used_label: used,
        budget_label: budget,
    })
}

pub fn parse_token_label(label: &str) -> Option<f64> {
    let label = label.trim();
    let (number, multiplier) = match label.chars().last()? {
        'K' | 'k' => (&label[..label.len() - 1], 1e3),
        'M' | 'm' => (&label[..label.len() - 1], 1e6),
        'B' | 'b' => (&label[..label.len() - 1], 1e9),
        _ => (label, 1.0),
    };
    // omp 的缩写：`\d+(\.\d+)?`，不接受符号、指数、小数点结尾。
    if number.is_empty() || number.starts_with('.') || number.ends_with('.') {
        return None;
    }
    let mut dot = false;
    for ch in number.chars() {
        if ch == '.' {
            if dot {
                return None;
            }
            dot = true;
        } else if !ch.is_ascii_digit() {
            return None;
        }
    }
    let value: f64 = number.parse().ok()?;
    value.is_finite().then(|| (value * multiplier).round())
}

pub fn parse_goal_session(text: &str) -> GoalSession {
    let mut state = GoalSession {
        record: None,
        cleared: false,
    };
    for line in text.lines() {
        if !line.contains("\"mode_change\"") {
            continue;
        }
        let Ok(entry) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if entry.get("type").and_then(Value::as_str) != Some("mode_change") {
            continue;
        }
        match entry
            .get("mode")
            .and_then(Value::as_str)
            .unwrap_or_default()
        {
            "none" => state.cleared = true,
            "goal" | "goal_paused" => {
                let Some(record) = entry
                    .get("data")
                    .and_then(|data| data.get("goal"))
                    .and_then(record_from)
                else {
                    continue;
                };
                state.record = Some(record);
                state.cleared = false;
            }
            _ => {}
        }
    }
    state
}

fn record_from(value: &Value) -> Option<GoalRecord> {
    let id = value.get("id")?.as_str()?.to_string();
    let objective = value.get("objective")?.as_str()?.to_string();
    let status = value.get("status")?.as_str()?.to_string();
    if !["active", "paused", "budget-limited", "complete", "dropped"].contains(&status.as_str()) {
        return None;
    }
    let number = |key: &str| {
        value
            .get(key)
            .and_then(Value::as_f64)
            .filter(|number| number.is_finite())
            .unwrap_or(0.0)
    };
    Some(GoalRecord {
        id,
        objective,
        status,
        tokens_used: number("tokensUsed"),
        token_budget: value
            .get("tokenBudget")
            .and_then(Value::as_f64)
            .filter(|number| number.is_finite()),
        time_used_seconds: number("timeUsedSeconds"),
    })
}

/// 读会话文件尾部（目标记录每 1–2 秒追加一条，单条 < 2 KB）。文件不存在 / 读失败为 None。
pub fn read_goal_session(file: &str) -> Option<GoalSession> {
    let mut handle = std::fs::File::open(file).ok()?;
    let size = handle.metadata().ok()?.len();
    let length = size.min(TAIL_BYTES);
    handle.seek(SeekFrom::Start(size - length)).ok()?;
    let mut buffer = vec![0; length as usize];
    handle.read_exact(&mut buffer).ok()?;
    Some(parse_goal_session(&String::from_utf8_lossy(&buffer)))
}

pub fn task_goal_from_fact(fact: &GoalFact, record: Option<&GoalRecord>, fallback: &str) -> Value {
    let live = record.filter(|record| record.status != "complete" && record.status != "dropped");
    let used = parse_token_label(&fact.used_label);
    let budget = fact.budget_label.as_deref().and_then(parse_token_label);
    json!({
        "id": live.map(|record| record.id.clone()).unwrap_or_else(|| "tsp".into()),
        "objective": live.map(|record| record.objective.clone()).unwrap_or_else(|| fallback.to_string()),
        "status": fact.status,
        "tokensUsed": used.or(live.map(|record| record.tokens_used)).unwrap_or(0.0),
        "tokenBudget": fact.budget_label.as_ref().map(|_| budget.or(live.and_then(|record| record.token_budget))).unwrap_or(None),
        "timeUsedSeconds": live.map(|record| record.time_used_seconds).unwrap_or(0.0),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_labels() {
        assert_eq!(parse_token_label("443"), Some(443.0));
        assert_eq!(parse_token_label("1.2K"), Some(1200.0));
        assert_eq!(parse_token_label("1.5M"), Some(1_500_000.0));
        assert_eq!(parse_token_label("x"), None);
    }

    #[test]
    fn parses_session_tail() {
        let text = concat!(
            "{\"type\":\"mode_change\",\"mode\":\"goal\",\"data\":{\"goal\":{\"id\":\"g1\",\"objective\":\"do it\",\"status\":\"active\",\"tokensUsed\":12,\"tokenBudget\":100,\"timeUsedSeconds\":3}}}\n",
            "{\"type\":\"mode_change\",\"mode\":\"none\"}\n",
            "{\"type\":\"mode_change\",\"mode\":\"goal_paused\",\"data\":{\"goal\":{\"id\":\"g2\",\"objective\":\"later\",\"status\":\"paused\"}}}\n"
        );
        let state = parse_goal_session(text);
        assert!(!state.cleared);
        let record = state.record.unwrap();
        assert_eq!(record.id, "g2");
        assert_eq!(record.status, "paused");
        assert_eq!(record.token_budget, None);
    }

    #[test]
    fn ignores_cleared_and_finished_records() {
        let mut session = GoalSession {
            record: Some(GoalRecord {
                id: "g".into(),
                objective: "ship".into(),
                status: "active".into(),
                tokens_used: 1.0,
                token_budget: None,
                time_used_seconds: 1.0,
            }),
            cleared: false,
        };
        assert!(session.live_record().is_some());
        session.cleared = true;
        assert!(session.live_record().is_none());
        session.cleared = false;
        session.record.as_mut().unwrap().status = "complete".into();
        assert!(session.live_record().is_none());
        assert_eq!(
            session.completed_record().map(|record| record.id.as_str()),
            Some("g")
        );
    }

    #[test]
    fn merges_fact_and_record() {
        let fact = GoalFact {
            status: "active".into(),
            used_label: "1.2K".into(),
            budget_label: Some("1.5K".into()),
        };
        let record = GoalRecord {
            id: "g".into(),
            objective: "ship".into(),
            status: "active".into(),
            tokens_used: 1.0,
            token_budget: Some(2.0),
            time_used_seconds: 5.0,
        };
        let goal = task_goal_from_fact(&fact, Some(&record), "");
        assert_eq!(goal["objective"], "ship");
        assert_eq!(goal["tokensUsed"], 1200.0);
        assert_eq!(goal["tokenBudget"], 1500.0);
        assert_eq!(goal["timeUsedSeconds"], 5.0);
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct GoalDropPrompt {
    pub sf: String,
    pub id: String,
    pub yes: String,
}

/// `/goal drop` 打开的确认选择器（"Drop goal?"，Yes / No）。
pub fn find_goal_drop_prompt(doc: &TspDocument) -> Option<GoalDropPrompt> {
    use super::document::{find_node, live_surfaces};
    for surface in live_surfaces(doc) {
        if !surface.nodes.contains_key("layer") {
            continue;
        }
        let Some(picker) = find_node(surface, "layer", |node| {
            node.k == "picker"
                && node
                    .p
                    .get("title")
                    .and_then(Value::as_str)
                    .is_some_and(|title| {
                        title
                            .to_lowercase()
                            .strip_prefix("drop goal")
                            .is_some_and(|rest| {
                                rest.chars()
                                    .next()
                                    .is_none_or(|ch| !(ch.is_ascii_alphanumeric() || ch == '_'))
                            })
                    })
        }) else {
            continue;
        };
        let Some(items) = picker.p.get("items").and_then(Value::as_array) else {
            continue;
        };
        for item in items {
            let Some(id) = item.get("id").and_then(Value::as_str) else {
                continue;
            };
            let label = item
                .get("label")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if label.eq_ignore_ascii_case("yes") {
                return Some(GoalDropPrompt {
                    sf: surface.id.clone(),
                    id: picker.id.clone(),
                    yes: id.to_string(),
                });
            }
        }
    }
    None
}

#[cfg(test)]
mod fixture_tests {
    use super::*;
    use crate::tsp::document::{DocMessage, TspDocument};

    fn replay(jsonl: &str, lines: usize) -> TspDocument {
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

    const BUDGET: &str = include_str!("../../../fixtures/tsp/goal-budget.jsonl");
    const DROP: &str = include_str!("../../../fixtures/tsp/goal-drop.jsonl");

    #[test]
    fn reads_goal_fact_from_budget_fixture() {
        let document = replay(BUDGET, 90);
        let fact = derive_goal_fact(&document).flatten().expect("goal fact");
        assert_eq!(fact.used_label, "2.1K");
        assert_eq!(fact.budget_label.as_deref(), Some("1.5K"));
        assert_eq!(fact.status, "budget-limited");
    }

    #[test]
    fn reads_drop_prompt_from_fixture() {
        let document = replay(DROP, 25);
        let prompt = find_goal_drop_prompt(&document).expect("drop prompt");
        assert_eq!(prompt.yes, "0");
        assert_eq!(prompt.sf, "s:1");
    }
}
