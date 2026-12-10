// 终端输出合并：pty 的 data 事件很碎（一个按键回显、一行日志就是一次），逐条走 IPC 会把渲染进程淹没。
// 和 Electron 版 src/main/terminal/output-batcher.ts 对齐：空闲后的第一批在下一轮（16ms）发，连续输出按间隔限速，
// 攒够上限立刻发。发送时读当前的键（草稿终端交接后事件要带任务 id）。
use std::sync::Arc;
use std::time::Duration;

use parking_lot::{Condvar, Mutex};
use serde_json::json;
use tauri::AppHandle;

use crate::events;

const BATCH_INTERVAL: Duration = Duration::from_millis(16);
/// 攒够这么多字符就立刻发，不等定时器。
const BATCH_MAX_CHARS: usize = 64 * 1024;

struct Shared {
    state: Mutex<State>,
    wake: Condvar,
    app: AppHandle,
    key: Arc<Mutex<String>>,
}

struct State {
    chunks: Vec<String>,
    size: usize,
    subscribed: bool,
    closed: bool,
}

/// 每个终端一个合并器：一个后台线程定时把攒下的片段拼成一次事件发出去。
#[derive(Clone)]
pub struct Batcher {
    shared: Arc<Shared>,
}

impl Batcher {
    pub fn new(app: AppHandle, key: Arc<Mutex<String>>) -> Self {
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                chunks: Vec::new(),
                size: 0,
                subscribed: true,
                closed: false,
            }),
            wake: Condvar::new(),
            app,
            key,
        });
        let worker = Arc::clone(&shared);
        std::thread::spawn(move || run(worker));
        Self { shared }
    }

    /// 有面板在显示时才入批；没订阅时输出只进 backlog。
    pub fn push(&self, data: &str) {
        if data.is_empty() {
            return;
        }
        let mut state = self.shared.state.lock();
        if state.closed || !state.subscribed {
            return;
        }
        state.size += data.chars().count();
        state.chunks.push(data.to_owned());
        if state.size >= BATCH_MAX_CHARS {
            self.shared.wake.notify_all();
        }
    }

    /// 立刻发出已攒的内容（没有就什么也不做）。shell 退出前调用，保证输出先于退出事件到达。
    pub fn flush(&self) {
        let mut state = self.shared.state.lock();
        if let Some(data) = take(&mut state) {
            emit(&self.shared, &data);
        }
    }

    /// 丢掉还没发的内容。重新打开面板时这部分已经包含在 backlog 里，再发一次会重复。
    pub fn discard(&self) {
        let mut state = self.shared.state.lock();
        state.chunks.clear();
        state.size = 0;
    }

    pub fn set_subscribed(&self, subscribed: bool) {
        let mut state = self.shared.state.lock();
        state.subscribed = subscribed;
        if !subscribed {
            state.chunks.clear();
            state.size = 0;
        }
    }

    pub fn stop(&self) {
        let mut state = self.shared.state.lock();
        state.closed = true;
        state.chunks.clear();
        state.size = 0;
        self.shared.wake.notify_all();
    }
}

fn take(state: &mut State) -> Option<String> {
    if state.chunks.is_empty() {
        return None;
    }
    let data = state.chunks.concat();
    state.chunks.clear();
    state.size = 0;
    Some(data)
}

/// 事件出口读当前的键，不捕获打开时的键（草稿终端交接后要带任务 id）。
fn emit(shared: &Shared, data: &str) {
    let key = shared.key.lock().clone();
    events::emit(
        &shared.app,
        "terminalData",
        json!({ "key": key, "data": data }),
    );
}

fn run(shared: Arc<Shared>) {
    loop {
        let mut state = shared.state.lock();
        if state.closed {
            return;
        }
        shared.wake.wait_for(&mut state, BATCH_INTERVAL);
        if state.closed {
            return;
        }
        // 在持锁时发送：flush 和后台线程不会把两批的先后顺序弄反（退出事件排在最后一批输出之后）。
        if let Some(data) = take(&mut state) {
            emit(&shared, &data);
        }
    }
}
