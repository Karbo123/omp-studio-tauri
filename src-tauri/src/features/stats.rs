// omp 的 stats.db（只读）：会话请求记录和每日/每模型用量。表结构不是公开契约，读之前先检查表和列。
// 热力图读库带 3 分钟缓存；刷新统一走 sync_stats_db 的单飞同步（同一时间只跑一个 `omp stats --json`）。
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::TimeZone;
use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Value};

use crate::state::AppState;

const TRACE_LIMIT: i64 = 500;
const DAY_MS: i64 = 24 * 60 * 60 * 1000;
const SYNC_TIMEOUT: Duration = Duration::from_secs(15 * 60);
const HEATMAP_TTL: Duration = Duration::from_secs(3 * 60);
const HEATMAP_DAYS: i64 = 365;

struct SyncGate {
    result: parking_lot::Mutex<Option<Result<(), String>>>,
    ready: parking_lot::Condvar,
}

static SYNCING: parking_lot::Mutex<Option<Arc<SyncGate>>> = parking_lot::Mutex::new(None);

struct HeatmapCache {
    at: Instant,
    value: Value,
}

static HEATMAP_CACHE: parking_lot::Mutex<Option<HeatmapCache>> = parking_lot::Mutex::new(None);

pub fn db_path(state: &AppState) -> PathBuf {
    let config = std::env::var("PI_CONFIG_DIR")
        .ok()
        .filter(|value| !value.is_empty());
    let root = match config {
        Some(dir) if Path::new(&dir).is_absolute() => PathBuf::from(dir),
        Some(dir) => state.paths.home.join(dir),
        None => state.paths.home.join(".omp"),
    };
    let profile = std::env::var("OMP_PROFILE")
        .or_else(|_| std::env::var("PI_PROFILE"))
        .unwrap_or_default();
    if profile.is_empty() || profile == "default" {
        root.join("stats.db")
    } else {
        root.join("profiles").join(profile).join("stats.db")
    }
}

fn open(state: &AppState) -> Result<Option<Connection>, String> {
    let path = db_path(state);
    if !path.exists() {
        return Ok(None);
    }
    let connection = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|error| format!("cannot open omp stats.db: {error}"))?;
    connection
        .busy_timeout(Duration::from_secs(5))
        .map_err(|error| error.to_string())?;
    Ok(Some(connection))
}

fn require_schema(connection: &Connection, tables: &[(&str, &[&str])]) -> Result<(), String> {
    let mut problems = Vec::new();
    for (table, columns) in tables {
        let mut statement = connection
            .prepare(&format!("PRAGMA table_info({table})"))
            .map_err(|error| error.to_string())?;
        let present: HashSet<String> = statement
            .query_map([], |row| row.get::<_, String>(1))
            .map_err(|error| error.to_string())?
            .filter_map(Result::ok)
            .collect();
        if present.is_empty() {
            problems.push(format!("table {table} is missing"));
            continue;
        }
        let missing: Vec<&str> = columns
            .iter()
            .copied()
            .filter(|column| !present.contains(*column))
            .collect();
        if !missing.is_empty() {
            problems.push(format!(
                "table {table} has no column {}",
                missing.join(", ")
            ));
        }
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "omp stats.db schema mismatch: {}",
            problems.join("; ")
        ))
    }
}

/// Windows 上 canonicalize 会加 `\\?\` 前缀（UNC 是 `\\?\UNC\…`），stats.db 里存的是普通路径。
fn strip_verbatim(path: String) -> String {
    #[cfg(windows)]
    {
        if let Some(rest) = path.strip_prefix(r"\\?\") {
            return match rest.strip_prefix(r"UNC\") {
                Some(unc) => format!(r"\\{unc}"),
                None => rest.to_string(),
            };
        }
        path
    }
    #[cfg(not(windows))]
    {
        path
    }
}

fn resolve_key(connection: &Connection, session_file: &str) -> Result<Option<String>, String> {
    let exact = strip_verbatim(
        std::fs::canonicalize(session_file)
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_else(|_| session_file.to_string()),
    );
    let mut candidates = vec![exact.clone()];
    if exact != session_file {
        candidates.push(session_file.to_string());
    }
    for candidate in candidates {
        let found: Option<String> = connection
            .query_row(
                "SELECT session_file FROM messages WHERE session_file = ? LIMIT 1",
                [&candidate],
                |row| row.get(0),
            )
            .ok();
        if found.is_some() {
            return Ok(found);
        }
    }
    #[cfg(windows)]
    {
        let fuzzy = exact.replace('/', "\\").to_lowercase();
        let found: Option<String> = connection
            .query_row(
                "SELECT session_file FROM messages WHERE lower(replace(session_file, '/', '\\')) = ? LIMIT 1",
                [&fuzzy],
                |row| row.get(0),
            )
            .ok();
        return Ok(found);
    }
    #[allow(unreachable_code)]
    Ok(None)
}

pub fn session_trace(state: &AppState, session_file: &str) -> Result<Value, String> {
    let Some(connection) = open(state)? else {
        return Ok(json!({ "hasDatabase": false, "requests": [], "truncated": false }));
    };
    require_schema(
        &connection,
        &[
            (
                "messages",
                &[
                    "id",
                    "session_file",
                    "entry_id",
                    "model",
                    "provider",
                    "timestamp",
                    "duration",
                    "ttft",
                    "stop_reason",
                    "error_message",
                    "input_tokens",
                    "output_tokens",
                    "cache_read_tokens",
                    "cache_write_tokens",
                    "total_tokens",
                    "cost_total",
                    "agent_type",
                    "service_tier",
                ],
            ),
            (
                "tool_calls",
                &[
                    "id",
                    "session_file",
                    "entry_id",
                    "tool_name",
                    "is_error",
                    "args_chars",
                    "result_chars",
                ],
            ),
        ],
    )?;
    let Some(key) = resolve_key(&connection, session_file)? else {
        return Ok(json!({ "hasDatabase": true, "requests": [], "truncated": false }));
    };
    let mut statement = connection
        .prepare(
            "SELECT entry_id, model, provider, timestamp, duration, ttft, stop_reason, error_message, input_tokens, output_tokens, cache_read_tokens, cache_write_tokens, total_tokens, cost_total, agent_type, service_tier FROM messages WHERE session_file = ? ORDER BY timestamp DESC, id DESC LIMIT ?",
        )
        .map_err(|error| error.to_string())?;
    let mut rows = statement
        .query([&key, &(TRACE_LIMIT + 1).to_string()])
        .map_err(|error| error.to_string())?;
    let mut requests = Vec::new();
    while let Some(row) = rows.next().map_err(|error| error.to_string())? {
        let text = |index: usize| {
            row.get::<_, Option<String>>(index)
                .ok()
                .flatten()
                .unwrap_or_default()
        };
        let number = |index: usize| {
            row.get::<_, Option<f64>>(index)
                .ok()
                .flatten()
                .unwrap_or(0.0)
        };
        requests.push(json!({
            "entryId": text(0),
            "model": text(1),
            "provider": text(2),
            "timestamp": number(3),
            "durationMs": row.get::<_, Option<f64>>(4).ok().flatten(),
            "ttftMs": row.get::<_, Option<f64>>(5).ok().flatten(),
            "stopReason": text(6),
            "errorMessage": row.get::<_, Option<String>>(7).ok().flatten().filter(|value| !value.is_empty()),
            "input": number(8),
            "output": number(9),
            "cacheRead": number(10),
            "cacheWrite": number(11),
            "total": number(12),
            "costUsd": number(13),
            "agentType": if text(14).is_empty() { "main".into() } else { text(14) },
            "serviceTier": row.get::<_, Option<String>>(15).ok().flatten().filter(|value| !value.is_empty()),
            "tools": [],
        }));
    }
    let truncated = requests.len() > TRACE_LIMIT as usize;
    requests.truncate(TRACE_LIMIT as usize);
    let entries: HashSet<String> = requests
        .iter()
        .filter_map(|request| {
            request
                .get("entryId")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .collect();
    let mut tools: HashMap<String, Vec<Value>> = HashMap::new();
    let mut statement = connection
        .prepare("SELECT entry_id, tool_name, is_error, args_chars, result_chars FROM tool_calls WHERE session_file = ? ORDER BY id")
        .map_err(|error| error.to_string())?;
    let mut rows = statement.query([&key]).map_err(|error| error.to_string())?;
    while let Some(row) = rows.next().map_err(|error| error.to_string())? {
        let entry: String = row.get(0).map_err(|error| error.to_string())?;
        if !entries.contains(&entry) {
            continue;
        }
        tools.entry(entry).or_default().push(json!({
            "name": row.get::<_, Option<String>>(1).ok().flatten().unwrap_or_default(),
            "isError": row.get::<_, Option<i64>>(2).ok().flatten().map(|value| value != 0),
            "argsChars": row.get::<_, Option<f64>>(3).ok().flatten().unwrap_or(0.0),
            "resultChars": row.get::<_, Option<f64>>(4).ok().flatten(),
        }));
    }
    for request in &mut requests {
        if let Some(entry) = request.get("entryId").and_then(Value::as_str) {
            request["tools"] = json!(tools.get(entry).cloned().unwrap_or_default());
        }
    }
    Ok(json!({ "hasDatabase": true, "requests": requests, "truncated": truncated }))
}

fn sync_stats_once(state: &AppState) -> Result<(), String> {
    // 和用量卡共用同一个有界、可中断的就绪等待。
    let ready = crate::features::omp_config::wait_omp_ready_bounded(
        state,
        std::time::Duration::from_secs(30),
    )?;
    let cwd = crate::features::omp_config::service_cwd(state)?;
    let output = crate::features::omp_config::run_omp(
        &ready.path,
        &cwd,
        vec!["stats".into(), "--json".into()],
        SYNC_TIMEOUT,
    )?;
    crate::features::omp_config::require_success("omp stats", &output)
}

/// 让 omp 自己跑一次 `omp stats --json` 把新会话同步进 stats.db：同一时间只跑一个，所有等待方拿到同一次结果；
/// 失败照常返回给调用方（界面显示原因），并作废热力图缓存。
pub fn sync_stats_db(state: &AppState) -> Result<(), String> {
    let (gate, owner) = {
        let mut slot = SYNCING.lock();
        match slot.as_ref() {
            Some(gate) => (Arc::clone(gate), false),
            None => {
                let gate = Arc::new(SyncGate {
                    result: parking_lot::Mutex::new(None),
                    ready: parking_lot::Condvar::new(),
                });
                *slot = Some(Arc::clone(&gate));
                (gate, true)
            }
        }
    };
    if !owner {
        let mut result = gate.result.lock();
        while result.is_none() {
            gate.ready.wait(&mut result);
        }
        return result
            .clone()
            .unwrap_or_else(|| Err("omp stats sync finished without a result".into()));
    }
    let outcome = sync_stats_once(state);
    invalidate_heatmap_cache();
    *gate.result.lock() = Some(outcome.clone());
    {
        let mut slot = SYNCING.lock();
        if slot
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, &gate))
        {
            *slot = None;
        }
    }
    gate.ready.notify_all();
    outcome
}

fn invalidate_heatmap_cache() {
    *HEATMAP_CACHE.lock() = None;
}

/// 近 365 天（含今天）每天的请求数、token、花费，和每天按模型的同样三项；读库结果带 3 分钟缓存。
pub fn heatmap(state: &AppState) -> Result<Value, String> {
    let mut cache = HEATMAP_CACHE.lock();
    if let Some(entry) = cache.as_ref() {
        if entry.at.elapsed() < HEATMAP_TTL {
            return Ok(entry.value.clone());
        }
    }
    match read_heatmap(state) {
        Ok(value) => {
            *cache = Some(HeatmapCache {
                at: Instant::now(),
                value: value.clone(),
            });
            Ok(value)
        }
        Err(error) => {
            // 读失败（库被锁、结构对不上）不缓存：下次再读。
            *cache = None;
            Err(error)
        }
    }
}

fn read_heatmap(state: &AppState) -> Result<Value, String> {
    let now = chrono::Local::now();
    let today = now.date_naive();
    let first_date = today - chrono::Duration::days(HEATMAP_DAYS - 1);
    let first_naive = first_date.and_hms_opt(0, 0, 0).unwrap_or_default();
    let first = chrono::Local
        .from_local_datetime(&first_naive)
        .earliest()
        .unwrap_or(now);
    let from = first_date.format("%Y-%m-%d").to_string();
    let to = today.format("%Y-%m-%d").to_string();
    let Some(connection) = open(state)? else {
        return Ok(
            json!({ "from": from, "to": to, "days": [], "modelDays": [], "hasDatabase": false }),
        );
    };
    require_schema(
        &connection,
        &[(
            "message_rollup",
            &[
                "bucket",
                "model",
                "provider",
                "requests",
                "total_tokens",
                "cost_total",
            ],
        )],
    )?;
    // 小时桶按 UTC 对齐；多取一天，让本地时区的第一天不缺头。
    let first_bucket = first.timestamp_millis() - DAY_MS;
    let mut statement = connection
        .prepare("SELECT bucket, model, provider, SUM(requests), SUM(total_tokens), TOTAL(cost_total) FROM message_rollup WHERE bucket >= ? GROUP BY bucket, model, provider")
        .map_err(|error| error.to_string())?;
    let mut rows = statement
        .query([first_bucket])
        .map_err(|error| error.to_string())?;
    let mut day_order: Vec<String> = Vec::new();
    let mut by_day: HashMap<String, (f64, f64, f64)> = HashMap::new();
    let mut model_order: Vec<(String, String, String)> = Vec::new();
    let mut by_model: HashMap<(String, String, String), (f64, f64, f64)> = HashMap::new();
    while let Some(row) = rows.next().map_err(|error| error.to_string())? {
        let bucket: i64 = row.get(0).unwrap_or(0);
        let model: String = row.get(1).unwrap_or_default();
        let provider: String = row.get(2).unwrap_or_default();
        let requests: f64 = row.get(3).unwrap_or(0.0);
        let tokens: f64 = row.get(4).unwrap_or(0.0);
        let cost: f64 = row.get(5).unwrap_or(0.0);
        let Some(at) = chrono::Local.timestamp_millis_opt(bucket).single() else {
            continue;
        };
        let date = at.format("%Y-%m-%d").to_string();
        if date < from {
            continue;
        }
        if !by_day.contains_key(&date) {
            day_order.push(date.clone());
        }
        let day = by_day.entry(date.clone()).or_default();
        day.0 += requests;
        day.1 += tokens;
        day.2 += cost;
        let key = (date, provider, model);
        if !by_model.contains_key(&key) {
            model_order.push(key.clone());
        }
        let entry = by_model.entry(key).or_default();
        entry.0 += requests;
        entry.1 += tokens;
        entry.2 += cost;
    }
    let mut day_values: Vec<(String, f64, f64, f64)> = day_order
        .into_iter()
        .map(|date| {
            let (requests, tokens, cost) = by_day.get(&date).copied().unwrap_or_default();
            (date, requests, tokens, cost)
        })
        .collect();
    day_values.sort_by(|left, right| left.0.cmp(&right.0));
    let days = day_values
        .into_iter()
        .map(|(date, requests, tokens, cost)| {
            json!({ "date": date, "requests": requests.round() as i64, "tokens": tokens.round() as i64, "costUsd": cost })
        })
        .collect::<Vec<_>>();
    let mut model_values: Vec<(String, String, String, f64, f64, f64)> = model_order
        .into_iter()
        .map(|key| {
            let (requests, tokens, cost) = by_model.get(&key).copied().unwrap_or_default();
            (key.0, key.1, key.2, requests, tokens, cost)
        })
        .collect();
    // 只按日期稳定排序：同一天内保留 SQL 返回的顺序（和参考版的 Map 插入顺序一致）。
    model_values.sort_by(|left, right| left.0.cmp(&right.0));
    let model_days = model_values
        .into_iter()
        .filter(|(_, _, _, _, tokens, cost)| *tokens > 0.0 || *cost > 0.0)
        .map(|(date, provider, model, requests, tokens, cost)| {
            json!({
                "date": date,
                "model": model,
                "provider": provider,
                "requests": requests.round() as i64,
                "tokens": tokens.round() as i64,
                "costUsd": cost,
            })
        })
        .collect::<Vec<_>>();
    Ok(
        json!({ "from": from, "to": to, "days": days, "modelDays": model_days, "hasDatabase": true }),
    )
}
