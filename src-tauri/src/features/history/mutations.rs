// 会话变更：删除会话文件（移进系统回收站）和给会话树条目追加标签。
// 标签直接写会话文件，形状和 omp 的 `/tree` 标签一致（`type:"label"` 条目：`targetId` + `label`，`parentId` = 当时的叶子，
// `label` 为空串 = 清除）。写入先写同目录临时文件再改名，原有行尾不变；这是本移植版唯一直接写 omp 会话文件的地方。
use std::path::Path;

use chrono::SecondsFormat;
use serde_json::{Map, Value};

use super::pins;
use super::session_file::MAX_SESSION_FILE_BYTES;
use super::session_tree::{file_leaf_id, is_labellable_entry, parse_session_entries, SessionEntry};

/// 删除会话文件：文件不在时什么也不做；先移进回收站，再清掉置顶（清不掉只记 WARN，文件已经删了）。
pub fn delete_session_file(
    file: &Path,
    agent_dir: &Path,
    session_id: &str,
    trash: impl FnOnce(&Path) -> Result<(), String>,
) -> Result<(), String> {
    match std::fs::metadata(file) {
        Ok(metadata) if metadata.is_file() => {}
        Ok(_) => return Err(format!("不是会话文件：{}", file.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(format!("reading {} failed: {error}", file.display())),
    }
    trash(file)?;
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
    let mut output = String::with_capacity(text.len() + line.len() + eol.len() * 2);
    output.push_str(&text);
    if !output.is_empty() && !output.ends_with('\n') {
        output.push_str(eol);
    }
    output.push_str(&line);
    output.push_str(eol);
    write_text_atomic(file, &output)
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
    let bytes =
        std::fs::read(file).map_err(|error| format!("reading {} failed: {error}", file.display()))?;
    String::from_utf8(bytes).map_err(|_| format!("session file is not valid UTF-8: {}", file.display()))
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

/// 先写同目录的临时文件再改名；Windows 上 rename 覆盖刚被读过的文件可能短暂失败（杀软 / 索引），有限次重试。
fn write_text_atomic(file: &Path, text: &str) -> Result<(), String> {
    let extension = file
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("jsonl");
    let temp = file.with_extension(format!("{extension}.{}.tmp", uuid::Uuid::new_v4().simple()));
    std::fs::write(&temp, text).map_err(|error| format!("writing {} failed: {error}", temp.display()))?;
    let mut last_error = None;
    for attempt in 1..=8u64 {
        match std::fs::rename(&temp, file) {
            Ok(()) => return Ok(()),
            Err(error) => {
                let transient = matches!(
                    error.kind(),
                    std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::Other
                );
                if !transient {
                    let _ = std::fs::remove_file(&temp);
                    return Err(format!("writing {} failed: {error}", file.display()));
                }
                last_error = Some(error);
                std::thread::sleep(std::time::Duration::from_millis(25 * attempt));
            }
        }
    }
    let _ = std::fs::remove_file(&temp);
    Err(format!(
        "writing {} failed: {}",
        file.display(),
        last_error.unwrap_or_else(|| std::io::Error::other("rename failed"))
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::history::pins::parse_session_pins;
    use crate::features::history::session_tree::{build_tree_from_entries, parse_session_entries};
    use std::path::PathBuf;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "omp-studio-history-{tag}-{}",
            uuid::Uuid::new_v4()
        ));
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
        assert_eq!(
            label.raw.get("type").and_then(Value::as_str),
            Some("label")
        );
        assert_eq!(label.raw.get("targetId").and_then(Value::as_str), Some("u1"));
        assert_eq!(label.raw.get("label").and_then(Value::as_str), Some("my label"));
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
            entries.last().unwrap().raw.get("label").and_then(Value::as_str),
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
    fn delete_moves_the_file_to_the_trash_and_removes_its_pin() {
        let dir = temp_dir("delete");
        let agent = dir.join("agent");
        std::fs::create_dir_all(&agent).unwrap();
        let file = dir.join("session.jsonl");
        std::fs::write(&file, "{}").unwrap();
        std::fs::write(agent.join("session-pins.json"), r#"["01a1696b","other"]"#).unwrap();

        let mut trashed: Option<PathBuf> = None;
        delete_session_file(&file, &agent, "01a1696b", |path| {
            trashed = Some(path.to_path_buf());
            std::fs::remove_file(path).map_err(|error| error.to_string())
        })
        .unwrap();

        assert_eq!(trashed, Some(file.clone()));
        assert!(!file.exists());
        let pins = parse_session_pins(&std::fs::read_to_string(agent.join("session-pins.json")).unwrap()).unwrap();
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
        delete_session_file(&file, &agent, "s1", |_| panic!("the trash must not be called"))
            .unwrap();
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn delete_keeps_the_pin_when_the_trash_fails() {
        let dir = temp_dir("delete-failed");
        let agent = dir.join("agent");
        std::fs::create_dir_all(&agent).unwrap();
        let file = dir.join("session.jsonl");
        std::fs::write(&file, "{}").unwrap();
        std::fs::write(agent.join("session-pins.json"), r#"["s1"]"#).unwrap();

        let error = delete_session_file(&file, &agent, "s1", |_| Err("trash is full".into())).unwrap_err();
        assert_eq!(error, "trash is full");
        assert!(file.exists());
        assert!(parse_session_pins(&std::fs::read_to_string(agent.join("session-pins.json")).unwrap())
            .unwrap()
            .contains("s1"));
        std::fs::remove_dir_all(dir).ok();
    }
}
