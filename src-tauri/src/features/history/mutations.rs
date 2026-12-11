// 会话变更：删除会话文件（必须经 omp 的 `/delete`，这里只做确认后的收尾）。
// 会话文件和 `session-pins.json` 都是 omp 的：studio 不直接改 JSONL、不改置顶，标签经活进程的 `/tree`（tasks/runner.rs）。
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;

use crate::features::omp_config::{omp_ready, require_success, run_omp, service_cwd};
use crate::state::AppState;

use super::session_header::read_session_header;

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
/// 这里删完 artifact 目录。会话的置顶归 omp 管，这里不碰 `session-pins.json`（和 Electron 版一致）。
pub fn delete_session_file(
    file: &Path,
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
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("omp-studio-history-{tag}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn session_lease_parses_held_ids() {
        let stdout = r#"{"held":["a","b"],"unknown":[]}"#;
        assert!(parse_session_lease(stdout, "b").unwrap());
        assert!(!parse_session_lease(stdout, "c").unwrap());
        assert!(parse_session_lease("not json", "a").is_err());
        assert!(parse_session_lease(r#"{"unknown":[]}"#, "a").is_err());
    }

    #[test]
    fn missing_session_file_skips_the_delete() {
        let dir = temp_dir("missing");
        let file = dir.join("gone.jsonl");
        delete_session_file(&file, |_| panic!("must not delete a missing file")).unwrap();
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn directory_target_is_rejected() {
        let dir = temp_dir("dir");
        let file = dir.join("session.jsonl");
        std::fs::create_dir_all(&file).unwrap();
        assert!(delete_session_file(&file, |_| Ok(())).is_err());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn failed_delete_keeps_the_archive_directory() {
        let dir = temp_dir("failed");
        let file = dir.join("session.jsonl");
        std::fs::write(&file, "{}\n").unwrap();
        let archive = dir.join("session");
        std::fs::create_dir_all(&archive).unwrap();
        let error = delete_session_file(&file, |_| Err("omp refused".to_string())).unwrap_err();
        assert_eq!(error, "omp refused");
        assert!(archive.is_dir());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn successful_delete_removes_file_and_archive_directory() {
        let dir = temp_dir("ok");
        let file = dir.join("session.jsonl");
        std::fs::write(&file, "{}\n").unwrap();
        let archive = dir.join("session");
        std::fs::create_dir_all(&archive).unwrap();
        delete_session_file(&file, |target| std::fs::remove_file(target).map_err(|error| error.to_string()))
            .unwrap();
        assert!(!file.exists());
        assert!(!archive.exists());
        std::fs::remove_dir_all(dir).ok();
    }
}
