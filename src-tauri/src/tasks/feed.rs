// 推给渲染进程的 TSP 批次（`tspBatch` 事件）：只推渲染进程有镜像的任务（拉快照时登记、镜像释放时注销），blob 消息只带 id
// （字节按需 getTspBlob 取）。窗口藏着（托盘里、最小化）时一条也不推，只记下压下的序号；窗口出来时给这些任务各补一个越过空档的
// 空批次，渲染进程按丢帧重拉快照（renderer tsp-sync.ts 的 resync），画面直接到最新。
// 逻辑和 Electron 版 src/main/tasks/tsp-feed.ts 一致；emit 和窗口状态由调用方接进来，单元测试直接实例化。
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock};

use parking_lot::Mutex;
use serde_json::{json, Value};
use tauri::AppHandle;

/// 窗口藏着时压下的批次：任务 → 压下的第一条和最后一条消息的序号。
#[derive(Clone, Copy)]
struct Held {
    first: u64,
    last: u64,
}

#[derive(Default)]
struct State {
    mirrored: HashSet<String>,
    held: HashMap<String, Held>,
    hidden: bool,
    /// 已经为“没有镜像”记过日志的任务：同一条消息只记一次。
    unmirrored_dropped: HashSet<String>,
}

pub struct TspFeed {
    emit: Arc<dyn Fn(Value) + Send + Sync>,
    window_hidden: Arc<dyn Fn() -> bool + Send + Sync>,
    state: Mutex<State>,
}

impl TspFeed {
    pub fn new(
        emit: impl Fn(Value) + Send + Sync + 'static,
        window_hidden: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Self {
        Self {
            emit: Arc::new(emit),
            window_hidden: Arc::new(window_hidden),
            state: Mutex::new(State::default()),
        }
    }

    /// 渲染进程要拉这个任务的快照（在取快照之前调）：之后的批次推给它。
    pub fn mirror(&self, task_id: &str) {
        let mut state = self.state.lock();
        state.unmirrored_dropped.remove(task_id);
        state.mirrored.insert(task_id.to_string());
    }

    /// 渲染进程丢掉了这个任务的镜像。
    pub fn release(&self, task_id: &str) {
        let mut state = self.state.lock();
        state.mirrored.remove(task_id);
        state.held.remove(task_id);
        state.unmirrored_dropped.remove(task_id);
        log::info!("tsp feed: released {task_id}");
    }

    /// 渲染进程换了（页面重载、窗口重建）：它的镜像全没了。
    pub fn reset(&self) {
        let mut state = self.state.lock();
        if !state.mirrored.is_empty() {
            log::info!(
                "tsp feed reset: dropping {} mirrors (the app shell reloaded)",
                state.mirrored.len()
            );
        }
        state.mirrored.clear();
        state.held.clear();
        state.unmirrored_dropped.clear();
    }

    /// 窗口看不看得见；变成看得见时，压下过批次的任务各收到一个空批次，firstSeq 在压下的最后一条之后。
    pub fn sync_hidden(&self) {
        let hidden = (self.window_hidden)();
        let released = {
            let mut state = self.state.lock();
            if hidden == state.hidden {
                return;
            }
            state.hidden = hidden;
            if hidden {
                log::info!("tsp feed: the window is hidden; holding batches");
                return;
            }
            std::mem::take(&mut state.held)
        };
        if !released.is_empty() {
            log::info!(
                "tsp feed: the window is back; sending a resync batch for {} tasks",
                released.len()
            );
        }
        Self::emit_empty(&self.emit, released);
    }

    pub fn push(&self, batch: Value) {
        let Some(task_id) = batch
            .get("taskId")
            .and_then(Value::as_str)
            .map(str::to_owned)
        else {
            return;
        };
        let first_seq = batch.get("firstSeq").and_then(Value::as_u64).unwrap_or(0);
        let messages = batch
            .get("messages")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let hidden = (self.window_hidden)();
        let released = {
            let mut state = self.state.lock();
            if !state.mirrored.contains(&task_id) {
                if state.unmirrored_dropped.insert(task_id.clone()) {
                    log::info!(
                        "tsp feed: dropping batches for {task_id} (no mirror; first_seq {first_seq})"
                    );
                }
                return;
            }
            let mut released = HashMap::new();
            if hidden != state.hidden {
                state.hidden = hidden;
                if hidden {
                    log::info!("tsp feed: the window is hidden; holding batches");
                } else {
                    released = std::mem::take(&mut state.held);
                }
            }
            if state.hidden {
                // 空批次没有内容可压；记下来反而会让 delivered() 报一个不存在的空档。
                if messages.is_empty() {
                    return;
                }
                let last = first_seq + messages.len() as u64 - 1;
                let entry = state.held.entry(task_id.clone()).or_insert(Held {
                    first: first_seq,
                    last,
                });
                entry.last = last;
                return;
            }
            released
        };
        Self::emit_empty(&self.emit, released);
        (self.emit)(json!({
            "taskId": task_id,
            "firstSeq": first_seq,
            "messages": messages.iter().map(feed_message).collect::<Vec<_>>(),
        }));
    }

    /// 主进程的序号；压着这个任务的批次时是压下之前推出去的最后一条——渲染进程等镜像追上它，不能让它等到窗口出来。
    pub fn delivered(&self, task_id: &str, seq: u64) -> u64 {
        let state = self.state.lock();
        state
            .held
            .get(task_id)
            .map(|held| held.first.saturating_sub(1))
            .unwrap_or(seq)
    }

    fn emit_empty(emit: &Arc<dyn Fn(Value) + Send + Sync>, released: HashMap<String, Held>) {
        for (task_id, held) in released {
            emit(json!({ "taskId": task_id, "firstSeq": held.last + 1, "messages": [] }));
        }
    }
}

/// 批次里的 blob 消息只带 id（字节按需 getTspBlob 取）；id 统一小写，和文档里的键一致。
fn feed_message(message: &Value) -> Value {
    if message.get("verb").and_then(Value::as_str) == Some("b") {
        let id = message
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_lowercase();
        return json!({ "verb": "b", "id": id });
    }
    message.clone()
}

/// 推送的单例：进程序号由主进程持有，池、登录会话和命令层共用一份镜像登记。
static FEED: OnceLock<Arc<TspFeed>> = OnceLock::new();

/// 启动时接上主窗口：批次经 `studio:event:tspBatch` 推给渲染进程，窗口看不见（隐藏 / 最小化）时压着。
pub fn init(app: &AppHandle) -> Arc<TspFeed> {
    Arc::clone(FEED.get_or_init(|| {
        let emit_app = app.clone();
        let hidden_app = app.clone();
        Arc::new(TspFeed::new(
            move |batch| crate::events::emit(&emit_app, "tspBatch", batch),
            move || {
                // 不用 get_webview_window("main")：浏览器子 WebView 一存在它就返回 None，
                // 会被当成“窗口隐藏”把全部批次压住（见 crate::main_window 的注释）。
                crate::main_window(&hidden_app)
                    .map(|window| {
                        !window.is_visible().unwrap_or(true)
                            || window.is_minimized().unwrap_or(false)
                    })
                    .unwrap_or(true)
            },
        ))
    }))
}

/// 还没到启动接线（单元测试）时为 None：调用方直接跳过推送。
pub fn tsp_feed() -> Option<Arc<TspFeed>> {
    FEED.get().cloned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    struct Harness {
        feed: Arc<TspFeed>,
        emitted: Arc<Mutex<Vec<Value>>>,
        hidden: Arc<AtomicBool>,
    }

    fn harness() -> Harness {
        let emitted = Arc::new(Mutex::new(Vec::new()));
        let hidden = Arc::new(AtomicBool::new(false));
        let emit_target = Arc::clone(&emitted);
        let hidden_target = Arc::clone(&hidden);
        let feed = Arc::new(TspFeed::new(
            move |batch| emit_target.lock().push(batch),
            move || hidden_target.load(Ordering::SeqCst),
        ));
        Harness {
            feed,
            emitted,
            hidden,
        }
    }

    fn batch(first_seq: u64, count: usize) -> Value {
        json!({
            "taskId": "t",
            "firstSeq": first_seq,
            "messages": (0..count).map(|index| json!({ "verb": "f", "body": format!("m{index}") })).collect::<Vec<_>>(),
        })
    }

    #[test]
    fn pushes_only_mirrored_tasks() {
        let h = harness();
        h.feed.push(batch(1, 1));
        assert!(h.emitted.lock().is_empty());
        h.feed.mirror("t");
        h.feed.push(batch(1, 1));
        assert_eq!(h.emitted.lock().len(), 1);
        h.feed.release("t");
        h.feed.push(batch(2, 1));
        assert_eq!(h.emitted.lock().len(), 1);
    }

    #[test]
    fn blob_messages_carry_only_their_id() {
        let h = harness();
        h.feed.mirror("t");
        h.feed.push(json!({
            "taskId": "t",
            "firstSeq": 1,
            "messages": [{ "verb": "b", "id": "ABCD", "mime": "image/png", "data": "AA==" }],
        }));
        let emitted = h.emitted.lock();
        let message = &emitted[0]["messages"][0];
        assert_eq!(message["verb"], "b");
        assert_eq!(message["id"], "abcd");
        assert!(message.get("data").is_none());
        assert!(message.get("mime").is_none());
    }

    #[test]
    fn hidden_window_holds_batches_and_resyncs_on_show() {
        let h = harness();
        h.feed.mirror("t");
        h.hidden.store(true, Ordering::SeqCst);
        h.feed.push(batch(1, 2));
        h.feed.push(batch(3, 3));
        assert!(h.emitted.lock().is_empty());
        assert_eq!(h.feed.delivered("t", 5), 0);
        h.hidden.store(false, Ordering::SeqCst);
        h.feed.sync_hidden();
        let emitted = h.emitted.lock();
        assert_eq!(emitted.len(), 1);
        assert_eq!(emitted[0]["firstSeq"], 6);
        assert_eq!(emitted[0]["messages"].as_array().unwrap().len(), 0);
        assert_eq!(h.feed.delivered("t", 5), 5);
    }

    #[test]
    fn resync_batch_precedes_the_next_live_batch() {
        let h = harness();
        h.feed.mirror("t");
        h.hidden.store(true, Ordering::SeqCst);
        h.feed.push(batch(1, 1));
        h.hidden.store(false, Ordering::SeqCst);
        h.feed.push(batch(2, 1));
        let emitted = h.emitted.lock();
        assert_eq!(emitted.len(), 2);
        assert_eq!(emitted[0]["firstSeq"], 2);
        assert!(emitted[0]["messages"].as_array().unwrap().is_empty());
        assert_eq!(emitted[1]["firstSeq"], 2);
        assert_eq!(emitted[1]["messages"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn reset_drops_mirrors_and_held_batches() {
        let h = harness();
        h.feed.mirror("t");
        h.hidden.store(true, Ordering::SeqCst);
        h.feed.push(batch(1, 1));
        h.feed.reset();
        h.hidden.store(false, Ordering::SeqCst);
        h.feed.sync_hidden();
        assert!(h.emitted.lock().is_empty());
        h.feed.push(batch(1, 1));
        assert!(h.emitted.lock().is_empty());
    }
}
