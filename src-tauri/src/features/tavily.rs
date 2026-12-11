// Tavily 备用 key：存在 studio 扩展目录里，界面只拿到个数和每个 key 的用量。
use std::time::Duration;

use serde_json::{json, Value};

use crate::state::AppState;

fn keys_file(state: &AppState) -> std::path::PathBuf {
    state
        .paths
        .omp_agent_dir
        .join("extensions")
        .join("studio-accounts")
        .join("tavily-keys.json")
}

pub fn read_backup_keys(state: &AppState) -> Result<Vec<String>, String> {
    let text = match std::fs::read_to_string(keys_file(state)) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.to_string()),
    };
    // 文件坏了要报出来：界面让用户重新填，而不是悄悄当成没有备用 key。
    let value = serde_json::from_str::<Value>(&text)
        .map_err(|error| format!("tavily-keys.json is not valid JSON: {error}"))?;
    Ok(value
        .as_array()
        .map(|keys| {
            keys.iter()
                .filter_map(Value::as_str)
                .filter(|key| !key.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default())
}

pub fn write_backup_keys(state: &AppState, keys: &[String]) -> Result<(), String> {
    let file = keys_file(state);
    if keys.is_empty() {
        match std::fs::remove_file(&file) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.to_string()),
        }
    } else {
        if let Some(parent) = file.parent() {
            std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        crate::settings::write_json_atomic(&file, &keys).map_err(|error| error.to_string())
    }
}

pub fn set_backup_keys(state: &AppState, text: &str) -> Result<usize, String> {
    let mut keys = Vec::new();
    for key in text.split_whitespace().filter(|key| !key.is_empty()) {
        if !keys.iter().any(|existing| existing == key) {
            keys.push(key.to_string());
        }
    }
    write_backup_keys(state, &keys)?;
    Ok(keys.len())
}

fn number(value: Option<&Value>) -> Option<f64> {
    value
        .and_then(Value::as_f64)
        .filter(|number| number.is_finite())
}

pub fn usage_from_reply(reply: &Value) -> Value {
    let key = reply.get("key");
    if let Some(limit) = number(key.and_then(|key| key.get("limit"))) {
        let used = number(key.and_then(|key| key.get("usage"))).unwrap_or(0.0);
        return json!({
            "state": if used >= limit { "exhausted" } else { "ok" },
            "used": used,
            "limit": limit,
        });
    }
    let account = reply.get("account");
    let Some(plan_limit) = number(account.and_then(|account| account.get("plan_limit"))) else {
        return json!({ "state": "ok", "used": number(account.and_then(|account| account.get("plan_usage"))), "limit": null });
    };
    let used = number(account.and_then(|account| account.get("plan_usage"))).unwrap_or(0.0);
    let paygo_left =
        number(account.and_then(|account| account.get("paygo_limit"))).is_some_and(|limit| {
            number(account.and_then(|account| account.get("paygo_usage"))).unwrap_or(0.0) < limit
        });
    json!({
        "state": if used >= plan_limit && !paygo_left { "exhausted" } else { "ok" },
        "used": used,
        "limit": plan_limit,
    })
}

fn fetch_usage(key: &str) -> Value {
    let unknown = json!({ "state": "unknown", "used": null, "limit": null });
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(15))
        .build();
    let response = match agent
        .get("https://api.tavily.com/usage")
        .set("Authorization", &format!("Bearer {key}"))
        .call()
    {
        Ok(response) => response,
        Err(ureq::Error::Status(401, _)) | Err(ureq::Error::Status(403, _)) => {
            return json!({ "state": "invalid", "used": null, "limit": null });
        }
        Err(_) => return unknown,
    };
    let Ok(reply) = response.into_json::<Value>() else {
        return unknown;
    };
    usage_from_reply(&reply)
}

pub fn key_usage(state: &AppState) -> Result<Vec<Value>, String> {
    let ready = crate::features::omp_config::omp_ready(state)?;
    let cwd = crate::features::omp_config::service_cwd(state)?;
    let current = crate::features::git::exec::run(crate::features::git::exec::RunOptions {
        program: &ready.path,
        args: vec!["token".into(), "tavily".into()],
        cwd: Some(&cwd.to_string_lossy()),
        env: vec![
            ("NO_COLOR".into(), "1".into()),
            ("FORCE_COLOR".into(), "0".into()),
        ],
        input: None,
        timeout: Duration::from_secs(30),
        stdout_cap: 1024 * 1024,
        cancel: None,
    })
    .ok()
    .filter(|output| output.code == 0)
    .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
    .filter(|token| !token.is_empty());
    let backups = read_backup_keys(state)?;
    let mut keys: Vec<(&str, String)> = Vec::new();
    if let Some(current) = &current {
        keys.push(("current", current.clone()));
    }
    for key in backups {
        if current.as_deref() != Some(key.as_str()) {
            keys.push(("backup", key));
        }
    }
    // 每个 key 的用量并发请求（Electron 版是 Promise.all），结果顺序和 key 的列表一致。
    let usages = std::thread::scope(|scope| {
        let handles: Vec<_> = keys
            .iter()
            .map(|(role, key)| {
                scope.spawn(move || {
                    let mut usage = fetch_usage(key);
                    usage["role"] = Value::String((*role).into());
                    usage
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| {
                handle
                    .join()
                    .unwrap_or_else(|_| json!({ "state": "unknown", "used": null, "limit": null }))
            })
            .collect::<Vec<Value>>()
    });
    Ok(usages)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_usage_replies() {
        let key = serde_json::json!({ "key": { "usage": 5, "limit": 10 } });
        assert_eq!(usage_from_reply(&key)["state"], "ok");
        assert_eq!(usage_from_reply(&key)["used"], 5.0);
        let exhausted = serde_json::json!({ "account": { "plan_usage": 10, "plan_limit": 10, "paygo_usage": 0, "paygo_limit": 0 } });
        assert_eq!(usage_from_reply(&exhausted)["state"], "exhausted");
        let paygo = serde_json::json!({ "account": { "plan_usage": 10, "plan_limit": 10, "paygo_usage": 1, "paygo_limit": 5 } });
        assert_eq!(usage_from_reply(&paygo)["state"], "ok");
    }
}
