// 导出诊断信息：版本、omp 状态、设置和最近三天的日志写成一个文本文件，用户附在 issue 里。
// 内容里把用户目录换成 ~；日志写入时不做网络上报。
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;

use serde_json::{json, Value};
use tauri::AppHandle;
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;

use crate::state::AppState;

const LOG_DAYS: usize = 3;
const LOG_TAIL_BYTES: u64 = 1024 * 1024;

fn tail(path: &PathBuf) -> String {
    let Ok(mut file) = std::fs::File::open(path) else {
        return String::new();
    };
    let size = file.metadata().map(|meta| meta.len()).unwrap_or(0);
    let start = size.saturating_sub(LOG_TAIL_BYTES);
    if start > 0 {
        let _ = file.seek(SeekFrom::Start(start));
    }
    let mut bytes = Vec::new();
    let _ = file.read_to_end(&mut bytes);
    let mut text = String::from_utf8_lossy(&bytes).to_string();
    if start > 0 {
        if let Some(index) = text.find('\n') {
            text = format!("…（前面省略）\n{}", &text[index + 1..]);
        }
    }
    text
}

fn redact(text: String) -> String {
    let home = std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .unwrap_or_default();
    if home.is_empty() {
        return text;
    }
    text.replace(&home, "~").replace(&home.replace('\\', "/"), "~")
}

fn diagnostics_text(state: &AppState) -> String {
    let text = diagnostics_text_inner(state);
    crate::logging::redact_text(&text)
}

fn diagnostics_text_inner(state: &AppState) -> String {
    let mut sections = vec![
        "# omp-studio diagnostics".to_string(),
        format!("generated: {}", chrono::Local::now().to_rfc3339()),
        format!("app: {} (packaged: {})", state.app_version, state.is_packaged),
        format!("os: {} {}", std::env::consts::OS, std::env::consts::ARCH),
        String::new(),
        "## omp".into(),
        serde_json::to_string_pretty(&*state.omp.read()).unwrap_or_default(),
        String::new(),
        "## settings".into(),
        serde_json::to_string_pretty(&state.settings.get()).unwrap_or_default(),
    ];
    if let Some(dir) = crate::logging::logs_dir() {
        let mut files: Vec<_> = std::fs::read_dir(&dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.is_file())
            .collect();
        files.sort_by_key(|path| std::fs::metadata(path).and_then(|meta| meta.modified()).ok());
        files.reverse();
        for path in files.into_iter().take(LOG_DAYS) {
            sections.push(String::new());
            sections.push(format!("## {}", path.file_name().and_then(|name| name.to_str()).unwrap_or("log")));
            sections.push(tail(&path));
        }
    }
    redact(sections.join("\n"))
}

pub fn export(app: &AppHandle, state: &AppState) -> Result<Value, String> {
    let name = format!("omp-studio-diagnostics-{}.txt", chrono::Local::now().format("%Y-%m-%d"));
    let mut dialog = app.dialog().file().set_file_name(&name).add_filter("Text", &["txt"]);
    if let Some(desktop) = dirs::desktop_dir() {
        dialog = dialog.set_directory(desktop);
    }
    let Some(path) = dialog.blocking_save_file() else {
        return Ok(json!(false));
    };
    let path = path.into_path().map_err(|error| error.to_string())?;
    std::fs::write(&path, diagnostics_text(state)).map_err(|error| error.to_string())?;
    let _ = app.opener().reveal_item_in_dir(&path);
    Ok(json!(true))
}
