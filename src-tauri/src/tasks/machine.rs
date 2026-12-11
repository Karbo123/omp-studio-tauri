// 任务状态机：纯函数 transition(state, input)，每条转换见 docs/architecture/task-model.md。
// 和 Electron 版 src/main/tasks/task-machine.ts 逐条对齐。
use serde_json::{json, Value};

#[derive(Clone, Debug)]
pub struct MachineState {
    pub status: String,
    pub working: bool,
    pub dialogs: Vec<Value>,
    pub last_turn: Option<Value>,
    pub error: Option<Value>,
    pub unread: bool,
}

impl Default for MachineState {
    fn default() -> Self {
        Self {
            status: "stopped".into(),
            working: false,
            dialogs: Vec::new(),
            last_turn: None,
            error: None,
            unread: false,
        }
    }
}

#[derive(Clone, Debug)]
pub enum MachineInput {
    Start,
    Ready,
    StartFailed(Value),
    AgentStart,
    PromptResult {
        status: String,
        error: Option<Value>,
        at: i64,
        foreground: bool,
    },
    DialogOpen(Value),
    DialogClose(String),
    Failed(Value),
    Stopped,
    MarkRead,
}

fn derive(state: MachineState) -> MachineState {
    if state.status == "starting" || state.status == "error" || state.status == "stopped" {
        return state;
    }
    let status = if !state.dialogs.is_empty() {
        "needs_you"
    } else if state.working {
        "running"
    } else {
        "idle"
    };
    if status == state.status {
        state
    } else {
        MachineState {
            status: status.into(),
            ..state
        }
    }
}

fn is_live(state: &MachineState) -> bool {
    matches!(state.status.as_str(), "idle" | "running" | "needs_you")
}

pub fn transition(state: &MachineState, input: MachineInput) -> MachineState {
    match input {
        MachineInput::Start => {
            if state.status != "stopped" && state.status != "error" {
                return state.clone();
            }
            MachineState {
                status: "starting".into(),
                working: false,
                dialogs: Vec::new(),
                error: None,
                ..state.clone()
            }
        }
        MachineInput::Ready => {
            if state.status != "starting" {
                return state.clone();
            }
            derive(MachineState {
                status: "idle".into(),
                ..state.clone()
            })
        }
        MachineInput::StartFailed(error) => MachineState {
            status: "error".into(),
            working: false,
            dialogs: Vec::new(),
            error: Some(error),
            ..state.clone()
        },
        MachineInput::AgentStart => {
            if !is_live(state) {
                return state.clone();
            }
            derive(MachineState {
                working: true,
                ..state.clone()
            })
        }
        MachineInput::PromptResult {
            status,
            error,
            at,
            foreground,
        } => {
            if !is_live(state) {
                return state.clone();
            }
            let mut last_turn = json!({ "status": status, "endedAt": at });
            if let Some(error) = error {
                last_turn["error"] = error;
            }
            derive(MachineState {
                last_turn: Some(last_turn),
                working: false,
                unread: state.unread || !foreground,
                ..state.clone()
            })
        }
        MachineInput::DialogOpen(request) => {
            if !is_live(state) {
                return state.clone();
            }
            let id = request
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let mut dialogs: Vec<Value> = state
                .dialogs
                .iter()
                .filter(|dialog| dialog.get("id").and_then(Value::as_str) != Some(id))
                .cloned()
                .collect();
            dialogs.push(request);
            derive(MachineState {
                dialogs,
                ..state.clone()
            })
        }
        MachineInput::DialogClose(id) => {
            if !state
                .dialogs
                .iter()
                .any(|dialog| dialog.get("id").and_then(Value::as_str) == Some(id.as_str()))
            {
                return state.clone();
            }
            let dialogs: Vec<Value> = state
                .dialogs
                .iter()
                .filter(|dialog| dialog.get("id").and_then(Value::as_str) != Some(id.as_str()))
                .cloned()
                .collect();
            derive(MachineState {
                dialogs,
                ..state.clone()
            })
        }
        MachineInput::Failed(error) => MachineState {
            status: "error".into(),
            working: false,
            dialogs: Vec::new(),
            error: Some(error),
            ..state.clone()
        },
        MachineInput::Stopped => MachineState {
            status: "stopped".into(),
            working: false,
            dialogs: Vec::new(),
            ..state.clone()
        },
        MachineInput::MarkRead => {
            let last_turn = match &state.last_turn {
                Some(turn) if turn.get("status").and_then(Value::as_str) == Some("error") => None,
                other => other.clone(),
            };
            MachineState {
                unread: false,
                last_turn,
                ..state.clone()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn running() -> MachineState {
        MachineState {
            status: "running".into(),
            working: true,
            ..Default::default()
        }
    }

    #[test]
    fn start_and_ready() {
        let state = transition(&MachineState::default(), MachineInput::Start);
        assert_eq!(state.status, "starting");
        let state = transition(&state, MachineInput::Ready);
        assert_eq!(state.status, "idle");
    }

    #[test]
    fn dialog_wins_over_working() {
        let state = transition(
            &running(),
            MachineInput::DialogOpen(
                json!({ "id": "tsp-ask", "kind": "confirm", "title": "?", "message": "", "receivedAt": 1 }),
            ),
        );
        assert_eq!(state.status, "needs_you");
        let state = transition(&state, MachineInput::DialogClose("tsp-ask".into()));
        assert_eq!(state.status, "running");
    }

    #[test]
    fn prompt_result_marks_unread_when_background() {
        let state = transition(
            &running(),
            MachineInput::PromptResult {
                status: "completed".into(),
                error: None,
                at: 42,
                foreground: false,
            },
        );
        assert_eq!(state.status, "idle");
        assert!(state.unread);
        assert_eq!(state.last_turn.unwrap()["status"], "completed");
    }

    #[test]
    fn failed_and_stopped_clear_dialogs() {
        let state = transition(
            &running(),
            MachineInput::DialogOpen(json!({ "id": "x", "kind": "confirm" })),
        );
        let failed = transition(
            &state,
            MachineInput::Failed(json!({ "kind": "exited", "message": "boom" })),
        );
        assert_eq!(failed.status, "error");
        assert!(failed.dialogs.is_empty());
        let stopped = transition(&failed, MachineInput::Stopped);
        assert_eq!(stopped.status, "stopped");
    }
}
