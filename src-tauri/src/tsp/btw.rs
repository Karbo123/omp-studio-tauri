// `/btw` 旁路提问的 TSP 文档读取：omp 弹窗（18.x）和便签（19.x）。role 和动作名是 omp 自己的。
use std::collections::HashMap;

use serde_json::Value;

use super::document::{live_surfaces, plain_text, spans_text, tree_nodes, DocNode, DocSurface, TspDocument};

pub const BTW_OVERLAY_ROLE: &str = "omp.overlay.btwHistory";
pub const BTW_NOTE_ROLES: [&str; 2] = ["omp.btw.note", "omp.btw.note.active"];
pub const BTW_NOTE_FOLDED_ROLE: &str = "omp.btw.note.folded";
const NOTE_QUESTION_ROLE: &str = "omp.btw.note.question";
const NOTE_TURN_ROLE: &str = "omp.btw.note.turn";
const NOTE_STATUS_ROLE: &str = "omp.btw.note.status";
const THREAD_ROLE: &str = "omp.btw.thread";
const TURN_ROLE: &str = "omp.btw.turn";
const QUESTION_ROLE: &str = "omp.btw.question";
const FOLLOW_UP_ROLE: &str = "omp.btw.followup";
const META_ROLE: &str = "omp.btw.meta";
const ANSWER_ROLE: &str = "omp.btw.answer";
const PENDING_ROLE: &str = "omp.btw.pending";
const ERROR_ROLE: &str = "omp.btw.error";
const COMPOSER_ROLE: &str = "omp.btw.composer";
const LIST_ROLE_PREFIX: &str = "omp.btw.list";
const BUTTON_ROLE: &str = "omp.btn";
pub const NOTE_STOP_ACT: &str = "btw-stop";

#[derive(Clone, Debug, PartialEq)]
pub struct BtwTurnView {
    pub kind: String,
    pub question: String,
    pub status: String,
    pub answer: String,
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BtwListItem {
    pub node_id: String,
    pub record_id: String,
    pub question: String,
    pub running: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BtwListView {
    pub id: String,
    pub selected: Option<String>,
    pub items: Vec<BtwListItem>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BtwView {
    pub sf: String,
    pub overlay_id: String,
    pub list: Option<BtwListView>,
    pub turns: Vec<BtwTurnView>,
    pub composer: Option<(String, String)>,
    pub buttons: HashMap<String, String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BtwNote {
    pub sf: String,
    pub id: String,
    pub turns: Vec<BtwTurnView>,
}

pub fn is_btw_hidden_node(node: &DocNode) -> bool {
    node.role().is_some_and(|role| {
        role == BTW_OVERLAY_ROLE || role == BTW_NOTE_FOLDED_ROLE || BTW_NOTE_ROLES.contains(&role)
    })
}

pub fn btw_status_from_meta(text: &str) -> String {
    let lower = text.to_lowercase();
    if lower.contains("answering") {
        "running"
    } else if lower.contains("cancelled") || lower.contains("canceled") {
        "cancelled"
    } else if lower.contains("failed") || lower.contains("error") {
        "error"
    } else if lower.contains("interrupted") {
        "interrupted"
    } else {
        "complete"
    }
    .to_string()
}

fn node_text(node: &DocNode) -> String {
    plain_text(node)
}

fn action_click(node: &DocNode) -> Option<&str> {
    node.p
        .get("actions")
        .and_then(Value::as_object)
        .and_then(|actions| actions.get("click"))
        .and_then(Value::as_str)
}

fn subtree<'a>(surface: &'a DocSurface, root: &str) -> Vec<&'a DocNode> {
    tree_nodes(surface, root)
}

fn read_turn(surface: &DocSurface, turn: &DocNode) -> Option<BtwTurnView> {
    let mut question: Option<String> = None;
    let mut kind = "question";
    let mut meta = String::new();
    let mut error = None;
    let mut answers = Vec::new();
    for id in &turn.c {
        let Some(child) = surface.nodes.get(id) else {
            continue;
        };
        match child.role() {
            Some(QUESTION_ROLE) | Some(FOLLOW_UP_ROLE) => {
                question = Some(node_text(child));
                kind = if child.role() == Some(FOLLOW_UP_ROLE) { "followUp" } else { "question" };
            }
            Some(META_ROLE) => meta = node_text(child),
            Some(ERROR_ROLE) => error = Some(node_text(child)),
            Some(ANSWER_ROLE) => {
                for node in subtree(surface, &child.id) {
                    if node.id == child.id || node.k == "col" || node.role() == Some(PENDING_ROLE) {
                        continue;
                    }
                    let text = node_text(node);
                    if !text.is_empty() {
                        answers.push(text);
                    }
                }
            }
            _ => {}
        }
    }
    Some(BtwTurnView {
        kind: kind.to_string(),
        question: question?,
        status: btw_status_from_meta(&meta),
        answer: answers.join("\n\n"),
        error,
    })
}

fn read_list(surface: &DocSurface, node: &DocNode) -> BtwListView {
    let mut items = Vec::new();
    for id in &node.c {
        let Some(item) = surface.nodes.get(id) else {
            continue;
        };
        if item.k != "item" {
            continue;
        }
        let record_id = item.id.rsplit('/').next().unwrap_or(&item.id).to_string();
        items.push(BtwListItem {
            node_id: item.id.clone(),
            record_id,
            question: spans_text(&item.p.get("label").cloned().unwrap_or(Value::Null)),
            running: spans_text(&item.p.get("value").cloned().unwrap_or(Value::Null))
                .to_lowercase()
                .contains("answering"),
        });
    }
    BtwListView {
        id: node.id.clone(),
        selected: node
            .p
            .get("selected")
            .and_then(Value::as_str)
            .map(|selected| selected.rsplit('/').next().unwrap_or(selected).to_string()),
        items,
    }
}

pub fn find_btw_view(doc: &TspDocument) -> Option<BtwView> {
    let mut found = None;
    for surface in live_surfaces(doc) {
        for overlay in tree_nodes(surface, &surface.id) {
            if overlay.k != "overlay" || overlay.role() != Some(BTW_OVERLAY_ROLE) {
                continue;
            }
            let mut view = BtwView {
                sf: surface.id.clone(),
                overlay_id: overlay.id.clone(),
                list: None,
                turns: Vec::new(),
                composer: None,
                buttons: HashMap::new(),
            };
            for node in subtree(surface, &overlay.id) {
                match node.role() {
                    Some(THREAD_ROLE) => {
                        for id in &node.c {
                            if let Some(child) = surface.nodes.get(id) {
                                if child.role() == Some(TURN_ROLE) {
                                    if let Some(turn) = read_turn(surface, child) {
                                        view.turns.push(turn);
                                    }
                                }
                            }
                        }
                    }
                    Some(role) if role.starts_with(LIST_ROLE_PREFIX) && node.k == "list" => {
                        view.list = Some(read_list(surface, node));
                    }
                    Some(COMPOSER_ROLE) => {
                        for id in &node.c {
                            if let Some(input) = surface.nodes.get(id) {
                                if input.k == "input" {
                                    view.composer = Some((input.id.clone(), node_text(input)));
                                }
                            }
                        }
                    }
                    Some(BUTTON_ROLE) => {
                        if let Some(act) = action_click(node) {
                            if matches!(act, "stop" | "close" | "follow-up" | "send" | "discard") {
                                view.buttons.insert(act.to_string(), node.id.clone());
                            }
                        }
                    }
                    _ => {}
                }
            }
            found = Some(view);
        }
    }
    found
}

pub fn btw_view_running(view: &BtwView) -> bool {
    view.turns.iter().any(|turn| turn.status == "running")
}

fn read_note_turn(surface: &DocSurface, turn: &DocNode, mut question: String, status: String) -> BtwTurnView {
    let mut kind = "question";
    let mut error = None;
    let mut answers = Vec::new();
    for id in &turn.c {
        let Some(child) = surface.nodes.get(id) else {
            continue;
        };
        match child.role() {
            Some(FOLLOW_UP_ROLE) => {
                question = node_text(child);
                kind = "followUp";
            }
            Some(ERROR_ROLE) => error = Some(node_text(child)),
            Some(PENDING_ROLE) => {}
            _ => {
                for node in subtree(surface, &child.id) {
                    if node.k == "col" || node.role() == Some(PENDING_ROLE) {
                        continue;
                    }
                    let text = node_text(node);
                    if !text.is_empty() {
                        answers.push(text);
                    }
                }
            }
        }
    }
    BtwTurnView {
        kind: kind.to_string(),
        question,
        status,
        answer: answers.join("\n\n"),
        error,
    }
}

pub fn find_btw_notes(doc: &TspDocument) -> Vec<BtwNote> {
    let mut notes = Vec::new();
    for surface in live_surfaces(doc) {
        for note in tree_nodes(surface, &surface.id) {
            let Some(role) = note.role() else { continue };
            if !BTW_NOTE_ROLES.contains(&role) {
                continue;
            }
            let mut topic = String::new();
            let mut status = String::new();
            let mut turn_nodes = Vec::new();
            for node in subtree(surface, &note.id) {
                match node.role() {
                    Some(NOTE_QUESTION_ROLE) => topic = node_text(node),
                    Some(NOTE_STATUS_ROLE) => status = node_text(node),
                    Some(NOTE_TURN_ROLE) => turn_nodes.push(node),
                    _ => {}
                }
            }
            let latest = btw_status_from_meta(&status);
            let turns = turn_nodes
                .iter()
                .enumerate()
                .map(|(index, turn)| {
                    let last = index + 1 == turn_nodes.len();
                    let mut read = read_note_turn(
                        surface,
                        turn,
                        topic.clone(),
                        if last { latest.clone() } else { "complete".into() },
                    );
                    if !last && read.error.is_some() {
                        read.status = "error".into();
                    }
                    read
                })
                .collect();
            notes.push(BtwNote {
                sf: surface.id.clone(),
                id: note.id.clone(),
                turns,
            });
        }
    }
    notes
}

#[cfg(test)]
mod tests {
    use super::*;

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
                    document.apply(&crate::tsp::document::DocMessage::Open(body));
                }
                Some("f") => {
                    document.apply(&crate::tsp::document::DocMessage::Frame(body));
                }
                Some("x") => {
                    document.apply(&crate::tsp::document::DocMessage::Close(body));
                }
                _ => {}
            }
        }
        document
    }

    #[test]
    fn reads_the_overlay_and_note() {
        let view = find_btw_view(&replay(include_str!("../../../fixtures/tsp/btw.jsonl"), 51)).expect("view");
        assert_eq!(view.turns[0].question, "Reply with exactly the word: pong");
        assert!(view.turns[0].status == "running" || view.turns[0].status == "complete");
        let note = find_btw_notes(&replay(include_str!("../../../fixtures/tsp/btw-19.jsonl"), 24));
        assert_eq!(note.len(), 1);
        assert_eq!(note[0].turns[0].question, "Reply with exactly the word: pong");
    }

    #[test]
    fn reads_status_words() {
        assert_eq!(btw_status_from_meta("Answering · 3s"), "running");
        assert_eq!(btw_status_from_meta("Cancelled"), "cancelled");
        assert_eq!(btw_status_from_meta("Failed"), "error");
        assert_eq!(btw_status_from_meta("17:39"), "complete");
    }
}
