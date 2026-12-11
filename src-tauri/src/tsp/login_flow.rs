// omp 的 `/login <provider>` 在 TSP 里的流程：登录窗 role `omp.overlay.login`、结果 toast / 文字。
// 文字和 role 不是公开契约；认不出时返回 idle，由调用方等下一帧。
use super::document::{live_surfaces, plain_text, tree_nodes, TspDocument};

#[derive(Clone, Debug, PartialEq)]
pub enum LoginFlow {
    Idle,
    Running,
    Success,
    Cancelled,
    Failed(String),
}

pub fn derive_login_flow(doc: &TspDocument) -> LoginFlow {
    let mut running = false;
    let mut cancelled = false;
    let mut failed: Option<String> = None;
    for surface in live_surfaces(doc) {
        for node in tree_nodes(surface, &surface.id) {
            let role = node.role().unwrap_or_default();
            if node.k == "overlay" && role.starts_with("omp.overlay.login") {
                running = true;
            } else if node.k == "toast" && role == "omp.toast.status" {
                if plain_text(node).trim() == "Login cancelled" {
                    cancelled = true;
                }
            } else if node.k == "text" {
                let text = plain_text(node);
                if text.contains("Successfully logged in to") {
                    return LoginFlow::Success;
                }
                if let Some(rest) = text.split_once("Login failed:") {
                    if failed.is_none() {
                        failed = Some(rest.1.trim().to_string());
                    }
                }
            }
        }
    }
    if let Some(message) = failed {
        return LoginFlow::Failed(message);
    }
    if cancelled {
        return LoginFlow::Cancelled;
    }
    if running {
        LoginFlow::Running
    } else {
        LoginFlow::Idle
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tsp::document::{DocMessage, TspDocument};
    use serde_json::Value;

    fn replay(jsonl: &str) -> TspDocument {
        let mut document = TspDocument::new();
        for line in jsonl.lines() {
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

    const FAILED: &str = include_str!("../../../fixtures/tsp/login-failed.jsonl");
    const COPILOT: &str = include_str!("../../../fixtures/tsp/login-github-copilot.jsonl");

    #[test]
    fn reads_failure() {
        assert!(matches!(
            derive_login_flow(&replay(FAILED)),
            LoginFlow::Failed(_)
        ));
    }

    #[test]
    fn sees_running_login() {
        assert_eq!(derive_login_flow(&replay(COPILOT)), LoginFlow::Cancelled);
    }
}
