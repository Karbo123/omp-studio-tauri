// 文件树、`@` 补全、右侧预览、对话路径链接和“用系统程序打开”。
// 渲染进程不传根路径：任务只给 id，根目录由主进程从任务池取；额外工作区根（/add-dir）也由任务池按 omp 的输出维护。
use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant, UNIX_EPOCH};

use parking_lot::Mutex;
use serde_json::{json, Value};
use tauri::menu::{Menu, MenuItem};
use tauri::AppHandle;
use tauri_plugin_dialog::DialogExt;

use crate::previews::PREVIEW_PDF_MAX_BYTES;
use crate::state::AppState;
use crate::tasks::pool::TaskPool;
use base64::Engine as _;

const MAX_DIR_ENTRIES: usize = 20_000;
const MAX_INDEXED_FILES: usize = 10_000;
const MAX_WALK_DIRS: usize = 5_000;
const MAX_RESULTS: usize = 20;
const MAX_QUERY_CHARS: usize = 256;
const PREVIEW_TEXT_MAX_BYTES: u64 = 2 * 1024 * 1024;
const PREVIEW_IMAGE_MAX_BYTES: u64 = 20 * 1024 * 1024;
const HTML_PREVIEW_MAX_CHARS: usize = 20 * 1024 * 1024;

pub fn dispatch(
    app: &AppHandle,
    state: &AppState,
    name: &str,
    args: &[Value],
) -> Option<Result<Value, String>> {
    let result = match name {
        "listDirectory" => list_directory(state, &args[0], &args[1]),
        "listProjectFiles" => list_project_files(state, &args[0], &args[1]),
        "readPreviewFile" => read_preview_file(state, &args[0], &args[1]),
        "readLinkedPreviewFile" => read_linked_preview_file(state, &args[0], &args[1]),
        "openLinkedHtml" => open_linked_html(state, &args[0], &args[1]),
        "previewFileVersion" => preview_file_version(state, &args[0], &args[1], args.get(2)),
        "readLinkedImage" => read_linked_image(state, &args[0], &args[1]),
        "readDroppedImages" => read_dropped_images(&arg(args, 0)),
        "adoptClipboardFiles" => adopt_clipboard_files(app, state),
        "resolvePathLinks" => resolve_path_links(state, &args[0], &args[1]),
        "openPathWithSystem" => open_path_with_system(&args[0]),
        "getPathIcon" => get_path_icon(&args[0]),
        "showFileContextMenu" => show_file_context_menu(app, state, &args[0], &args[1]),
        "registerHtmlPreview" => register_html_preview(state, &args[0]),
        "releaseHtmlPreview" => release_html_preview(state, &args[0]),
        "openTaskFile" => open_task_file(state, &args[0], &args[1], args.get(2)),
        "revealTaskFile" => reveal_task_file(state, &args[0], &args[1], args.get(2)),
        "openTaskFolder" => open_task_folder(state, &args[0]),
        "addWorkspaceDir" => add_workspace_dir(app, state, &args[0]),
        "removeWorkspaceDir" => remove_workspace_dir(state, &args[0], &args[1]),
        "refreshWorkspaceDirs" => refresh_workspace_dirs(state, &args[0]),
        _ => return None,
    };
    Some(result)
}

fn arg(args: &[Value], index: usize) -> Value {
    args.get(index).cloned().unwrap_or(Value::Null)
}

fn string_arg(value: &Value, field: &str, max: usize) -> Result<String, String> {
    let text = value
        .as_str()
        .ok_or_else(|| format!("{field} must be a string"))?;
    if crate::commands::arg::utf16_len(text) > max {
        return Err(format!("{field} is too long"));
    }
    if text.contains('\0') {
        return Err(format!("{field} contains NUL"));
    }
    Ok(text.to_string())
}

fn record_arg<'a>(
    value: &'a Value,
    field: &str,
) -> Result<&'a serde_json::Map<String, Value>, String> {
    value
        .as_object()
        .ok_or_else(|| format!("{field} must be an object"))
}

fn pool(state: &AppState) -> Result<&TaskPool, String> {
    state
        .pool
        .get()
        .map(|pool| pool.as_ref())
        .ok_or_else(|| "task pool is not ready".to_string())
}

fn task_cwd(state: &AppState, task_id: &Value) -> Result<String, String> {
    let id = string_arg(task_id, "taskId", 128)?;
    pool(state)?.task_cwd(&id)
}

fn project_cwd(state: &AppState, project_id: &Value) -> Result<String, String> {
    let id = string_arg(project_id, "projectId", 128)?;
    let pool = pool(state)?;
    pool.list_projects()
        .into_iter()
        .find(|project| project.id == id)
        .map(|project| project.path)
        .ok_or_else(|| "unknown project".to_string())
}

fn task_roots(state: &AppState, task_id: &Value) -> Result<Vec<String>, String> {
    let cwd = task_cwd(state, task_id)?;
    let id = string_arg(task_id, "taskId", 128)?;
    let mut roots = vec![cwd];
    roots.extend(pool(state)?.task_workspace_dirs(&id)?);
    Ok(roots)
}

fn task_root(state: &AppState, task_id: &Value, root: i64) -> Result<String, String> {
    if root < 0 || root > 64 {
        return Err(
            "unknown workspace directory (the list changed; refresh the file panel)".into(),
        );
    }
    let roots = task_roots(state, task_id)?;
    if root == 0 {
        return Ok(roots[0].clone());
    }
    roots.get(root as usize).cloned().ok_or_else(|| {
        "unknown workspace directory (the list changed; refresh the file panel)".to_string()
    })
}

/// 文件面板 / 预览的根：task（root 0 = cwd）、project、defaultFolder（chats 目录）、path（对话里打开的绝对目录）。
fn target_cwd(state: &AppState, target: &Value) -> Result<String, String> {
    let record = record_arg(target, "target")?;
    let kind = record
        .get("kind")
        .and_then(Value::as_str)
        .ok_or_else(|| "target.kind must be a string".to_string())?;
    match kind {
        "task" => {
            let root = record.get("root").and_then(Value::as_i64).unwrap_or(0);
            task_root(state, record.get("taskId").unwrap_or(&Value::Null), root)
        }
        "project" => project_cwd(state, record.get("projectId").unwrap_or(&Value::Null)),
        "defaultFolder" => Ok(state.paths.chats_dir.to_string_lossy().to_string()),
        "path" => {
            let path = string_arg(
                record.get("path").unwrap_or(&Value::Null),
                "target.path",
                2048,
            )?;
            assert_local_path(&path)?;
            Ok(path)
        }
        _ => Err("target.kind must be task, project, defaultFolder or path".into()),
    }
}

fn target_is_task(target: &Value) -> bool {
    target
        .as_object()
        .and_then(|record| record.get("kind"))
        .and_then(Value::as_str)
        == Some("task")
}

// ---------- 路径校验 ----------

fn has_unc_prefix(path: &str) -> bool {
    path.starts_with("\\\\") || path.starts_with("//")
}

fn has_drive_relative(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() >= 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes.len() == 2 || (bytes[2] != b'\\' && bytes[2] != b'/'))
}

fn assert_local_path(path: &str) -> Result<(), String> {
    if path.is_empty() || path.contains('\0') {
        return Err("invalid local path".into());
    }
    if has_unc_prefix(path) {
        return Err("file preview only supports local absolute paths".into());
    }
    if has_drive_relative(path) {
        return Err("file preview only supports local absolute paths".into());
    }
    Ok(())
}

fn is_inside(root: &Path, file: &Path) -> bool {
    #[cfg(windows)]
    {
        // Windows 的路径大小写不敏感：同一个目录 `C:\Work` / `c:\work` 都算在里面。
        let mut root_parts = root.components();
        let mut file_parts = file.components();
        loop {
            match (root_parts.next(), file_parts.next()) {
                (None, _) => return true,
                (Some(left), Some(right)) => {
                    let left = left.as_os_str().to_string_lossy();
                    let right = right.as_os_str().to_string_lossy();
                    if !left.eq_ignore_ascii_case(&right) {
                        return false;
                    }
                }
                (Some(_), None) => return false,
            }
        }
    }
    #[cfg(not(windows))]
    {
        file.starts_with(root)
    }
}

/// file 相对 root 的路径（`/` 分隔）；不在里面时为 None。Windows 上大小写不敏感。
fn relative_inside(root: &Path, file: &Path) -> Option<String> {
    let root_parts: Vec<_> = root.components().collect();
    let file_parts: Vec<_> = file.components().collect();
    if file_parts.len() < root_parts.len() {
        return None;
    }
    for (index, part) in root_parts.iter().enumerate() {
        let left = part.as_os_str().to_string_lossy();
        let right = file_parts[index].as_os_str().to_string_lossy();
        #[cfg(windows)]
        let same = left.eq_ignore_ascii_case(&right);
        #[cfg(not(windows))]
        let same = left == right;
        if !same {
            return None;
        }
    }
    Some(
        file_parts[root_parts.len()..]
            .iter()
            .map(|part| part.as_os_str().to_string_lossy().to_string())
            .collect::<Vec<_>>()
            .join("/"),
    )
}

/// 文件属于哪个根：多个根重叠时用最长的那个（和 Electron 版 path-links.ts 的 rootOf 一致）。
fn root_of(file: &Path, roots: &[String]) -> Option<(usize, String)> {
    let mut best: Option<(usize, String)> = None;
    for (index, root) in roots.iter().enumerate() {
        let Some(relative) = relative_inside(Path::new(root), file) else {
            continue;
        };
        if best.as_ref().map_or(true, |(best_index, _)| {
            roots[*best_index].len() < root.len()
        }) {
            best = Some((index, relative));
        }
    }
    best
}

/// 词法上把相对路径限制在 root 内：拒绝绝对路径和越界的 `..`；不碰磁盘。
fn resolve_inside(root: &Path, rel: &str) -> Result<PathBuf, String> {
    let candidate = Path::new(rel);
    if candidate.is_absolute() || has_unc_prefix(rel) || has_drive_relative(rel) {
        return Err("path must be relative to the task directory".into());
    }
    let mut out = root.to_path_buf();
    let mut depth: i32 = 0;
    for component in candidate.components() {
        match component {
            Component::Normal(part) => {
                out.push(part);
                depth += 1;
            }
            Component::CurDir => {}
            Component::ParentDir => {
                depth -= 1;
                if depth < 0 {
                    return Err("path escapes the task directory".into());
                }
                out.pop();
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err("path must be relative to the task directory".into())
            }
        }
    }
    Ok(out)
}

fn to_relative(root: &Path, input: &str) -> Result<String, String> {
    let path = Path::new(input);
    if path.is_absolute() {
        // Windows 上大小写不敏感：`c:\Work` 和根 `C:\Work` 是同一个目录。
        match relative_inside(root, path) {
            Some(relative) if !relative.is_empty() => Ok(relative),
            Some(_) => Ok(String::new()),
            None => Err("path escapes the task directory".to_string()),
        }
    } else {
        Ok(input.replace('\\', "/"))
    }
}

fn real_inside(root: &Path, file: &Path) -> Result<PathBuf, String> {
    let real_root =
        std::fs::canonicalize(root).map_err(|_| "path escapes the task directory".to_string())?;
    let real_file =
        std::fs::canonicalize(file).map_err(|_| "path escapes the task directory".to_string())?;
    if !is_inside(&real_root, &real_file) {
        return Err("path escapes the task directory".into());
    }
    Ok(real_file)
}

fn can_open_directly(file: &Path) -> bool {
    const EXTENSIONS: &[&str] = &[
        "txt", "md", "markdown", "log", "csv", "tsv", "json", "jsonc", "yaml", "yml", "toml",
        "ini", "cfg", "conf", "lock", "css", "scss", "less", "ts", "tsx", "jsx", "mts", "cts",
        "rs", "go", "java", "kt", "c", "h", "cpp", "hpp", "cs", "sql", "diff", "patch", "png",
        "jpg", "jpeg", "gif", "webp", "bmp", "ico", "pdf", "docx", "xlsx", "pptx",
    ];
    file.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    let mut ai = a.chars().peekable();
    let mut bi = b.chars().peekable();
    loop {
        match (ai.peek().copied(), bi.peek().copied()) {
            (None, None) => return std::cmp::Ordering::Equal,
            (None, Some(_)) => return std::cmp::Ordering::Less,
            (Some(_), None) => return std::cmp::Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let mut an = String::new();
                let mut bn = String::new();
                while let Some(c) = ai.peek().copied().filter(|c| c.is_ascii_digit()) {
                    an.push(c);
                    ai.next();
                }
                while let Some(c) = bi.peek().copied().filter(|c| c.is_ascii_digit()) {
                    bn.push(c);
                    bi.next();
                }
                let av = an.trim_start_matches('0');
                let bv = bn.trim_start_matches('0');
                let cmp = av.len().cmp(&bv.len()).then_with(|| av.cmp(bv));
                if cmp != std::cmp::Ordering::Equal {
                    return cmp;
                }
            }
            (Some(x), Some(y)) => {
                let xl = x.to_ascii_lowercase();
                let yl = y.to_ascii_lowercase();
                if xl != yl {
                    return xl.cmp(&yl);
                }
                ai.next();
                bi.next();
            }
        }
    }
}

// ---------- 目录 ----------

fn git_ignored(dir: &Path, names: &[String]) -> HashSet<String> {
    if names.is_empty() {
        return HashSet::new();
    }
    let Some(cwd) = dir.to_str() else {
        return HashSet::new();
    };
    let mut input = Vec::new();
    for name in names {
        input.extend_from_slice(name.as_bytes());
        input.push(0);
    }
    let mut spec = crate::process::CommandSpec::new(
        "git",
        ["check-ignore", "-z", "--stdin"]
            .map(ToString::to_string)
            .to_vec(),
    );
    spec.cwd = Some(cwd);
    spec.env = vec![
        ("GIT_OPTIONAL_LOCKS".into(), "0".into()),
        ("GIT_TERMINAL_PROMPT".into(), "0".into()),
    ];
    spec.input = Some(input);
    spec.timeout = Duration::from_secs(5);
    match crate::process::run(spec) {
        Ok(output) if output.code == 0 => String::from_utf8_lossy(&output.stdout)
            .split('\0')
            .filter(|name| !name.is_empty())
            .map(ToString::to_string)
            .collect(),
        _ => HashSet::new(),
    }
}

fn list_directory(state: &AppState, target: &Value, rel_dir: &Value) -> Result<Value, String> {
    let cwd = target_cwd(state, target)?;
    let rel = string_arg(rel_dir, "relDir", 1024)?;
    let root = Path::new(&cwd);
    let normalized = if rel.is_empty() {
        root.to_path_buf()
    } else {
        resolve_inside(root, &rel)?
    };
    let real_root = match std::fs::canonicalize(root) {
        Ok(path) => path,
        Err(_) => return Ok(json!({ "entries": [], "truncated": false })),
    };
    let dir = match std::fs::canonicalize(&normalized) {
        Ok(path) => path,
        Err(_) => return Ok(json!({ "entries": [], "truncated": false })),
    };
    if !is_inside(&real_root, &dir) {
        return Err("path escapes the task directory".into());
    }
    let read = match std::fs::read_dir(&dir) {
        Ok(read) => read,
        Err(_) => return Ok(json!({ "entries": [], "truncated": false })),
    };
    let mut entries: Vec<Value> = Vec::new();
    for entry in read.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name == ".git" {
            continue;
        }
        let file_type = match entry.file_type() {
            Ok(kind) => kind,
            Err(_) => continue,
        };
        let kind = if file_type.is_dir() {
            Some("dir")
        } else if file_type.is_file() {
            Some("file")
        } else if file_type.is_symlink() {
            match std::fs::canonicalize(entry.path()) {
                Ok(real) if is_inside(&real_root, &real) => {
                    if real.is_dir() {
                        Some("dir")
                    } else if real.is_file() {
                        Some("file")
                    } else {
                        None
                    }
                }
                _ => None,
            }
        } else {
            None
        };
        if let Some(kind) = kind {
            entries.push(json!({ "name": name, "kind": kind, "ignored": false }));
        }
    }
    entries.sort_by(|a, b| {
        let ad = a["kind"] == "dir";
        let bd = b["kind"] == "dir";
        let order = bd.cmp(&ad);
        if order != std::cmp::Ordering::Equal {
            return order;
        }
        natural_cmp(
            a["name"].as_str().unwrap_or(""),
            b["name"].as_str().unwrap_or(""),
        )
    });
    let truncated = entries.len() > MAX_DIR_ENTRIES;
    entries.truncate(MAX_DIR_ENTRIES);
    let names: Vec<String> = entries
        .iter()
        .filter_map(|entry| entry["name"].as_str().map(ToString::to_string))
        .collect();
    let ignored = git_ignored(&dir, &names);
    for entry in &mut entries {
        if let Some(name) = entry["name"].as_str() {
            entry["ignored"] = Value::Bool(ignored.contains(name));
        }
    }
    Ok(json!({ "entries": entries, "truncated": truncated }))
}

// ---------- `@` 补全 ----------

fn parse_file_query(value: &Value) -> Result<String, String> {
    let raw = string_arg(value, "query", MAX_QUERY_CHARS)?;
    let query = raw.replace('\\', "/");
    let bytes = query.as_bytes();
    if query.starts_with('/')
        || (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
    {
        return Err("query must be relative to the project directory".into());
    }
    if query.split('/').any(|segment| segment == "..") {
        return Err("query escapes the project directory".into());
    }
    Ok(query)
}

fn usable_file(name: &str) -> bool {
    !name.is_empty() && !name.chars().any(char::is_whitespace)
}

fn git_files(cwd: &Path) -> Option<Vec<String>> {
    let cwd = cwd.to_str()?;
    let mut spec = crate::process::CommandSpec::new(
        "git",
        ["ls-files", "-co", "--exclude-standard", "-z"]
            .map(ToString::to_string)
            .to_vec(),
    );
    spec.cwd = Some(cwd);
    spec.timeout = Duration::from_secs(10);
    let output = crate::process::run(spec).ok()?;
    if output.code != 0 {
        return None;
    }
    let mut files = Vec::new();
    let mut seen = HashSet::new();
    for entry in String::from_utf8_lossy(&output.stdout).split('\0') {
        if !usable_file(entry) || !seen.insert(entry.to_string()) {
            continue;
        }
        files.push(entry.to_string());
        if files.len() >= MAX_INDEXED_FILES {
            break;
        }
    }
    Some(files)
}

fn walk_files(cwd: &Path) -> Result<Vec<String>, String> {
    // 广度优先：浅层文件先收满上限（和 Electron 版 files/project-files.ts 的 walkFiles 一致）。
    let mut files = Vec::new();
    let mut queue: std::collections::VecDeque<String> = std::collections::VecDeque::new();
    queue.push_back(String::new());
    let mut visited = 0usize;
    while let Some(rel) = queue.pop_front() {
        if files.len() >= MAX_INDEXED_FILES || visited >= MAX_WALK_DIRS {
            break;
        }
        visited += 1;
        let dir = if rel.is_empty() {
            cwd.to_path_buf()
        } else {
            cwd.join(&rel)
        };
        let read = match std::fs::read_dir(&dir) {
            Ok(read) => read,
            // 根目录消失按空目录；权限 / I/O 错误不能再伪装成“这里没有文件”。
            Err(error)
                if rel.is_empty()
                    && matches!(
                        error.kind(),
                        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                    ) =>
            {
                return Ok(Vec::new())
            }
            Err(error) if rel.is_empty() => {
                return Err(format!("reading {} failed: {error}", dir.display()))
            }
            Err(_) => continue,
        };
        let mut names: Vec<String> = Vec::new();
        for entry in read.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_symlink() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            let child = if rel.is_empty() {
                name.clone()
            } else {
                format!("{rel}/{name}")
            };
            if kind.is_dir() {
                if name != "node_modules" && name != ".git" {
                    queue.push_back(child);
                }
            } else if kind.is_file() && usable_file(&child) {
                names.push(child);
            }
        }
        // readdir 的顺序因文件系统而异：按名字排一下，同一台机器上结果稳定。
        names.sort();
        for name in names {
            files.push(name);
            if files.len() >= MAX_INDEXED_FILES {
                break;
            }
        }
    }
    Ok(files)
}

type FileCache = HashMap<String, (Instant, Vec<String>)>;
static FILE_CACHE: OnceLock<Mutex<FileCache>> = OnceLock::new();

struct IndexSlot {
    result: Mutex<Option<Result<Vec<String>, String>>>,
    ready: parking_lot::Condvar,
}

fn index_in_flight() -> &'static Mutex<HashMap<String, Arc<IndexSlot>>> {
    static IN_FLIGHT: std::sync::LazyLock<Mutex<HashMap<String, Arc<IndexSlot>>>> =
        std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));
    &IN_FLIGHT
}

fn indexed_files(cwd: &Path) -> Result<Vec<String>, String> {
    let key = cwd.to_string_lossy().to_string();
    let cache = FILE_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    {
        let cache = cache.lock();
        if let Some((at, files)) = cache.get(&key) {
            if at.elapsed() < Duration::from_secs(10) {
                return Ok(files.clone());
            }
        }
    }
    // 同一目录并发补全只建一次索引：后来的等同一个结果。
    let (slot, leader) = {
        let mut in_flight = index_in_flight().lock();
        match in_flight.get(&key) {
            Some(slot) => (Arc::clone(slot), false),
            None => {
                let slot = Arc::new(IndexSlot {
                    result: Mutex::new(None),
                    ready: parking_lot::Condvar::new(),
                });
                in_flight.insert(key.clone(), Arc::clone(&slot));
                (slot, true)
            }
        }
    };
    if !leader {
        let mut result = slot.result.lock();
        while result.is_none() {
            slot.ready.wait(&mut result);
        }
        return result.clone().unwrap_or_else(|| Ok(Vec::new()));
    }
    let result = match git_files(cwd) {
        Some(files) => Ok(files),
        None => walk_files(cwd),
    };
    *slot.result.lock() = Some(result.clone());
    slot.ready.notify_all();
    index_in_flight().lock().remove(&key);
    if let Ok(files) = &result {
        let mut cache = cache.lock();
        // 满 8 项淘汰最久没用的一个，不能整表清空。
        if cache.len() >= 8 {
            if let Some(oldest) = cache
                .iter()
                .min_by_key(|(_, (at, _))| *at)
                .map(|(oldest, _)| oldest.clone())
            {
                cache.remove(&oldest);
            }
        }
        cache.insert(key, (Instant::now(), files.clone()));
    }
    result
}

fn subsequence(haystack: &str, needle: &str) -> bool {
    let mut chars = haystack.chars();
    needle.chars().all(|target| chars.any(|c| c == target))
}

fn score_file(path: &str, query: &str) -> Option<(u8, usize, usize)> {
    let path_lower = path.to_lowercase();
    let name = path_lower.rsplit('/').next().unwrap_or(&path_lower);
    let depth = path_lower.matches('/').count();
    if query.is_empty() {
        return Some((0, path_lower.encode_utf16().count(), depth));
    }
    let rank = if path_lower.starts_with(query) {
        0
    } else if name.starts_with(query) {
        1
    } else if name.contains(query) {
        2
    } else if path_lower.contains(query) {
        3
    } else if subsequence(&path_lower, query) {
        4
    } else {
        return None;
    };
    // 参考版按 JS 字符串长度（UTF-16 码元）排同档候选，不是 UTF-8 字节数。
    Some((rank, path_lower.encode_utf16().count(), depth))
}

fn list_project_files(state: &AppState, target: &Value, query: &Value) -> Result<Value, String> {
    let cwd = target_cwd(state, target)?;
    let query = parse_file_query(query)?.to_lowercase();
    let root = Path::new(&cwd);
    if !root.is_dir() {
        return Ok(json!([]));
    }
    let files = indexed_files(root)?;
    let mut scored: Vec<(u8, usize, usize, String)> = files
        .into_iter()
        .filter_map(|file| {
            score_file(&file, &query).map(|(rank, len, depth)| (rank, len, depth, file))
        })
        .collect();
    // 前缀 > 文件名前缀 > 文件名包含 > 路径包含 > 子序列；同档里浅的、短的、字母序在前的优先。
    scored.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.2.cmp(&b.2))
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.3.cmp(&b.3))
    });
    scored.truncate(MAX_RESULTS);
    Ok(json!(scored
        .into_iter()
        .map(|(_, _, _, file)| file)
        .collect::<Vec<_>>()))
}

// ---------- 预览 ----------

fn image_mime(ext: &str) -> Option<&'static str> {
    match ext {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        "bmp" => Some("image/bmp"),
        "ico" => Some("image/x-icon"),
        "svg" => Some("image/svg+xml"),
        _ => None,
    }
}

fn preview_url(token: &str) -> String {
    if cfg!(windows) {
        format!("http://studio-preview.localhost/{token}/")
    } else {
        format!("studio-preview://localhost/{token}/")
    }
}

fn missing_preview(path: &str) -> Value {
    json!({ "kind": "missing", "path": path, "size": 0, "canOpen": false })
}

fn modified_millis(info: &std::fs::Metadata) -> Value {
    info.modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .and_then(|duration| u64::try_from(duration.as_millis()).ok())
        .map(Value::from)
        .unwrap_or(Value::Null)
}

fn missing_version() -> Value {
    json!({ "exists": false, "size": 0, "modifiedAt": null })
}

fn file_version(file: &Path) -> Value {
    match std::fs::metadata(file) {
        Ok(info) if info.is_file() => json!({
            "exists": true,
            "size": info.len(),
            "modifiedAt": modified_millis(&info),
        }),
        _ => missing_version(),
    }
}

fn preview_at(state: &AppState, cwd: &Path, input: &str) -> Result<Value, String> {
    let rel = to_relative(cwd, input)?;
    // 词法校验先于磁盘访问：越界直接抛错，不泄露文件是否存在。
    let lexical = resolve_inside(cwd, &rel)?;
    let real = match std::fs::canonicalize(&lexical) {
        Ok(path) => path,
        Err(_) => return Ok(missing_preview(&rel)),
    };
    let real_root = match std::fs::canonicalize(cwd) {
        Ok(path) => path,
        Err(_) => return Ok(missing_preview(&rel)),
    };
    if !is_inside(&real_root, &real) {
        return Err("path escapes the task directory".into());
    }
    let info = match std::fs::metadata(&real) {
        Ok(info) => info,
        Err(_) => return Ok(missing_preview(&rel)),
    };
    let can_open = info.is_file() && can_open_directly(&real);
    if !info.is_file() {
        return Ok(json!({
            "kind": "missing",
            "path": rel,
            "size": 0,
            "canOpen": false,
        }));
    }
    let ext = real
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if let Some(mime) = image_mime(&ext) {
        if info.len() > PREVIEW_IMAGE_MAX_BYTES {
            return Ok(
                json!({ "kind": "too_large", "path": rel, "size": info.len(), "canOpen": can_open }),
            );
        }
        if ext != "svg" {
            let token = state
                .previews
                .register_image(real.clone(), mime.to_string());
            return Ok(json!({
                "kind": "image",
                "path": rel,
                "size": info.len(),
                "canOpen": can_open,
                "imageUrl": preview_url(&token),
            }));
        }
        let bytes = std::fs::read(&real).map_err(|error| error.to_string())?;
        use base64::Engine;
        let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
        return Ok(json!({
            "kind": "image",
            "path": rel,
            "size": info.len(),
            "canOpen": can_open,
            "imageUrl": format!("data:{mime};base64,{encoded}"),
        }));
    }
    if ext == "pdf" {
        if info.len() > PREVIEW_PDF_MAX_BYTES {
            return Ok(
                json!({ "kind": "too_large", "path": rel, "size": info.len(), "canOpen": can_open }),
            );
        }
        let token = state.previews.register_pdf(real.clone());
        return Ok(json!({
            "kind": "pdf",
            "path": rel,
            "size": info.len(),
            "canOpen": can_open,
            "pdfUrl": preview_url(&token),
            "modifiedAt": modified_millis(&info),
        }));
    }
    if info.len() > PREVIEW_TEXT_MAX_BYTES {
        return Ok(
            json!({ "kind": "too_large", "path": rel, "size": info.len(), "canOpen": can_open }),
        );
    }
    let bytes = std::fs::read(&real).map_err(|error| error.to_string())?;
    if bytes.iter().take(8000).any(|byte| *byte == 0) {
        return Ok(
            json!({ "kind": "binary", "path": rel, "size": info.len(), "canOpen": can_open }),
        );
    }
    let text = String::from_utf8_lossy(&bytes).to_string();
    let kind = if ext == "html" || ext == "htm" {
        "html"
    } else {
        "text"
    };
    Ok(json!({
        "kind": kind,
        "path": rel,
        "size": info.len(),
        "canOpen": can_open,
        "text": text,
    }))
}

fn preview_file_version(
    state: &AppState,
    target: &Value,
    path: &Value,
    from_link: Option<&Value>,
) -> Result<Value, String> {
    let input = string_arg(path, "path", 2048)?;
    let linked = from_link.and_then(Value::as_bool).unwrap_or(false);
    if linked {
        if !target_is_task(target) {
            return Err("linked preview requires a task target".into());
        }
        let roots = task_roots(state, target.get("taskId").unwrap_or(&Value::Null))?;
        // path 是 readLinkedPreviewFile 返回的已解析绝对路径；不再解码 `%`（文件名本身可能带字面 `%20`）。
        assert_local_path(&input)?;
        if has_drive_relative(&input) {
            return Err("file preview only supports local absolute paths".into());
        }
        let cwd = Path::new(&roots[0]);
        let file = if Path::new(&input).is_absolute() {
            PathBuf::from(&input)
        } else {
            cwd.join(&input)
        };
        return Ok(file_version(&file));
    }
    let cwd = target_cwd(state, target)?;
    if Path::new(&input).is_absolute() {
        if !target_is_task(target) {
            return Err("path must be relative to the task directory".into());
        }
        let roots = task_roots(state, target.get("taskId").unwrap_or(&Value::Null))?;
        let Some(root) = roots
            .iter()
            .find(|root| is_inside(Path::new(root), Path::new(&input)))
        else {
            return Err("path escapes the task directory".into());
        };
        let root = Path::new(root);
        let rel = to_relative(root, &input)?;
        let lexical = resolve_inside(root, &rel)?;
        let Ok(real) = std::fs::canonicalize(&lexical) else {
            return Ok(missing_version());
        };
        let real_root = std::fs::canonicalize(root)
            .map_err(|_| "path escapes the task directory".to_string())?;
        if !is_inside(&real_root, &real) {
            return Err("path escapes the task directory".into());
        }
        return Ok(file_version(&real));
    }
    let rel = to_relative(Path::new(&cwd), &input)?;
    let lexical = resolve_inside(Path::new(&cwd), &rel)?;
    let Ok(real) = std::fs::canonicalize(&lexical) else {
        return Ok(missing_version());
    };
    let Ok(real_root) = std::fs::canonicalize(&cwd) else {
        return Ok(missing_version());
    };
    if !is_inside(&real_root, &real) {
        return Err("path escapes the task directory".into());
    }
    Ok(file_version(&real))
}

fn read_preview_file(state: &AppState, target: &Value, rel_path: &Value) -> Result<Value, String> {
    let cwd = target_cwd(state, target)?;
    let input = string_arg(rel_path, "relPath", 1024)?;
    // 任务内允许绝对路径（路径链接带过来的）；其它目标只收相对路径。
    if Path::new(&input).is_absolute() {
        if !target_is_task(target) {
            return Err("path must be relative to the task directory".into());
        }
        let roots = task_roots(state, target.get("taskId").unwrap_or(&Value::Null))?;
        if let Some(index) = roots
            .iter()
            .position(|root| is_inside(Path::new(root), Path::new(&input)))
        {
            let mut preview = preview_at(state, Path::new(&roots[index]), &input)?;
            if index > 0 {
                preview["root"] = json!(index);
            }
            return Ok(preview);
        }
    }
    preview_at(state, Path::new(&cwd), &input)
}

/// 分叉 / 回溯带回来的 `<IMG>` 占位：按本地路径读成附件用的图片字节；相对路径按任务 cwd 解析。
/// 只回传渲染进程支持的四种位图 MIME；文件不存在、不是图片、太大或路径不安全都返回 null。
fn read_linked_image(state: &AppState, task_id: &Value, input: &Value) -> Result<Value, String> {
    let roots = task_roots(state, task_id)?;
    let raw = match input.as_str() {
        Some(text) if !text.contains('\0') && crate::commands::arg::utf16_len(text) <= 2048 => text,
        _ => return Ok(Value::Null),
    };
    let mut requested = raw.trim().to_string();
    if let Some(rest) = requested.strip_prefix("file://") {
        requested = percent_encoding::percent_decode_str(rest)
            .decode_utf8_lossy()
            .to_string();
    } else if requested.contains('%') {
        if let Ok(decoded) = percent_encoding::percent_decode_str(&requested).decode_utf8() {
            requested = decoded.into_owned();
        }
    }
    if cfg!(windows) && requested.starts_with('/') {
        let bytes = requested.as_bytes();
        if bytes.len() >= 3
            && bytes[1].is_ascii_alphabetic()
            && bytes[2] == b':'
            && (bytes.len() == 3 || bytes[3] == b'/' || bytes[3] == b'\\')
        {
            requested = requested[1..].to_string();
        }
    }
    if requested.is_empty()
        || assert_local_path(&requested).is_err()
        || has_drive_relative(&requested)
    {
        return Ok(Value::Null);
    }
    let cwd = Path::new(&roots[0]);
    let file = if Path::new(&requested).is_absolute() {
        PathBuf::from(&requested)
    } else {
        cwd.join(&requested)
    };
    Ok(read_prompt_image_file(&file).unwrap_or(Value::Null))
}

/// 读一张输入框可附带的本地图片（PNG / JPEG / WebP / GIF，≤20 MB）。
fn read_prompt_image_file(file: &Path) -> Option<Value> {
    let ext = file
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let mime = match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        _ => return None,
    };
    let info = std::fs::metadata(file).ok()?;
    if !info.is_file() || info.len() > PREVIEW_IMAGE_MAX_BYTES {
        return None;
    }
    let bytes = std::fs::read(file).ok()?;
    let name = file
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .to_string();
    Some(json!({
        "name": name,
        "type": mime,
        "data": base64::engine::general_purpose::STANDARD.encode(bytes),
    }))
}

/// 拖进输入框的图片：桥里拿不到路径，用这里把图片读成 base64 交给页面构造 File（转换为图片附件）。
/// 不返回路径，只返回名字、MIME 和内容。
fn read_dropped_images(paths: &Value) -> Result<Value, String> {
    let list = paths
        .as_array()
        .ok_or_else(|| "paths must be an array".to_string())?;
    if list.len() > 32 {
        return Err("at most 32 images".into());
    }
    let mut images = Vec::new();
    for value in list {
        let Some(raw) = value.as_str() else {
            continue;
        };
        if !Path::new(raw).is_absolute() || assert_local_path(raw).is_err() {
            continue;
        }
        let file = Path::new(raw);
        let ext = file
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        let Some(mime) = image_mime(&ext) else {
            continue;
        };
        let Ok(info) = std::fs::metadata(file) else {
            continue;
        };
        if !info.is_file() || info.len() > PREVIEW_IMAGE_MAX_BYTES {
            continue;
        }
        let Ok(bytes) = std::fs::read(file) else {
            continue;
        };
        let name = file
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default()
            .to_string();
        images.push(json!({
            "name": name,
            "type": mime,
            "data": base64::engine::general_purpose::STANDARD.encode(bytes),
        }));
    }
    Ok(Value::Array(images))
}

/// 粘贴文件（资源管理器里复制的文件 / 文件夹）：WebView2 的 clipboardData.files 拿不到路径。
/// 路径只在主进程读：普通文件登记成 ComposerFile 并推送 composerFilesAdded，返回其余路径（目录等）给桥里插成文字。
fn adopt_clipboard_files(app: &AppHandle, state: &AppState) -> Result<Value, String> {
    let mut clipboard = arboard::Clipboard::new().map_err(|error| error.to_string())?;
    let Ok(list) = clipboard.get().file_list() else {
        return Ok(json!([]));
    };
    let paths: Vec<String> = list
        .iter()
        .filter_map(|path| path.to_str())
        .filter(|path| {
            // 图片交给输入框自己的粘贴处理（转成图片附件），这里只登记普通文件。
            let ext = Path::new(path)
                .extension()
                .and_then(|ext| ext.to_str())
                .unwrap_or_default()
                .to_ascii_lowercase();
            image_mime(&ext).is_none()
        })
        .map(str::to_string)
        .collect();
    if paths.is_empty() {
        return Ok(json!([]));
    }
    let (files, rest) = state.composer_files.register(&paths);
    if !files.is_empty() {
        crate::events::emit(app, "composerFilesAdded", Value::Array(files));
    }
    Ok(json!(rest))
}

fn register_html_preview(state: &AppState, html: &Value) -> Result<Value, String> {
    let html = string_arg(html, "html", HTML_PREVIEW_MAX_CHARS)?;
    let token = state.previews.register_page(html);
    Ok(Value::String(token))
}

fn release_html_preview(state: &AppState, token: &Value) -> Result<Value, String> {
    let token = string_arg(token, "token", 64)?;
    state.previews.release_page(&token);
    Ok(Value::Null)
}

/// 链接路径的输入：Windows 上模型常把 file URL 的路径部分原样写出来（`/C:/x`、`\C:\x` 都是 `C:\x`），
/// 对话里的路径也可能被 URL 编码过（`%20` 之类）；只收本机路径。
fn linked_requested_path(input: &Value) -> Result<String, String> {
    let mut requested = string_arg(input, "path", 1024)?;
    if cfg!(windows) {
        let bytes = requested.as_bytes();
        if bytes.len() >= 4
            && (bytes[0] == b'/' || bytes[0] == b'\\')
            && bytes[1].is_ascii_alphabetic()
            && bytes[2] == b':'
            && (bytes[3] == b'/' || bytes[3] == b'\\')
        {
            requested = requested[1..].to_string();
        }
    }
    if requested.contains('%') {
        if let Ok(decoded) = percent_encoding::percent_decode_str(&requested).decode_utf8() {
            requested = decoded.into_owned();
        }
    }
    assert_local_path(&requested)?;
    if has_drive_relative(&requested) {
        return Err("file preview only supports local absolute paths".into());
    }
    Ok(requested)
}

fn has_html_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.eq_ignore_ascii_case("html") || ext.eq_ignore_ascii_case("htm"))
        .unwrap_or(false)
}

/// 回答里内嵌的本地网页（web 节点）用系统浏览器打开（所有者要求，2026-12-18）：只认 .html / .htm 的本机普通文件，
/// 解析符号链接后再查一次，别的类型（exe、脚本）一律拒绝，免得借这里让系统去"打开"任意文件。
/// 路径规则同 readLinkedPreviewFile（可以在任务目录外；只验证任务和本机路径）。只在用户点按钮时调。
fn open_linked_html(state: &AppState, task_id: &Value, input: &Value) -> Result<Value, String> {
    let roots = task_roots(state, task_id)?;
    let requested = linked_requested_path(input)?;
    let cwd = Path::new(&roots[0]);
    let file = if Path::new(&requested).is_absolute() {
        PathBuf::from(&requested)
    } else {
        cwd.join(&requested)
    };
    let real = std::fs::canonicalize(&file).map_err(|_| "file does not exist".to_string())?;
    let real_text = crate::omp::strip_verbatim(&real.to_string_lossy());
    assert_local_path(&real_text)?;
    if !has_html_extension(&real) || !real.is_file() {
        return Err("only local .html files are opened".into());
    }
    open::that(Path::new(&real_text)).map_err(|error| error.to_string())?;
    Ok(Value::Null)
}

fn read_linked_preview_file(
    state: &AppState,
    task_id: &Value,
    input: &Value,
) -> Result<Value, String> {
    let roots = task_roots(state, task_id)?;
    let requested = linked_requested_path(input)?;
    let cwd = Path::new(&roots[0]);
    let mut file = if Path::new(&requested).is_absolute() {
        PathBuf::from(&requested)
    } else {
        cwd.join(&requested)
    };
    // 旧版把带图消息的图片暂存在系统临时目录，会话里的 `<IMG path>` 仍指向旧路径。
    // 启动时已把这些任务的图片复制到 userData/staged-images；旧临时文件被系统清理后从持久目录读。
    if !file.is_file() {
        let legacy_root = crate::tsp::image_paste::legacy_staged_images_root();
        if let Ok(relative) = file.strip_prefix(&legacy_root) {
            let durable = state.paths.staged_images_dir().join(relative);
            if durable.is_file() {
                file = durable;
            }
        }
    }
    for (index, root) in roots.iter().enumerate() {
        if is_inside(Path::new(root), &file) {
            let mut preview = preview_at(state, Path::new(root), &file.to_string_lossy())?;
            preview["path"] = Value::String(file.to_string_lossy().to_string());
            if index > 0 {
                preview["root"] = json!(index);
            }
            return Ok(preview);
        }
    }
    if file.is_file() {
        let parent = file.parent().unwrap_or(cwd);
        let name = file
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        let mut preview = preview_at(state, parent, &name)?;
        preview["path"] = Value::String(file.to_string_lossy().to_string());
        preview["external"] = Value::Bool(true);
        preview["canOpen"] = Value::Bool(false);
        return Ok(preview);
    }
    // 原路径不在：按路径尾段在任务目录和额外工作区的索引里找唯一的那个（从最长的尾段往短试，第一档有命中就定）。
    let all: Vec<&str> = requested
        .split(['/', '\\'])
        .filter(|segment| !segment.is_empty() && *segment != ".")
        .collect();
    let segments: Vec<&str> = match all.iter().rposition(|segment| *segment == "..") {
        Some(index) => all[index + 1..].to_vec(),
        None => all,
    };
    let segments: Vec<&str> = segments
        .into_iter()
        .filter(|segment| {
            let bytes = segment.as_bytes();
            !(bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
        })
        .collect();
    if !segments.is_empty() {
        let shortest = if segments.len() == 1 { 1 } else { 2 };
        let indexed: Vec<Vec<String>> = roots
            .iter()
            .map(|root| indexed_files(Path::new(root)))
            .collect::<Result<_, _>>()?;
        for length in (shortest..=segments.len()).rev() {
            let suffix = segments[segments.len() - length..].join("/").to_lowercase();
            let mut hits: Vec<String> = Vec::new();
            for (index, root) in roots.iter().enumerate() {
                for file in &indexed[index] {
                    let lower = file.to_lowercase();
                    if lower == suffix || lower.ends_with(&format!("/{suffix}")) {
                        let joined = Path::new(root)
                            .join(file.replace('/', std::path::MAIN_SEPARATOR_STR))
                            .to_string_lossy()
                            .to_string();
                        hits.push(joined);
                    }
                }
            }
            hits.sort();
            hits.dedup();
            if !hits.is_empty() {
                // 多个命中时不猜（返回 null，照常显示文件不在）。
                if hits.len() != 1 {
                    return Ok(missing_preview(&requested));
                }
                let found = &hits[0];
                let index = roots
                    .iter()
                    .position(|root| is_inside(Path::new(root), Path::new(found)))
                    .unwrap_or(0);
                let mut preview = preview_at(state, Path::new(&roots[index]), found)?;
                preview["path"] = Value::String(found.clone());
                if index > 0 {
                    preview["root"] = json!(index);
                }
                return Ok(preview);
            }
        }
    }
    Ok(missing_preview(&requested))
}

// ---------- 对话路径链接 ----------

fn normalize_path_input(input: &str, cwd: &Path) -> Option<String> {
    let mut value = input.trim().to_string();
    if value.is_empty() || value.len() > 2048 {
        return None;
    }
    if let Some(stripped) = value
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .or_else(|| {
            value
                .strip_prefix('\'')
                .and_then(|rest| rest.strip_suffix('\''))
        })
        .or_else(|| {
            value
                .strip_prefix('`')
                .and_then(|rest| rest.strip_suffix('`'))
        })
        .or_else(|| {
            value
                .strip_prefix('“')
                .and_then(|rest| rest.strip_suffix('”'))
        })
        .or_else(|| {
            value
                .strip_prefix('‘')
                .and_then(|rest| rest.strip_suffix('’'))
        })
    {
        value = stripped.trim().to_string();
    }
    if value.is_empty() {
        return None;
    }
    value = strip_selector(&value);
    if value.is_empty() {
        return None;
    }
    if let Some(rest) = value.strip_prefix("file://") {
        let decoded = percent_encoding::percent_decode_str(rest).decode_utf8_lossy();
        value = decoded.to_string();
        if cfg!(windows) {
            if let Some(stripped) = value.strip_prefix('/') {
                if stripped.as_bytes().get(1) == Some(&b':') {
                    value = stripped.to_string();
                }
            }
        }
    } else if value.contains('%') {
        // 和 Electron 版的 decodeURIComponent 一样：不是编码的就用原文。
        if let Ok(decoded) = percent_encoding::percent_decode_str(&value).decode_utf8() {
            value = decoded.into_owned();
        }
    }
    if value == "~" || value.starts_with("~/") || value.starts_with("~\\") {
        let rest = if value == "~" { "" } else { &value[1..] };
        let rest = rest.trim_start_matches(['/', '\\']);
        let home = dirs::home_dir()?;
        value = if rest.is_empty() {
            home.to_string_lossy().to_string()
        } else {
            home.join(rest).to_string_lossy().to_string()
        };
    }
    if cfg!(windows) {
        if let Some(rest) = value
            .strip_prefix("/mnt/")
            .or_else(|| value.strip_prefix("\\mnt\\"))
        {
            let mut chars = rest.chars();
            if let (Some(drive), Some(rest)) = (chars.next(), Some(chars.as_str())) {
                value = format!("{}:{}", drive.to_ascii_uppercase(), rest);
            }
        }
        if value.starts_with('/') || value.starts_with('\\') {
            let bytes = value.as_bytes();
            if bytes.len() >= 3 && bytes[1].is_ascii_alphabetic() && bytes[2] == b':' {
                value = value[1..].to_string();
            }
        }
        if has_drive_relative(&value) {
            return None;
        }
    }
    let path = Path::new(&value);
    if path.is_absolute() {
        Some(path.to_string_lossy().to_string())
    } else {
        Some(cwd.join(path).to_string_lossy().to_string())
    }
}

/// 去掉路径末尾的 `:12`、`:12-20:raw`、`:raw`、`#L12C5`、`(12,5)` 等选择器；
/// 语法与渲染端 `src/shared/path-links.ts` 的 `LINE_SUFFIX` 对齐。
/// 时间戳 `:12:30:45` 不是选择器：匹配到带行号的后缀时，如果它前面紧挨着数字就保留原样。
fn strip_selector(value: &str) -> String {
    let re = regex::Regex::new(
        r"(?i)(?:(?::raw)?:\d+(?:(?:(?:[-~]|\.\.)\d+(?::\d+)?)|(?::\d+)(?:(?:[-~]|\.\.)\d+(?::\d+)?)?|\+\d+)?(?:[-~])?(?:,\d+(?:(?:[-~]|\.\.)\d+)?)*(?::raw)?|:raw|#L\d+(?:C\d+)?(?:-(?:L?\d+)?(?:C\d+)?)?|\(\d+(?:[,:-]\d+)*\))$",
    )
    .unwrap();
    let Some(found) = re.find(value) else {
        return value.trim_end().to_string();
    };
    let raw_only = found.as_str().eq_ignore_ascii_case(":raw");
    if !raw_only && found.as_str().starts_with(':') {
        if let Some(previous) = value[..found.start()].chars().next_back() {
            if previous.is_ascii_digit() {
                return value.trim_end().to_string();
            }
        }
    }
    value[..found.start()].trim_end().to_string()
}

fn selector_fields(input: &str) -> (Option<u64>, Option<u64>, Option<u64>) {
    let trimmed_input = input
        .trim()
        .trim_matches(|c| matches!(c, '"' | '\'' | '`' | '“' | '”' | '‘' | '’'));
    // `:raw` 可以单独跟在路径后面，也可以跟在行号范围后面（`:12-20:raw`）；解析行号前先去掉末尾的 `:raw`。
    let trimmed = trimmed_input
        .get(trimmed_input.len().saturating_sub(4)..)
        .filter(|suffix| suffix.eq_ignore_ascii_case(":raw"))
        .map(|_| &trimmed_input[..trimmed_input.len() - 4])
        .unwrap_or(trimmed_input);
    let colon = regex::Regex::new(r"(?i):(\d+)(?::(\d+))?(?:-(\d+))?$").unwrap();
    if let Some(caps) = colon.captures(trimmed) {
        let line = caps.get(1).and_then(|m| m.as_str().parse().ok());
        let column = caps.get(2).and_then(|m| m.as_str().parse().ok());
        let end = caps.get(3).and_then(|m| m.as_str().parse().ok());
        return (line, end, column);
    }
    let hash = regex::Regex::new(r"(?i)#L(\d+)(?:C(\d+))?$").unwrap();
    if let Some(caps) = hash.captures(trimmed) {
        return (
            caps.get(1).and_then(|m| m.as_str().parse().ok()),
            None,
            caps.get(2).and_then(|m| m.as_str().parse().ok()),
        );
    }
    let paren = regex::Regex::new(r"\((\d+)(?:,(\d+))?\)$").unwrap();
    if let Some(caps) = paren.captures(trimmed) {
        return (
            caps.get(1).and_then(|m| m.as_str().parse().ok()),
            None,
            caps.get(2).and_then(|m| m.as_str().parse().ok()),
        );
    }
    (None, None, None)
}

/// 会话的 `local://` 挂载根：`<会话文件去掉 .jsonl>/local`。每个会话各有一份，互不共享。
pub(crate) fn session_local_root(session_file: &str) -> Option<PathBuf> {
    let stem = session_file.strip_suffix(".jsonl")?;
    Some(PathBuf::from(stem).join("local"))
}

fn trim_path_quotes(input: &str) -> &str {
    let trimmed = input.trim();
    for (open, close) in [("\"", "\""), ("'", "'"), ("`", "`"), ("“", "”"), ("‘", "’")] {
        if let Some(rest) = trimmed
            .strip_prefix(open)
            .and_then(|value| value.strip_suffix(close))
        {
            return rest.trim();
        }
    }
    trimmed
}

/// 输入是不是 `local://` 内部地址（允许外层引号/反引号包裹，大小写不敏感）。
pub(crate) fn is_local_uri(input: &str) -> bool {
    trim_path_quotes(input)
        .get(..8)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("local://"))
}

/// `local://<相对路径>` → 相对会话 local 根的路径；绝对路径、盘符、`..` 和 NUL 一律拒绝。
pub(crate) fn local_uri_relative(input: &str) -> Option<PathBuf> {
    let text = trim_path_quotes(input);
    if !text
        .get(..8)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("local://"))
    {
        return None;
    }
    let mut raw = strip_selector(&text[8..]);
    if raw.is_empty() {
        return None;
    }
    if raw.contains('%') {
        if let Ok(decoded) = percent_encoding::percent_decode_str(&raw).decode_utf8() {
            raw = decoded.into_owned();
        }
    }
    let raw = raw.replace('\\', "/");
    if raw.starts_with('/') {
        return None;
    }
    let mut relative = PathBuf::new();
    for segment in raw.split('/') {
        if segment.is_empty() || segment == "." {
            continue;
        }
        if segment == ".." || segment.contains(':') || segment.contains('\0') {
            return None;
        }
        relative.push(segment);
    }
    if relative.as_os_str().is_empty() {
        None
    } else {
        Some(relative)
    }
}

fn local_uri_inside(root: &Path, file: &Path) -> bool {
    match (std::fs::canonicalize(root), std::fs::canonicalize(file)) {
        (Ok(root), Ok(file)) => is_inside(&root, &file),
        _ => false,
    }
}

/// 会话文件 + `local://` 地址 → 绝对路径（文件不存在也给回显路径）和是否存在（真实路径必须仍在 local 根内）。
pub(crate) fn resolve_local_uri_for_session(
    session_file: &str,
    input: &str,
) -> Option<(String, bool)> {
    let root = session_local_root(session_file)?;
    let relative = local_uri_relative(input)?;
    let candidate = root.join(relative);
    let exists = candidate.is_file() && local_uri_inside(&root, &candidate);
    Some((candidate.to_string_lossy().into_owned(), exists))
}

fn previewable(file: &Path, size: u64) -> bool {
    let ext = file
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if image_mime(&ext).is_some() {
        return size <= PREVIEW_IMAGE_MAX_BYTES;
    }
    if ext == "pdf" {
        return size <= PREVIEW_PDF_MAX_BYTES;
    }
    if size > PREVIEW_TEXT_MAX_BYTES {
        return false;
    }
    const BINARY: &[&str] = &[
        "docx", "xlsx", "pptx", "zip", "gz", "tar", "7z", "rar", "exe", "dll", "bin",
        "woff", "woff2", "ttf", "otf", "mp3", "mp4", "mov", "avi", "mkv", "wasm", "class", "jar",
        "pyc",
    ];
    if BINARY.contains(&ext.as_str()) {
        return false;
    }
    // 只看前 8000 字节判二进制（和 Electron 版一致），不把整个文件读进内存。
    use std::io::Read;
    let Ok(file_handle) = std::fs::File::open(file) else {
        return false;
    };
    let mut head = [0u8; 8000];
    let mut read = 0usize;
    let mut handle = file_handle.take(8000);
    loop {
        match handle.read(&mut head[read..]) {
            Ok(0) => break,
            Ok(length) => read += length,
            Err(_) => return false,
        }
        if read >= head.len() {
            break;
        }
    }
    !head[..read].contains(&0)
}

fn resolve_path_links(state: &AppState, task_id: &Value, paths: &Value) -> Result<Value, String> {
    let pool_state = pool(state)?;
    let cwd = task_cwd(state, task_id)?;
    let id = string_arg(task_id, "taskId", 128)?;
    let mut roots = vec![cwd.clone()];
    roots.extend(pool_state.task_workspace_dirs(&id)?);
    // `local://` 是会话自己的挂载：以当前任务会话文件旁边的 `local/` 为根，不跨会话共享。
    let local_root = pool_state
        .current_session_file_of(&id)?
        .as_deref()
        .and_then(session_local_root);
    let list = paths
        .as_array()
        .ok_or_else(|| "paths must be an array".to_string())?;
    if list.len() > 64 {
        return Err("at most 64 paths".into());
    }
    let cwd_path = Path::new(&cwd);
    let mut out = Vec::with_capacity(list.len());
    for value in list {
        let input = string_arg(value, "path", 2048)?;
        let (line, end_line, column) = selector_fields(&input);
        let missing = |path: &str| {
            json!({
                "input": input,
                "path": path,
                "kind": "missing",
                "root": null,
                "relative": null,
                "previewable": false,
                "line": line,
                "endLine": end_line,
                "column": column,
            })
        };
        let local = is_local_uri(&input);
        let absolute = if local {
            let Some(relative) = local_uri_relative(&input) else {
                out.push(missing(""));
                continue;
            };
            let Some(root) = local_root.as_deref() else {
                out.push(missing(""));
                continue;
            };
            root.join(relative).to_string_lossy().into_owned()
        } else {
            match normalize_path_input(&input, cwd_path) {
                Some(absolute) => absolute,
                None => {
                    out.push(missing(""));
                    continue;
                }
            }
        };
        if assert_local_path(&absolute).is_err() {
            out.push(missing(""));
            continue;
        }
        let file = Path::new(&absolute);
        let info = match std::fs::metadata(file) {
            Ok(info) => info,
            Err(_) => {
                out.push(missing(&absolute));
                continue;
            }
        };
        if !info.is_file() && !info.is_dir() {
            out.push(missing(&absolute));
            continue;
        }
        if local
            && !local_root
                .as_deref()
                .is_some_and(|root| local_uri_inside(root, file))
        {
            out.push(missing(&absolute));
            continue;
        }
        let root_info = root_of(file, &roots);
        let (root_index, relative) = match &root_info {
            Some((index, relative)) => (Value::from(*index), Value::String(relative.clone())),
            None => (Value::Null, Value::Null),
        };
        let kind = if info.is_dir() { "directory" } else { "file" };
        let previewable = info.is_file() && previewable(file, info.len());
        out.push(json!({
            "input": input,
            "path": absolute,
            "kind": kind,
            "root": root_index,
            "relative": relative,
            "previewable": previewable,
            "line": line,
            "endLine": end_line,
            "column": column,
        }));
    }
    Ok(Value::Array(out))
}

// ---------- 系统打开 ----------

fn open_path_with_system(input: &Value) -> Result<Value, String> {
    let raw = string_arg(input, "path", 2048)?;
    let file = normalize_path_input(&raw, &std::env::current_dir().unwrap_or_default())
        .ok_or_else(|| "invalid local path".to_string())?;
    assert_local_path(&file)?;
    if !Path::new(&file).exists() {
        return Err("path does not exist".into());
    }
    open::that(&file).map_err(|error| error.to_string())?;
    Ok(Value::Null)
}

/// 绝对路径属于哪个任务根（任务目录 / 额外工作区），返回根下标和相对该根的路径。
fn absolute_task_root(roots: &[String], file: &Path) -> Option<(usize, String)> {
    roots
        .iter()
        .enumerate()
        .find_map(|(index, root)| relative_inside(Path::new(root), file).map(|rel| (index, rel)))
}

/// openTaskFile / revealTaskFile 的目标文件：相对路径按任务根解析；
/// 对话文件链接读出来的是绝对路径（可能属于额外工作区根），同样按实际根校验后接受。
fn task_file_target(
    state: &AppState,
    task_id: &Value,
    rel_path: &Value,
    root: Option<&Value>,
) -> Result<PathBuf, String> {
    let rel = string_arg(rel_path, "relPath", 1024)?;
    let roots = task_roots(state, task_id)?;
    if Path::new(&rel).is_absolute() {
        if has_unc_prefix(&rel) || has_drive_relative(&rel) {
            return Err("path must be relative to the task directory".into());
        }
        let Some((index, relative)) = absolute_task_root(&roots, Path::new(&rel)) else {
            return Err("path escapes the task directory".into());
        };
        let root = &roots[index];
        let lexical = resolve_inside(Path::new(root), &relative)?;
        return real_inside(Path::new(root), &lexical);
    }
    let index = root.and_then(Value::as_i64).unwrap_or(0);
    if index < 0 || index > 64 {
        return Err(
            "unknown workspace directory (the list changed; refresh the file panel)".into(),
        );
    }
    let cwd = roots.get(index as usize).ok_or_else(|| {
        "unknown workspace directory (the list changed; refresh the file panel)".to_string()
    })?;
    let lexical = resolve_inside(Path::new(cwd), &rel)?;
    real_inside(Path::new(cwd), &lexical)
}

fn open_task_file(
    state: &AppState,
    task_id: &Value,
    rel_path: &Value,
    root: Option<&Value>,
) -> Result<Value, String> {
    let file = task_file_target(state, task_id, rel_path, root)?;
    if !can_open_directly(&file) {
        return Err("only plain text, code, image and document files are opened directly; reveal them in the folder instead".into());
    }
    open::that(&file).map_err(|error| error.to_string())?;
    Ok(Value::Null)
}

fn reveal_task_file(
    state: &AppState,
    task_id: &Value,
    rel_path: &Value,
    root: Option<&Value>,
) -> Result<Value, String> {
    let file = task_file_target(state, task_id, rel_path, root)?;
    reveal_in_file_manager(&file);
    Ok(Value::Null)
}

fn open_task_folder(state: &AppState, task_id: &Value) -> Result<Value, String> {
    let cwd = task_cwd(state, task_id)?;
    open::that(&cwd).map_err(|error| error.to_string())?;
    Ok(Value::Null)
}

pub(crate) fn reveal_in_file_manager(file: &Path) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = Command::new("explorer.exe")
            .arg(format!("/select,{}", file.to_string_lossy()))
            .creation_flags(0x0800_0000)
            .spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = Command::new("open")
            .args(["-R", &file.to_string_lossy()])
            .spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = Command::new("xdg-open")
            .arg(file.parent().unwrap_or(file))
            .spawn();
    }
}

// 文件树和对话链接共用的原生菜单：复制路径、在文件管理器中打开。
// 菜单弹出后命令立即返回；点击由 lib.rs 的全局 on_menu_event 转给 handle_context_menu_event。
static CONTEXT_FILE: OnceLock<Mutex<Option<PathBuf>>> = OnceLock::new();

fn context_file() -> &'static Mutex<Option<PathBuf>> {
    CONTEXT_FILE.get_or_init(|| Mutex::new(None))
}

/// 菜单路径来自链接（`file:///D:/…` 会解成绝对路径）：先换成相对任务根，再走原有的越界校验。
fn context_menu_file(cwd: &Path, input: &str) -> Result<PathBuf, String> {
    let relative = to_relative(cwd, input)?;
    resolve_inside(cwd, &relative)
}

fn show_file_context_menu(
    app: &AppHandle,
    state: &AppState,
    target: &Value,
    path: &Value,
) -> Result<Value, String> {
    let cwd = target_cwd(state, target)?;
    let rel = string_arg(path, "path", 1024)?;
    let file = context_menu_file(Path::new(&cwd), &rel)?;
    let window =
        crate::main_window(app).ok_or_else(|| "main window is not available".to_string())?;
    let zh = state.locale().starts_with("zh");
    let copy = MenuItem::with_id(
        app,
        "ctx-copy",
        if zh { "复制路径" } else { "Copy path" },
        true,
        None::<&str>,
    )
    .map_err(|error| error.to_string())?;
    let reveal = MenuItem::with_id(
        app,
        "ctx-reveal",
        if zh {
            "在文件管理器中打开"
        } else {
            "Open in file manager"
        },
        true,
        None::<&str>,
    )
    .map_err(|error| error.to_string())?;
    let menu = Menu::with_items(app, &[&copy, &reveal]).map_err(|error| error.to_string())?;
    *context_file().lock() = Some(file);
    window
        .popup_menu(&menu)
        .map_err(|error| error.to_string())?;
    Ok(Value::Null)
}

/// lib.rs 的全局菜单事件：只处理文件菜单的两项，其它菜单项忽略。
pub fn handle_context_menu_event(_app: &AppHandle, id: &str) {
    if id != "ctx-copy" && id != "ctx-reveal" {
        return;
    }
    let Some(file) = context_file().lock().take() else {
        return;
    };
    if id == "ctx-copy" {
        if let Ok(mut clipboard) = arboard::Clipboard::new() {
            let _ = clipboard.set_text(file.to_string_lossy().to_string());
        }
    } else {
        let actual = std::fs::canonicalize(&file).unwrap_or(file);
        reveal_in_file_manager(&actual);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn completion_length_sorting_uses_utf16_units() {
        // 和渲染进程一致：JS 的 String.length 是 UTF-16 码元，不是 UTF-8 字节。
        let path = "智能/文件.txt";
        let (_, len, _) = score_file(path, "").expect("empty query matches");
        assert_eq!(len, path.encode_utf16().count());
        assert_ne!(len, path.len());
    }

    use super::*;

    #[test]
    fn absolute_task_root_matches_workspace_roots() {
        let root = std::env::temp_dir().join("omp-studio-task-root");
        let child = root.join("docs").join("plan.md");
        let roots = vec![root.to_string_lossy().to_string()];
        let matched = absolute_task_root(&roots, &child).expect("child belongs to root");
        assert_eq!(matched.0, 0);
        assert_eq!(Path::new(&matched.1), Path::new("docs").join("plan.md"));
        assert!(absolute_task_root(&roots, Path::new("docs/plan.md")).is_none());
        assert!(absolute_task_root(&roots, &std::env::temp_dir().join("other-place.md")).is_none());
    }

    #[test]
    fn context_menu_accepts_absolute_file_link_inside_task_root() {
        let root = std::env::temp_dir().join("omp-studio-context-menu-root");
        let absolute = root.join("src").join("main.ts");
        let file = context_menu_file(&root, absolute.to_str().expect("utf8")).expect("inside root");
        assert_eq!(file, root.join("src").join("main.ts"));
        assert_eq!(
            context_menu_file(&root, "src/main.ts").expect("relative"),
            root.join("src").join("main.ts")
        );
        let outside = std::env::temp_dir().join("omp-studio-context-menu-outside.txt");
        assert!(context_menu_file(&root, outside.to_str().expect("utf8")).is_err());
        assert!(context_menu_file(&root, "../outside.txt").is_err());
    }

    #[test]
    fn resolve_inside_rejects_escapes() {
        let root = Path::new("C:/work/project");
        assert!(resolve_inside(root, "src/main.ts").is_ok());
        assert!(resolve_inside(root, "src/../package.json").is_ok());
        assert!(resolve_inside(root, "../outside.txt").is_err());
        assert!(resolve_inside(root, "src/../../outside.txt").is_err());
        assert!(resolve_inside(root, "C:/Windows/system.ini").is_err());
        assert!(resolve_inside(root, "/etc/passwd").is_err());
    }

    #[test]
    fn linked_requested_path_rejects_network_and_drive_relative_paths() {
        assert_eq!(
            linked_requested_path(&json!("report.html")).expect("relative"),
            "report.html"
        );
        assert!(linked_requested_path(&json!("//server/share/page.html")).is_err());
        assert!(linked_requested_path(&json!("C:page.html")).is_err());
    }

    #[test]
    fn open_linked_html_accepts_only_html_extensions() {
        assert!(has_html_extension(Path::new("page.html")));
        assert!(has_html_extension(Path::new("page.HTM")));
        assert!(!has_html_extension(Path::new("page.html.exe")));
        assert!(!has_html_extension(Path::new("page")));
    }

    #[test]
    fn natural_sort_orders_numbers() {
        assert_eq!(
            natural_cmp("file2.txt", "file10.txt"),
            std::cmp::Ordering::Less
        );
        assert_eq!(
            natural_cmp("file10.txt", "file2.txt"),
            std::cmp::Ordering::Greater
        );
        assert_eq!(
            natural_cmp("README.md", "readme.md"),
            std::cmp::Ordering::Equal
        );
    }

    #[test]
    fn selector_fields_parses_common_forms() {
        assert_eq!(selector_fields("src/main.ts:12"), (Some(12), None, None));
        assert_eq!(
            selector_fields("src/main.ts:12:7"),
            (Some(12), None, Some(7))
        );
        assert_eq!(
            selector_fields("src/main.ts:12-20"),
            (Some(12), Some(20), None)
        );
        assert_eq!(
            selector_fields("src/main.ts:490-610:raw"),
            (Some(490), Some(610), None)
        );
        assert_eq!(
            selector_fields("src/main.ts:raw:12:7"),
            (Some(12), None, Some(7))
        );
        assert_eq!(selector_fields("src/main.ts:raw"), (None, None, None));
        assert_eq!(strip_selector("src/main.ts:490-610:raw"), "src/main.ts");
        assert_eq!(strip_selector("src/main.ts:raw"), "src/main.ts");
        assert_eq!(
            strip_selector("C:/work/a.ts:12:30:45"),
            "C:/work/a.ts:12:30:45"
        );
        assert_eq!(
            selector_fields("src/main.ts#L12C5"),
            (Some(12), None, Some(5))
        );
        assert_eq!(
            selector_fields("src/main.ts(12,5)"),
            (Some(12), None, Some(5))
        );
        assert_eq!(selector_fields("src/main.ts"), (None, None, None));
    }

    #[test]
    fn file_query_rejects_absolute_and_parent() {
        assert!(parse_file_query(&json!("src/main.ts")).is_ok());
        assert!(parse_file_query(&json!("../secret")).is_err());
        assert!(parse_file_query(&json!("C:/Windows")).is_err());
        assert!(parse_file_query(&json!("/etc/passwd")).is_err());
    }

    #[test]
    fn previewable_rejects_binary_extensions() {
        assert!(previewable(Path::new("a.pdf"), 10));
        assert!(!previewable(Path::new("a.pdf"), PREVIEW_PDF_MAX_BYTES + 1));
        assert!(!previewable(
            Path::new("a.png"),
            PREVIEW_IMAGE_MAX_BYTES + 1
        ));
        assert!(!previewable(Path::new("a.txt"), PREVIEW_TEXT_MAX_BYTES + 1));
    }

    #[test]
    fn local_uri_resolves_only_inside_the_session_mount() {
        let dir = std::env::temp_dir().join(format!("omp-studio-local-{}", uuid::Uuid::new_v4()));
        let session_dir = dir.join("2026-12-14T15-46-00-000Z_build");
        std::fs::create_dir_all(session_dir.join("local")).unwrap();
        let session_file = dir.join("2026-12-14T15-46-00-000Z_build.jsonl");
        std::fs::write(&session_file, "").unwrap();
        let plan = session_dir.join("local").join("my plan.md");
        std::fs::write(&plan, "# plan").unwrap();

        assert!(
            local_uri_relative("local://my%20plan.md:12").unwrap() == PathBuf::from("my plan.md")
        );
        assert_eq!(
            selector_fields("local://my%20plan.md:12"),
            (Some(12), None, None)
        );
        let (path, exists) =
            resolve_local_uri_for_session(&session_file.to_string_lossy(), "local://my%20plan.md")
                .unwrap();
        assert_eq!(path, plan.to_string_lossy());
        assert!(exists);

        let (missing_path, missing_exists) =
            resolve_local_uri_for_session(&session_file.to_string_lossy(), "local://gone.md")
                .unwrap();
        assert_eq!(
            missing_path,
            session_dir.join("local").join("gone.md").to_string_lossy()
        );
        assert!(!missing_exists);

        for bad in [
            "local://../escape.md",
            "local:///abs.md",
            "local://C:/x.md",
            "local://sub/../../escape.md",
            "local://",
        ] {
            assert!(local_uri_relative(bad).is_none(), "bad uri {bad}");
            assert!(resolve_local_uri_for_session(&session_file.to_string_lossy(), bad).is_none());
        }
        assert!(session_local_root("C:/x/a.jsonl")
            .unwrap()
            .ends_with("local"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

// ---------- 额外工作区目录（/add-dir） ----------

fn add_workspace_dir(app: &AppHandle, state: &AppState, task_id: &Value) -> Result<Value, String> {
    let id = string_arg(task_id, "taskId", 128)?;
    task_cwd(state, task_id)?; // 任务不存在时先报错，不弹框
    let Some(folder) = app.dialog().file().blocking_pick_folder() else {
        return Ok(Value::Null);
    };
    let dir = folder.into_path().map_err(|error| error.to_string())?;
    let text = pool(state)?.run_workspace_dirs_command(
        &id,
        &json!({ "kind": "addDir", "path": dir.to_string_lossy() }),
    )?;
    Ok(json!({ "text": text }))
}

fn remove_workspace_dir(state: &AppState, task_id: &Value, root: &Value) -> Result<Value, String> {
    let id = string_arg(task_id, "taskId", 128)?;
    let root = root
        .as_i64()
        .ok_or_else(|| "root must be an integer".to_string())?;
    let text = pool(state)?.remove_workspace_dir_at(&id, root)?;
    Ok(json!({ "text": text }))
}

fn refresh_workspace_dirs(state: &AppState, task_id: &Value) -> Result<Value, String> {
    let id = string_arg(task_id, "taskId", 128)?;
    pool(state)?.refresh_workspace_dirs(&id)?;
    Ok(Value::Null)
}

// ---------- 系统文件图标 ----------

fn get_path_icon(input: &Value) -> Result<Value, String> {
    let raw = string_arg(input, "path", 2048)?;
    let file = normalize_path_input(&raw, &std::env::current_dir().unwrap_or_default())
        .ok_or_else(|| "invalid local path".to_string())?;
    assert_local_path(&file)?;
    if !Path::new(&file).exists() {
        return Ok(Value::Null);
    }
    #[cfg(windows)]
    {
        if let Some(data) = windows_file_icon(Path::new(&file)) {
            use base64::Engine;
            return Ok(Value::String(format!(
                "data:image/png;base64,{}",
                base64::engine::general_purpose::STANDARD.encode(data)
            )));
        }
    }
    Ok(Value::Null)
}

#[cfg(windows)]
fn windows_file_icon(path: &Path) -> Option<Vec<u8>> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::Graphics::Gdi::{
        DeleteObject, GetDC, GetDIBits, GetObjectW, ReleaseDC, BITMAP, BITMAPINFO,
        BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HGDIOBJ,
    };
    use windows::Win32::UI::Shell::{SHGetFileInfoW, SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON};
    use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, ICONINFO};

    let normalized = path.to_string_lossy().replace('/', "\\");
    let wide: Vec<u16> = OsStr::new(&normalized)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut info = SHFILEINFOW::default();
    let ok = unsafe {
        SHGetFileInfoW(
            PCWSTR(wide.as_ptr()),
            Default::default(),
            Some(&mut info),
            std::mem::size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_LARGEICON,
        )
    };
    if ok == 0 || info.hIcon.is_invalid() {
        return None;
    }
    let icon = info.hIcon;
    let mut icon_info = ICONINFO::default();
    let icon_result = unsafe { GetIconInfo(icon, &mut icon_info) };
    if icon_result.is_err() {
        unsafe {
            let _ = DestroyIcon(icon);
        }
        return None;
    }
    let color = icon_info.hbmColor;
    let mask = icon_info.hbmMask;
    let mut bitmap = BITMAP::default();
    let got = unsafe {
        GetObjectW(
            HGDIOBJ(color.0),
            std::mem::size_of::<BITMAP>() as i32,
            Some(&mut bitmap as *mut _ as *mut _),
        )
    };
    if got == 0 || bitmap.bmWidth <= 0 || bitmap.bmHeight <= 0 {
        unsafe {
            let _ = DeleteObject(HGDIOBJ(color.0));
            let _ = DeleteObject(HGDIOBJ(mask.0));
            let _ = DestroyIcon(icon);
        }
        return None;
    }
    let width = bitmap.bmWidth as u32;
    let height = bitmap.bmHeight.unsigned_abs();
    let mut pixels = vec![0u8; (width * height * 4) as usize];
    let mut header = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width as i32,
            biHeight: -(height as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let dc = unsafe { GetDC(None) };
    let lines = unsafe {
        GetDIBits(
            dc,
            color,
            0,
            height,
            Some(pixels.as_mut_ptr() as *mut _),
            &mut header,
            DIB_RGB_COLORS,
        )
    };
    unsafe {
        let _ = ReleaseDC(None, dc);
        let _ = DeleteObject(HGDIOBJ(color.0));
        let _ = DeleteObject(HGDIOBJ(mask.0));
        let _ = DestroyIcon(icon);
    }
    if lines == 0 {
        return None;
    }
    let mut has_alpha = false;
    for pixel in pixels.chunks_exact_mut(4) {
        pixel.swap(0, 2); // BGRA -> RGBA
        if pixel[3] != 0 {
            has_alpha = true;
        }
    }
    if !has_alpha {
        for pixel in pixels.chunks_exact_mut(4) {
            pixel[3] = 255;
        }
    }
    let mut png = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut png, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().ok()?;
        writer.write_image_data(&pixels).ok()?;
    }
    Some(png)
}

#[cfg(test)]
mod linked_image_tests {
    use super::*;

    #[test]
    fn reads_supported_image_bytes() {
        let dir = std::env::temp_dir().join(format!("omp-linked-image-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("shot.webp");
        std::fs::write(&file, [1u8, 2, 3, 4]).unwrap();
        let value = read_prompt_image_file(&file).expect("image");
        assert_eq!(value["type"], "image/webp");
        assert_eq!(value["name"], "shot.webp");
        assert_eq!(value["data"], "AQIDBA==");
        let text = dir.join("notes.txt");
        std::fs::write(&text, b"hi").unwrap();
        assert!(read_prompt_image_file(&text).is_none());
        assert!(read_prompt_image_file(&dir.join("missing.png")).is_none());
        std::fs::remove_dir_all(&dir).ok();
    }
}

#[cfg(all(test, windows))]
mod icon_tests {
    #[test]
    fn extracts_a_shell_icon() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        let icon = super::windows_file_icon(&path);
        assert!(icon.is_some(), "no icon extracted for {}", path.display());
        let txt = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        assert!(super::windows_file_icon(&txt).is_some(), "no icon for toml");
        let forward_string = txt.to_string_lossy().replace('\\', "/");
        let forward = std::path::Path::new(&forward_string);
        assert!(
            super::windows_file_icon(forward).is_some(),
            "no icon for forward slashes"
        );
    }
}
