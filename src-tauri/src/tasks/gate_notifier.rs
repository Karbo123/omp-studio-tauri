// "等你确认"系统通知：任务进入 needs_you、窗口没有焦点、omp 的 `ask.notify` 为 on 时发一条。
// 窗口隐藏在托盘（或最小化）时，任务跑完 / 出错也发一条（分别看 omp 的 `completion.notify` / `error.notify`）：
// 用户看不到窗口，只能靠通知知道；窗口可见时不发，侧栏已经有完成点。
// 任务正常跑完一轮时，"完成提示音"开着就响一声（窗口可见也响：用户可能在看别的任务或别的程序）。
// 同一次等待只通知一次：状态没离开 needs_you 时（第二个门到达）不重复；回到别的状态后再次进入才算新的一次。
// 和 Electron 版 src/main/tasks/gate-notifier.ts 对齐，不 import tauri：通知和窗口由宿主注入，单元测试直接实例化。
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use serde_json::Value;

use crate::tsp::document::strip_icon_glyphs;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotifyKind {
    Ask,
    Completion,
    Error,
}

impl NotifyKind {
    pub fn as_str(self) -> &'static str {
        match self {
            NotifyKind::Ask => "ask",
            NotifyKind::Completion => "completion",
            NotifyKind::Error => "error",
        }
    }
}

pub trait GateNotifierHost: Send + Sync {
    /// omp 的 `ask.notify` / `completion.notify` / `error.notify` 对这个任务（所在项目）现在是不是 `on`；
    /// studio 没有自己的通知开关。
    fn notify_enabled(&self, task: &Value, kind: NotifyKind) -> bool;
    /// 设置里的"任务完成时响提示音"。
    fn sound_enabled(&self) -> bool;
    /// 响一声系统提示音。
    fn play_sound(&self) {
        play_beep();
    }
    fn locale(&self) -> String;
    fn window_focused(&self) -> bool;
    /// 窗口看不见（隐藏在托盘、最小化或不存在）。
    fn window_hidden(&self) -> bool;
    fn project_name(&self, task: &Value) -> String;
    /// 发系统通知；点击时由宿主聚焦窗口并发 `focusTask`。
    fn show(&self, title: &str, body: &str, task_id: &str);
}

fn text(locale: &str, key: &str) -> &'static str {
    let zh = locale.to_ascii_lowercase().starts_with("zh");
    match (zh, key) {
        (true, "task.untitled") => "新任务",
        (false, "task.untitled") => "New task",
        (true, "body.gate") => "需要你确认：{title}",
        (false, "body.gate") => "Needs your confirmation: {title}",
        (true, "body.done") => "已完成",
        (false, "body.done") => "Finished",
        (true, "body.error") => "出错了",
        (false, "body.error") => "Failed",
        _ => "",
    }
}

fn fill(template: &str, values: &[(&str, &str)]) -> String {
    let mut out = template.to_string();
    for (name, value) in values {
        out = out.replace(&format!("{{{name}}}"), value);
    }
    out
}

/// 通知正文里的"要确认什么"：门标题（提问的问题、审批的 "Allow tool: …"）的第一行。
pub fn dialog_summary(dialog: &Value) -> String {
    dialog
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .lines()
        .next()
        .unwrap_or_default()
        .trim()
        .to_string()
}

fn task_title(host: &dyn GateNotifierHost, state: &Value) -> String {
    let title = strip_icon_glyphs(
        state
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or_default(),
    );
    if title.is_empty() {
        text(&host.locale(), "task.untitled").to_string()
    } else {
        title
    }
}

fn notification_title(host: &dyn GateNotifierHost, state: &Value) -> String {
    let project = host.project_name(state);
    let task = task_title(host, state);
    format!("{project} · {task}")
}

pub struct GateNotifier {
    host: Arc<dyn GateNotifierHost>,
    waiting: Mutex<HashSet<String>>,
    last_status: Mutex<HashMap<String, String>>,
    /// 进入忙碌（running / needs_you）那一刻的 lastTurn.endedAt：结束时 lastTurn 没换过，说明这次忙碌没产生新的一轮
    /// （如门被撤掉），不算跑完或出错。
    turn_at_busy: Mutex<HashMap<String, Option<i64>>>,
}

impl GateNotifier {
    pub fn new(host: Arc<dyn GateNotifierHost>) -> Self {
        Self {
            host,
            waiting: Mutex::new(HashSet::new()),
            last_status: Mutex::new(HashMap::new()),
            turn_at_busy: Mutex::new(HashMap::new()),
        }
    }

    /// 任务删除/归档后清掉它在三张表里的记录。
    pub fn forget(&self, id: &str) {
        self.waiting
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .remove(id);
        self.last_status
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .remove(id);
        self.turn_at_busy
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .remove(id);
    }

    pub fn on_state(&self, state: &Value) {
        let id = state.get("id").and_then(Value::as_str).unwrap_or_default();
        if id.is_empty() {
            return;
        }
        let status = state
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let previous = self
            .last_status
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .insert(id.to_string(), status.to_string());
        let was_busy = previous.is_some_and(|status| status == "running" || status == "needs_you");
        let busy = status == "running" || status == "needs_you";
        if !was_busy && busy {
            let ended_at = state
                .get("lastTurn")
                .and_then(|turn| turn.get("endedAt"))
                .and_then(Value::as_i64);
            self.turn_at_busy
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .insert(id.to_string(), ended_at);
        }
        if status != "needs_you" {
            self.waiting
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .remove(id);
            if was_busy {
                self.notify_ended(state);
            }
            return;
        }
        if !self
            .waiting
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .insert(id.to_string())
        {
            return;
        }
        let dialog = state
            .get("dialogs")
            .and_then(Value::as_array)
            .and_then(|dialogs| dialogs.first());
        let Some(dialog) = dialog else {
            return;
        };
        if self.host.window_focused() || !self.host.notify_enabled(state, NotifyKind::Ask) {
            return;
        }
        let locale = self.host.locale();
        let body = fill(
            text(&locale, "body.gate"),
            &[("title", &dialog_summary(dialog))],
        );
        self.host
            .show(&notification_title(&*self.host, state), &body, id);
    }

    /// 任务从忙碌变成"正常跑完"或"出错"：跑完时按设置响提示音；窗口看不见时发一条结果通知。
    fn notify_ended(&self, state: &Value) {
        let id = state.get("id").and_then(Value::as_str).unwrap_or_default();
        let status = state
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let last_turn = state.get("lastTurn");
        let ended_at = last_turn
            .and_then(|turn| turn.get("endedAt"))
            .and_then(Value::as_i64);
        let busy_at = self
            .turn_at_busy
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .get(id)
            .copied()
            .flatten();
        let fresh_turn = ended_at.is_some_and(|ended_at| Some(ended_at) != busy_at);
        let turn_status = last_turn
            .and_then(|turn| turn.get("status"))
            .and_then(Value::as_str);
        let done = fresh_turn && status == "idle" && turn_status == Some("completed");
        let turn_error = fresh_turn && status == "idle" && turn_status == Some("error");
        if !done && !turn_error && status != "error" {
            return;
        }
        let kind = if done {
            NotifyKind::Completion
        } else {
            NotifyKind::Error
        };
        let notify = self.host.window_hidden() && self.host.notify_enabled(state, kind);
        // 系统通知自己带提示音，发通知时不再另响一声。
        if done && !notify && self.host.sound_enabled() {
            self.host.play_sound();
        }
        if !notify {
            return;
        }
        let locale = self.host.locale();
        let reason = if turn_error {
            let message = last_turn
                .and_then(|turn| turn.get("error"))
                .and_then(|error| error.get("message"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            let line = message.lines().next().unwrap_or_default().trim();
            line.chars().take(200).collect::<String>()
        } else {
            String::new()
        };
        let failed = text(&locale, "body.error");
        let body = if done {
            text(&locale, "body.done").to_string()
        } else if reason.is_empty() {
            failed.to_string()
        } else {
            format!("{failed}: {reason}")
        };
        self.host
            .show(&notification_title(&*self.host, state), &body, id);
    }
}

/// 系统默认提示音（Windows 上是声音设置里的"默认提示音"）。
pub fn play_beep() {
    #[cfg(windows)]
    {
        use windows::Win32::System::Diagnostics::Debug::MessageBeep;
        use windows::Win32::UI::WindowsAndMessaging::MB_OK;
        let _ = unsafe { MessageBeep(MB_OK) };
    }
    #[cfg(not(windows))]
    {
        use std::io::Write;
        println!("\u{7}");
        let _ = std::io::stdout().flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    #[derive(Default)]
    struct FakeHost {
        focused: AtomicBool,
        hidden: AtomicBool,
        sound: AtomicBool,
        notify: AtomicBool,
        shown: Mutex<Vec<(String, String, String)>>,
        beeps: AtomicUsize,
    }

    impl GateNotifierHost for FakeHost {
        fn notify_enabled(&self, _task: &Value, _kind: NotifyKind) -> bool {
            self.notify.load(Ordering::SeqCst)
        }
        fn sound_enabled(&self) -> bool {
            self.sound.load(Ordering::SeqCst)
        }
        fn play_sound(&self) {
            self.beeps.fetch_add(1, Ordering::SeqCst);
        }
        fn locale(&self) -> String {
            "en".into()
        }
        fn window_focused(&self) -> bool {
            self.focused.load(Ordering::SeqCst)
        }
        fn window_hidden(&self) -> bool {
            self.hidden.load(Ordering::SeqCst)
        }
        fn project_name(&self, _task: &Value) -> String {
            "proj".into()
        }
        fn show(&self, title: &str, body: &str, task_id: &str) {
            self.shown.lock().unwrap().push((
                title.to_string(),
                body.to_string(),
                task_id.to_string(),
            ));
        }
    }

    fn state(status: &str, dialogs: Value, ended_at: Option<i64>) -> Value {
        json!({
            "id": "t1",
            "title": "Fix it",
            "status": status,
            "dialogs": dialogs,
            "lastTurn": ended_at.map(|at| json!({ "status": "completed", "endedAt": at })),
        })
    }

    #[test]
    fn notifies_a_gate_once_per_wait() {
        let host = Arc::new(FakeHost::default());
        host.notify.store(true, Ordering::SeqCst);
        let notifier = GateNotifier::new(host.clone());
        let gate = json!([{ "title": "Allow tool: bash\nbash rm -rf" }]);
        notifier.on_state(&state("needs_you", gate.clone(), None));
        notifier.on_state(&state("needs_you", gate.clone(), None));
        assert_eq!(host.shown.lock().unwrap().len(), 1);
        let shown = host.shown.lock().unwrap().clone();
        assert_eq!(shown[0].0, "proj · Fix it");
        assert_eq!(shown[0].1, "Needs your confirmation: Allow tool: bash");
        // 回到 running 再进 needs_you 才算新的一次。
        notifier.on_state(&state("running", json!([]), None));
        notifier.on_state(&state("needs_you", gate, None));
        assert_eq!(host.shown.lock().unwrap().len(), 2);
    }

    #[test]
    fn does_not_notify_when_focused() {
        let host = Arc::new(FakeHost::default());
        host.notify.store(true, Ordering::SeqCst);
        host.focused.store(true, Ordering::SeqCst);
        let notifier = GateNotifier::new(host.clone());
        notifier.on_state(&state("needs_you", json!([{ "title": "Q?" }]), None));
        assert!(host.shown.lock().unwrap().is_empty());
    }

    #[test]
    fn beeps_on_completion_and_notifies_when_hidden() {
        let host = Arc::new(FakeHost::default());
        host.sound.store(true, Ordering::SeqCst);
        let notifier = GateNotifier::new(host.clone());
        notifier.on_state(&state("running", json!([]), None));
        let mut done = state("idle", json!([]), Some(42));
        done["lastTurn"]["status"] = json!("completed");
        notifier.on_state(&done);
        assert_eq!(host.beeps.load(Ordering::SeqCst), 1);
        assert!(host.shown.lock().unwrap().is_empty());

        host.notify.store(true, Ordering::SeqCst);
        host.hidden.store(true, Ordering::SeqCst);
        let notifier = GateNotifier::new(host.clone());
        notifier.on_state(&state("running", json!([]), None));
        notifier.on_state(&done);
        assert_eq!(host.shown.lock().unwrap().len(), 1);
        assert_eq!(host.beeps.load(Ordering::SeqCst), 1);
    }
}
