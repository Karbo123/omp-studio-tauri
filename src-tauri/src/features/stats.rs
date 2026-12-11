// omp 的 stats.db（只读）：会话请求记录和每日/每模型用量。表结构不是公开契约，读之前先检查表和列。
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::TimeZone;
use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Value};

use crate::state::AppState;

const TRACE_LIMIT: i64 = 500;
const DAY_MS: i64 = 24 * 60 * 60 * 1000;

pub fn db_path(state: &AppState) -> PathBuf {
    let config = std::env::var("PI_CONFIG_DIR").ok().filter(|value| !value.is_empty());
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
            problems.push(format!("table {table} has no column {}", missing.join(", ")));
        }
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(format!("omp stats.db schema mismatch: {}", problems.join("; ")))
    }
}

fn resolve_key(connection: &Connection, session_file: &str) -> Result<Option<String>, String> {
    let exact = std::fs::canonicalize(session_file)
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_else(|_| session_file.to_string());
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
            ("messages", &["id", "session_file", "entry_id", "model", "provider", "timestamp", "duration", "ttft", "stop_reason", "error_message", "input_tokens", "output_tokens", "cache_read_tokens", "cache_write_tokens", "total_tokens", "cost_total", "agent_type", "service_tier"]),
            ("tool_calls", &["id", "session_file", "entry_id", "tool_name", "is_error", "args_chars", "result_chars"]),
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
        let text = |index: usize| row.get::<_, Option<String>>(index).ok().flatten().unwrap_or_default();
        let number = |index: usize| row.get::<_, Option<f64>>(index).ok().flatten().unwrap_or(0.0);
        requests.push(json!({
            "entryId": text(0),
            "model": text(1),
            "provider": text(2),
            "timestamp": number(3),
            "durationMs": row.get::<_, Option<f64>>(4).ok().flatten(),
            "ttftMs": row.get::<_, Option<f64>>(5).ok().flatten(),
            "stopReason": text(6),
            "errorMessage": row.get::<_, Option<String>>(7).ok().flatten(),
            "input": number(8),
            "output": number(9),
            "cacheRead": number(10),
            "cacheWrite": number(11),
            "total": number(12),
            "costUsd": number(13),
            "agentType": if text(14).is_empty() { "main".into() } else { text(14) },
            "serviceTier": row.get::<_, Option<String>>(15).ok().flatten(),
            "tools": [],
        }));
    }
    let truncated = requests.len() > TRACE_LIMIT as usize;
    requests.truncate(TRACE_LIMIT as usize);
    let entries: HashSet<String> = requests
        .iter()
        .filter_map(|request| request.get("entryId").and_then(Value::as_str).map(str::to_owned))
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

pub fn heatmap(state: &AppState) -> Result<Value, String> {
    let now = chrono::Local::now();
    let from = (now - chrono::Duration::days(365)).format("%Y-%m-%d").to_string();
    let to = now.format("%Y-%m-%d").to_string();
    let Some(connection) = open(state)? else {
        return Ok(json!({ "from": from, "to": to, "days": [], "modelDays": [], "hasDatabase": false }));
    };
    require_schema(
        &connection,
        &[("message_rollup", &["bucket", "model", "provider", "requests", "total_tokens", "cost_total"])],
    )?;
    let first = (now - chrono::Duration::days(365)).timestamp_millis() - DAY_MS;
    let mut statement = connection
        .prepare("SELECT bucket, model, provider, SUM(requests), SUM(total_tokens), TOTAL(cost_total) FROM message_rollup WHERE bucket >= ? GROUP BY bucket, model, provider")
        .map_err(|error| error.to_string())?;
    let mut rows = statement.query([first]).map_err(|error| error.to_string())?;
    let mut by_day: std::collections::BTreeMap<String, (f64, f64, f64)> = std::collections::BTreeMap::new();
    let mut by_model: std::collections::BTreeMap<(String, String, String), (f64, f64, f64)> = std::collections::BTreeMap::new();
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
        let day = by_day.entry(date.clone()).or_default();
        day.0 += requests;
        day.1 += tokens;
        day.2 += cost;
        let entry = by_model.entry((date, provider, model)).or_default();
        entry.0 += requests;
        entry.1 += tokens;
        entry.2 += cost;
    }
    let days = by_day
        .into_iter()
        .map(|(date, (requests, tokens, cost))| json!({ "date": date, "requests": requests, "tokens": tokens, "costUsd": cost }))
        .collect::<Vec<_>>();
    let model_days = by_model
        .into_iter()
        .filter(|(_, (_, tokens, cost))| *tokens > 0.0 || *cost > 0.0)
        .map(|((date, provider, model), (requests, tokens, cost))| {
            json!({ "date": date, "model": model, "provider": provider, "requests": requests, "tokens": tokens, "costUsd": cost })
        })
        .collect::<Vec<_>>();
    Ok(json!({ "from": from, "to": to, "days": days, "modelDays": model_days, "hasDatabase": true }))
}
