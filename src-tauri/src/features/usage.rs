// 用量数据（只读）：订阅账号额度（`omp usage --json`）+ 近一年每日/每模型消耗（omp 的 stats.db）。
// 热力图只在 `omp stats --json` 同步后才更新：刷新先走 stats::sync_stats_db 的单飞同步；读库有 3 分钟缓存。
use std::time::Duration;

use chrono::{Local, TimeZone};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::features::omp_config::{omp_ready, require_success, run_omp, service_cwd};
use crate::process::CommandOutput;
use crate::state::AppState;

const QUOTA_TIMEOUT_SECS: u64 = 60;

pub fn dispatch(
    _app: &tauri::AppHandle,
    state: &AppState,
    name: &str,
    args: &[Value],
) -> Option<Result<Value, String>> {
    let result = match name {
        "getUsageQuota" => {
            boolean_arg(args.first(), "refresh").and_then(|refresh| quota(state, refresh))
        }
        "getUsageHeatmap" => {
            boolean_arg(args.first(), "refresh").and_then(|refresh| heatmap(state, refresh))
        }
        _ => return None,
    };
    Some(result)
}

fn boolean_arg(value: Option<&Value>, name: &str) -> Result<bool, String> {
    value
        .and_then(Value::as_bool)
        .ok_or_else(|| format!("{name} 必须是布尔值"))
}

fn number(value: Option<&Value>) -> Option<f64> {
    value
        .and_then(Value::as_f64)
        .filter(|value| value.is_finite())
}

fn string(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

fn integer(value: Option<&Value>) -> Option<i64> {
    value
        .and_then(Value::as_f64)
        .filter(|value| value.is_finite())
        .map(|value| value.trunc() as i64)
}

fn run_output(state: &AppState, args: &[&str], timeout_secs: u64) -> Result<CommandOutput, String> {
    // 冷启动点用量卡时等发现 / 安装完成，而不是立刻报 "omp is not ready"。
    let ready =
        crate::features::omp_config::wait_omp_ready_bounded(state, Duration::from_secs(30))?;
    let cwd = service_cwd(state)?;
    run_omp(
        &ready.path,
        &cwd,
        args.iter().map(|arg| arg.to_string()).collect(),
        Duration::from_secs(timeout_secs),
    )
}

fn usage_json(state: &AppState) -> Result<Value, String> {
    let output = run_output(state, &["usage", "--json"], QUOTA_TIMEOUT_SECS)?;
    require_success("omp usage", &output)?;
    let text = output.stdout_text();
    // omp 前面可能打日志：从第一个 `{` 开始才是 JSON。
    let start = text
        .find('{')
        .ok_or_else(|| "omp returned invalid JSON: missing object".to_string())?;
    serde_json::from_str(&text[start..])
        .map_err(|error| format!("omp returned invalid JSON: {error}"))
}

fn invalidate_usage(state: &AppState) -> Result<(), String> {
    let output = run_output(state, &["usage", "invalidate"], QUOTA_TIMEOUT_SECS)?;
    require_success("omp usage invalidate", &output)
}

fn quota(state: &AppState, refresh: bool) -> Result<Value, String> {
    if refresh {
        invalidate_usage(state)?;
    }
    let root = usage_json(state)?;
    let now = Local::now().timestamp_millis();
    let accounts = root
        .get("reports")
        .and_then(Value::as_array)
        .map(|reports| {
            reports
                .iter()
                .filter_map(|report| account(report, now))
                .collect::<Vec<_>>()
        })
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
        "generatedAt": integer(root.get("generatedAt")).unwrap_or(now),
        "accounts": accounts,
        "unavailable": unavailable,
    }))
}

fn account(report: &Value, now: i64) -> Option<Value> {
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
        .map(|notes| {
            notes
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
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
        "planEndsAt": number(metadata.and_then(|metadata| metadata.get("planEndsAt"))),
        "autoRenew": metadata.and_then(|metadata| metadata.get("autoRenew")).and_then(Value::as_bool),
        "daybreak": metadata.and_then(|metadata| metadata.get("daybreak")).and_then(Value::as_bool).unwrap_or(false),
        "resetCredits": reset_credits(report.get("resetCredits"), now),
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
            .or_else(|| {
                number(amount.get("remainingFraction")).map(|remaining| (1.0 - remaining).max(0.0))
            })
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

fn parse_date_ms(text: &str) -> Option<i64> {
    if let Ok(value) = chrono::DateTime::parse_from_rfc3339(text) {
        return Some(value.timestamp_millis());
    }
    if let Ok(date) = chrono::NaiveDate::parse_from_str(text, "%Y-%m-%d") {
        return Some(
            chrono::Utc
                .from_utc_datetime(&date.and_hms_opt(0, 0, 0)?)
                .timestamp_millis(),
        );
    }
    if let Ok(value) = chrono::NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S") {
        return Some(
            Local
                .from_local_datetime(&value)
                .earliest()?
                .timestamp_millis(),
        );
    }
    None
}

/// 重置券：最近一张还没过期的到期时间（都过期了取最近过期的那张），和 omp 的 usage-display 一致。
fn reset_credits(raw: Option<&Value>, now: i64) -> Option<Value> {
    let object = raw?.as_object()?;
    let banked = number(object.get("availableCount"))
        .unwrap_or(0.0)
        .trunc()
        .max(0.0) as i64;
    if banked == 0 {
        return None;
    }
    let redeemable = number(object.get("redeemableCount"))
        .unwrap_or(banked as f64)
        .trunc()
        .max(0.0) as i64;
    let credits: Vec<&Map<String, Value>> = object
        .get("credits")
        .and_then(Value::as_array)
        .map(|credits| credits.iter().filter_map(Value::as_object).collect())
        .unwrap_or_default();
    let mut upcoming: Option<i64> = None;
    let mut lapsed: Option<i64> = None;
    for credit in &credits {
        let Some(expires) = string(credit.get("expiresAt")) else {
            continue;
        };
        if credit.get("remainingCount").and_then(Value::as_f64) == Some(0.0)
            || credit.get("status").and_then(Value::as_str) == Some("redeemed")
        {
            continue;
        }
        let Some(at) = parse_date_ms(&expires) else {
            continue;
        };
        if at > now {
            upcoming = Some(upcoming.map_or(at, |value| value.min(at)));
        } else {
            lapsed = Some(lapsed.map_or(at, |value| value.max(at)));
        }
    }
    let next_id = string(object.get("nextCreditId"));
    let next = match next_id {
        Some(id) => credits
            .iter()
            .find(|credit| credit.get("id").and_then(Value::as_str) == Some(id.as_str())),
        None => credits
            .iter()
            .find(|credit| !matches!(credit.get("usable"), Some(Value::Bool(false))))
            .or_else(|| credits.first()),
    };
    let blocking: Vec<String> = next
        .and_then(|credit| credit.get("blocking"))
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let cooldown = string(object.get("cooldownUntil"));
    let next_status = next.and_then(|credit| string(credit.get("status")));
    let reason = string(object.get("reason"))
        .or_else(|| {
            cooldown
                .as_deref()
                .map(|until| format!("cooldown until {until}"))
        })
        .or_else(|| (!blocking.is_empty()).then(|| format!("blocked by {}", blocking.join(", "))))
        .or_else(|| {
            next_status
                .as_deref()
                .filter(|status| *status != "available")
                .map(str::to_string)
        })
        .or_else(|| {
            (object.get("eligible").and_then(Value::as_bool) == Some(false))
                .then(|| "not eligible".into())
        })
        .or_else(|| (banked > 0 && redeemable == 0).then(|| "not usable right now".into()));
    Some(json!({
        "bankedCount": banked,
        "redeemableCount": redeemable,
        "soonestExpiryAt": upcoming.or(lapsed),
        "unavailableReason": reason,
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

fn heatmap(state: &AppState, refresh: bool) -> Result<Value, String> {
    if refresh {
        // 让 omp 自己同步一次 stats.db（同一时间只跑一个），失败照常抛给界面。
        crate::features::stats::sync_stats_db(state)?;
    }
    crate::features::stats::heatmap(state)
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
        let account = account(&report, 1_000).unwrap();
        assert_eq!(account["account"], "a@b.c");
        assert_eq!(account["limits"][0]["usedFraction"], 0.2);
        assert!(account["identityHash"].as_str().unwrap().len() == 64);
    }

    #[test]
    fn parses_reset_credit_chain() {
        let now = 1_000_000i64;
        let raw = json!({
            "availableCount": 2,
            "redeemableCount": 0,
            "credits": [
                { "id": "old", "expiresAt": "1970-01-01T00:16:30Z", "remainingCount": 1, "status": "available" },
                { "id": "next", "expiresAt": "1970-01-01T00:17:00Z", "remainingCount": 1, "status": "blocked",
                  "blocking": ["5h", "weekly"] }
            ],
            "nextCreditId": "next"
        });
        let parsed = reset_credits(Some(&raw), now).unwrap();
        assert_eq!(parsed["bankedCount"].as_i64(), Some(2));
        assert_eq!(parsed["redeemableCount"].as_i64(), Some(0));
        assert_eq!(parsed["soonestExpiryAt"].as_i64(), Some(1_020_000));
        assert_eq!(parsed["unavailableReason"], "blocked by 5h, weekly");
        assert_eq!(
            reset_credits(Some(&json!({ "availableCount": 0 })), now),
            None
        );
    }
}
