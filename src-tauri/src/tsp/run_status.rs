// OSC 7501：omp 的"程序状态"（设置 `terminal.programStatus`，默认开）。
//   ESC ] 7501 ; state=<s> [: kind=question|permission] : app=omp [: msg=<base64 UTF-8>] ESC \
// 和 Electron 版 src/shared/tsp/run-status.ts 逐条对齐。
use base64::Engine;
use serde::Serialize;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum RunStatusMessage {
    Clear,
    #[serde(rename = "working")]
    Working(RunStatusFields),
    #[serde(rename = "blocked")]
    Blocked(RunStatusFields),
    #[serde(rename = "idle")]
    Idle(RunStatusFields),
    #[serde(rename = "done")]
    Done(RunStatusFields),
    #[serde(rename = "error")]
    Error(RunStatusFields),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunStatusFields {
    /// 只有 blocked 带；omp 以后加了别的值时为 null。
    pub kind: Option<String>,
    /// blocked 的问题 / 审批标题、error 的错误文字；没带为 null。
    pub msg: Option<String>,
}

impl RunStatusMessage {
    pub fn state(&self) -> &'static str {
        match self {
            Self::Clear => "clear",
            Self::Working(_) => "working",
            Self::Blocked(_) => "blocked",
            Self::Idle(_) => "idle",
            Self::Done(_) => "done",
            Self::Error(_) => "error",
        }
    }

    pub fn fields(&self) -> Option<&RunStatusFields> {
        match self {
            Self::Clear => None,
            Self::Working(fields)
            | Self::Blocked(fields)
            | Self::Idle(fields)
            | Self::Done(fields)
            | Self::Error(fields) => Some(fields),
        }
    }
}

fn decode_base64_utf8(value: &str) -> Option<String> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(value)
        .ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// OSC 的内容（`7501;` 之后的部分）→ 状态；认不出为 None。
pub fn parse_run_status(body: &str) -> Option<RunStatusMessage> {
    let mut fields = std::collections::HashMap::new();
    for part in body.split(':') {
        if let Some((key, value)) = part.split_once('=') {
            if !key.is_empty() {
                fields.insert(key, value);
            }
        }
    }
    let state = *fields.get("state")?;
    if state == "clear" {
        return Some(RunStatusMessage::Clear);
    }
    let kind = fields
        .get("kind")
        .filter(|value| **value == "question" || **value == "permission")
        .map(|value| (*value).to_string());
    let msg = fields
        .get("msg")
        .and_then(|value| decode_base64_utf8(value));
    let fields = RunStatusFields { kind, msg };
    match state {
        "working" => Some(RunStatusMessage::Working(fields)),
        "blocked" => Some(RunStatusMessage::Blocked(fields)),
        "idle" => Some(RunStatusMessage::Idle(fields)),
        "done" => Some(RunStatusMessage::Done(fields)),
        "error" => Some(RunStatusMessage::Error(fields)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_states() {
        assert_eq!(
            parse_run_status("state=idle:app=omp"),
            Some(RunStatusMessage::Idle(RunStatusFields {
                kind: None,
                msg: None
            }))
        );
        assert_eq!(
            parse_run_status("state=clear"),
            Some(RunStatusMessage::Clear)
        );
        assert_eq!(parse_run_status("state=nope"), None);
    }

    #[test]
    fn decodes_blocked_message() {
        let msg = base64::engine::general_purpose::STANDARD.encode("Allow tool: bash");
        let parsed = parse_run_status(&format!("state=blocked:kind=permission:app=omp:msg={msg}"));
        match parsed {
            Some(RunStatusMessage::Blocked(fields)) => {
                assert_eq!(fields.kind.as_deref(), Some("permission"));
                assert_eq!(fields.msg.as_deref(), Some("Allow tool: bash"));
            }
            other => panic!("unexpected {other:?}"),
        }
    }
}

/// 一个 omp 进程里 OSC 7501 的累积结果；进程退出后换新的。
#[derive(Clone, Debug, Default)]
pub struct RunSignal {
    /// 本进程里收到过（且没被 `clear`）：之后以它为主信号。
    pub seen: bool,
    pub state: Option<String>,
    pub kind: Option<String>,
    pub msg: Option<String>,
    /// 这一轮的结局：从上一轮开始之后收到的最后一条 done / idle / error；还没结束为 None。
    pub ended: Option<String>,
    /// 这条 blocked 期间，对应的门节点出现过：之后门节点没了就说明用户已经答了。
    pub gate_shown: bool,
}

pub fn apply_run_status(signal: &RunSignal, message: &RunStatusMessage) -> RunSignal {
    if matches!(message, RunStatusMessage::Clear) {
        return RunSignal::default();
    }
    let state = message.state().to_string();
    let fields = message.fields();
    let ended = if state == "done" || state == "idle" || state == "error" {
        Some(state.clone())
    } else {
        None
    };
    RunSignal {
        seen: true,
        kind: if state == "blocked" {
            fields.and_then(|fields| fields.kind.clone())
        } else {
            None
        },
        msg: fields.and_then(|fields| fields.msg.clone()),
        ended: if state == "blocked" {
            signal.ended.clone()
        } else {
            ended
        },
        state: Some(state),
        gate_shown: false,
    }
}

/// 节点推导认为这一轮开始了：上一轮留下的结局不能算到这一轮头上。
pub fn begin_run(signal: &RunSignal) -> RunSignal {
    if signal.ended.is_none() {
        signal.clone()
    } else {
        RunSignal {
            ended: None,
            ..signal.clone()
        }
    }
}

pub fn observe_gate(signal: &RunSignal, gate_present: bool) -> RunSignal {
    if signal.state.as_deref() == Some("blocked") && gate_present && !signal.gate_shown {
        RunSignal {
            gate_shown: true,
            ..signal.clone()
        }
    } else {
        signal.clone()
    }
}

pub fn blocked_open(signal: &RunSignal, gate_present: bool) -> bool {
    signal.state.as_deref() == Some("blocked") && (!signal.gate_shown || gate_present)
}

/// 一轮结束时的结局：有 7501 的结局就用它；没有时看用户有没有按过停止。
pub fn turn_result(signal: &RunSignal, stop_requested: bool) -> (String, Option<String>) {
    match signal.ended.as_deref() {
        Some("done") => ("completed".into(), None),
        Some("error") => ("error".into(), Some(signal.msg.clone().unwrap_or_default())),
        Some("idle") => ("aborted".into(), None),
        _ => (
            if stop_requested {
                "aborted"
            } else {
                "completed"
            }
            .into(),
            None,
        ),
    }
}
