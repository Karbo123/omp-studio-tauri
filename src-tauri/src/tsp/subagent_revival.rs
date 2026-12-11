// 盯着已完成子代理的记录文件，认出被主代理用 IRC 唤醒、又在跑的那些（issue #23；判定规则见 shared/tsp/subagent-revival.ts）。
// omp 不更新被唤醒子代理的 `agent` 节点（一直是 done），只有 `<名字>.jsonl` 照常边跑边写。文档里有 done 的子代理时每秒
// stat 一次它们的记录文件；每个子代理从它变成 done 那一刻的文件末尾往后读（那时一轮刚结束，是停着的），之后只读新增的部分。
// 不用文件监视：omp 一直开着记录文件的句柄往里追加，Windows 上目录监视收不到这种写入（omp 19.0.1 实测），stat 拿到的
// 大小是对的。进程退出、换会话时 reset。
use std::collections::{BTreeMap, HashSet};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::Duration;

use serde_json::{Map, Value};

/// 多久看一次记录文件。
const POLL: Duration = Duration::from_secs(1);
/// 一次最多读多少新增字节；超过时跳到末尾这么多、丢掉开头那半行（一条工具结果再大，末尾也足够判断）。
const READ_MAX_BYTES: u64 = 4 * 1024 * 1024;
const CHUNK_BYTES: usize = 64 * 1024;

// ───── 判定规则（shared/tsp/subagent-revival.ts） ─────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RevivalState {
    Idle,
    Running,
}

const YIELD_TOOL: &str = "yield";

fn step_revival(state: RevivalState, entry: &Map<String, Value>) -> RevivalState {
    if entry.get("type").and_then(Value::as_str) != Some("message") {
        return state;
    }
    let Some(message) = entry.get("message").and_then(Value::as_object) else {
        return state;
    };
    match message.get("role").and_then(Value::as_str) {
        Some("assistant") => {
            if message.get("stopReason").and_then(Value::as_str) == Some("toolUse") {
                RevivalState::Running
            } else {
                RevivalState::Idle
            }
        }
        Some("toolResult") => {
            if message.get("toolName").and_then(Value::as_str) == Some(YIELD_TOOL)
                && message.get("isError").and_then(Value::as_bool) != Some(true)
            {
                RevivalState::Idle
            } else {
                state
            }
        }
        Some("user") | Some("developer") => RevivalState::Running,
        _ => state,
    }
}

/// 若干完整的行（`\n` 分隔）依次推进状态；解析不了的行跳过。
pub fn scan_revival(state: RevivalState, lines: &str) -> RevivalState {
    let mut next = state;
    for line in lines.split('\n') {
        if line.trim().is_empty() {
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let Some(entry) = value.as_object() else {
            continue;
        };
        next = step_revival(next, entry);
    }
    next
}

// ───── 子代理记录文件路径（subagent-file.ts 的 subagentPaths） ─────

fn is_agent_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 128
        && (bytes[0].is_ascii_alphanumeric() || bytes[0] == b'_')
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-'))
        && !name.contains("..")
}

fn subagent_jsonl_path(session_file: &str, name: &str) -> Option<PathBuf> {
    if !is_agent_name(name) {
        return None;
    }
    let lower = session_file.to_ascii_lowercase();
    if !lower.ends_with(".jsonl") {
        return None;
    }
    let dir = Path::new(&session_file[..session_file.len() - ".jsonl".len()]);
    let file = dir.join(format!("{name}.jsonl"));
    (file.parent() == Some(dir)).then_some(file)
}

// ───── 监视器 ─────

struct Tracked {
    file: PathBuf,
    /// 已读到的字节位置；None = 还没确定起点（stat 还在路上）。
    offset: Option<u64>,
    /// 上次读到的最后半行。
    partial: String,
    state: RevivalState,
    /// 上一次读失败的原因：同样的错误每秒都会再来，只记一次。
    last_error: Option<String>,
}

#[derive(Default)]
struct WatchState {
    session_file: Option<String>,
    tracked: BTreeMap<String, Tracked>,
    running: BTreeMap<String, u64>,
}

struct Shared {
    state: Mutex<WatchState>,
    wake: Condvar,
    changed: Box<dyn Fn() + Send + Sync>,
}

pub struct SubagentRevivalWatch {
    shared: Arc<Shared>,
}

impl SubagentRevivalWatch {
    pub fn new(changed: impl Fn() + Send + Sync + 'static) -> Arc<Self> {
        let shared = Arc::new(Shared {
            state: Mutex::new(WatchState::default()),
            wake: Condvar::new(),
            changed: Box::new(changed),
        });
        spawn_poller(Arc::downgrade(&shared));
        Arc::new(Self { shared })
    }

    /// 被唤醒、正在跑的子代理：名字 → 已读到的字节数（记录每多写一点就变，渲染进程拿它当重读记录的键）。
    pub fn running(&self) -> BTreeMap<String, u64> {
        self.lock().running.clone()
    }

    /// 名字 → 字节数的 JSON 对象（TaskState.revivedSubagents）。
    pub fn running_json(&self) -> Value {
        let running = self.running();
        Value::Object(
            running
                .into_iter()
                .map(|(name, offset)| (name, Value::from(offset)))
                .collect(),
        )
    }

    pub fn active(&self) -> bool {
        !self.lock().running.is_empty()
    }

    /// 文档变了：`done` 是现在文档里状态为 done 的子代理名。新出现的从文件末尾开始盯，不再是 done 的丢掉。
    pub fn sync(&self, session_file: Option<&str>, done: &HashSet<String>) {
        let mut state = self.lock();
        if state.session_file.as_deref() != session_file {
            state.tracked.clear();
            state.session_file = session_file.map(str::to_owned);
        }
        state.tracked.retain(|name, _| done.contains(name));
        if let Some(session_file) = session_file {
            for name in done {
                if state.tracked.contains_key(name) {
                    continue;
                }
                let Some(file) = subagent_jsonl_path(session_file, name) else {
                    continue;
                };
                // 变 done 那一刻的文件末尾是停着的：之后只读新增的部分（stat 失败 = 还没有文件，从头读）。
                let offset = std::fs::metadata(&file)
                    .map(|metadata| metadata.len())
                    .unwrap_or(0);
                state.tracked.insert(
                    name.clone(),
                    Tracked {
                        file,
                        offset: Some(offset),
                        partial: String::new(),
                        state: RevivalState::Idle,
                        last_error: None,
                    },
                );
            }
        }
        let changed = publish_locked(&mut state);
        drop(state);
        self.shared.wake.notify_all();
        if changed {
            (self.shared.changed)();
        }
    }

    /// 进程退出、换会话：不再盯，集合清空。
    pub fn reset(&self) {
        let mut state = self.lock();
        state.tracked.clear();
        state.session_file = None;
        let changed = publish_locked(&mut state);
        drop(state);
        self.shared.wake.notify_all();
        if changed {
            (self.shared.changed)();
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, WatchState> {
        self.shared
            .state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }
}

/// 按当前 tracked 重算 running；变了返回 true。
fn publish_locked(state: &mut WatchState) -> bool {
    let next: BTreeMap<String, u64> = state
        .tracked
        .iter()
        .filter(|(_, tracked)| tracked.state == RevivalState::Running)
        .filter_map(|(name, tracked)| tracked.offset.map(|offset| (name.clone(), offset)))
        .collect();
    if next == state.running {
        return false;
    }
    state.running = next;
    true
}

fn spawn_poller(shared: Weak<Shared>) {
    let spawn = std::thread::Builder::new()
        .name("omp-studio-subagent-revival".into())
        .spawn(move || poll_loop(shared));
    if let Err(error) = spawn {
        log::warn!("starting the subagent revival watcher failed: {error}");
    }
}

fn poll_loop(shared: Weak<Shared>) {
    loop {
        let Some(shared) = shared.upgrade() else {
            return;
        };
        let jobs: Vec<(String, ReadJob)> = {
            let state = shared
                .state
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            if state.tracked.is_empty() {
                // 没有要盯的：等 sync 叫醒（或一秒后重看一次）。
                let _ = shared
                    .wake
                    .wait_timeout(state, POLL)
                    .unwrap_or_else(|poison| poison.into_inner());
                continue;
            }
            state
                .tracked
                .iter()
                .map(|(name, tracked)| {
                    (
                        name.clone(),
                        ReadJob {
                            file: tracked.file.clone(),
                            offset: tracked.offset,
                            partial: tracked.partial.clone(),
                            state: tracked.state,
                        },
                    )
                })
                .collect()
        };
        std::thread::sleep(POLL);
        let mut changed = false;
        for (name, job) in jobs {
            let outcome = read_job(&job);
            let mut state = shared
                .state
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            let Some(tracked) = state.tracked.get_mut(&name) else {
                continue;
            };
            match outcome {
                Ok(Some(next)) => {
                    tracked.offset = Some(next.offset);
                    tracked.partial = next.partial;
                    tracked.state = next.state;
                    tracked.last_error = None;
                }
                Ok(None) => {}
                Err(error) => {
                    if tracked.last_error.as_deref() != Some(error.as_str()) {
                        log::warn!("subagent revival: reading a subagent record failed: {error}");
                        tracked.last_error = Some(error);
                    }
                }
            }
            changed |= publish_locked(&mut state);
            drop(state);
        }
        if changed {
            (shared.changed)();
        }
    }
}

struct ReadJob {
    file: PathBuf,
    offset: Option<u64>,
    partial: String,
    state: RevivalState,
}

struct ReadOutcome {
    offset: u64,
    partial: String,
    state: RevivalState,
}

/// 读文件新追加的部分；没有新内容返回 None。文件被重写时从新的末尾接着看。
fn read_job(job: &ReadJob) -> Result<Option<ReadOutcome>, String> {
    let offset = job.offset.unwrap_or(0);
    // 还没有文件（子代理没写过）：当作没变。
    let size = match std::fs::metadata(&job.file) {
        Ok(metadata) => metadata.len(),
        Err(_) => offset,
    };
    if size < offset {
        return Ok(Some(ReadOutcome {
            offset: size,
            partial: String::new(),
            state: job.state,
        }));
    }
    if size == offset {
        return Ok(None);
    }
    let skip = size - offset > READ_MAX_BYTES;
    let from = if skip { size - READ_MAX_BYTES } else { offset };
    let mut handle = std::fs::File::open(&job.file).map_err(|error| error.to_string())?;
    handle
        .seek(SeekFrom::Start(from))
        .map_err(|error| error.to_string())?;
    let mut buffer: Vec<u8> = Vec::with_capacity(CHUNK_BYTES);
    let mut bytes = Vec::with_capacity((size - from) as usize);
    loop {
        buffer.resize(CHUNK_BYTES, 0);
        let read = handle
            .read(&mut buffer)
            .map_err(|error| error.to_string())?;
        if read == 0 {
            break;
        }
        bytes.extend_from_slice(&buffer[..read]);
        if bytes.len() as u64 >= size - from {
            break;
        }
    }
    let mut text = String::from_utf8_lossy(&bytes).into_owned();
    let new_offset = from + bytes.len() as u64;
    if skip {
        text = text
            .find('\n')
            .map(|index| text[index + 1..].to_string())
            .unwrap_or_default();
    } else {
        text = format!("{}{text}", job.partial);
    }
    let (complete, partial) = match text.rfind('\n') {
        Some(index) => (text[..=index].to_string(), text[index + 1..].to_string()),
        None => (String::new(), text),
    };
    Ok(Some(ReadOutcome {
        offset: new_offset,
        partial,
        state: scan_revival(job.state, &complete),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn scans_running_and_idle_turns() {
        let running = scan_revival(
            RevivalState::Idle,
            &format!(
                "{}\n{}\n",
                json!({ "type": "message", "message": { "role": "user" } }),
                json!({ "type": "message", "message": { "role": "assistant", "stopReason": "toolUse" } })
            ),
        );
        assert_eq!(running, RevivalState::Running);
        let idle = scan_revival(
            running,
            &format!(
                "{}\n{}\n",
                json!({ "type": "message", "message": { "role": "assistant", "stopReason": "stop" } }),
                json!({ "type": "message", "message": { "role": "toolResult", "toolName": "yield" } })
            ),
        );
        assert_eq!(idle, RevivalState::Idle);
        // 别的 custom_message 不代表在跑；失败的 yield 也不算结束。
        assert_eq!(
            scan_revival(
                RevivalState::Idle,
                &format!(
                    "{}\n{}\n",
                    json!({ "type": "custom_message", "customType": "irc:incoming" }),
                    json!({ "type": "message", "message": { "role": "toolResult", "toolName": "yield", "isError": true } })
                )
            ),
            RevivalState::Idle
        );
    }

    #[test]
    fn validates_subagent_names() {
        assert!(is_agent_name("Outer-3.Inner"));
        assert!(!is_agent_name("a/b"));
        assert!(!is_agent_name(".."));
        assert!(subagent_jsonl_path("C:/s/session.jsonl", "Agent").is_some());
        assert!(subagent_jsonl_path("C:/s/session", "Agent").is_none());
        assert!(subagent_jsonl_path("C:/s/session.jsonl", "../x").is_none());
    }
}
