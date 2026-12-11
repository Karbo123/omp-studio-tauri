// 导出任务会话为 HTML：对话框在主进程里弹，路径由主进程记住；“在文件夹中显示”只认主进程写过的路径。
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::Local;
use serde_json::{json, Value};
use tauri::{AppHandle, Manager};
use tauri_plugin_dialog::DialogExt;

use crate::features::omp_config::{omp_ready, require_success, run_omp};
use crate::state::AppState;

const EXPORT_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_TITLE_CHARS: usize = 80;
const ILLEGAL: &[char] = &['<', '>', ':', '"', '/', '\\', '|', '?', '*'];

pub fn dispatch(
    app: &AppHandle,
    state: &AppState,
    name: &str,
    args: &[Value],
) -> Option<Result<Value, String>> {
    let result = match name {
        "exportTaskHtml" => export_task_html(app, state, args.first().unwrap_or(&Value::Null)),
        "revealTaskExport" => reveal_task_export(state, args.first().unwrap_or(&Value::Null)),
        _ => return None,
    };
    Some(result)
}

fn task_id(value: &Value) -> Result<String, String> {
    value
        .as_str()
        .filter(|id| !id.is_empty() && id.len() <= 128)
        .map(str::to_owned)
        .ok_or_else(|| "taskId must be a string".to_string())
}

fn sanitize_file_stem(title: &str) -> String {
    let cleaned: String = title
        .chars()
        .map(|ch| {
            if (ch as u32) < 0x20 || ch == '\u{7f}' || ILLEGAL.contains(&ch) {
                ' '
            } else {
                ch
            }
        })
        .collect();
    let cleaned = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let stem: String = cleaned.chars().take(MAX_TITLE_CHARS).collect();
    let stem = stem
        .trim_matches(|ch: char| ch == '.' || ch.is_whitespace())
        .to_string();
    if stem.is_empty() {
        return "omp-session".into();
    }
    let lower = stem.to_ascii_lowercase();
    let reserved = matches!(lower.as_str(), "con" | "prn" | "aux" | "nul")
        || (lower.len() == 4
            && (lower.starts_with("com") || lower.starts_with("lpt"))
            && lower.as_bytes()[3].is_ascii_digit());
    if reserved {
        format!("{stem}_")
    } else {
        stem
    }
}

fn export_file_name(title: &str) -> String {
    let day = Local::now().format("%Y-%m-%d");
    format!("{}-{day}.html", sanitize_file_stem(title))
}

fn export_target(path: &Path) -> PathBuf {
    if path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("html"))
    {
        path.to_path_buf()
    } else {
        let mut value = path.to_string_lossy().into_owned();
        value.push_str(".html");
        PathBuf::from(value)
    }
}

fn export_task_html(
    app: &AppHandle,
    state: &AppState,
    task_id_value: &Value,
) -> Result<Value, String> {
    let id = task_id(task_id_value)?;
    let pool = state.pool.get().ok_or("task pool is not ready")?;
    let title = pool.task_title(&id)?;
    let session_file = pool
        .session_file_of(&id)?
        .ok_or_else(|| "this task has no session file yet".to_string())?;
    let cwd = pool.task_cwd(&id)?;
    let default_name = export_file_name(&title);
    let default_dir = app
        .path()
        .desktop_dir()
        .map(|dir| dir.to_string_lossy().into_owned())
        .unwrap_or_default();
    let default_path = if default_dir.is_empty() {
        default_name
    } else {
        Path::new(&default_dir)
            .join(default_name)
            .to_string_lossy()
            .into_owned()
    };
    let Some(file) = app
        .dialog()
        .file()
        .set_file_name(&default_path)
        .add_filter("HTML", &["html"])
        .blocking_save_file()
    else {
        return Ok(Value::Null);
    };
    let picked = file.into_path().map_err(|error| error.to_string())?;
    let target = export_target(&picked);
    let ready = omp_ready(state)?;
    let output = run_omp(
        &ready.path,
        Path::new(&cwd),
        vec![
            "--export".into(),
            session_file,
            target.to_string_lossy().into_owned(),
        ],
        EXPORT_TIMEOUT,
    )?;
    require_success("omp --export", &output)?;
    let info = std::fs::metadata(&target).map_err(|error| error.to_string())?;
    if !info.is_file() {
        return Err("omp did not write the export file".into());
    }
    state
        .exports
        .lock()
        .insert(id, target.to_string_lossy().into_owned());
    Ok(
        json!({ "fileName": target.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default() }),
    )
}

fn reveal_task_export(state: &AppState, task_id_value: &Value) -> Result<Value, String> {
    let id = task_id(task_id_value)?;
    let file = state
        .exports
        .lock()
        .get(&id)
        .cloned()
        .ok_or_else(|| "this task has no exported file yet".to_string())?;
    crate::features::files::reveal_in_file_manager(Path::new(&file));
    Ok(Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_titles() {
        assert_eq!(sanitize_file_stem("a/b:c*?"), "a b c");
        assert_eq!(sanitize_file_stem("   ...   "), "omp-session");
        assert_eq!(sanitize_file_stem("CON"), "CON_");
        assert_eq!(sanitize_file_stem("com1"), "com1_");
        assert_eq!(sanitize_file_stem("hello"), "hello");
    }

    #[test]
    fn forces_html_extension() {
        assert_eq!(
            export_target(Path::new("C:/x/a.html")),
            PathBuf::from("C:/x/a.html")
        );
        assert_eq!(
            export_target(Path::new("C:/x/a")),
            PathBuf::from("C:/x/a.html")
        );
    }
}
