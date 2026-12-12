// "最近更新"：照 omp 的 What's New（startup.changelogMode = summary）。升级后第一次启动时，在新任务页标志下面
// 显示自上次看过的版本以来的条目统计；随即把当前版本记进 userData/last-changelog-version，下次启动就不再显示。
// 没有记录（第一次装）当作从上一个版本升级来，只算当前版本这一节。条目数来自打进主进程包里的 CHANGELOG.md（中文）。
// 设置 → 关于 → 更新日志里 omp-studio 那一项也从这里取当前版本的那一节（studio_release_notes），按界面语言取
// CHANGELOG.md 或 CHANGELOG.en.md。和 Electron 版 src/main/whats-new.ts + src/shared/changelog.ts 对齐。
use std::sync::{Mutex, OnceLock};

use serde_json::{json, Value};

use crate::paths::Paths;

const CHANGELOG_ZH: &str = include_str!("../../../CHANGELOG.md");
const CHANGELOG_EN: &str = include_str!("../../../CHANGELOG.en.md");
const UNRELEASED_HEADING: &str = "未发布";

/// 取出 `## [<版本>]` 这一节的正文（不含标题），去掉首尾空行。没有这一节时返回 None。
fn release_notes(text: &str, version: &str) -> Option<String> {
    let heading = text.find(&format!("## [{version}]"))?;
    let body_start = match text[heading..].find('\n') {
        Some(offset) => heading + offset + 1,
        None => return Some(String::new()),
    };
    let end = text[body_start..]
        .find("\n## ")
        .map(|offset| body_start + offset + 1)
        .unwrap_or(text.len());
    Some(text[body_start..end].trim().to_string())
}

/// `## [<版本>] - <日期>` 里的日期；没有这一节或标题里没写日期时为 None。
fn release_date(text: &str, version: &str) -> Option<String> {
    let heading = text.find(&format!("## [{version}]"))?;
    let end = text[heading..]
        .find('\n')
        .map(|offset| heading + offset)
        .unwrap_or(text.len());
    let line = &text[heading..end];
    let after = line.rsplit_once(']')?.1.trim_start();
    let date = after.strip_prefix('-')?.trim();
    (!date.is_empty()).then(|| date.to_string())
}

/// 已发布的版本号，按文件里的顺序（新的在前）；不含"未发布"。
fn released_versions(text: &str) -> Vec<String> {
    let mut versions = Vec::new();
    for line in text.lines() {
        let Some(rest) = line.strip_prefix("## [") else {
            continue;
        };
        let Some(end) = rest.find(']') else {
            continue;
        };
        let version = &rest[..end];
        if version != UNRELEASED_HEADING {
            versions.push(version.to_string());
        }
    }
    versions
}

struct ReleaseCounts {
    added: usize,
    changed: usize,
    fixed: usize,
    total: usize,
}

/// 数一节说明里的条目：`### 新增 / 变更 / 修复` 下面的 `- ` 行。
fn count_entries(notes: &str) -> ReleaseCounts {
    let mut counts = ReleaseCounts {
        added: 0,
        changed: 0,
        fixed: 0,
        total: 0,
    };
    let mut group: Option<&str> = None;
    for line in notes.split('\n') {
        let trimmed = line.trim();
        if let Some(name) = trimmed.strip_prefix("### ") {
            group = Some(match name.trim() {
                "新增" => "added",
                "变更" => "changed",
                "修复" => "fixed",
                _ => "",
            });
        } else if line.starts_with("- ") {
            counts.total += 1;
            match group {
                Some("added") => counts.added += 1,
                Some("changed") => counts.changed += 1,
                Some("fixed") => counts.fixed += 1,
                _ => {}
            }
        }
    }
    counts
}

/// 比较 `18.12.1` 这类版本号：数字段逐段比，数字相同时带预发布后缀（`-canary.1`）的小于不带的。
pub fn compare_versions(a: &str, b: &str) -> std::cmp::Ordering {
    let split = |value: &str| -> (Vec<u64>, Option<String>) {
        match value.split_once('-') {
            Some((core, pre)) => (
                core.split('.')
                    .map(|part| part.parse::<u64>().unwrap_or(0))
                    .collect(),
                Some(pre.to_string()),
            ),
            None => (
                value
                    .split('.')
                    .map(|part| part.parse::<u64>().unwrap_or(0))
                    .collect(),
                None,
            ),
        }
    };
    let (parts_a, pre_a) = split(a);
    let (parts_b, pre_b) = split(b);
    for index in 0..parts_a.len().max(parts_b.len()) {
        let left = parts_a.get(index).copied().unwrap_or(0);
        let right = parts_b.get(index).copied().unwrap_or(0);
        if left != right {
            return left.cmp(&right);
        }
    }
    match (pre_a, pre_b) {
        (None, None) => std::cmp::Ordering::Equal,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (Some(_), None) => std::cmp::Ordering::Less,
        (Some(left), Some(right)) => left.cmp(&right),
    }
}

/// lastSeen 之后、current 为止各版本的条目统计；lastSeen 为 None 时只算 current。没有可说的返回 None。
fn summarize_whats_new(text: &str, current: &str, last_seen: Option<&str>) -> Option<Value> {
    let versions: Vec<String> = released_versions(text)
        .into_iter()
        .filter(|version| {
            compare_versions(version, current) != std::cmp::Ordering::Greater
                && match last_seen {
                    None => version == current,
                    Some(last_seen) => {
                        compare_versions(version, last_seen) == std::cmp::Ordering::Greater
                    }
                }
        })
        .collect();
    let mut summary = json!({
        "version": current,
        "releases": 0,
        "added": 0,
        "changed": 0,
        "fixed": 0,
        "total": 0,
    });
    for version in versions {
        let counts = count_entries(&release_notes(text, &version).unwrap_or_default());
        summary["releases"] = json!(summary["releases"].as_u64().unwrap_or(0) + 1);
        summary["added"] = json!(summary["added"].as_u64().unwrap_or(0) + counts.added as u64);
        summary["changed"] =
            json!(summary["changed"].as_u64().unwrap_or(0) + counts.changed as u64);
        summary["fixed"] = json!(summary["fixed"].as_u64().unwrap_or(0) + counts.fixed as u64);
        summary["total"] = json!(summary["total"].as_u64().unwrap_or(0) + counts.total as u64);
    }
    (summary["total"].as_u64().unwrap_or(0) > 0).then_some(summary)
}

/// 这个版本在界面语言的更新日志里的那一节；英文文件里没有这一版（0.4.55 之前只有中文）时用中文的。
fn localized_release_notes(version: &str, locale: &str) -> Option<Value> {
    // 英文界面先看英文文件；那一版没有英文条目时用中文的。
    let mut sources: Vec<&str> = Vec::with_capacity(2);
    if locale == "en" {
        sources.push(CHANGELOG_EN);
    }
    sources.push(CHANGELOG_ZH);
    for text in sources {
        if let Some(body) = release_notes(text, version) {
            return Some(json!({
                "version": version,
                "date": release_date(text, version),
                "body": body,
            }));
        }
    }
    None
}

/// 当前版本在打包进来的更新日志里的那一节。
pub fn studio_release_notes(version: &str, locale: &str) -> Option<Value> {
    localized_release_notes(version, locale)
}

static CACHE: OnceLock<Mutex<Option<Option<Value>>>> = OnceLock::new();

/// 本次启动的摘要：第一次调用时读记录、算摘要、写入当前版本；之后（含渲染进程重载）返回同一个结果。
pub fn whats_new_for_this_launch(paths: &Paths) -> Option<Value> {
    let cache = CACHE.get_or_init(|| Mutex::new(None));
    let mut cached = cache.lock().unwrap_or_else(|poison| poison.into_inner());
    if let Some(value) = cached.as_ref() {
        return value.clone();
    }
    let marker = paths.user_data.join("last-changelog-version");
    let current = env!("CARGO_PKG_VERSION");
    let last_seen = std::fs::read_to_string(&marker)
        .ok()
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty());
    let value = match &last_seen {
        Some(last_seen) if compare_versions(current, last_seen) != std::cmp::Ordering::Greater => {
            None
        }
        _ => summarize_whats_new(CHANGELOG_ZH, current, last_seen.as_deref()),
    };
    if let Err(error) = std::fs::write(&marker, current) {
        log::warn!("whats-new: cannot write marker: {error}");
    }
    *cached = Some(value.clone());
    value
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn current_version_has_release_notes_in_both_languages() {
        let version = env!("CARGO_PKG_VERSION");
        for locale in ["zh-CN", "en"] {
            let notes = studio_release_notes(version, locale)
                .unwrap_or_else(|| panic!("missing {locale} release notes for {version}"));
            assert_eq!(notes["version"], json!(version));
            assert!(
                !notes["body"].as_str().unwrap_or_default().trim().is_empty(),
                "empty {locale} release notes for {version}"
            );
        }
    }

    #[test]
    fn current_version_summary_counts_entries() {
        let version = env!("CARGO_PKG_VERSION");
        let summary = summarize_whats_new(CHANGELOG_ZH, version, None).expect("summary");
        assert_eq!(summary["version"], json!(version));
        assert!(summary["total"].as_u64().unwrap_or(0) > 0);
    }
}
