// 从 TSP 文档和 omp 的 OSC 7501 推任务状态（侧栏的点、托盘、系统通知）。
// 和 Electron 版 src/shared/tsp/task-status.ts 逐条对齐。
use crate::tsp::document::{
    find_node, live_surfaces, plain_text, strip_icon_glyphs, tree_nodes, DocNode, DocSurface,
    TspDocument,
};
use crate::tsp::run_status::{blocked_open, RunSignal};

const ASK_ROLE_PREFIX: &str = "omp.editor.ask";
const APPROVAL_ROLE: &str = "omp.editor.ask.approval";
const APPROVAL_19_ROLE: &str = "omp.approval";
const ASK_CARD_ROLE: &str = "omp.ask.card";
const WORKING_ROLES: [&str; 3] = ["omp.working", "omp.working.stop", "omp.composer.stop"];
const ASK_TITLE_ROLES: [&str; 5] = [
    "omp.ask.question",
    "omp.ask.legend",
    "omp.ask.label",
    "omp.ask.fold.question",
    "omp.approval.title",
];
const ACTIVITY_ROLE: &str = "omp.hud.activity";
const LOADER_ROLE: &str = "omp.loader";
const MODAL_ROLES: [&str; 5] = [
    "omp.overlay.hook-select",
    "omp.overlay.hook-input",
    "omp.overlay.hook-editor",
    "omp.overlay.planReview",
    "omp.overlay.planSave",
];
const LOGIN_ROLE_PREFIX: &str = "omp.overlay.login";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AskInfo {
    pub title: String,
    pub approval: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModalInfo {
    pub title: String,
}

#[derive(Clone, Debug, Default)]
pub struct TspStatusInfo {
    pub working: bool,
    pub ask: Option<AskInfo>,
    pub loader: Option<String>,
    pub modal: Option<ModalInfo>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WaitKind {
    Question,
    Approval,
    Modal,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Waiting {
    pub kind: WaitKind,
    pub title: String,
}

#[derive(Clone, Debug)]
pub struct ResolvedStatus {
    pub working: bool,
    pub waiting: Option<Waiting>,
}

/// dock 里的门（提问 / 审批）的根节点 role：18 的 `omp.editor.ask*`，19.8.2 审批改成 `omp.approval`。
fn is_dock_gate_role(role: Option<&str>) -> bool {
    role.is_some_and(|role| role.starts_with(ASK_ROLE_PREFIX) || role == APPROVAL_19_ROLE)
}

fn first_line(text: &str) -> String {
    text.lines().next().unwrap_or_default().trim().to_string()
}

fn ask_title(surface: &DocSurface, ask: &DocNode) -> String {
    let titled = find_node(surface, &ask.id, |node| {
        node.role()
            .is_some_and(|role| ASK_TITLE_ROLES.contains(&role))
    });
    let node = titled.or_else(|| {
        find_node(surface, &ask.id, |candidate| {
            !plain_text(candidate).trim().is_empty()
        })
    });
    node.map(|node| first_line(&plain_text(node)))
        .unwrap_or_default()
}

fn modal_title(surface: &DocSurface, modal: &DocNode) -> String {
    if let Some(head) = modal.p.get("head").and_then(serde_json::Value::as_str) {
        if !head.trim().is_empty() {
            return first_line(head);
        }
    }
    find_node(surface, &modal.id, |candidate| {
        !plain_text(candidate).trim().is_empty()
    })
    .map(|node| first_line(&plain_text(node)))
    .unwrap_or_default()
}

fn loader_text(surface: &DocSurface) -> Option<String> {
    let activity = find_node(surface, "dock", |node| node.role() == Some(ACTIVITY_ROLE))?;
    let loader = find_node(surface, &activity.id, |node| {
        node.role() == Some(LOADER_ROLE)
    })?;
    let inner = find_node(surface, &loader.id, |node| {
        node.k == "text" && !plain_text(node).trim().is_empty()
    });
    Some(
        inner
            .map(|node| first_line(&strip_icon_glyphs(&plain_text(node))))
            .unwrap_or_default(),
    )
}

fn find_ask_card(surface: &DocSurface) -> Option<&DocNode> {
    let main = surface.nodes.get("main")?;
    for child in main.c.iter().rev() {
        if let Some(node) = surface.nodes.get(child) {
            if node.role() == Some(ASK_CARD_ROLE) {
                return Some(node);
            }
        }
    }
    None
}

/// 只看节点：没有 7501 时的推导，也是 7501 之外要补的两类（loader、模态弹窗）。
pub fn derive_task_status(doc: &TspDocument) -> TspStatusInfo {
    let mut info = TspStatusInfo::default();
    for surface in live_surfaces(doc) {
        if info.modal.is_none() {
            for region in ["dock", "layer"] {
                if !surface.nodes.contains_key(region) {
                    continue;
                }
                let node = find_node(surface, region, |candidate| {
                    candidate.role().is_some_and(|role| {
                        MODAL_ROLES.contains(&role) || role.starts_with(LOGIN_ROLE_PREFIX)
                    })
                });
                if let Some(node) = node {
                    info.modal = Some(ModalInfo {
                        title: modal_title(surface, node),
                    });
                    break;
                }
            }
        }
        if info.ask.is_none() {
            if let Some(card) = find_ask_card(surface) {
                info.ask = Some(AskInfo {
                    title: ask_title(surface, card),
                    approval: false,
                });
            }
        }
        if !surface.nodes.contains_key("dock") {
            continue;
        }
        if info.ask.is_none() {
            let node = find_node(surface, "dock", |candidate| {
                is_dock_gate_role(candidate.role())
            });
            if let Some(node) = node {
                let role = node.role();
                info.ask = Some(AskInfo {
                    title: ask_title(surface, node),
                    approval: role == Some(APPROVAL_ROLE) || role == Some(APPROVAL_19_ROLE),
                });
            }
        }
        if info.loader.is_none() {
            info.loader = loader_text(surface);
        }
        if !info.working {
            info.working = find_node(surface, "dock", |candidate| {
                candidate
                    .role()
                    .is_some_and(|role| WORKING_ROLES.contains(&role))
            })
            .is_some();
        }
    }
    info.working |= info.loader.is_some();
    info
}

/// 节点推导和 7501 合起来的状态。
pub fn resolve_task_status(nodes: &TspStatusInfo, signal: &RunSignal) -> ResolvedStatus {
    let blocked = blocked_open(signal, nodes.ask.is_some());
    let working = nodes.working
        || (signal.seen && matches!(signal.state.as_deref(), Some("working") | Some("blocked")));
    let waiting = if let Some(ask) = &nodes.ask {
        Some(Waiting {
            kind: if ask.approval {
                WaitKind::Approval
            } else {
                WaitKind::Question
            },
            title: ask.title.clone(),
        })
    } else if blocked {
        Some(Waiting {
            kind: if signal.kind.as_deref() == Some("permission") {
                WaitKind::Approval
            } else {
                WaitKind::Question
            },
            title: first_line(signal.msg.as_deref().unwrap_or_default()),
        })
    } else {
        nodes.modal.as_ref().map(|modal| Waiting {
            kind: WaitKind::Modal,
            title: modal.title.clone(),
        })
    };
    ResolvedStatus { working, waiting }
}

/// 有没有还没结束的工具或子代理卡片（tool / agent 的 status 是 pending 或 running）。
pub fn has_running_work(doc: &TspDocument) -> bool {
    let active = |status: Option<&serde_json::Value>| {
        status
            .and_then(serde_json::Value::as_str)
            .is_some_and(|status| status == "pending" || status == "running")
    };
    for surface in live_surfaces(doc) {
        for node in tree_nodes(surface, &surface.id) {
            if node.k != "tool" && node.k != "agent" {
                continue;
            }
            if !active(node.p.get("status")) {
                continue;
            }
            if node.k == "agent" {
                if let Some(card) = node
                    .parent
                    .as_ref()
                    .and_then(|parent| surface.nodes.get(parent))
                {
                    if card
                        .p
                        .get("status")
                        .and_then(serde_json::Value::as_str)
                        .is_some_and(|status| status != "pending" && status != "running")
                    {
                        continue;
                    }
                }
            }
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tsp::document::{DocMessage, TspDocument};
    use serde_json::json;

    fn setup(ops: serde_json::Value) -> TspDocument {
        let mut doc = TspDocument::new();
        doc.apply(&DocMessage::Open(json!({"id":"s:1","mode":"inline"})));
        doc.apply(&DocMessage::Frame(json!({"sf":"s:1","s":1,"ops":ops})));
        doc
    }

    #[test]
    fn working_row_means_running() {
        let doc = setup(json!([
            ["add","main","s:1",null,{"id":"main","k":"col"}],
            ["add","dock","s:1",null,{"id":"dock","k":"col"}],
            ["add","w","dock",null,{"id":"w","k":"text","p":{"role":"omp.working","text":"Working…"}}]
        ]));
        let info = derive_task_status(&doc);
        assert!(info.working);
        let resolved = resolve_task_status(&info, &RunSignal::default());
        assert!(resolved.working);
        assert!(resolved.waiting.is_none());
    }

    #[test]
    fn ask_gate_needs_you() {
        let doc = setup(json!([
            ["add","main","s:1",null,{"id":"main","k":"col"}],
            ["add","dock","s:1",null,{"id":"dock","k":"col"}],
            ["add","gate","dock",null,{"id":"gate","k":"col","p":{"role":"omp.editor.ask"}}],
            ["add","q","gate",null,{"id":"q","k":"md","p":{"role":"omp.ask.question","text":"Pick one?\nmore"}}]
        ]));
        let info = derive_task_status(&doc);
        assert_eq!(
            info.ask,
            Some(AskInfo {
                title: "Pick one?".into(),
                approval: false
            })
        );
        let resolved = resolve_task_status(&info, &RunSignal::default());
        assert_eq!(resolved.waiting.unwrap().title, "Pick one?");
    }

    #[test]
    fn approval_19_gate_in_dock_dialog() {
        let doc = setup(json!([
            ["add","main","s:1",null,{"id":"main","k":"col"}],
            ["add","dock","s:1",null,{"id":"dock","k":"col"}],
            ["add","dock/composer","dock",null,{"id":"dock/composer","k":"col"}],
            ["add","composer","dock/composer",null,{"id":"composer","k":"col","p":{"role":"omp.editor"}}],
            ["add","input","composer",null,{"id":"input","k":"editor","p":{"sendable":true}}],
            ["add","dialog","dock/composer",null,{"id":"dialog","k":"col","p":{"role":"omp.dock.dialog"}}],
            ["add","gate","dialog",null,{"id":"gate","k":"col","p":{"role":"omp.approval"}}],
            ["add","title","gate",null,{"id":"title","k":"text","p":{"role":"omp.approval.title","text":"Allow tool: bash"}}]
        ]));
        let info = derive_task_status(&doc);
        assert_eq!(
            info.ask,
            Some(AskInfo {
                title: "Allow tool: bash".into(),
                approval: true
            })
        );
        assert!(matches!(
            crate::tsp::composer::find_message_target(&doc),
            crate::tsp::composer::MessageTarget::Ready { approval: true, .. }
        ));
    }

    #[test]
    fn ask_card_in_main() {
        let doc = setup(json!([
            ["add","main","s:1",null,{"id":"main","k":"col"}],
            ["add","card","main",null,{"id":"card","k":"col","p":{"role":"omp.ask.card"}}],
            ["add","legend","card",null,{"id":"legend","k":"md","p":{"role":"omp.ask.legend","text":"Question?"}}]
        ]));
        let info = derive_task_status(&doc);
        assert_eq!(info.ask.unwrap().title, "Question?");
    }

    #[test]
    fn running_tool_is_running_work() {
        let doc = setup(json!([
            ["add","main","s:1",null,{"id":"main","k":"col"}],
            ["add","t","main",null,{"id":"t","k":"tool","p":{"status":"running"}}]
        ]));
        assert!(has_running_work(&doc));
        let done = setup(json!([
            ["add","main","s:1",null,{"id":"main","k":"col"}],
            ["add","t","main",null,{"id":"t","k":"tool","p":{"status":"done"}}]
        ]));
        assert!(!has_running_work(&done));
    }
}
