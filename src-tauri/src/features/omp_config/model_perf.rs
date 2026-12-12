// 模型的实测速度：agent 目录的 agent.db `model_perf`（omp 每轮记下的输出 token、生成耗时、首字延迟），只读。
// 和参考版 model-perf.ts 一样用 SQLite 只读连接（WAL 下 omp 同时在写时短暂等待，不直接 BUSY）。
use std::collections::HashSet;
use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Map, Value};

/// 请求的、有采样的模型的实测速度，键 `provider/modelId`；库不存在时为空。
pub fn read_model_perf(agent_dir: &Path, keys: &[Value]) -> Result<Value, String> {
    let mut wanted = HashSet::new();
    for key in keys {
        let Some(record) = key.as_object() else {
            continue;
        };
        let (Some(provider), Some(model_id)) = (
            record.get("provider").and_then(Value::as_str),
            record.get("modelId").and_then(Value::as_str),
        ) else {
            continue;
        };
        wanted.insert(format!("{provider}/{model_id}"));
    }
    if wanted.is_empty() {
        return Ok(json!({}));
    }
    let file = agent_dir.join("agent.db");
    if !file.exists() {
        return Ok(json!({}));
    }
    let connection = Connection::open_with_flags(&file, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|error| format!("cannot open agent.db: {error}"))?;
    // 参考版 timeout: 2000。
    connection
        .busy_timeout(Duration::from_millis(2_000))
        .map_err(|error| error.to_string())?;
    let mut statement = connection
        .prepare(
            "SELECT model_key, samples, output_tokens, gen_ms, ttft_samples, ttft_ms FROM model_perf",
        )
        .map_err(|error| error.to_string())?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, f64>(1)?,
                row.get::<_, f64>(2)?,
                row.get::<_, f64>(3)?,
                row.get::<_, f64>(4)?,
                row.get::<_, f64>(5)?,
            ))
        })
        .map_err(|error| error.to_string())?;
    let mut out = Map::new();
    for row in rows {
        let (model_key, samples, output_tokens, gen_ms, ttft_samples, ttft_ms) =
            row.map_err(|error| error.to_string())?;
        if !wanted.contains(&model_key) || samples <= 0.0 {
            continue;
        }
        out.insert(
            model_key,
            json!({
                "tokensPerSecond": if gen_ms > 0.0 { Value::from(output_tokens / gen_ms * 1000.0) } else { Value::Null },
                "ttftMs": if ttft_samples > 0.0 { Value::from(ttft_ms / ttft_samples) } else { Value::Null },
                "samples": samples.round() as i64,
            }),
        );
    }
    Ok(Value::Object(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_requested_rows_and_skips_unsampled_models() {
        let dir = std::env::temp_dir().join(format!("omp-model-perf-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let connection = Connection::open(dir.join("agent.db")).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE model_perf (
                    model_key TEXT PRIMARY KEY, samples INTEGER, output_tokens INTEGER,
                    gen_ms REAL, ttft_samples INTEGER, ttft_ms REAL
                );
                INSERT INTO model_perf VALUES ('p/m', 4, 400, 1000, 2, 200);
                INSERT INTO model_perf VALUES ('p/none', 0, 10, 10, 0, 0);
                INSERT INTO model_perf VALUES ('p/other', 2, 20, 100, 1, 50);",
            )
            .unwrap();
        drop(connection);

        let perf = read_model_perf(
            &dir,
            &[json!({ "provider": "p", "modelId": "m" })],
        )
        .unwrap();
        assert_eq!(perf["p/m"]["tokensPerSecond"], json!(400.0));
        assert_eq!(perf["p/m"]["ttftMs"], json!(100.0));
        assert_eq!(perf["p/m"]["samples"], json!(4));
        assert!(perf.get("p/other").is_none());
        assert!(perf.get("p/none").is_none());

        std::fs::remove_file(dir.join("agent.db")).unwrap();
        assert_eq!(
            read_model_perf(&dir, &[json!({ "provider": "p", "modelId": "m" })]).unwrap(),
            json!({})
        );
        std::fs::remove_dir_all(dir).ok();
    }
}
