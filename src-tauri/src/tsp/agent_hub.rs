// Agent Hub 的文档读取：打开胶囊、picker、聚焦行。角色和文字是 omp 自己的命名，集中在这里。
use serde_json::Value;

use super::document::{find_node, live_surfaces, tree_nodes, DocNode, DocSurface, TspDocument};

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
        let selected = node.p.get("selected").and_then(Value::as_str).map(str::to_owned);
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
        let Some(node) = find_node(surface, &surface.id, |node| node.role() == Some(FOCUS_ROLE)) else {
            continue;
        };
        let title = node
            .p
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let exit = find_node(surface, &surface.id, |node| node.role() == Some(FOCUS_EXIT_ROLE))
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
