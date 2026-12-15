// omp 会话文件的只读索引（对应 Electron 版 src/main/history/session-index.ts）。
// omp 没有"列出会话"的 RPC，只能读它的存储格式：
//   <agentDir>/sessions/<编码后的 cwd>/<时间戳>_<id>.jsonl
// 文件开头是 256 字节定宽的 {"type":"title",...} 标题槽，随后是 {"type":"session",...} 头，再往后是条目；
// 旧版文件没有标题槽，直接从头开始。本模块只读：从不写 ~/.omp，只读每个文件的前缀（标题、首条消息）和末尾
// （最后一轮的结果），不解析整个正文。解析不了的文件计数跳过（skipped）而不是报错，列表其余部分照常工作。
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::OnceLock;

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

/// 第一次读取的前缀字节数：标题槽 256 + 头 + 开头的若干条目，通常够找到第一条用户消息。
const PREFIX_BYTES: usize = 32 * 1024;
/// 没有标题、前缀里又没有用户消息时（首条消息很长，比如带图片）再放宽到这个上限。
const EXTENDED_PREFIX_BYTES: usize = 512 * 1024;
/// 找最后一条消息读的末尾字节数；最后一条消息比这还长时放宽一次到 EXTENDED_PREFIX_BYTES。
const TAIL_BYTES: usize = 64 * 1024;
const MAX_TEXT_CHARS: usize = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LastTurn {
    Completed,
    Error,
    Aborted,
    Interrupted,
    Pending,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct IndexedSession {
    /// 会话头里的 id。
    pub id: String,
    /// 会话文件的绝对路径。
    pub file: String,
    /// 会话头里的 cwd：启动 omp、归属项目都以它为准。
    pub cwd: String,
    /// 标题槽里的当前标题，其次是头里的 title。
    pub title: Option<String>,
    /// 第一条用户消息的首行。
    pub first_prompt: Option<String>,
    /// 会话头里的 parentSession（分叉）。
    pub parent: Option<String>,
    /// 最后一轮的结果。
    pub last_turn: Option<LastTurn>,
    pub modified_at: i64,
    pub size: u64,
}

#[derive(Clone, Debug, Default)]
pub struct SessionScan {
    /// 按修改时间从新到旧。
    pub sessions: Vec<IndexedSession>,
    /// 读不了或格式不认识的文件数（侧栏不显示，测试 / 日志用）。
    pub skipped: usize,
}

/// omp 的 agent 目录：PI_CODING_AGENT_DIR 覆盖默认 profile；否则 <home>/<PI_CONFIG_DIR 或 .omp>/agent。
pub fn resolve_agent_dir(home: &Path) -> PathBuf {
    resolve_agent_dir_from(|name| std::env::var(name).ok(), home)
}

pub fn resolve_agent_dir_from(env: impl Fn(&str) -> Option<String>, home: &Path) -> PathBuf {
    if let Some(override_dir) = env("PI_CODING_AGENT_DIR") {
        if !override_dir.is_empty() {
            return PathBuf::from(override_dir);
        }
    }
    let config = env("PI_CONFIG_DIR").filter(|value| !value.is_empty());
    home.join(config.unwrap_or_else(|| ".omp".into()))
        .join("agent")
}

/// 标题和提示文本：只留第一个非空行，去掉控制字符，限长。
pub fn sanitize_text(value: &str) -> Option<String> {
    for line in value.split('\n') {
        let line = super::image_refs::normalize_image_refs(line);
        let cleaned: String = line
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        let cleaned = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
        if !cleaned.is_empty() {
            return Some(truncate_chars(&cleaned, MAX_TEXT_CHARS));
        }
    }
    None
}

pub fn truncate_chars(text: &str, max: usize) -> String {
    if text.chars().count() > max {
        let mut out: String = text.chars().take(max).collect();
        out.push('…');
        out
    } else {
        text.to_string()
    }
}

fn user_message_text(entry: &Map<String, Value>) -> Option<String> {
    let message = entry.get("message")?.as_object()?;
    if message.get("role").and_then(Value::as_str) != Some("user") {
        return None;
    }
    match message.get("content") {
        Some(Value::String(text)) => sanitize_text(text),
        Some(Value::Array(parts)) => {
            for part in parts {
                let Some(part) = part.as_object() else {
                    continue;
                };
                if part.get("type").and_then(Value::as_str) != Some("text") {
                    continue;
                }
                if let Some(text) = part.get("text").and_then(Value::as_str) {
                    if let Some(text) = sanitize_text(text) {
                        return Some(text);
                    }
                }
            }
            None
        }
        _ => None,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedHead {
    pub id: String,
    pub cwd: String,
    pub title: Option<String>,
    pub first_prompt: Option<String>,
    pub parent: Option<String>,
}

/// 解析文件前缀。`truncated` 表示 text 只是文件的开头一段：最后一行可能被截断，直接丢掉。
/// 找不到合法的会话头（id 和 cwd 都是非空字符串）返回 None。
pub fn parse_session_prefix(text: &str, truncated: bool) -> Option<ParsedHead> {
    let mut lines: Vec<&str> = text.split('\n').collect();
    if truncated {
        lines.pop();
    }

    let mut slot_title: Option<String> = None;
    let mut header: Option<Map<String, Value>> = None;
    let mut first_prompt: Option<String> = None;

    for line in lines {
        if line.trim().is_empty() {
            continue;
        }
        let entry: Value = match serde_json::from_str(line) {
            Ok(entry) => entry,
            Err(_) => {
                // 头之前的损坏行说明这不是我们认识的文件；头之后的损坏行只是跳过。
                if header.is_none() {
                    return None;
                }
                continue;
            }
        };
        let Some(entry) = entry.as_object() else {
            continue;
        };
        if header.is_none() {
            match entry.get("type").and_then(Value::as_str) {
                Some("title") => {
                    if let Some(title) = entry.get("title").and_then(Value::as_str) {
                        slot_title = sanitize_text(title);
                    }
                    continue;
                }
                Some("session") => {
                    header = Some(entry.clone());
                    continue;
                }
                _ => return None,
            }
        }
        if entry.get("type").and_then(Value::as_str) == Some("message") && first_prompt.is_none() {
            first_prompt = user_message_text(entry);
        }
        if first_prompt.is_some() {
            break;
        }
    }

    let header = header?;
    let id = header
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())?;
    let cwd = header
        .get("cwd")
        .and_then(Value::as_str)
        .filter(|cwd| !cwd.is_empty())?;
    let header_title = header
        .get("title")
        .and_then(Value::as_str)
        .and_then(sanitize_text);
    let parent = header
        .get("parentSession")
        .and_then(Value::as_str)
        .filter(|parent| !parent.is_empty())
        .map(str::to_owned);
    Some(ParsedHead {
        id: id.to_string(),
        cwd: cwd.to_string(),
        title: slot_title.or(header_title),
        first_prompt,
        parent,
    })
}

/// 读文件前 max_bytes 字节；返回文本和"文件是否比读到的更长"。
pub fn read_prefix(file: &Path, size: u64, max_bytes: usize) -> Result<(String, bool), String> {
    let length = size.min(max_bytes as u64) as usize;
    let mut handle =
        File::open(file).map_err(|error| format!("reading {} failed: {error}", file.display()))?;
    let mut buffer = vec![0u8; length];
    let mut read = 0usize;
    while read < length {
        match handle.read(&mut buffer[read..]) {
            Ok(0) => break,
            Ok(count) => read += count,
            Err(error) => return Err(format!("reading {} failed: {error}", file.display())),
        }
    }
    Ok((
        String::from_utf8_lossy(&buffer[..read]).into_owned(),
        size > read as u64,
    ))
}

/// 读一个会话文件的头信息；不是会话文件时返回 None。
pub fn read_session_head(file: &Path, size: u64) -> Result<Option<ParsedHead>, String> {
    let (text, truncated) = read_prefix(file, size, PREFIX_BYTES)?;
    let head = parse_session_prefix(&text, truncated);
    match &head {
        Some(head) if truncated && head.title.is_none() && head.first_prompt.is_none() => {
            let (text, truncated) = read_prefix(file, size, EXTENDED_PREFIX_BYTES)?;
            Ok(parse_session_prefix(&text, truncated))
        }
        _ => Ok(head),
    }
}

fn last_turn_of(message: &Map<String, Value>) -> Option<LastTurn> {
    match message.get("role").and_then(Value::as_str) {
        Some("assistant") => {
            match message.get("stopReason").and_then(Value::as_str) {
                Some("error") => return Some(LastTurn::Error),
                Some("aborted") => return Some(LastTurn::Aborted),
                Some("length") => return Some(LastTurn::Interrupted),
                _ => {}
            }
            let has_tool_call = message
                .get("content")
                .and_then(Value::as_array)
                .is_some_and(|content| {
                    content.iter().any(|part| {
                        part.as_object()
                            .and_then(|part| part.get("type"))
                            .and_then(Value::as_str)
                            == Some("toolCall")
                    })
                });
            Some(if has_tool_call {
                LastTurn::Interrupted
            } else {
                LastTurn::Completed
            })
        }
        Some("toolResult") => Some(LastTurn::Interrupted),
        Some("user") => Some(LastTurn::Pending),
        _ => None,
    }
}

/// 从文件末尾一段里找最后一条 `type: "message"` 条目，按 lastTurnOf 给状态。
/// 外层 None = 这一段里没有完整的消息条目；Some(None) = 找到了但认不出（别的角色）。
pub fn parse_session_tail(text: &str, truncated: bool) -> Option<Option<LastTurn>> {
    let mut lines: Vec<&str> = text.split('\n').collect();
    if truncated {
        lines.remove(0);
    }
    for line in lines.iter().rev() {
        if line.trim().is_empty() {
            continue;
        }
        let Ok(entry) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let Some(entry) = entry.as_object() else {
            continue;
        };
        if entry.get("type").and_then(Value::as_str) != Some("message") {
            continue;
        }
        let Some(message) = entry.get("message").and_then(Value::as_object) else {
            continue;
        };
        return Some(last_turn_of(message));
    }
    None
}

/// 读文件末尾 max_bytes 字节；返回文本和"前面是否还有没读到的"。
fn read_suffix(file: &Path, size: u64, max_bytes: usize) -> Result<(String, bool), String> {
    let length = size.min(max_bytes as u64) as usize;
    let mut handle =
        File::open(file).map_err(|error| format!("reading {} failed: {error}", file.display()))?;
    if size > length as u64 {
        handle
            .seek(SeekFrom::Start(size - length as u64))
            .map_err(|error| format!("reading {} failed: {error}", file.display()))?;
    }
    let mut buffer = vec![0u8; length];
    let mut read = 0usize;
    while read < length {
        match handle.read(&mut buffer[read..]) {
            Ok(0) => break,
            Ok(count) => read += count,
            Err(error) => return Err(format!("reading {} failed: {error}", file.display())),
        }
    }
    Ok((
        String::from_utf8_lossy(&buffer[..read]).into_owned(),
        size > length as u64,
    ))
}

/// 一个会话文件最后一轮的结果；末尾放宽后仍找不到完整的消息条目时为 None。
fn read_session_last_turn(file: &Path, size: u64) -> Result<Option<LastTurn>, String> {
    let (text, truncated) = read_suffix(file, size, TAIL_BYTES)?;
    if let Some(found) = parse_session_tail(&text, truncated) {
        return Ok(found);
    }
    if !truncated {
        return Ok(None);
    }
    let (text, truncated) = read_suffix(file, size, EXTENDED_PREFIX_BYTES)?;
    Ok(parse_session_tail(&text, truncated).flatten())
}

#[derive(Clone, Debug)]
struct CacheEntry {
    mtime_ms: i64,
    size: u64,
    /// None = 这个文件不是可识别的会话（缓存下来，避免每次重读）。
    session: Option<IndexedSession>,
}

static CACHE: OnceLock<Mutex<HashMap<PathBuf, CacheEntry>>> = OnceLock::new();
/// 同一进程里的会话扫描串行化：避免并发扫描把全局缓存表取空 / 互相覆盖。
static SCAN_LOCK: Mutex<()> = Mutex::new(());

/// 参考版 `session-index.json`：版本 / app 版本不符就当没有；只当缓存，坏了直接忽略。
const STORE_VERSION: u64 = 1;
static STORE: OnceLock<StoreConfig> = OnceLock::new();
static STORE_LOADED: AtomicBool = AtomicBool::new(false);

struct StoreConfig {
    file: PathBuf,
    app_version: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedEntry {
    mtime_ms: i64,
    size: u64,
    session: Option<IndexedSession>,
}

/// 应用启动时调一次（`state.rs`）；没初始化（测试 / 其它入口）时只在内存里缓存。
pub fn init_store(file: PathBuf, app_version: String) {
    let _ = STORE.set(StoreConfig { file, app_version });
}

/// 整个索引的序列化形状；版本 / app 版本不符就当没有（参考版同款）。
fn store_payload(entries: &HashMap<PathBuf, CacheEntry>, app_version: &str) -> Value {
    let files: Map<String, Value> = entries
        .iter()
        .filter_map(|(path, entry)| {
            serde_json::to_value(PersistedEntry {
                mtime_ms: entry.mtime_ms,
                size: entry.size,
                session: entry.session.clone(),
            })
            .ok()
            .map(|value| (path.to_string_lossy().into_owned(), value))
        })
        .collect();
    json!({
        "version": STORE_VERSION,
        "appVersion": app_version,
        "files": files,
    })
}

/// 反序列化；版本 / app 版本 / 顶层形状不符返回 None。
fn parse_store(text: &str, app_version: &str) -> Option<HashMap<PathBuf, CacheEntry>> {
    let value = serde_json::from_str::<Value>(text).ok()?;
    if value.get("version").and_then(Value::as_u64) != Some(STORE_VERSION)
        || value.get("appVersion").and_then(Value::as_str) != Some(app_version)
    {
        return None;
    }
    let files = value.get("files").and_then(Value::as_object)?;
    let mut entries = HashMap::new();
    for (file, entry) in files {
        let Ok(entry) = serde_json::from_value::<PersistedEntry>(entry.clone()) else {
            continue;
        };
        entries.insert(
            PathBuf::from(file),
            CacheEntry {
                mtime_ms: entry.mtime_ms,
                size: entry.size,
                session: entry.session,
            },
        );
    }
    Some(entries)
}

fn load_store(entries: &mut HashMap<PathBuf, CacheEntry>) {
    let Some(config) = STORE.get() else {
        return;
    };
    let Ok(text) = fs::read_to_string(&config.file) else {
        return;
    };
    match parse_store(&text, &config.app_version) {
        Some(loaded) => entries.extend(loaded),
        None => log::warn!("ignoring session-index.json: unknown version or invalid shape"),
    }
}

/// 每次扫描后落盘，最多每秒一次（参考版也是防抖写）；写失败只记日志，索引本身照常返回。
fn save_store(entries: &HashMap<PathBuf, CacheEntry>) {
    let Some(config) = STORE.get() else {
        return;
    };
    static LAST_SAVE: AtomicU64 = AtomicU64::new(0);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or_default();
    if now.saturating_sub(LAST_SAVE.load(Ordering::Relaxed)) < 1_000 {
        return;
    }
    LAST_SAVE.store(now, Ordering::Relaxed);
    let payload = store_payload(entries, &config.app_version);
    if let Err(error) = crate::settings::write_json_atomic(&config.file, &payload) {
        log::warn!("writing session-index.json failed: {error}");
    }
}

fn mtime_ms(metadata: &fs::Metadata) -> i64 {
    metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or_default()
}

fn list_files(sessions_dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let buckets = match fs::read_dir(sessions_dir) {
        Ok(buckets) => buckets,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return files,
        Err(error) => {
            log::warn!("reading {} failed: {error}", sessions_dir.display());
            return files;
        }
    };
    for bucket in buckets.flatten() {
        let is_dir = bucket
            .file_type()
            .map(|kind| kind.is_dir())
            .unwrap_or(false);
        if !is_dir {
            continue;
        }
        let children = match fs::read_dir(bucket.path()) {
            Ok(children) => children,
            Err(error) => {
                if error.kind() != std::io::ErrorKind::NotFound {
                    log::warn!("reading {} failed: {error}", bucket.path().display());
                }
                continue;
            }
        };
        for child in children.flatten() {
            let is_file = child
                .file_type()
                .map(|kind| kind.is_file())
                .unwrap_or(false);
            if !is_file {
                continue;
            }
            let name = child.file_name();
            let name = name.to_string_lossy();
            if name.ends_with(".jsonl") {
                files.push(child.path());
            }
        }
    }
    files
}

/// 读一个文件的前缀 / 末尾并构造缓存项；读失败（忙、权限、被占用）返回 None 且不写缓存，下一次扫描重试。
/// 参考版对 EBUSY / EPERM / EACCES 也是这样处理的（这一次跳过，不缓存）。
fn load_entry(file: &Path, mtime: i64, size: u64) -> Option<CacheEntry> {
    let head = match read_session_head(file, size) {
        Ok(head) => head,
        Err(error) => {
            log::warn!("{error}");
            return None;
        }
    };
    let last_turn = match &head {
        Some(_) => match read_session_last_turn(file, size) {
            Ok(turn) => turn,
            Err(error) => {
                log::warn!("{error}");
                return None;
            }
        },
        None => None,
    };
    let session = head.map(|head| IndexedSession {
        id: head.id,
        file: file.to_string_lossy().into_owned(),
        cwd: head.cwd,
        title: head.title,
        first_prompt: head.first_prompt,
        parent: head.parent,
        last_turn,
        modified_at: mtime,
        size,
    });
    Some(CacheEntry {
        mtime_ms: mtime,
        size,
        session,
    })
}

/// 扫描所有桶目录的顶层 *.jsonl。按 (路径, mtime, 大小) 缓存，没变的文件不重读；
/// 缓存落 `userData/session-index.json`，下次启动直接复用。参考版 `SCAN_CONCURRENCY = 16`。
pub fn scan_sessions(sessions_dir: &Path) -> SessionScan {
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    // 并发扫描在进程内串行：把表取出来、读完再整体放回，期间缓存不会被另一个扫描覆盖。
    // 会话列表和聊天图共用同一份缓存，单飞比互相重复扫描整个会话目录更省。
    let _scan = SCAN_LOCK.lock();
    let mut entries = std::mem::take(&mut *cache.lock());
    if !STORE_LOADED.swap(true, Ordering::Relaxed) {
        load_store(&mut entries);
    }
    let files = list_files(sessions_dir);
    let seen: HashSet<PathBuf> = files.iter().cloned().collect();
    entries.retain(|path, _| !path.starts_with(sessions_dir) || seen.contains(path));

    // 先串行 stat + 查缓存（便宜），只把需要重读的文件分给 16 路解析。
    let mut states: Vec<Option<CacheEntry>> = Vec::with_capacity(files.len());
    let mut stale: Vec<(usize, i64, u64)> = Vec::new();
    for (index, file) in files.iter().enumerate() {
        let (mtime, size) = match fs::metadata(file) {
            Ok(metadata) => (mtime_ms(&metadata), metadata.len()),
            Err(error) => {
                if error.kind() != std::io::ErrorKind::NotFound {
                    log::warn!("stat {} failed: {error}", file.display());
                }
                states.push(None);
                continue;
            }
        };
        match entries.get(file) {
            Some(cached) if cached.mtime_ms == mtime && cached.size == size => {
                states.push(Some(cached.clone()));
            }
            _ => {
                states.push(None);
                stale.push((index, mtime, size));
            }
        }
    }
    if !stale.is_empty() {
        let chunk = stale.len().div_ceil(16).max(1);
        let files_ref = &files;
        let parsed: Vec<(usize, Option<CacheEntry>)> = std::thread::scope(|scope| {
            let handles: Vec<_> = stale
                .chunks(chunk)
                .map(|part| {
                    scope.spawn(move || {
                        part.iter()
                            .map(|&(index, mtime, size)| {
                                (index, load_entry(&files_ref[index], mtime, size))
                            })
                            .collect::<Vec<_>>()
                    })
                })
                .collect();
            handles
                .into_iter()
                .flat_map(|handle| handle.join().expect("session index reader"))
                .collect()
        });
        for (index, entry) in parsed {
            if let Some(entry) = entry {
                entries.insert(files[index].clone(), entry.clone());
                states[index] = Some(entry);
            }
        }
    }

    let mut sessions = Vec::new();
    // stat / 读失败的那些没有缓存项，按参考版计入 skipped。
    let mut skipped = states.iter().filter(|state| state.is_none()).count();
    for entry in states.into_iter().flatten() {
        match entry.session {
            Some(session) => sessions.push(session),
            None => skipped += 1,
        }
    }
    sessions.sort_by(|a, b| b.modified_at.cmp(&a.modified_at));
    save_store(&entries);
    *cache.lock() = entries;
    SessionScan { sessions, skipped }
}

/// 会话头 id 对应的会话；同一个 id 有多个文件时取最新的。
pub fn find_by_id(sessions_dir: &Path, id: &str) -> Option<IndexedSession> {
    scan_sessions(sessions_dir)
        .sessions
        .into_iter()
        .find(|session| session.id == id)
}

/// 会话头 id → 会话文件的绝对路径；找不到为 None（父会话已删除、索引还没扫到……）。
pub fn resolve_session_file_by_id(sessions_dir: &Path, id: &str) -> Option<String> {
    find_by_id(sessions_dir, id).map(|session| session.file)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINEAR: &str = include_str!("../../../../fixtures/omp-session/linear.jsonl");
    const BRANCHED: &str = include_str!("../../../../fixtures/omp-session/branched.jsonl");

    #[test]
    fn session_index_store_round_trips_and_gates_versions() {
        let mut entries = HashMap::new();
        entries.insert(
            PathBuf::from("C:/sessions/a.jsonl"),
            CacheEntry {
                mtime_ms: 11,
                size: 22,
                session: Some(IndexedSession {
                    id: "s1".into(),
                    file: "C:/sessions/a.jsonl".into(),
                    cwd: "C:/proj".into(),
                    title: Some("t".into()),
                    first_prompt: None,
                    parent: None,
                    last_turn: Some(LastTurn::Completed),
                    modified_at: 11,
                    size: 22,
                }),
            },
        );
        let text = serde_json::to_string(&store_payload(&entries, "0.13.7")).unwrap();
        let loaded = parse_store(&text, "0.13.7").expect("round trip");
        let entry = loaded.get(Path::new("C:/sessions/a.jsonl")).expect("entry");
        assert_eq!(entry.mtime_ms, 11);
        assert_eq!(entry.session.as_ref().unwrap().title.as_deref(), Some("t"));
        // app 版本变了 / store 版本变了 / 坏 JSON：都当没有。
        assert!(parse_store(&text, "0.13.8").is_none());
        assert!(parse_store(&text.replace("\"version\":1", "\"version\":2"), "0.13.7").is_none());
        assert!(parse_store("{", "0.13.7").is_none());
    }

    fn header(id: &str, cwd: &str, extra: &str) -> String {
        format!(
            "{{\"type\":\"session\",\"version\":3,\"id\":{},\"timestamp\":\"2026-10-18T00:00:00.000Z\",\"cwd\":{}{}}}\n",
            serde_json::to_string(id).unwrap(),
            serde_json::to_string(cwd).unwrap(),
            extra
        )
    }

    fn user_message(content: &str) -> String {
        format!("{{\"type\":\"message\",\"id\":\"u1\",\"parentId\":null,\"message\":{{\"role\":\"user\",\"content\":{content}}}}}\n")
    }

    fn assistant_message(stop_reason: &str, extra: &str) -> String {
        format!("{{\"type\":\"message\",\"id\":\"a1\",\"parentId\":\"u1\",\"message\":{{\"role\":\"assistant\",\"content\":[{{\"type\":\"text\",\"text\":\"ok\"}}],\"stopReason\":\"{stop_reason}\"{extra}}}}}\n")
    }

    fn title_slot(title: &str) -> String {
        let line = format!(
            "{{\"type\":\"title\",\"v\":1,\"title\":\"{title}\",\"updatedAt\":\"2026-10-18T00:00:00.000Z\",\"pad\":\"\"}}"
        );
        format!("{line}\n")
    }

    #[cfg(windows)]
    #[test]
    fn transient_read_errors_are_not_cached() {
        use std::os::windows::fs::OpenOptionsExt;

        let dir =
            std::env::temp_dir().join(format!("omp-studio-index-lock-{}", uuid::Uuid::new_v4()));
        let bucket = dir.join("-test-project");
        std::fs::create_dir_all(&bucket).unwrap();
        let file = bucket.join("2026-10-18T00-00-00-000Z_01lock.jsonl");
        let mut body = String::new();
        body.push_str(&title_slot("Locked"));
        body.push_str(&header("lock-session", "C:/work/app", ""));
        body.push_str(&user_message("\"hello\""));
        std::fs::write(&file, body).unwrap();

        let locked = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&file)
            .unwrap();
        let first = scan_sessions(&dir);
        assert_eq!(first.sessions.len(), 0);
        assert_eq!(first.skipped, 1);
        drop(locked);

        let second = scan_sessions(&dir);
        assert_eq!(
            second.sessions.len(),
            1,
            "session must reappear after the lock is released"
        );
        assert_eq!(second.sessions[0].id, "lock-session");
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn agent_dir_respects_override_and_config_dir() {
        let home = Path::new("C:/Users/Test");
        let default = resolve_agent_dir_from(|_| None, home);
        assert_eq!(default, home.join(".omp").join("agent"));
        let config = resolve_agent_dir_from(
            |name| match name {
                "PI_CONFIG_DIR" => Some("custom".into()),
                _ => None,
            },
            home,
        );
        assert_eq!(config, home.join("custom").join("agent"));
        let override_dir = resolve_agent_dir_from(
            |name| match name {
                "PI_CODING_AGENT_DIR" => Some("D:/agent".into()),
                "PI_CONFIG_DIR" => Some("custom".into()),
                _ => None,
            },
            home,
        );
        assert_eq!(override_dir, Path::new("D:/agent"));
    }

    #[test]
    fn fixture_prefix_title_and_first_prompt() {
        let head = parse_session_prefix(LINEAR, false).unwrap();
        assert_eq!(head.id, "01a15fac-0518-70e8-83a4-c77fcf32657b");
        assert_eq!(head.cwd, "C:/work/project");
        assert_eq!(head.title, None);
        assert_eq!(
            head.first_prompt.as_deref(),
            Some("Reply with exactly: ALPHA. No tools.")
        );
        assert_eq!(head.parent, None);
    }

    #[test]
    fn image_placeholders_in_first_prompt_become_numbered_text() {
        assert_eq!(
            sanitize_text("<IMG id=\"2\" size=\"4x5\" path=\"C:/tmp/a.png\"/> 看图"),
            Some("#2 看图".to_string())
        );
    }

    #[test]
    fn slot_title_beats_header_title_and_parent_is_kept() {
        let text = title_slot("槽里的标题")
            + header("s1", "E:\\研究 项目\\my app", ",\"title\":\"头里的标题\"").as_str()
            + user_message("\"  第一行  \\n第二行\"").as_str();
        let head = parse_session_prefix(&text, false).unwrap();
        assert_eq!(head.title.as_deref(), Some("槽里的标题"));
        assert_eq!(head.first_prompt.as_deref(), Some("第一行"));

        let text = header(
            "s2",
            "C:/x",
            ",\"title\":\"旧标题\",\"parentSession\":\"C:\\\\会话 目录\\\\父.jsonl\"",
        ) + &user_message("\"hello\\r\\nworld\"");
        let head = parse_session_prefix(&text, false).unwrap();
        assert_eq!(head.title.as_deref(), Some("旧标题"));
        assert_eq!(head.parent.as_deref(), Some("C:\\会话 目录\\父.jsonl"));
        assert_eq!(head.first_prompt.as_deref(), Some("hello"));
    }

    #[test]
    fn truncated_prefix_drops_last_line() {
        let text = header("s3", "C:/x", "")
            + &user_message("\"完整\"")
            + "{\"type\":\"message\",\"message\":{\"role\":\"user\",\"content\":\"被截";
        assert_eq!(
            parse_session_prefix(&text, true)
                .unwrap()
                .first_prompt
                .as_deref(),
            Some("完整")
        );
    }

    #[test]
    fn invalid_heads_return_none_but_bad_lines_after_head_are_skipped() {
        for text in [
            String::new(),
            format!("not json\n{}", header("x", "C:/x", "")),
            "{\"type\":\"message\"}\n".to_string(),
            "{\"type\":\"session\",\"id\":\"x\"}\n".to_string(),
            "{\"type\":\"session\",\"cwd\":\"C:/x\"}\n".to_string(),
        ] {
            assert!(parse_session_prefix(&text, false).is_none(), "{text}");
        }
        let text = header("s4", "C:/x", "") + "{坏了\n" + &user_message("\"还能找到\"");
        assert_eq!(
            parse_session_prefix(&text, false)
                .unwrap()
                .first_prompt
                .as_deref(),
            Some("还能找到")
        );
    }

    #[test]
    fn last_turn_classification_matches_omp() {
        let tail = |text: String| parse_session_tail(&text, false);
        assert_eq!(
            tail(user_message("\"hi\"") + &assistant_message("stop", "")),
            Some(Some(LastTurn::Completed))
        );
        assert_eq!(
            tail(user_message("\"hi\"") + &assistant_message("error", "")),
            Some(Some(LastTurn::Error))
        );
        assert_eq!(
            tail(user_message("\"hi\"") + &assistant_message("aborted", "")),
            Some(Some(LastTurn::Aborted))
        );
        assert_eq!(
            tail(user_message("\"hi\"") + &assistant_message("length", "")),
            Some(Some(LastTurn::Interrupted))
        );
        assert_eq!(tail(user_message("\"hi\"")), Some(Some(LastTurn::Pending)));
        let tool_call = ",\"content\":[{\"type\":\"text\",\"text\":\"x\"},{\"type\":\"toolCall\",\"id\":\"c1\"}]";
        assert_eq!(
            tail(user_message("\"hi\"") + &assistant_message("stop", tool_call)),
            Some(Some(LastTurn::Interrupted))
        );
        let tool_result = "{\"type\":\"message\",\"id\":\"t1\",\"parentId\":\"a1\",\"message\":{\"role\":\"toolResult\",\"content\":[]}}\n";
        assert_eq!(
            tail(user_message("\"hi\"") + &assistant_message("stop", "") + tool_result),
            Some(Some(LastTurn::Interrupted))
        );
        let custom = "{\"type\":\"custom_message\",\"id\":\"c1\",\"parentId\":\"a1\",\"customType\":\"x\"}\n";
        assert_eq!(
            tail(user_message("\"hi\"") + &assistant_message("stop", "") + custom),
            Some(Some(LastTurn::Completed))
        );
        let developer = "{\"type\":\"message\",\"id\":\"d1\",\"message\":{\"role\":\"developer\",\"content\":\"x\"}}\n";
        assert_eq!(tail(user_message("\"hi\"") + developer), Some(None));
        assert_eq!(tail(custom.to_string()), None);
        let cut = assistant_message("stop", "");
        let cut = &cut[20..];
        assert_eq!(parse_session_tail(cut, true), None);
        assert_eq!(
            parse_session_tail(&format!("{cut}{}", assistant_message("stop", "")), true),
            Some(Some(LastTurn::Completed))
        );
    }

    #[test]
    fn fixture_tail_reads_last_message() {
        let dir = std::env::temp_dir().join(format!("omp-studio-index-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("sessions").join("bucket")).unwrap();
        let file = dir.join("sessions").join("bucket").join("a.jsonl");
        std::fs::write(&file, LINEAR).unwrap();
        let scan = scan_sessions(&dir.join("sessions"));
        assert_eq!(scan.skipped, 0);
        assert_eq!(scan.sessions.len(), 1);
        assert_eq!(scan.sessions[0].last_turn, Some(LastTurn::Completed));
        assert_eq!(scan.sessions[0].size, LINEAR.len() as u64);

        std::fs::write(&file, BRANCHED).unwrap();
        let scan = scan_sessions(&dir.join("sessions"));
        assert_eq!(scan.sessions[0].last_turn, Some(LastTurn::Completed));
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn scan_counts_skipped_files_and_ignores_nested_dirs() {
        let dir = std::env::temp_dir().join(format!("omp-studio-index-{}", uuid::Uuid::new_v4()));
        let bucket = dir.join("sessions").join("bucket");
        std::fs::create_dir_all(&bucket).unwrap();
        std::fs::write(
            bucket.join("good.jsonl"),
            header("good", "C:/x", "") + &user_message("\"ok\""),
        )
        .unwrap();
        std::fs::write(bucket.join("garbage.jsonl"), "\u{0}\u{1} 不是 json\n").unwrap();
        std::fs::write(bucket.join("empty.jsonl"), "").unwrap();
        std::fs::write(bucket.join("note.txt"), "not jsonl").unwrap();
        std::fs::create_dir_all(bucket.join("nested")).unwrap();
        std::fs::write(
            bucket.join("nested").join("artifact.jsonl"),
            header("nested", "C:/x", ""),
        )
        .unwrap();

        let scan = scan_sessions(&dir.join("sessions"));
        assert_eq!(scan.sessions.len(), 1);
        assert_eq!(scan.sessions[0].id, "good");
        assert_eq!(scan.skipped, 2);
        assert_eq!(scan_sessions(&dir.join("missing")).sessions.len(), 0);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn concurrent_scans_return_complete_results() {
        let dir = std::env::temp_dir().join(format!("omp-studio-index-{}", uuid::Uuid::new_v4()));
        let bucket = dir.join("sessions").join("bucket");
        std::fs::create_dir_all(&bucket).unwrap();
        std::fs::write(
            bucket.join("good.jsonl"),
            header("good", "C:/x", "") + &user_message("\"ok\""),
        )
        .unwrap();
        let base = dir.join("sessions");
        let handles: Vec<_> = (0..4)
            .map(|_| {
                let base = base.clone();
                std::thread::spawn(move || scan_sessions(&base))
            })
            .collect();
        for handle in handles {
            let scan = handle.join().unwrap();
            assert_eq!(scan.sessions.len(), 1);
            assert_eq!(scan.sessions[0].id, "good");
            assert_eq!(scan.skipped, 0);
        }
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn resolve_session_file_by_id_matches_the_header_id() {
        let dir = std::env::temp_dir().join(format!("omp-studio-index-{}", uuid::Uuid::new_v4()));
        let bucket = dir.join("sessions").join("bucket");
        std::fs::create_dir_all(&bucket).unwrap();
        let wanted = bucket.join("wanted.jsonl");
        std::fs::write(
            &wanted,
            header("wanted", "C:/x", "") + &user_message("\"ok\""),
        )
        .unwrap();
        std::fs::write(
            bucket.join("other.jsonl"),
            header("other", "C:/x", "") + &user_message("\"ok\""),
        )
        .unwrap();
        std::fs::write(bucket.join("garbage.jsonl"), "not json\n").unwrap();

        let sessions_dir = dir.join("sessions");
        assert_eq!(
            resolve_session_file_by_id(&sessions_dir, "wanted"),
            Some(wanted.to_string_lossy().into_owned())
        );
        assert_eq!(resolve_session_file_by_id(&sessions_dir, "missing"), None);
        std::fs::remove_dir_all(dir).ok();
    }
}
