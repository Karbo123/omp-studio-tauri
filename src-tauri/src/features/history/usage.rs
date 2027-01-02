// 本会话按模型的用量：只读 omp 的会话文件（JSONL），把 assistant 消息和 `model_usage` 记录的 usage 按 provider/model 相加
// （对应 Electron 版 src/main/history/session-usage.ts）。范围照 omp get_session_stats：从叶子沿 parentId 走到根得到当前分支，
// 只算窗口内的（最近一次压缩之后；有 /clear 的 reset_boundary 就从它之后起），压缩过时另给当前分支全部的合计。
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::Path;

use serde::Serialize;
use serde_json::{Map, Value};

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelUsage {
    pub provider: String,
    pub model_id: String,
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
    pub cache_write: f64,
    pub total: f64,
    pub cost: f64,
    pub requests: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct WholeUsage {
    pub total: f64,
    pub cost: f64,
}

#[derive(Clone, Debug, Serialize)]
pub struct SessionModelUsage {
    pub models: Vec<ModelUsage>,
    pub compactions: u64,
    pub whole: Option<WholeUsage>,
}

impl Default for SessionModelUsage {
    fn default() -> Self {
        Self {
            models: Vec::new(),
            compactions: 0,
            whole: None,
        }
    }
}

fn num(value: Option<&Value>) -> f64 {
    value
        .and_then(Value::as_f64)
        .filter(|value| value.is_finite())
        .unwrap_or(0.0)
}

fn str_of(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_str).map(str::to_owned)
}

/// 一条 assistant 消息或 `model_usage` 记录的用量（requests 记 1）。
#[derive(Clone, Debug)]
struct UsageRow {
    provider: String,
    model_id: String,
    input: f64,
    output: f64,
    cache_read: f64,
    cache_write: f64,
    total: f64,
    cost: f64,
}

/// 一条有 id 的记录里算用量要用的部分（不留整条记录）。
#[derive(Clone, Debug)]
struct UsageEntry {
    id: String,
    parent_id: Option<String>,
    compaction: bool,
    first_kept_entry_id: Option<String>,
    /// `/clear` 留下的 `reset_boundary`。
    reset: bool,
    /// omp 的 isUsageWindowBoundary：压缩窗口往前带非消息记录时停在这些记录上。
    boundary: bool,
    usage: Option<UsageRow>,
}

fn usage_of(entry: &Map<String, Value>) -> Option<UsageRow> {
    let source = match entry.get("type").and_then(Value::as_str) {
        Some("model_usage") => entry,
        Some("message") => {
            let message = entry.get("message")?.as_object()?;
            if message.get("role").and_then(Value::as_str) != Some("assistant") {
                return None;
            }
            message
        }
        _ => return None,
    };
    let usage = source.get("usage")?.as_object()?;
    Some(UsageRow {
        provider: str_of(source.get("provider")).unwrap_or_default(),
        model_id: str_of(source.get("model")).unwrap_or_default(),
        input: num(usage.get("input")),
        output: num(usage.get("output")),
        cache_read: num(usage.get("cacheRead")),
        cache_write: num(usage.get("cacheWrite")),
        total: num(usage.get("totalTokens")),
        cost: usage
            .get("cost")
            .and_then(Value::as_object)
            .map(|cost| num(cost.get("total")))
            .unwrap_or(0.0),
    })
}

fn sum_models(entries: &[UsageEntry]) -> Vec<ModelUsage> {
    let mut rows: Vec<ModelUsage> = Vec::new();
    let mut index_by_key: HashMap<String, usize> = HashMap::new();
    for entry in entries {
        let Some(usage) = &entry.usage else { continue };
        let key = format!("{}/{}", usage.provider, usage.model_id);
        let index = match index_by_key.get(&key) {
            Some(index) => *index,
            None => {
                let index = rows.len();
                index_by_key.insert(key, index);
                rows.push(ModelUsage {
                    provider: usage.provider.clone(),
                    model_id: usage.model_id.clone(),
                    input: 0.0,
                    output: 0.0,
                    cache_read: 0.0,
                    cache_write: 0.0,
                    total: 0.0,
                    cost: 0.0,
                    requests: 0,
                });
                index
            }
        };
        let row = &mut rows[index];
        row.input += usage.input;
        row.output += usage.output;
        row.cache_read += usage.cache_read;
        row.cache_write += usage.cache_write;
        row.total += usage.total;
        row.cost += usage.cost;
        row.requests += 1;
    }
    rows.sort_by(|a, b| {
        b.total
            .partial_cmp(&a.total)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    rows
}

/// 按文件顺序接收记录，summary() 随时给出到目前为止的按模型用量。
#[derive(Default)]
pub struct SessionUsageAccumulator {
    by_id: HashMap<String, UsageEntry>,
    /// 回放到最后一条时的叶子 id；None 为没有叶子。
    leaf_id: Option<String>,
    /// 最后一条不带 activeLeafId 的记录：叶子指向的记录不在时退回它。
    last_self: Option<UsageEntry>,
}

impl SessionUsageAccumulator {
    pub fn entry(&mut self, entry: &Map<String, Value>) {
        let Some(id) = entry.get("id").and_then(Value::as_str) else {
            return;
        };
        let kind = entry.get("type").and_then(Value::as_str);
        let compaction = kind == Some("compaction");
        let kept = UsageEntry {
            id: id.to_string(),
            parent_id: str_of(entry.get("parentId")),
            compaction,
            first_kept_entry_id: if compaction {
                str_of(entry.get("firstKeptEntryId"))
            } else {
                None
            },
            reset: kind == Some("reset_boundary"),
            boundary: matches!(
                kind,
                Some(
                    "message"
                        | "custom_message"
                        | "branch_summary"
                        | "compaction"
                        | "reset_boundary"
                )
            ),
            usage: usage_of(entry),
        };
        self.by_id.insert(id.to_string(), kept.clone());
        match entry.get("activeLeafId") {
            None => {
                self.leaf_id = Some(id.to_string());
                self.last_self = Some(kept);
            }
            Some(value) => {
                self.leaf_id = value.as_str().map(str::to_owned);
            }
        }
    }

    /// 从叶子沿 parentId 走到根，按从根到叶的顺序返回。
    fn active_branch(&self) -> Vec<UsageEntry> {
        let mut branch = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut current = match &self.leaf_id {
            None => None,
            Some(id) => self
                .by_id
                .get(id)
                .cloned()
                .or_else(|| self.last_self.clone()),
        };
        while let Some(entry) = current {
            if !seen.insert(entry.id.clone()) {
                break;
            }
            current = entry
                .parent_id
                .as_ref()
                .and_then(|parent| self.by_id.get(parent).cloned());
            branch.push(entry);
        }
        branch.reverse();
        branch
    }

    pub fn summary(&self) -> SessionModelUsage {
        let branch = self.active_branch();
        let mut compactions = 0u64;
        let mut compaction_index: i64 = -1;
        for (index, entry) in branch.iter().enumerate() {
            if entry.compaction {
                compactions += 1;
                compaction_index = index as i64;
            }
        }
        let reset_index = branch
            .iter()
            .rposition(|entry| entry.reset)
            .map(|index| index as i64)
            .unwrap_or(-1);
        let mut start = 0usize;
        if reset_index > compaction_index {
            start = (reset_index + 1) as usize;
        } else if compaction_index >= 0 {
            let index = compaction_index as usize;
            let kept_index = branch[index]
                .first_kept_entry_id
                .as_ref()
                .and_then(|kept| branch.iter().position(|entry| &entry.id == kept))
                .map(|kept| kept as i64)
                .unwrap_or(-1);
            start = if kept_index >= 0 {
                kept_index as usize
            } else {
                index + 1
            };
            while start > 0 && !branch[start - 1].boundary {
                start -= 1;
            }
        }
        let models = sum_models(&branch[start.min(branch.len())..]);
        if compactions == 0 {
            return SessionModelUsage {
                models,
                compactions,
                whole: None,
            };
        }
        let all = sum_models(&branch);
        SessionModelUsage {
            models,
            compactions,
            whole: Some(WholeUsage {
                total: all.iter().map(|row| row.total).sum(),
                cost: all.iter().map(|row| row.cost).sum(),
            }),
        }
    }
}

/// 按模型的用量浮层、会话信息用。没有会话文件是空表。
/// 会话文件可能很大：按 (大小, mtime) 缓存算好的合计，文件没变时不重读；文件在长（进行中的任务）时整份重读一次。
pub fn read_session_usage(file: Option<&Path>) -> Result<SessionModelUsage, String> {
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::sync::{Mutex, OnceLock};

    static CACHE: OnceLock<Mutex<HashMap<PathBuf, (u64, i64, SessionModelUsage)>>> =
        OnceLock::new();

    let Some(file) = file else {
        return Ok(SessionModelUsage::default());
    };
    let metadata = match std::fs::metadata(file) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(SessionModelUsage::default())
        }
        Err(error) => return Err(format!("reading {} failed: {error}", file.display())),
    };
    let size = metadata.len();
    let mtime = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or_default();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(cache) = cache.lock() {
        if let Some((cached_size, cached_mtime, summary)) = cache.get(file) {
            if *cached_size == size && *cached_mtime == mtime {
                return Ok(summary.clone());
            }
        }
    }
    // 逐行流式累加，不整份读进内存（大会话轻松超过 256MB）；只有以换行结束的行才算已落盘。
    let handle = match File::open(file) {
        Ok(handle) => handle,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(SessionModelUsage::default())
        }
        Err(error) => return Err(format!("reading {} failed: {error}", file.display())),
    };
    let mut reader = BufReader::with_capacity(256 * 1024, handle);
    let mut accumulator = SessionUsageAccumulator::default();
    let mut line = Vec::new();
    loop {
        line.clear();
        let read = reader
            .read_until(b'\n', &mut line)
            .map_err(|error| format!("reading {} failed: {error}", file.display()))?;
        if read == 0 {
            break;
        }
        if line.last() != Some(&b'\n') {
            break;
        }
        let text = String::from_utf8_lossy(&line);
        let trimmed = text.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Ok(Value::Object(entry)) = serde_json::from_str::<Value>(trimmed) {
            accumulator.entry(&entry);
        }
    }
    let summary = accumulator.summary();
    if let Ok(mut cache) = cache.lock() {
        cache.insert(file.to_path_buf(), (size, mtime, summary.clone()));
    }
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summarize_session_usage(text: &str) -> SessionModelUsage {
        let mut usage = SessionUsageAccumulator::default();
        for line in text.split('\n') {
            if line.trim().is_empty() {
                continue;
            }
            let Ok(value) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            if let Some(entry) = value.as_object() {
                usage.entry(entry);
            }
        }
        usage.summary()
    }

    fn reply(id: &str, parent: Option<&str>, model: &str, total: f64, cost: f64) -> String {
        serde_json::json!({
            "type": "message",
            "id": id,
            "parentId": parent,
            "message": {
                "role": "assistant",
                "provider": "anthropic",
                "model": model,
                "usage": { "input": 1, "output": total - 1.0, "cacheRead": 0, "cacheWrite": 0, "totalTokens": total, "cost": { "total": cost } }
            }
        })
        .to_string()
    }

    fn user(id: &str, parent: Option<&str>) -> String {
        serde_json::json!({ "type": "message", "id": id, "parentId": parent, "message": { "role": "user", "content": [] } })
            .to_string()
    }

    fn model_usage(id: &str, parent: Option<&str>, total: f64, cost: f64, extra: Value) -> String {
        let mut value = serde_json::json!({
            "type": "model_usage",
            "id": id,
            "parentId": parent,
            "provider": "anthropic",
            "model": "haiku",
            "usage": { "input": 1, "output": total - 1.0, "cacheRead": 0, "cacheWrite": 0, "totalTokens": total, "cost": { "total": cost } }
        });
        if let (Some(object), Some(extra)) = (value.as_object_mut(), extra.as_object()) {
            for (key, item) in extra {
                object.insert(key.clone(), item.clone());
            }
        }
        value.to_string()
    }

    fn summarize(lines: &[String]) -> SessionModelUsage {
        summarize_session_usage(&lines.join("\n"))
    }

    #[test]
    fn a_tail_without_newline_is_not_counted_until_committed() {
        let dir = std::env::temp_dir().join(format!("omp-studio-usage-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("session.jsonl");
        let body = [user("u1", None), reply("a1", Some("u1"), "opus", 10.0, 0.1)].join("\n");
        std::fs::write(&file, &body).unwrap();
        assert!(read_session_usage(Some(&file)).unwrap().models.is_empty());
        std::fs::write(&file, format!("{body}\n")).unwrap();
        let committed = read_session_usage(Some(&file)).unwrap();
        assert_eq!(committed.models.len(), 1);
        assert_eq!(committed.models[0].total, 10.0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sums_by_model_largest_first_and_empty_is_empty() {
        let result = summarize(&[
            user("u1", None),
            reply("a1", Some("u1"), "opus", 100.0, 1.0),
            reply("a2", Some("a1"), "haiku", 300.0, 0.5),
            reply("a3", Some("a2"), "opus", 50.0, 0.25),
        ]);
        assert_eq!(result.models.len(), 2);
        assert_eq!(result.models[0].model_id, "haiku");
        assert_eq!(result.models[0].total, 300.0);
        assert_eq!(result.models[1].total, 150.0);
        assert!((result.models[1].cost - 1.25).abs() < 1e-9);
        assert!(result.whole.is_none());
        assert!(summarize_session_usage("").models.is_empty());
    }

    #[test]
    fn only_the_last_entry_branch_counts_and_bad_lines_are_skipped() {
        let result = summarize(&[
            user("u1", None),
            reply("old", Some("u1"), "opus", 1000.0, 9.0),
            reply("new", Some("u1"), "opus", 10.0, 0.1),
            "{not json".into(),
            "{\"type\":\"message\",\"id\":\"half".into(),
        ]);
        assert_eq!(result.models.len(), 1);
        assert_eq!(result.models[0].total, 10.0);
    }

    #[test]
    fn compaction_starts_at_first_kept_and_whole_covers_the_branch() {
        let compaction = serde_json::json!({
            "type": "compaction", "id": "c1", "parentId": "a2", "firstKeptEntryId": "a2"
        })
        .to_string();
        let result = summarize(&[
            user("u1", None),
            reply("a1", Some("u1"), "opus", 1000.0, 10.0),
            reply("a2", Some("a1"), "opus", 200.0, 2.0),
            compaction,
            reply("a3", Some("c1"), "opus", 30.0, 0.3),
        ]);
        assert_eq!(result.models[0].total, 230.0);
        assert_eq!(result.compactions, 1);
        let whole = result.whole.unwrap();
        assert_eq!(whole.total, 1230.0);
        assert!((whole.cost - 12.3).abs() < 1e-9);
    }

    #[test]
    fn compaction_without_first_kept_starts_after_it() {
        let compaction =
            serde_json::json!({ "type": "compaction", "id": "c1", "parentId": "a1" }).to_string();
        let result = summarize(&[
            reply("a1", None, "opus", 1000.0, 10.0),
            compaction,
            reply("a2", Some("c1"), "opus", 5.0, 0.05),
        ]);
        assert_eq!(result.models[0].total, 5.0);
    }

    #[test]
    fn model_usage_follows_omp_window_and_branch_rules() {
        let compaction = serde_json::json!({
            "type": "compaction", "id": "c1", "parentId": "a2", "firstKeptEntryId": "a2"
        })
        .to_string();
        let result = summarize(&[
            user("u1", None),
            reply("a1", Some("u1"), "opus", 1000.0, 10.0),
            model_usage("m0", Some("a1"), 7.0, 0.07, Value::Null),
            user("u2", Some("m0")),
            model_usage("m1", Some("u2"), 20.0, 0.2, Value::Null),
            reply("a2", Some("m1"), "opus", 200.0, 2.0),
            compaction,
            model_usage(
                "m2",
                Some("c1"),
                3.0,
                0.03,
                serde_json::json!({ "purpose": "cache-warm", "cacheRefresh": { "sentAt": 1, "hit": true } }),
            ),
            reply("a3", Some("m2"), "opus", 30.0, 0.3),
            model_usage(
                "late",
                Some("a1"),
                500.0,
                5.0,
                serde_json::json!({ "activeLeafId": "a3" }),
            ),
        ]);
        assert_eq!(result.models.len(), 2);
        assert_eq!(result.models[0].model_id, "opus");
        assert_eq!(result.models[0].total, 230.0);
        assert_eq!(result.models[0].requests, 2);
        assert_eq!(result.models[1].model_id, "haiku");
        assert_eq!(result.models[1].total, 23.0);
        assert_eq!(result.models[1].requests, 2);
        let whole = result.whole.unwrap();
        assert_eq!(whole.total, 1260.0);
        assert!((whole.cost - 12.6).abs() < 1e-9);
    }

    #[test]
    fn active_leaf_override_and_null_leaf() {
        let base = [
            user("u1", None),
            reply("a1", Some("u1"), "opus", 100.0, 1.0),
            reply("a2", Some("a1"), "opus", 10.0, 0.1),
        ];
        let with_leaf = |leaf: Value| {
            let mut lines = base.to_vec();
            lines.push(model_usage(
                "late",
                Some("a1"),
                5.0,
                0.05,
                serde_json::json!({ "activeLeafId": leaf }),
            ));
            summarize(&lines).models
        };
        assert_eq!(with_leaf(serde_json::json!("a2"))[0].total, 110.0);
        assert_eq!(with_leaf(serde_json::json!("gone"))[0].total, 110.0);
        assert!(with_leaf(Value::Null).is_empty());
    }

    #[test]
    fn reset_boundary_after_compaction_wins() {
        let compaction = serde_json::json!({
            "type": "compaction", "id": "c1", "parentId": "a1", "firstKeptEntryId": "a1"
        })
        .to_string();
        let reset = serde_json::json!({ "type": "reset_boundary", "id": "r1", "parentId": "a2" })
            .to_string();
        let result = summarize(&[
            user("u1", None),
            reply("a1", Some("u1"), "opus", 1000.0, 10.0),
            compaction,
            reply("a2", Some("c1"), "opus", 100.0, 1.0),
            reset,
            model_usage("m1", Some("r1"), 4.0, 0.04, Value::Null),
            reply("a3", Some("m1"), "opus", 5.0, 0.05),
        ]);
        assert_eq!(result.models[0].total, 5.0);
        assert_eq!(result.models[1].total, 4.0);
        let whole = result.whole.unwrap();
        assert_eq!(whole.total, 1109.0);
        assert!((whole.cost - 11.09).abs() < 1e-9);
    }
}
