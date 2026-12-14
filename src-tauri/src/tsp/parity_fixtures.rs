//! 按 Electron 版 `fixtures/tsp/*.jsonl` 逐帧重放，核对移植后的文档模型和解析器行为。
//! 对照用例见 omp-studio-reference/test 的 tsp-task-status / tsp-gate / tsp-image-paste /
//! tsp-composer-facts / tsp-queue-restore：参考实现逐帧断言的状态和这里一致。
//!
//! 只覆盖已经移植、形状一致的解析器；有偏差的项在 docs/architecture/parity-matrix.md 记成缺口，
//! 不在这里改别的文件（比如 queuedSubmitTarget 仍是 commands.rs 私有函数）。

use serde_json::Value;

use crate::tsp::composer::{
    find_message_target, foreign_editor_text, has_queued_follow_up_messages, has_queued_messages,
    pending_image_count, MessageTarget,
};
use crate::tsp::document::{DocMessage, TspDocument};
use crate::tsp::facts::composer_facts;
use crate::tsp::task_status::{derive_task_status, has_running_work, TspStatusInfo};

const TASK: &str = include_str!("../../../fixtures/tsp/task.jsonl");
const ASK: &str = include_str!("../../../fixtures/tsp/ask.jsonl");
const ASK_MULTI: &str = include_str!("../../../fixtures/tsp/ask-multi.jsonl");
const APPROVAL: &str = include_str!("../../../fixtures/tsp/approval.jsonl");
const IMAGE_ATTACH: &str = include_str!("../../../fixtures/tsp/image-attach.jsonl");
const QUEUE_ESC: &str = include_str!("../../../fixtures/tsp/queue-esc.jsonl");
const QUEUE_COMMAND: &str = include_str!("../../../fixtures/tsp/queue-command.jsonl");
const QUEUE_FOLLOW_UP_ESC: &str = include_str!("../../../fixtures/tsp/queue-follow-up-esc.jsonl");
const COMPOSER_MODES: &str = include_str!("../../../fixtures/tsp/composer-modes.jsonl");
const COMPOSER_LOOP: &str = include_str!("../../../fixtures/tsp/composer-loop.jsonl");

/// 录制里的一行：`dir=out` 的 o / f / x / b 会改文档，`dir=in` 是终端发给 omp 的事件。
struct Rec {
    t: i64,
    dir: String,
    verb: String,
    body: Value,
    params: Option<Value>,
}

fn records(jsonl: &str) -> Vec<Rec> {
    jsonl
        .lines()
        .filter(|line| !line.trim().is_empty())
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter_map(|value| {
            Some(Rec {
                t: value.get("t").and_then(Value::as_i64).unwrap_or_default(),
                dir: value.get("dir").and_then(Value::as_str)?.to_string(),
                verb: value.get("verb").and_then(Value::as_str)?.to_string(),
                body: value.get("body").cloned().unwrap_or(Value::Null),
                params: value.get("params").cloned(),
            })
        })
        .collect()
}

/// 应用一行录制；不是改文档的消息返回 false（和参考版 `tspDocMessages` 一致：只看 `out` 的 o / f / x / b）。
fn apply_record(doc: &mut TspDocument, rec: &Rec) -> bool {
    if rec.dir != "out" {
        return false;
    }
    match rec.verb.as_str() {
        "o" => {
            doc.apply(&DocMessage::Open(rec.body.clone()));
            true
        }
        "f" => {
            doc.apply(&DocMessage::Frame(rec.body.clone()));
            true
        }
        "x" => {
            doc.apply(&DocMessage::Close(rec.body.clone()));
            true
        }
        "b" => {
            let param = |key: &str| {
                rec.params
                    .as_ref()
                    .and_then(|params| params.get(key))
                    .and_then(Value::as_str)
                    .map(str::to_string)
            };
            let data = match &rec.body {
                Value::String(text) => text.clone(),
                other => other.to_string(),
            };
            doc.apply(&DocMessage::Blob {
                id: param("id").unwrap_or_default(),
                mime: param("mime"),
                data,
            });
            true
        }
        _ => false,
    }
}

/// 逐条应用改文档的消息，每应用一条调用一次 `observe`（返回的条数 = 参考版 `tspDocMessages(...)` 的长度）。
fn scan<T>(jsonl: &str, mut observe: impl FnMut(&TspDocument, &Rec) -> T) -> Vec<T> {
    let mut doc = TspDocument::new();
    let mut out = Vec::new();
    for rec in records(jsonl) {
        if apply_record(&mut doc, &rec) {
            out.push(observe(&doc, &rec));
        }
    }
    out
}

/// 节点推导的状态字符串（`deriveTaskStatus` 的 `status`：等待优先于在跑，在跑优先于空闲）。
fn status_name(info: &TspStatusInfo) -> &'static str {
    if info.ask.is_some() || info.modal.is_some() {
        "needs_you"
    } else if info.working {
        "running"
    } else {
        "idle"
    }
}

/// `[起点序号, 状态]` 分段表 → 每条消息的期望状态，逐项比较。
fn assert_segments(steps: &[String], segments: &[(usize, &str)]) {
    let expected: Vec<String> = (0..steps.len())
        .map(|index| {
            segments
                .iter()
                .rev()
                .find(|(from, _)| *from <= index)
                .map(|(_, status)| (*status).to_string())
                .unwrap_or_default()
        })
        .collect();
    assert_eq!(steps, expected.as_slice());
}

fn target_eq(target: &MessageTarget, sf: &str, id: &str, approval: bool) -> bool {
    matches!(
        target,
        MessageTarget::Ready {
            sf: actual_sf,
            id: actual_id,
            approval: actual_approval
        } if actual_sf == sf && actual_id == id && *actual_approval == approval
    )
}

#[test]
fn task_fixture_status_timeline() {
    let steps: Vec<(String, bool, bool)> = scan(TASK, |doc, _| {
        let info = derive_task_status(doc);
        (
            status_name(&info).to_string(),
            info.working,
            info.ask.is_some(),
        )
    });
    assert_eq!(steps.len(), 144, "录制里的 o/f/x 消息数");
    let statuses: Vec<String> = steps.iter().map(|step| step.0.clone()).collect();
    assert_segments(&statuses, &[(0, "idle"), (8, "running"), (142, "idle")]);
    // 回合结束那一帧待办面板还在，但已不是在跑。
    assert!(!steps[142].1);
    assert!(steps.iter().all(|step| !step.2), "task 录制里没有提问");
}

#[test]
fn task_fixture_running_work() {
    let steps: Vec<bool> = scan(TASK, |doc, _| has_running_work(doc));
    assert!(steps[8..142].iter().any(|running| *running));
    assert!(!steps[142]);
    assert!(!steps[143]);
}

#[test]
fn ask_fixture_status_timeline() {
    let steps: Vec<(String, bool, Option<(String, bool)>)> = scan(ASK, |doc, _| {
        let info = derive_task_status(doc);
        (
            status_name(&info).to_string(),
            info.working,
            info.ask.map(|ask| (ask.title, ask.approval)),
        )
    });
    let statuses: Vec<String> = steps.iter().map(|step| step.0.clone()).collect();
    assert_segments(
        &statuses,
        &[
            (0, "idle"),
            (8, "running"),
            (18, "needs_you"),
            (20, "running"),
            (38, "idle"),
        ],
    );
    assert_eq!(
        steps[18].2.as_ref(),
        Some(&("这个项目你最看重哪个方向?".to_string(), false))
    );
    // 提问时 composer 被换掉，但运行状态行还在：任务没有结束。
    assert!(steps[18].1);
}

#[test]
fn approval_fixture_status_timeline() {
    let steps: Vec<(String, Option<(String, bool)>)> = scan(APPROVAL, |doc, _| {
        let info = derive_task_status(doc);
        (
            status_name(&info).to_string(),
            info.ask.map(|ask| (ask.title, ask.approval)),
        )
    });
    let statuses: Vec<String> = steps.iter().map(|step| step.0.clone()).collect();
    assert_segments(
        &statuses,
        &[
            (0, "idle"),
            (8, "running"),
            (16, "needs_you"),
            (18, "running"),
            (21, "idle"),
        ],
    );
    assert_eq!(
        steps[16].1.as_ref(),
        Some(&("Allow tool: bash".to_string(), true))
    );
}

#[test]
fn approval_fixture_message_target() {
    let steps: Vec<(Option<bool>, MessageTarget)> = scan(APPROVAL, |doc, _| {
        let info = derive_task_status(doc);
        (info.ask.map(|ask| ask.approval), find_message_target(doc))
    });
    let first = steps
        .iter()
        .position(|(approval, _)| approval == &Some(true))
        .expect("approval gate");
    let last = steps
        .iter()
        .rposition(|(approval, _)| approval == &Some(true))
        .expect("approval gate");
    assert_eq!(steps[0].1, MessageTarget::Pending);
    for (_, target) in &steps[first..=last] {
        assert!(target_eq(target, "s:1", "j.line/input", true));
    }
    assert!(target_eq(&steps[first - 1].1, "s:1", "j.line/input", false));
    assert!(target_eq(&steps[last + 1].1, "s:1", "j.line/input", false));
}

#[test]
fn ask_fixture_message_target() {
    let steps: Vec<(Option<bool>, MessageTarget)> = scan(ASK, |doc, _| {
        let info = derive_task_status(doc);
        (info.ask.map(|ask| ask.approval), find_message_target(doc))
    });
    let asking: Vec<usize> = steps
        .iter()
        .enumerate()
        .filter(|(_, (ask, _))| ask.is_some())
        .map(|(index, _)| index)
        .collect();
    assert!(!asking.is_empty());
    for &index in &asking {
        assert_eq!(steps[index].0, Some(false));
        assert_eq!(steps[index].1, MessageTarget::Ask);
    }
    let last = *asking.last().unwrap();
    assert!(matches!(steps[last + 1].1, MessageTarget::Ready { .. }));
}

#[test]
fn ask_multi_fixture_gate_and_recovery() {
    let steps: Vec<(Option<(String, bool)>, MessageTarget)> = scan(ASK_MULTI, |doc, _| {
        let info = derive_task_status(doc);
        (
            info.ask.map(|ask| (ask.title, ask.approval)),
            find_message_target(doc),
        )
    });
    let asking: Vec<usize> = steps
        .iter()
        .enumerate()
        .filter(|(_, (ask, _))| ask.is_some())
        .map(|(index, _)| index)
        .collect();
    assert!(!asking.is_empty(), "ask-multi 录制里应出现提问门");
    for &index in &asking {
        assert_eq!(steps[index].0.as_ref().map(|ask| ask.1), Some(false));
        assert_eq!(steps[index].1, MessageTarget::Ask);
    }
    // 提交之后提问对话框消失，输入框不再被提问占用。
    assert!(steps.last().unwrap().0.is_none());
    assert_ne!(steps.last().unwrap().1, MessageTarget::Ask);
}

#[test]
fn queue_esc_restores_editor_text() {
    const QUEUED: &str = "queued-b15: reply with exactly OK";
    let timeline: Vec<(bool, Option<String>)> = scan(QUEUE_ESC, |doc, _| {
        (
            has_queued_messages(doc),
            foreign_editor_text(doc).map(|editor| editor.text),
        )
    });
    assert_eq!(timeline[0], (false, None));
    let queued_frames: Vec<&(bool, Option<String>)> =
        timeline.iter().filter(|(queued, _)| *queued).collect();
    assert!(queued_frames.len() > 10);
    assert!(queued_frames.iter().all(|(_, restored)| restored.is_none()));
    let first = timeline
        .iter()
        .position(|(_, restored)| restored.is_some())
        .expect("restored editor");
    assert!(first > 0);
    assert!(timeline[first - 1].0, "前一帧排队区还在");
    assert_eq!(timeline[first], (false, Some(QUEUED.to_string())));
    assert_eq!(timeline.last().unwrap().1, None);
}

#[test]
fn queued_follow_up_detection_distinguishes_steering() {
    let steering = scan(QUEUE_ESC, |doc, _| {
        has_queued_messages(doc) && has_queued_follow_up_messages(doc)
    });
    assert!(steering.iter().all(|follow_up| !follow_up));
    for fixture in [QUEUE_COMMAND, QUEUE_FOLLOW_UP_ESC] {
        let follow_up = scan(fixture, |doc, _| {
            has_queued_messages(doc) && has_queued_follow_up_messages(doc)
        });
        assert!(follow_up.iter().any(|follow_up| *follow_up));
    }
}

#[test]
fn image_attach_pending_count() {
    let recs = records(IMAGE_ATTACH);
    let submit_at = recs
        .iter()
        .find(|rec| {
            rec.dir == "in"
                && rec.verb == "e"
                && rec.body.get("ev").and_then(Value::as_str) == Some("action")
        })
        .map(|rec| rec.t)
        .expect("action submit in image-attach");
    let mut doc = TspDocument::new();
    let mut counts = Vec::new();
    let mut before_submit = 0;
    for rec in &recs {
        if !apply_record(&mut doc, rec) {
            continue;
        }
        let count = pending_image_count(&doc);
        counts.push(count);
        if rec.t <= submit_at {
            before_submit = count;
        }
    }
    assert_eq!(counts[0], 0);
    assert_eq!(before_submit, 1, "提交前输入框上方挂着一张图");
    assert_eq!(*counts.last().unwrap(), 0, "提交后 omp 清掉待发送图片");
}

fn mode_sequence(jsonl: &str) -> Vec<Option<String>> {
    let mut sequence: Vec<Option<String>> = Vec::new();
    for (composer, mode) in scan(jsonl, |doc, _| {
        let facts = composer_facts(doc);
        (facts.composer, facts.mode.map(|mode| mode.to_string()))
    }) {
        if !composer {
            continue;
        }
        if sequence.last() != Some(&mode) {
            sequence.push(mode);
        }
    }
    sequence
}

#[test]
fn composer_modes_fixture() {
    let steps: Vec<(bool, Option<String>)> = scan(COMPOSER_MODES, |doc, _| {
        let facts = composer_facts(doc);
        (facts.composer, facts.mode.map(|mode| mode.to_string()))
    });
    assert_eq!(steps[0], (false, None), "刚启动那一帧还没有输入框卡片");

    let expected = [
        None,
        Some(serde_json::json!({"kind": "plan", "paused": false}).to_string()),
        Some(serde_json::json!({"kind": "plan", "paused": true}).to_string()),
        None,
        Some(serde_json::json!({"kind": "vibe"}).to_string()),
        None,
        Some(
            serde_json::json!({
                "kind": "loop",
                "state": "waiting",
                "limit": {"kind": "iterations", "remaining": 3, "initial": 3},
                "condition": {"until": true, "command": "echo ok"},
            })
            .to_string(),
        ),
        None,
        Some(
            serde_json::json!({
                "kind": "loop",
                "state": "waiting",
                "limit": {"kind": "duration", "secondsLeft": 120},
                "condition": null,
            })
            .to_string(),
        ),
        None,
    ];
    let actual = mode_sequence(COMPOSER_MODES);
    assert_eq!(actual, expected.to_vec());
}

#[test]
fn composer_loop_fixture_modes_and_ext_statuses() {
    let modes = mode_sequence(COMPOSER_LOOP);
    let expected = [
        None,
        Some(
            serde_json::json!({
                "kind": "loop",
                "state": "waiting",
                "limit": {"kind": "iterations", "remaining": 3, "initial": 3},
                "condition": null,
            })
            .to_string(),
        ),
        Some(
            serde_json::json!({
                "kind": "loop",
                "state": "running",
                "limit": {"kind": "iterations", "remaining": 3, "initial": 3},
                "condition": null,
            })
            .to_string(),
        ),
        Some(
            serde_json::json!({
                "kind": "loop",
                "state": "running",
                "limit": {"kind": "iterations", "remaining": 2, "initial": 3},
                "condition": null,
            })
            .to_string(),
        ),
        Some(
            serde_json::json!({
                "kind": "loop",
                "state": "running",
                "limit": {"kind": "iterations", "remaining": 1, "initial": 3},
                "condition": null,
            })
            .to_string(),
        ),
        Some(
            serde_json::json!({
                "kind": "loop",
                "state": "running",
                "limit": {"kind": "iterations", "remaining": 0, "initial": 3},
                "condition": null,
            })
            .to_string(),
        ),
        Some(
            serde_json::json!({
                "kind": "loop",
                "state": "paused",
                "limit": {"kind": "iterations", "remaining": 0, "initial": 3},
                "condition": null,
            })
            .to_string(),
        ),
        None,
    ];
    assert_eq!(modes, expected.to_vec());

    // 扩展写的两个状态（hook-0 / hook-1）按顺序出现，之后一直在。
    let mut ext: Vec<usize> = Vec::new();
    for step in scan(COMPOSER_LOOP, |doc, _| {
        let facts = composer_facts(doc);
        (facts.composer, facts.ext_statuses.len())
    }) {
        let (composer, count) = step;
        if !composer {
            continue;
        }
        if ext.last() != Some(&count) {
            ext.push(count);
        }
    }
    assert_eq!(ext, vec![0, 2]);
}
