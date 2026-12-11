// 会话变更：删除会话文件（必须经 omp 的 `/delete`，这里只做确认后的收尾）和给会话树条目追加标签。
// 标签优先走活进程的 `/tree`（tasks 层）；没有进程时才往会话文件末尾追加一行，
// 形状和 omp 的 `/tree` 标签一致（`type:"label"` 条目：`targetId` + `label`，`parentId` = 当时的叶子，
// `label` 为空串 = 清除）。追加不重写整份文件，不会覆盖 omp 并行追加的行。
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::SecondsFormat;
use serde_json::{Map, Value};

use crate::features::omp_config::{omp_ready, require_success, run_omp, service_cwd};
use crate::state::AppState;

use super::pins;
use super::session_file::MAX_SESSION_FILE_BYTES;
use super::session_header::read_session_header;
use super::session_tree::{file_leaf_id, is_labellable_entry, parse_session_entries, SessionEntry};

/// `omp session lease --json` 的输出：`{"held":[...],"unknown":[...]}`。格式不对时抛错（宁可不删，也不在拿不准时删）。
pub fn parse_session_lease(stdout: &str, session_id: &str) -> Result<bool, String> {
    let parsed: Value = serde_json::from_str(stdout)
        .map_err(|_| "unexpected output from omp session lease".to_string())?;
    let held = parsed
        .get("held")
        .and_then(Value::as_array)
        .ok_or_else(|| "unexpected output from omp session lease".to_string())?;
    Ok(held.iter().any(|id| id.as_str() == Some(session_id)))
}

/// 会话是否正被别的 omp 进程占着。会话文件不是 omp 会话时抛错；`omp session lease` 失败原话抛出。
pub fn session_lease_held(state: &AppState, session_file: &Path) -> Result<bool, String> {
    let session_id = read_session_header(session_file)?
        .map(|header| header.id)
        .ok_or_else(|| "not an omp session file".to_string())?;
    let ready = omp_ready(state)?;
    let cwd = service_cwd(state)?;
    let output = run_omp(
        &ready.path,
        &cwd,
        vec![
            "session".into(),
            "lease".into(),
            "--json".into(),
            "--".into(),
            session_id.clone(),
        ],
        Duration::from_secs(30),
    )?;
    require_success("omp session lease", &output)?;
    parse_session_lease(&output.stdout_text(), &session_id)
}

/// omp `/delete` 会一并删掉的 artifact / 子代理目录：`<会话文件去掉 .jsonl>`。
fn session_archive_dir(file: &Path) -> Option<PathBuf> {
    let name = file.file_name()?.to_str()?;
    let lower = name.to_ascii_lowercase();
    let stem = lower.strip_suffix(".jsonl")?;
    Some(file.with_file_name(&name[..stem.len()]))
}

/// 删除会话文件：文件不在时什么也不做。真正的删除由调用方经 omp 的 `/delete` 完成（活进程或临时进程），
/// 这里删完 artifact 目录并清掉置顶（清不掉只记 WARN，文件已经删了）。
pub fn delete_session_file(
    file: &Path,
    agent_dir: &Path,
    session_id: &str,
    delete: impl FnOnce(&Path) -> Result<(), String>,
) -> Result<(), String> {
    match std::fs::metadata(file) {
        Ok(metadata) if metadata.is_file() => {}
        Ok(_) => return Err(format!("不是会话文件：{}", file.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(format!("reading {} failed: {error}", file.display())),
    }
    delete(file)?;
    if let Some(dir) = session_archive_dir(file) {
        match std::fs::remove_dir_all(&dir) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => log::warn!(
                "removing the session archive directory failed after deleting {}: {error}",
                file.display()
            ),
        }
    }
    if let Err(error) = pins::remove_session_pin(agent_dir, session_id) {
        log::warn!(
            "removing the session pin failed after deleting {}: {error}",
            file.display()
        );
    }
    Ok(())
}

/// 往会话文件末尾追加一个 `label` 条目（`label` 为 None = 清除，写空串，和 omp 一致）。
pub fn append_label_entry(file: &Path, entry_id: &str, label: Option<&str>) -> Result<(), String> {
    let text = read_session_for_edit(file)?;
    reject_unfinished_tail(&text)?;
    let entries = parse_session_entries(&text)?;
    if !entries.iter().any(|entry| entry.id == entry_id) {
        return Err("会话文件里没有这个条目".to_string());
    }
    if !is_labellable_entry(&entries, entry_id) {
        return Err("这个条目不能打标签".to_string());
    }
    let parent_id = file_leaf_id(&entries, None);
    let mut line = Map::new();
    line.insert("type".into(), Value::String("label".into()));
    line.insert("id".into(), Value::String(new_entry_id(&entries)));
    line.insert(
        "parentId".into(),
        parent_id.map(Value::String).unwrap_or(Value::Null),
    );
    line.insert(
        "timestamp".into(),
        Value::String(chrono::Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)),
    );
    // omp 的条目都带 `runtime.version`；沿用文件里最近一条的 runtime，标签条目和 omp 自己写的形状一致。
    if let Some(runtime) = last_runtime(&text) {
        line.insert("runtime".into(), runtime);
    }
    line.insert("targetId".into(), Value::String(entry_id.to_string()));
    line.insert(
        "label".into(),
        Value::String(label.map(str::trim).unwrap_or("").to_string()),
    );
    let line = serde_json::to_string(&Value::Object(line))
        .map_err(|error| format!("serializing the label entry failed: {error}"))?;

    let eol = line_ending(&text);
    let mut payload = String::with_capacity(line.len() + eol.len() * 2);
    if !text.is_empty() && !text.ends_with('\n') {
        payload.push_str(eol);
    }
    payload.push_str(&line);
    payload.push_str(eol);
    // 只追加一行，不重写原文件：omp 并行追加的行不会被覆盖。
    let mut handle = std::fs::OpenOptions::new()
        .append(true)
        .open(file)
        .map_err(|error| format!("writing {} failed: {error}", file.display()))?;
    handle
        .write_all(payload.as_bytes())
        .and_then(|_| handle.flush())
        .map_err(|error| format!("writing {} failed: {error}", file.display()))
}

fn read_session_for_edit(file: &Path) -> Result<String, String> {
    let metadata = match std::fs::metadata(file) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(format!("会话文件不存在：{}", file.display()));
        }
        Err(error) => return Err(format!("reading {} failed: {error}", file.display())),
    };
    if metadata.len() > MAX_SESSION_FILE_BYTES {
        return Err(format!(
            "session file is too large to edit ({} bytes)",
            metadata.len()
        ));
    }
    let bytes = std::fs::read(file)
        .map_err(|error| format!("reading {} failed: {error}", file.display()))?;
    String::from_utf8(bytes)
        .map_err(|_| format!("session file is not valid UTF-8: {}", file.display()))
}

/// 最后一条非空行必须是完整 JSON：写到一半的行（不管有没有换行结尾）拒绝，避免把标签接在半行后面。
fn reject_unfinished_tail(text: &str) -> Result<(), String> {
    let Some(tail) = text.split('\n').rev().find(|line| !line.trim().is_empty()) else {
        return Ok(());
    };
    if serde_json::from_str::<Value>(tail).is_err() {
        return Err("会话文件的最后一行还没写完，暂时不能打标签".to_string());
    }
    Ok(())
}

/// 追加行沿用文件原来的行尾：最后一行是 CRLF 就写 CRLF，否则 LF。
fn line_ending(text: &str) -> &'static str {
    match text.rfind('\n') {
        Some(index) if index > 0 && text.as_bytes()[index - 1] == b'\r' => "\r\n",
        Some(_) => "\n",
        None if text.contains("\r\n") => "\r\n",
        None => "\n",
    }
}

/// 文件里最近一条带 `runtime` 的条目（omp 每条记录都带 `runtime.version`；旧文件可能没有）。
fn last_runtime(text: &str) -> Option<Value> {
    for line in text.split('\n').rev() {
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if let Some(runtime) = value.get("runtime") {
            return Some(runtime.clone());
        }
    }
    None
}

fn new_entry_id(entries: &[SessionEntry]) -> String {
    for _ in 0..8 {
        let random = uuid::Uuid::new_v4().simple().to_string();
        let id = random[..8].to_string();
        if !entries.iter().any(|entry| entry.id == id) {
            return id;
        }
    }
    let random = uuid::Uuid::new_v4().simple().to_string();
    random[..8].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::history::pins::parse_session_pins;
    use crate::features::history::session_tree::{build_tree_from_entries, parse_session_entries};
    use std::path::PathBuf;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("omp-studio-history-{tag}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn session_text(eol: &str) -> String {
        [
            r#"{"type":"title","v":1,"title":"","pad":""}"#,
            r#"{"type":"session","version":3,"id":"01a1696b-1d2c-73af-bcda-19c01b3c44e3","timestamp":"2026-10-23T15:39:49.932Z","cwd":"C:/work/project"}"#,
            r#"{"type":"message","id":"u1","parentId":null,"timestamp":"2026-10-23T15:39:54.149Z","message":{"role":"user","content":[{"type":"text","text":"ALPHA"}]}}"#,
            r#"{"type":"message","id":"a1","parentId":"u1","timestamp":"2026-10-23T15:39:55.319Z","runtime":{"version":"18.12.6"},"message":{"role":"assistant","content":[{"type":"text","text":"ALPHA"}]}}"#,
        ]
        .join(eol)
            + eol
    }

    #[test]
    fn appends_a_label_entry_and_keeps_lf() {
        let dir = temp_dir("label-lf");
        let file = dir.join("session.jsonl");
        let before = session_text("\n");
        std::fs::write(&file, &before).unwrap();

        append_label_entry(&file, "u1", Some("  my label  ")).unwrap();

        let after = std::fs::read_to_string(&file).unwrap();
        assert!(after.starts_with(&before));
        assert!(!after[before.len()..].contains('\r'));
        let entries = parse_session_entries(&after).unwrap();
        let label = entries.last().unwrap();
        assert_eq!(label.raw.get("type").and_then(Value::as_str), Some("label"));
        assert_eq!(
            label.raw.get("targetId").and_then(Value::as_str),
            Some("u1")
        );
        assert_eq!(
            label.raw.get("label").and_then(Value::as_str),
            Some("my label")
        );
        // 标签条目沿用文件里最近一条的 runtime（omp 的条目都带）。
        assert_eq!(
            label
                .raw
                .get("runtime")
                .and_then(|runtime| runtime.get("version"))
                .and_then(Value::as_str),
            Some("18.12.6")
        );
        // 标签挂在当时的叶子上（助手回答），不动叶子。
        assert_eq!(label.parent_id.as_deref(), Some("a1"));
        assert_eq!(label.id.len(), 8);
        assert!(label.id.chars().all(|c| c.is_ascii_hexdigit()));

        let nodes = build_tree_from_entries(&entries, None);
        assert_eq!(nodes[0].entry_id, "u1");
        assert_eq!(nodes[0].label.as_deref(), Some("my label"));
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn appends_a_clear_label_and_keeps_crlf() {
        let dir = temp_dir("label-crlf");
        let file = dir.join("session.jsonl");
        let before = session_text("\r\n");
        std::fs::write(&file, &before).unwrap();

        append_label_entry(&file, "u1", Some("tag")).unwrap();
        append_label_entry(&file, "u1", None).unwrap();

        let after = std::fs::read_to_string(&file).unwrap();
        assert!(after.starts_with(&before));
        assert!(!after.replace("\r\n", "").contains('\n'));
        let entries = parse_session_entries(&after).unwrap();
        assert_eq!(entries.len(), 4);
        assert_eq!(
            entries
                .last()
                .unwrap()
                .raw
                .get("label")
                .and_then(Value::as_str),
            Some("")
        );
        // 第二次标签的 parentId 是第一次追加的标签条目（文件叶子）。
        assert_eq!(
            entries.last().unwrap().parent_id.as_deref(),
            Some(entries[2].id.as_str())
        );
        let nodes = build_tree_from_entries(&entries, None);
        assert_eq!(nodes[0].label, None);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn rejects_unknown_entries_without_touching_the_file() {
        let dir = temp_dir("label-unknown");
        let file = dir.join("session.jsonl");
        let before = session_text("\n");
        std::fs::write(&file, &before).unwrap();

        let error = append_label_entry(&file, "nope", Some("x")).unwrap_err();
        assert!(error.contains("没有这个条目"));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), before);

        // 助手消息能打标签（和 Electron 版 isLabellableEntry 一致）。
        append_label_entry(&file, "a1", Some("x")).unwrap();
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn refuses_to_append_after_a_half_written_line() {
        let dir = temp_dir("label-partial");
        let file = dir.join("session.jsonl");
        let before = format!("{}{{\"type\":\"message\"", session_text("\n"));
        std::fs::write(&file, &before).unwrap();

        let error = append_label_entry(&file, "u1", Some("x")).unwrap_err();
        assert!(error.contains("还没写完"));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), before);

        // 坏行后面跟了换行也一样：再追加标签会把坏行留在文件中间，整份文件就读不出来了。
        let before = format!("{}{{broken}}\n", session_text("\n"));
        std::fs::write(&file, &before).unwrap();
        let error = append_label_entry(&file, "u1", Some("x")).unwrap_err();
        assert!(error.contains("还没写完"));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), before);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn parse_session_lease_requires_the_held_array() {
        assert!(parse_session_lease(r#"{"held":["s1"],"unknown":[]}"#, "s1").unwrap());
        assert!(!parse_session_lease(r#"{"held":[],"unknown":[]}"#, "s1").unwrap());
        assert!(parse_session_lease(r#"{"held":"s1"}"#, "s1").is_err());
        assert!(parse_session_lease("not json", "s1").is_err());
    }

    #[test]
    fn delete_removes_the_session_archive_dir_and_pin() {
        let dir = temp_dir("delete");
        let agent = dir.join("agent");
        std::fs::create_dir_all(&agent).unwrap();
        let file = dir.join("session.jsonl");
        std::fs::write(&file, "{}").unwrap();
        let archive = dir.join("session");
        std::fs::create_dir_all(archive.join("subagent")).unwrap();
        std::fs::write(archive.join("subagent").join("Agent.jsonl"), "{}").unwrap();
        std::fs::write(agent.join("session-pins.json"), r#"["01a1696b","other"]"#).unwrap();

        let mut deleted: Option<PathBuf> = None;
        delete_session_file(&file, &agent, "01a1696b", |path| {
            deleted = Some(path.to_path_buf());
            std::fs::remove_file(path).map_err(|error| error.to_string())
        })
        .unwrap();

        assert_eq!(deleted, Some(file.clone()));
        assert!(!file.exists());
        assert!(!archive.exists());
        let pins =
            parse_session_pins(&std::fs::read_to_string(agent.join("session-pins.json")).unwrap())
                .unwrap();
        assert!(!pins.contains("01a1696b"));
        assert!(pins.contains("other"));
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn delete_does_nothing_when_the_file_is_missing() {
        let dir = temp_dir("delete-missing");
        let agent = dir.join("agent");
        std::fs::create_dir_all(&agent).unwrap();
        let file = dir.join("session.jsonl");
        delete_session_file(&file, &agent, "s1", |_| {
            panic!("deleting a missing file must not be called")
        })
        .unwrap();
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn delete_keeps_the_pin_when_omp_deletion_fails() {
        let dir = temp_dir("delete-failed");
        let agent = dir.join("agent");
        std::fs::create_dir_all(&agent).unwrap();
        let file = dir.join("session.jsonl");
        std::fs::write(&file, "{}").unwrap();
        std::fs::write(agent.join("session-pins.json"), r#"["s1"]"#).unwrap();

        let error = delete_session_file(&file, &agent, "s1", |_| {
            Err("the session is open in another omp process".into())
        })
        .unwrap_err();
        assert_eq!(error, "the session is open in another omp process");
        assert!(file.exists());
        assert!(parse_session_pins(
            &std::fs::read_to_string(agent.join("session-pins.json")).unwrap()
        )
        .unwrap()
        .contains("s1"));
        std::fs::remove_dir_all(dir).ok();
    }
}
