// Agent Hub 的文档读取：打开胶囊、picker、聚焦行。角色和文字是 omp 自己的命名，集中在这里。
use std::collections::HashSet;

use serde_json::{Map, Value};

use super::document::{find_node, live_surfaces, tree_nodes, DocNode, TspDocument};

pub const HUB_OPEN_ACTION: &str = "agents.open";
pub const HUB_ACTION_KILL: &str = "kill";
pub const HUB_ACTION_REVIVE: &str = "revive";
pub const HUB_TAB_AGENTS: &str = "agents";
pub const HUB_SLASH: &str = "/hub";
pub const FOCUS_ROLE: &str = "omp.composer.focus";
pub const FOCUS_EXIT_ROLE: &str = "omp.composer.exit";

#[derive(Clone, Debug, PartialEq)]
pub struct HubPicker {
    pub sf: String,
    pub id: String,
    pub items: Vec<String>,
    pub selected: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct HubTarget {
    pub sf: String,
    pub id: String,
    pub act: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct HubFocus {
    pub sf: String,
    pub title: String,
    pub exit: Option<HubTarget>,
}

fn action_click(node: &DocNode) -> Option<&str> {
    node.p
        .get("actions")
        .and_then(Value::as_object)
        .and_then(|actions| actions.get("click"))
        .and_then(Value::as_str)
}

pub fn find_hub_opener(doc: &TspDocument) -> Option<HubTarget> {
    for surface in live_surfaces(doc) {
        for node in tree_nodes(surface, &surface.id) {
            if action_click(node) == Some(HUB_OPEN_ACTION) {
                return Some(HubTarget {
                    sf: surface.id.clone(),
                    id: node.id.clone(),
                    act: HUB_OPEN_ACTION.into(),
                });
            }
        }
    }
    None
}

pub fn find_hub_picker(doc: &TspDocument) -> Option<HubPicker> {
    for surface in live_surfaces(doc) {
        if !surface.nodes.contains_key("layer") {
            continue;
        }
        let Some(node) = find_node(surface, "layer", |node| {
            node.k == "picker"
                && node
                    .p
                    .get("title")
                    .and_then(Value::as_str)
                    .is_some_and(|title| title == "Agents")
        }) else {
            continue;
        };
        let items = node
            .p
            .get("items")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.get("id").and_then(Value::as_str).map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        let selected = node
            .p
            .get("selected")
            .and_then(Value::as_str)
            .map(str::to_owned);
        return Some(HubPicker {
            sf: surface.id.clone(),
            id: node.id.clone(),
            items,
            selected,
        });
    }
    None
}

pub fn hub_item_dot(doc: &TspDocument, name: &str) -> Option<String> {
    for surface in live_surfaces(doc) {
        if !surface.nodes.contains_key("layer") {
            continue;
        }
        let Some(node) = find_node(surface, "layer", |node| node.k == "picker") else {
            continue;
        };
        let items = node.p.get("items").and_then(Value::as_array)?;
        let item = items
            .iter()
            .find(|item| item.get("id").and_then(Value::as_str) == Some(name))?;
        return item.get("dot").and_then(Value::as_str).map(str::to_owned);
    }
    None
}

pub fn find_focus(doc: &TspDocument) -> Option<HubFocus> {
    for surface in live_surfaces(doc) {
        let Some(node) = find_node(surface, &surface.id, |node| node.role() == Some(FOCUS_ROLE))
        else {
            continue;
        };
        let title = node
            .p
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let exit = find_node(surface, &surface.id, |node| {
            node.role() == Some(FOCUS_EXIT_ROLE)
        })
        .and_then(|node| {
            action_click(node).map(|act| HubTarget {
                sf: surface.id.clone(),
                id: node.id.clone(),
                act: act.to_string(),
            })
        });
        return Some(HubFocus {
            sf: surface.id.clone(),
            title,
            exit,
        });
    }
    None
}

/// 聚焦行标题里有没有这个名字（omp 的标题是 "Viewing subagent <名字>: …"）。
pub fn focus_is(focus: &HubFocus, name: &str) -> bool {
    focus.title.contains(name)
}

fn agent_liveness(status: &str) -> Option<u8> {
    match status {
        "running" => Some(5),
        "pending" => Some(4),
        "idle" | "parked" => Some(3),
        "done" => Some(2),
        "failed" | "aborted" => Some(1),
        _ => None,
    }
}

fn agent_is_active(status: &str) -> bool {
    status == "running" || status == "pending"
}

/// 文档里所有子代理的状态（按名字去重，同一个名字取"更活"的那份）。
/// 和 Electron 版 shared/tsp/agent-hub.ts 的 listAgents 一致：`--resume` 重放的旧 task 卡片下还写着 pending/running 的子代理算 parked。
fn agent_statuses(doc: &TspDocument) -> Vec<(String, String)> {
    let mut agents: Vec<(String, String)> = Vec::new();
    let mut index_by_name: std::collections::HashMap<String, usize> =
        std::collections::HashMap::new();
    for surface in live_surfaces(doc) {
        for node in tree_nodes(surface, &surface.id) {
            if node.k != "agent" {
                continue;
            }
            let Some(name) = node.p.get("name").and_then(Value::as_str) else {
                continue;
            };
            if name.is_empty() {
                continue;
            }
            let Some(status) = node.p.get("status").and_then(Value::as_str) else {
                continue;
            };
            if agent_liveness(status).is_none() {
                continue;
            }
            let card_status = node
                .parent
                .as_ref()
                .and_then(|id| surface.nodes.get(id))
                .and_then(|card| card.p.get("status"))
                .and_then(Value::as_str);
            let stale = agent_is_active(status)
                && card_status.is_some_and(|status| status != "pending" && status != "running");
            let status = if stale { "parked" } else { status };
            let Some(rank) = agent_liveness(status) else {
                continue;
            };
            match index_by_name.get(name) {
                Some(index) => {
                    let previous = &agents[*index].1;
                    if agent_liveness(previous).unwrap_or_default() <= rank {
                        agents[*index].1 = status.to_string();
                    }
                }
                None => {
                    index_by_name.insert(name.to_string(), agents.len());
                    agents.push((name.to_string(), status.to_string()));
                }
            }
        }
    }
    agents
}

/// 状态是 done 的子代理名（被唤醒的子代理在 omp 的节点上一直是 done，由 `SubagentRevivalWatch` 补）。
pub fn done_agent_names(doc: &TspDocument) -> HashSet<String> {
    agent_statuses(doc)
        .into_iter()
        .filter(|(_, status)| status == "done")
        .map(|(name, _)| name)
        .collect()
}

/// 在跑（运行中或等待）的子代理名。
pub fn active_agent_names(doc: &TspDocument) -> HashSet<String> {
    agent_statuses(doc)
        .into_iter()
        .filter(|(_, status)| agent_is_active(status))
        .map(|(name, _)| name)
        .collect()
}

/// TaskState.agentStartedAt 的更新：在跑的名字第一次出现时记下 now，不在跑了就删；没变时返回 None。
/// omp 19.2.1 的后台子代理运行中 `stats.age` 一直是 0，面板和对话里的用时靠它走。
pub fn track_agent_starts(previous: &Value, active: &HashSet<String>, now: i64) -> Option<Value> {
    let empty = Map::new();
    let previous = previous.as_object().unwrap_or(&empty);
    let kept = previous
        .keys()
        .filter(|name| active.contains(name.as_str()))
        .count();
    if kept == previous.len() && kept == active.len() {
        return None;
    }
    let mut next = Map::new();
    for name in active {
        let value = previous.get(name).and_then(Value::as_i64).unwrap_or(now);
        next.insert(name.clone(), Value::from(value));
    }
    Some(Value::Object(next))
}

pub fn hub_tab_target(picker: &HubPicker) -> HubTarget {
    HubTarget {
        sf: picker.sf.clone(),
        id: picker.id.clone(),
        act: "tab".into(),
    }
}

#[cfg(test)]
mod tests {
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

    const HUB: &str = include_str!("../../../fixtures/tsp/hub-steer.jsonl");

    #[test]
    fn reads_hub_and_focus() {
        let picker_doc = replay(HUB, 160);
        assert!(find_hub_opener(&picker_doc).is_some());
        let picker = find_hub_picker(&picker_doc).expect("picker");
        assert!(picker.items.iter().any(|item| item == "Beta"));
        let focus_doc = replay(HUB, 167);
        let focus = find_focus(&focus_doc).expect("focus");
        assert!(focus.title.contains("Beta"));
        assert!(focus.exit.is_some());
    }
}
