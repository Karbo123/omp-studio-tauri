// 用量：`omp usage --json` 的订阅额度 + `omp stats --json` 的小时序列按本地日期汇总成热力图。
// stats.db 的 per-model 每日明细没有接（stats 的 modelSeries 只有请求数），modelDays 留空。
use std::collections::BTreeMap;
use std::time::Duration;

use chrono::{Local, TimeZone};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::features::omp_config::{omp_ready, run_omp};
use crate::state::AppState;

pub fn dispatch(_app: &tauri::AppHandle, state: &AppState, name: &str, args: &[Value]) -> Option<Result<Value, String>> {
    let result = match name {
        "getUsageQuota" => quota(state),
        "getUsageHeatmap" => heatmap(state),
        _ => return None,
    };
    Some(result)
}

fn number(value: Option<&Value>) -> Option<f64> {
    value.and_then(Value::as_f64).filter(|value| value.is_finite())
}

fn string(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_str).filter(|value| !value.is_empty()).map(str::to_owned)
}

fn run_json(state: &AppState, args: &[&str], timeout: u64) -> Result<Value, String> {
    let ready = omp_ready(state)?;
    let cwd = state.paths.user_data.join("service");
    std::fs::create_dir_all(&cwd).map_err(|error| error.to_string())?;
    let output = run_omp(
        &ready.path,
        &cwd,
        args.iter().map(|arg| arg.to_string()).collect(),
        Duration::from_secs(timeout),
    )?;
    if output.code != 0 {
        return Err(crate::features::omp_config::failure_message(&output));
    }
    serde_json::from_str(&output.stdout_text()).map_err(|error| format!("omp returned invalid JSON: {error}"))
}

fn quota(state: &AppState) -> Result<Value, String> {
    let root = run_json(state, &["usage", "--json"], 60)?;
    let now = Local::now().timestamp_millis();
    let accounts = root
        .get("reports")
        .and_then(Value::as_array)
        .map(|reports| reports.iter().filter_map(account).collect::<Vec<_>>())
        .unwrap_or_default();
    let unavailable = root
        .get("accountsWithoutUsage")
        .and_then(Value::as_array)
        .map(|entries| {
            entries
                .iter()
                .filter_map(|entry| {
                    let provider = string(entry.get("provider"))?;
                    let base = if entry.get("type").and_then(Value::as_str) == Some("api_key") {
                        "API key".to_string()
                    } else {
                        string(entry.get("email"))
                            .or_else(|| string(entry.get("accountId")))
                            .or_else(|| string(entry.get("projectId")))
                            .or_else(|| string(entry.get("enterpriseUrl")))
                            .unwrap_or_else(|| "OAuth account".into())
                    };
                    let org = string(entry.get("orgName")).or_else(|| string(entry.get("orgId")));
                    let label = match org {
                        Some(org) if org != base => format!("{base} · {org}"),
                        _ => base,
                    };
                    Some(json!({ "provider": provider, "label": label }))
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    Ok(json!({
        "generatedAt": number(root.get("generatedAt")).unwrap_or(now as f64),
        "accounts": accounts,
        "unavailable": unavailable,
    }))
}

fn account(report: &Value) -> Option<Value> {
    let provider = string(report.get("provider"))?;
    let metadata = report.get("metadata").and_then(Value::as_object);
    let limits = report
        .get("limits")
        .and_then(Value::as_array)
        .map(|limits| limits.iter().filter_map(limit).collect::<Vec<_>>())
        .unwrap_or_default();
    let notes = report
        .get("notes")
        .and_then(Value::as_array)
        .map(|notes| notes.iter().filter_map(Value::as_str).map(str::to_owned).collect::<Vec<_>>())
        .unwrap_or_default();
    let scope_account = report
        .get("limits")
        .and_then(Value::as_array)
        .and_then(|limits| limits.first())
        .and_then(|limit| limit.get("scope"))
        .and_then(|scope| string(scope.get("accountId")));
    Some(json!({
        "provider": provider,
        "account": metadata.and_then(|metadata| string(metadata.get("email")))
            .or(scope_account)
            .or_else(|| metadata.and_then(|metadata| string(metadata.get("accountId")))),
        "limits": limits,
        "notes": notes,
        "fetchedAt": number(report.get("fetchedAt")),
        "planType": metadata.and_then(|metadata| string(metadata.get("planType"))),
        "planEndsAt": metadata.and_then(|metadata| number(metadata.get("planEndsAt"))),
        "autoRenew": metadata.and_then(|metadata| metadata.get("autoRenew")).and_then(Value::as_bool),
        "daybreak": metadata.and_then(|metadata| metadata.get("daybreak")).and_then(Value::as_bool).unwrap_or(false),
        "resetCredits": reset_credits(report.get("resetCredits")),
        "identityHash": identity_hash(&provider, metadata),
    }))
}

fn limit(raw: &Value) -> Option<Value> {
    let object = raw.as_object()?;
    let window = object.get("window").and_then(Value::as_object);
    let amount = object.get("amount").and_then(Value::as_object);
    let used_fraction = amount.and_then(|amount| {
        number(amount.get("usedFraction"))
            .or_else(|| {
                let used = number(amount.get("used"))?;
                let limit = number(amount.get("limit"))?;
                (limit > 0.0).then_some(used / limit)
            })
            .or_else(|| {
                if amount.get("unit").and_then(Value::as_str) == Some("percent") {
                    number(amount.get("used")).map(|used| used / 100.0)
                } else {
                    None
                }
            })
            .or_else(|| number(amount.get("remainingFraction")).map(|remaining| (1.0 - remaining).max(0.0)))
    });
    let status = match object.get("status").and_then(Value::as_str) {
        Some(status @ ("ok" | "warning" | "exhausted")) => status,
        _ => "unknown",
    };
    Some(json!({
        "id": string(object.get("id")).unwrap_or_default(),
        "label": string(object.get("label")).or_else(|| window.and_then(|window| string(window.get("label")))).unwrap_or_default(),
        "windowLabel": window.and_then(|window| string(window.get("label"))),
        "usedFraction": used_fraction,
        "resetsAt": window.and_then(|window| number(window.get("resetsAt"))),
        "status": status,
    }))
}

fn reset_credits(raw: Option<&Value>) -> Option<Value> {
    let object = raw?.as_object()?;
    let banked = number(object.get("availableCount")).unwrap_or(0.0).max(0.0) as i64;
    if banked == 0 {
        return None;
    }
    let redeemable = number(object.get("redeemableCount")).unwrap_or(banked as f64).max(0.0) as i64;
    Some(json!({
        "bankedCount": banked,
        "redeemableCount": redeemable,
        "soonestExpiryAt": Value::Null,
        "unavailableReason": string(object.get("reason")),
    }))
}

fn identity_hash(provider: &str, metadata: Option<&Map<String, Value>>) -> Option<String> {
    let metadata = metadata?;
    let account_id = string(metadata.get("accountId"));
    let email = string(metadata.get("email"));
    if account_id.is_none() && email.is_none() {
        return None;
    }
    let parts = [
        provider.to_string(),
        account_id.unwrap_or_default(),
        email.unwrap_or_default(),
        string(metadata.get("orgId")).unwrap_or_default(),
        string(metadata.get("projectId")).unwrap_or_default(),
    ];
    let mut hasher = Sha256::new();
    hasher.update(parts.join("\0"));
    Some(format!("{:x}", hasher.finalize()))
}

fn heatmap(state: &AppState) -> Result<Value, String> {
    let root = run_json(state, &["stats", "--json"], 120)?;
    let now = Local::now();
    let from = (now - chrono::Duration::days(365)).format("%Y-%m-%d").to_string();
    let to = now.format("%Y-%m-%d").to_string();
    let mut days: BTreeMap<String, (f64, f64, f64)> = BTreeMap::new();
    for point in root.get("timeSeries").and_then(Value::as_array).into_iter().flatten() {
        let Some(timestamp) = point.get("timestamp").and_then(Value::as_i64) else {
            continue;
        };
        let Some(at) = Local.timestamp_millis_opt(timestamp).single() else {
            continue;
        };
        let date = at.format("%Y-%m-%d").to_string();
        if date < from || date > to {
            continue;
        }
        let entry = days.entry(date).or_insert((0.0, 0.0, 0.0));
        entry.0 += point.get("requests").and_then(Value::as_f64).unwrap_or(0.0);
        entry.1 += point.get("tokens").and_then(Value::as_f64).unwrap_or(0.0);
        entry.2 += point.get("cost").and_then(Value::as_f64).unwrap_or(0.0);
    }
    let days = days
        .into_iter()
        .map(|(date, (requests, tokens, cost))| {
            json!({ "date": date, "requests": requests, "tokens": tokens, "costUsd": cost })
        })
        .collect::<Vec<_>>();
    Ok(json!({
        "from": from,
        "to": to,
        "days": days,
        "modelDays": [],
        "hasDatabase": true,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_limits_and_hash() {
        let report = json!({
            "provider": "anthropic",
            "metadata": { "email": "a@b.c", "accountId": "x" },
            "limits": [{
                "id": "5h", "label": "5 hour", "status": "ok",
                "window": { "label": "5h", "resetsAt": 123 },
                "amount": { "used": 2, "limit": 10 }
            }]
        });
        let account = account(&report).unwrap();
        assert_eq!(account["account"], "a@b.c");
        assert_eq!(account["limits"][0]["usedFraction"], 0.2);
        assert!(account["identityHash"].as_str().unwrap().len() == 64);
    }
}
