// 盯着已完成子代理的记录文件，认出被主代理用 IRC 唤醒、又在跑的那些（issue #23；判定规则见 shared/tsp/subagent-revival.ts）。
// omp 不更新被唤醒子代理的 `agent` 节点（一直是 done），只有 `<名字>.jsonl` 照常边跑边写。文档里有 done 的子代理时每秒
// stat 一次它们的记录文件；每个子代理从它变成 done 那一刻的文件末尾往后读（那时一轮刚结束，是停着的），之后只读新增的部分。
// 不用文件监视：omp 一直开着记录文件的句柄往里追加，Windows 上目录监视收不到这种写入（omp 19.0.1 实测），stat 拿到的
// 大小是对的。进程退出、换会话时 reset。
use std::collections::{BTreeMap, HashSet};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::{Duration, Instant};

use serde_json::{Map, Value};

/// 多久看一次记录文件。
const POLL: Duration = Duration::from_secs(1);
/// 长时间没有增长、状态又是 idle 的 done 子代理：放慢到这么久看一次。
const IDLE_POLL: Duration = Duration::from_secs(5);
/// 多久没有增长才算「长时间」：覆盖一轮慢工具结束后的尾巴。
const IDLE_BACKOFF_AFTER: Duration = Duration::from_secs(120);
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

pub(crate) fn is_agent_name(name: &str) -> bool {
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
    /// 最后一次看到文件增长 / 状态变化的时间：idle 久了就退避。
    last_growth_at: Instant,
    /// 上一次真正 stat 的时间。
    last_poll_at: Option<Instant>,
}

#[derive(Default)]
struct WatchState {
    /// 候选会话文件列表的 key（`\n` 连接）：变了就丢掉全部 tracked。
    session_key: String,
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
    /// `files` 是候选列表（当前会话 + 回溯前 + fork 父会话）：omp 换会话文件时旧记录留在旧文件旁，
    /// 优先当前会话，当前没有文件时回退到历史里实际存在的那个。
    pub fn sync(&self, files: &[String], done: &HashSet<String>) {
        let mut state = self.lock();
        let changed = sync_locked(&mut state, files, done, Instant::now());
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

/// 候选列表里第一个实际存在的记录文件；都不存在时用第一个可拼出的路径（还没有文件，从头读）。
fn candidate_file(files: &[String], name: &str) -> Option<PathBuf> {
    let mut first = None;
    for session_file in files {
        let Some(path) = subagent_jsonl_path(session_file, name) else {
            continue;
        };
        if first.is_none() {
            first = Some(path.clone());
        }
        if path.exists() {
            return Some(path);
        }
    }
    first
}

/// 文档变了：`done` 现在是 done 的子代理名。候选列表变了就整个重来；新出现的从文件末尾开始盯。
fn sync_locked(
    state: &mut WatchState,
    files: &[String],
    done: &HashSet<String>,
    now: Instant,
) -> bool {
    let key = files.join("\n");
    if key != state.session_key {
        state.session_key = key;
        state.tracked.clear();
    }
    state.tracked.retain(|name, _| done.contains(name));
    for name in done {
        if state.tracked.contains_key(name) {
            continue;
        }
        let Some(file) = candidate_file(files, name) else {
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
                last_growth_at: now,
                last_poll_at: None,
            },
        );
    }
    publish_locked(state)
}

/// idle 且长时间没有增长时放慢到 5 秒一次。
fn back_off(state: RevivalState, since_growth: Duration, since_poll: Duration) -> bool {
    state == RevivalState::Idle && since_growth > IDLE_BACKOFF_AFTER && since_poll < IDLE_POLL
}

/// 这一轮该不该 stat。
fn poll_due(
    state: RevivalState,
    last_growth_at: Instant,
    last_poll_at: Option<Instant>,
    now: Instant,
) -> bool {
    match last_poll_at {
        None => true,
        Some(last) => !back_off(
            state,
            now.duration_since(last_growth_at),
            now.duration_since(last),
        ),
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
            let mut state = shared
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
            let now = Instant::now();
            let mut jobs = Vec::new();
            for (name, tracked) in state.tracked.iter_mut() {
                if !poll_due(
                    tracked.state,
                    tracked.last_growth_at,
                    tracked.last_poll_at,
                    now,
                ) {
                    continue;
                }
                tracked.last_poll_at = Some(now);
                jobs.push((
                    name.clone(),
                    ReadJob {
                        file: tracked.file.clone(),
                        offset: tracked.offset,
                        partial: tracked.partial.clone(),
                        state: tracked.state,
                    },
                ));
            }
            jobs
        };
        if jobs.is_empty() {
            // 都在 idle 退避里：一秒后再看谁该 stat。
            std::thread::sleep(POLL);
            continue;
        }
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
            // sleep 期间 sync 换了会话 / 重建了条目：这次读到的旧文件结果不能套到新条目上。
            if tracked.file != job.file
                || tracked.offset != job.offset
                || tracked.state != job.state
            {
                continue;
            }
            match outcome {
                Ok(Some(next)) => {
                    if tracked.offset != Some(next.offset) || tracked.state != next.state {
                        tracked.last_growth_at = Instant::now();
                    }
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
    use std::collections::HashSet;
    use std::time::Instant;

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

    #[test]
    fn picks_the_first_existing_record_among_candidates() {
        let dir = std::env::temp_dir().join(format!("omp-studio-revival-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let current = dir.join("current.jsonl");
        let left = dir.join("left.jsonl");
        let fork = dir.join("fork.jsonl");
        let left_record = dir.join("left").join("Agent.jsonl");
        std::fs::create_dir_all(left_record.parent().unwrap()).unwrap();
        std::fs::write(&left_record, "left").unwrap();
        std::fs::create_dir_all(dir.join("fork")).unwrap();
        std::fs::write(dir.join("fork").join("Agent.jsonl"), "fork").unwrap();
        let files: Vec<String> = [&current, &left, &fork]
            .into_iter()
            .map(|file| file.to_string_lossy().into_owned())
            .collect();

        // 当前会话没有记录：用回溯前那个实际存在的文件。
        assert_eq!(candidate_file(&files, "Agent"), Some(left_record.clone()));
        // 都不存在：用第一个能拼出的路径（文件还没写，从头读）。
        assert_eq!(
            candidate_file(&files[..1], "Agent"),
            Some(dir.join("current").join("Agent.jsonl"))
        );
        assert_eq!(candidate_file(&files, "../x"), None);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn resets_only_when_the_candidate_list_changes() {
        let dir =
            std::env::temp_dir().join(format!("omp-studio-revival-sync-{}", uuid::Uuid::new_v4()));
        let current = dir.join("current.jsonl");
        let left = dir.join("left.jsonl");
        let left_record = dir.join("left").join("Agent.jsonl");
        let fork_record = dir.join("fork").join("Agent.jsonl");
        std::fs::create_dir_all(left_record.parent().unwrap()).unwrap();
        std::fs::create_dir_all(fork_record.parent().unwrap()).unwrap();
        std::fs::write(&left_record, "abc").unwrap();
        std::fs::write(&fork_record, "abcdef").unwrap();

        let files: Vec<String> = [&current, &left]
            .into_iter()
            .map(|file| file.to_string_lossy().into_owned())
            .collect();
        let fork: Vec<String> = vec![dir.join("fork.jsonl").to_string_lossy().into_owned()];
        let done: HashSet<String> = ["Agent".to_string()].into_iter().collect();
        let now = Instant::now();
        let mut state = WatchState::default();

        sync_locked(&mut state, &files, &done, now);
        let tracked = state.tracked.get("Agent").unwrap();
        assert_eq!(tracked.file, left_record);
        assert_eq!(tracked.offset, Some(3));
        assert_eq!(tracked.last_poll_at, None);

        // 候选列表没变：保留已读位置，不重新从末尾开始。
        std::fs::write(&left_record, "abcdef").unwrap();
        sync_locked(&mut state, &files, &done, now + Duration::from_secs(1));
        assert_eq!(state.tracked["Agent"].offset, Some(3));

        // 列表变了（回溯换了文件）：重新盯新候选的文件末尾。
        sync_locked(&mut state, &fork, &done, now + Duration::from_secs(2));
        let tracked = state.tracked.get("Agent").unwrap();
        assert_eq!(tracked.file, fork_record);
        assert_eq!(tracked.offset, Some(6));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn backs_off_only_after_idle_without_growth() {
        // 每秒轮询时：idle 且 120 秒没增长才放慢到 5 秒；其余每秒都看。
        assert!(back_off(
            RevivalState::Idle,
            Duration::from_secs(130),
            Duration::from_secs(1)
        ));
        assert!(!back_off(
            RevivalState::Idle,
            Duration::from_secs(130),
            Duration::from_secs(5)
        ));
        assert!(!back_off(
            RevivalState::Idle,
            Duration::from_secs(10),
            Duration::from_secs(1)
        ));
        assert!(!back_off(
            RevivalState::Running,
            Duration::from_secs(130),
            Duration::from_secs(1)
        ));
        let now = Instant::now();
        assert!(poll_due(RevivalState::Idle, now, None, now));
        assert!(poll_due(RevivalState::Idle, now, Some(now), now));
    }
}
