// 设置 → 集成与插件 → Skills：`omp skill list --json`、`omp config get|set disabledExtensions`；
// 添加 / 删除是 docs/architecture/omp-boundaries.md 里批准的 skill 文件夹例外。
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use parking_lot::Mutex;
use regex::Regex;
use serde::Serialize;
use serde_json::{json, Value};

use crate::state::AppState;

use super::{agent_dir, arg_bool, arg_one_of, arg_string, project_path, service_cwd, OmpRunner};

const SKILL_FILE: &str = "SKILL.md";
const DISABLED_KEY: &str = "disabledExtensions";
const SKILL_TIMEOUT_MS: u64 = 30_000;

#[derive(Clone, Debug)]
pub struct RawSkill {
    pub name: String,
    pub description: String,
    pub file_path: String,
    pub base_dir: String,
    pub source: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillEntry {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub scope: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    pub plugin: bool,
    pub disabled: bool,
    pub toggleable: bool,
    pub removable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    pub shared: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillCandidate {
    pub token: String,
    pub folder_name: String,
    pub name: String,
    pub description: String,
}

fn is_plugin_provider(provider: &str) -> bool {
    matches!(
        provider,
        "omp-plugins" | "agent-plugins" | "claude-plugins" | "skillshare" | "omp-managed"
    )
}

/// `native:user` → (native, user)；不是 `project` 的层级都按用户级。
pub fn parse_source(source: &str) -> (String, String) {
    match source.rfind(':') {
        None => (source.to_string(), "user".into()),
        Some(index) => {
            let level = if &source[index + 1..] == "project" {
                "project"
            } else {
                "user"
            };
            (source[..index].to_string(), level.to_string())
        }
    }
}

/// `omp skill list --json` 的输出；形状不对就报错，不猜。
pub fn parse_skill_list(stdout: &str) -> Result<Vec<RawSkill>, String> {
    let start = stdout.find('{').unwrap_or(0);
    let parsed: Value = serde_json::from_str(&stdout[start..])
        .map_err(|_| "omp skill list --json did not print JSON".to_string())?;
    let skills = parsed
        .get("skills")
        .and_then(Value::as_array)
        .ok_or_else(|| "omp skill list --json: no skills array".to_string())?;
    let mut out = Vec::with_capacity(skills.len());
    for item in skills {
        let Some(entry) = item.as_object() else {
            return Err("omp skill list --json: unexpected skill entry".into());
        };
        let name = entry.get("name").and_then(Value::as_str);
        let file_path = entry.get("filePath").and_then(Value::as_str);
        let base_dir = entry.get("baseDir").and_then(Value::as_str);
        let source = entry.get("source").and_then(Value::as_str);
        let (Some(name), Some(file_path), Some(base_dir), Some(source)) =
            (name, file_path, base_dir, source)
        else {
            return Err("omp skill list --json: unexpected skill entry".into());
        };
        out.push(RawSkill {
            name: name.to_string(),
            description: entry
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string(),
            file_path: file_path.to_string(),
            base_dir: base_dir.to_string(),
            source: source.to_string(),
        });
    }
    Ok(out)
}

/// `omp config get --json disabledExtensions` 的输出 → 条目数组。
pub fn parse_disabled_extensions(stdout: &str) -> Result<Vec<String>, String> {
    let start = stdout.find('{').unwrap_or(0);
    let parsed: Value = serde_json::from_str(&stdout[start..])
        .map_err(|_| "omp config get disabledExtensions did not print JSON".to_string())?;
    let value = parsed
        .get("value")
        .and_then(Value::as_array)
        .ok_or_else(|| "omp config get disabledExtensions: value is not an array".to_string())?;
    Ok(value
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect())
}

const DISABLED_PREFIX: &str = "skill:";

pub fn disabled_skill_names(entries: &[String]) -> Vec<String> {
    entries
        .iter()
        .filter(|entry| entry.starts_with(DISABLED_PREFIX))
        .map(|entry| entry[DISABLED_PREFIX.len()..].to_string())
        .collect()
}

/// 只加减 `skill:<name>`，别的条目按原顺序原样保留。
pub fn with_skill_enabled(entries: &[String], name: &str, enabled: bool) -> Vec<String> {
    let id = format!("{DISABLED_PREFIX}{name}");
    if enabled {
        entries
            .iter()
            .filter(|entry| **entry != id)
            .cloned()
            .collect()
    } else if entries.iter().any(|entry| *entry == id) {
        entries.to_vec()
    } else {
        let mut out = entries.to_vec();
        out.push(id);
        out
    }
}

fn components(path: &Path) -> Vec<String> {
    let mut out = Vec::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => {
                out.push(prefix.as_os_str().to_string_lossy().to_ascii_lowercase())
            }
            Component::RootDir => out.push(std::path::MAIN_SEPARATOR.to_string()),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(part) => {
                let part = part.to_string_lossy();
                out.push(if cfg!(windows) {
                    part.to_ascii_lowercase()
                } else {
                    part.into_owned()
                });
            }
        }
    }
    out
}

/// 路径是否在 `parent` 之内（含它自己）。
fn is_inside(child: &Path, parent: &Path) -> bool {
    let child = components(child);
    let parent = components(parent);
    parent.len() <= child.len() && parent.iter().zip(child.iter()).all(|(a, b)| a == b)
}

/// 家目录写成 `~`，分隔符统一成 `/`；家目录之外的路径原样。
pub fn display_path(target: &Path, home: &Path) -> String {
    if !is_inside(target, home) {
        return target.to_string_lossy().into_owned();
    }
    let target_parts = components(target);
    let home_parts = components(home);
    if target_parts.len() == home_parts.len() {
        return "~".into();
    }
    let relative = target_parts[home_parts.len()..].join("/");
    format!("~/{relative}")
}

/// `…/skills/<目录>`：skill 文件夹的形状（omp 对常规 provider 只扫 `skills/` 下一层）。
fn is_skill_folder_shape(base_dir: &Path) -> bool {
    if !base_dir.is_absolute() {
        return false;
    }
    base_dir
        .parent()
        .and_then(Path::file_name)
        .map(|name| name.to_string_lossy().to_ascii_lowercase() == "skills")
        .unwrap_or(false)
}

fn has_skill_file(base_dir: &Path) -> bool {
    std::fs::metadata(base_dir.join(SKILL_FILE))
        .map(|meta| meta.is_file())
        .unwrap_or(false)
}

fn to_entry(raw: &RawSkill, home: &Path) -> SkillEntry {
    let (provider, level) = parse_source(&raw.source);
    let plugin = is_plugin_provider(&provider);
    let removable = !plugin
        && is_skill_folder_shape(Path::new(&raw.base_dir))
        && has_skill_file(Path::new(&raw.base_dir));
    SkillEntry {
        name: raw.name.clone(),
        description: if raw.description.is_empty() {
            None
        } else {
            Some(raw.description.clone())
        },
        scope: level.clone(),
        provider: Some(provider.clone()),
        plugin,
        disabled: false,
        toggleable: level == "user",
        removable,
        folder: Some(display_path(Path::new(&raw.base_dir), home)),
        shared: provider == "agents",
    }
}

/// user 层都算；project 层只算文件夹在 `project` 目录之内的。
fn belongs_to_scope(raw: &RawSkill, project: Option<&str>) -> bool {
    if parse_source(&raw.source).1 != "project" {
        return true;
    }
    match project {
        Some(project) => is_inside(Path::new(&raw.base_dir), Path::new(project)),
        None => false,
    }
}

fn read_disabled_extensions(runner: &OmpRunner) -> Result<Vec<String>, String> {
    let output = runner.run(vec![
        "config".into(),
        "get".into(),
        "--json".into(),
        DISABLED_KEY.into(),
    ])?;
    super::require_success("omp config get", &output)?;
    parse_disabled_extensions(&output.stdout_text())
}

/// 当前能用的 skill + 被 `disabledExtensions` 停用的补行。
pub fn list_skill_entries(
    run_list: &OmpRunner,
    run_config: &OmpRunner,
    home: &Path,
    project: Option<&str>,
) -> Result<Vec<SkillEntry>, String> {
    // 两次 omp 启动互不依赖，一起跑；失败时先报列表的错（和参考版 Promise.allSettled 的顺序一致）。
    let (listing, disabling) = std::thread::scope(|scope| {
        let listing = scope.spawn(|| {
            run_list.run(vec!["skill".into(), "list".into(), "--json".into()])
        });
        let disabling = scope.spawn(|| read_disabled_extensions(run_config));
        (
            listing
                .join()
                .unwrap_or_else(|_| Err("omp skill list panicked".into())),
            disabling
                .join()
                .unwrap_or_else(|_| Err("omp config get panicked".into())),
        )
    });
    let listing = listing?;
    super::require_success("omp skill list", &listing)?;
    let disabling = disabling?;
    let raws: Vec<RawSkill> = parse_skill_list(&listing.stdout_text())?
        .into_iter()
        .filter(|raw| belongs_to_scope(raw, project))
        .collect();
    let mut entries: Vec<SkillEntry> = raws.iter().map(|raw| to_entry(raw, home)).collect();
    let mut present: Vec<String> = entries.iter().map(|entry| entry.name.clone()).collect();
    for name in disabled_skill_names(&disabling) {
        if present.contains(&name) {
            continue;
        }
        present.push(name.clone());
        entries.push(SkillEntry {
            name,
            description: None,
            scope: "user".into(),
            provider: None,
            plugin: false,
            disabled: true,
            toggleable: true,
            removable: false,
            folder: None,
            shared: false,
        });
    }
    entries.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    Ok(entries)
}

fn check_skill_name(name: &str) -> Result<&str, String> {
    if name.trim().is_empty() || name.len() > 200 || name.chars().any(|ch| ch.is_control()) {
        Err("name is invalid".into())
    } else {
        Ok(name)
    }
}

/// 读出 `disabledExtensions`、只加减 `skill:<name>`、原样写回；没变化就不写。
pub fn set_skill_enabled(runner: &OmpRunner, name: &str, enabled: bool) -> Result<(), String> {
    let name = check_skill_name(name)?;
    let current = read_disabled_extensions(runner)?;
    let next = with_skill_enabled(&current, name, enabled);
    if next == current {
        return Ok(());
    }
    let value = serde_json::to_string(&next).map_err(|error| error.to_string())?;
    let output = runner.run(vec![
        "config".into(),
        "set".into(),
        "--json".into(),
        DISABLED_KEY.into(),
        "--".into(),
        value,
    ])?;
    super::require_success("omp config set", &output)
}

fn removable_skill_folder(
    run_list: &OmpRunner,
    name: &str,
    scope: &str,
    project: Option<&str>,
) -> Result<String, String> {
    let listed = run_list.run(vec!["skill".into(), "list".into(), "--json".into()])?;
    super::require_success("omp skill list", &listed)?;
    let raws = parse_skill_list(&listed.stdout_text())?;
    let raw = raws
        .into_iter()
        .find(|item| {
            item.name == name
                && parse_source(&item.source).1 == scope
                && belongs_to_scope(item, project)
        })
        .ok_or_else(|| format!("skill \"{name}\" not found"))?;
    if is_plugin_provider(&parse_source(&raw.source).0) {
        return Err("skills from plugins cannot be removed".into());
    }
    if !is_skill_folder_shape(Path::new(&raw.base_dir)) {
        return Err("skill folder is not under a skills directory".into());
    }
    if !has_skill_file(Path::new(&raw.base_dir)) {
        return Err(format!("skill folder has no {SKILL_FILE}"));
    }
    Ok(raw.base_dir)
}

pub fn remove_skill(
    run_list: &OmpRunner,
    name: &str,
    scope: &str,
    project: Option<&str>,
) -> Result<(), String> {
    let name = check_skill_name(name)?;
    let folder = removable_skill_folder(run_list, name, scope, project)?;
    trash::delete(Path::new(&folder)).map_err(|error| error.to_string())
}

fn frontmatter(text: &str) -> Option<Value> {
    let regex = frontmatter_regex();
    let captures = regex.captures(text)?;
    let body = captures.get(1).map(|match_| match_.as_str()).unwrap_or("");
    serde_yaml::from_str::<Value>(body).ok()
}

fn frontmatter_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?s)^\u{FEFF}?---[ \t]*\r?\n(.*?)\r?\n---[ \t]*(?:\r?\n|$)")
            .expect("frontmatter regex")
    })
}

/// 读源文件夹的 SKILL.md：frontmatter 必须有合法的 name 和 description。
pub fn read_skill_folder(folder: &Path) -> Result<(String, String), String> {
    let meta = std::fs::metadata(folder).map_err(|error| error.to_string())?;
    if !meta.is_dir() {
        return Err("not a folder".into());
    }
    let text = std::fs::read_to_string(folder.join(SKILL_FILE))
        .map_err(|_| format!("no {SKILL_FILE} in the folder"))?;
    let data = frontmatter(&text);
    let record = data.as_ref().and_then(Value::as_object);
    let name = record
        .and_then(|map| map.get("name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let description = record
        .and_then(|map| map.get("description"))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if name.is_empty() {
        return Err(format!("{SKILL_FILE} frontmatter has no name"));
    }
    if description.is_empty() {
        return Err(format!("{SKILL_FILE} frontmatter has no description"));
    }
    let unsafe_char = |ch: char| matches!(ch, '/' | '\\' | '<' | '>' | ':' | '"' | '|' | '?' | '*');
    let invalid = name.chars().any(unsafe_char)
        || name.chars().any(|ch| ch.is_control())
        || name == "."
        || name == ".."
        || name.ends_with('.')
        || name.ends_with(' ')
        || name.len() > 100;
    if invalid {
        return Err(format!("skill name \"{name}\" is not a valid folder name"));
    }
    Ok((name.to_string(), description.to_string()))
}

pub struct SkillPlaces {
    pub home: PathBuf,
    pub agent_dir: PathBuf,
    pub project: Option<PathBuf>,
}

/// 目标目录：shared = `.agents/skills`，omp = agent 目录 / 项目 `.omp` 下的 `skills`。
pub fn skills_root(target: &str, places: &SkillPlaces) -> PathBuf {
    match &places.project {
        None => {
            if target == "shared" {
                places.home.join(".agents").join("skills")
            } else {
                places.agent_dir.join("skills")
            }
        }
        Some(project) => project
            .join(if target == "shared" {
                ".agents"
            } else {
                ".omp"
            })
            .join("skills"),
    }
}

fn exists(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

fn copy_dir(source: &Path, dest: &Path) -> std::io::Result<()> {
    let mut visited = std::collections::HashSet::new();
    copy_dir_inner(source, dest, &mut visited)
}

/// 复制目录内容时跟随符号链接（参考版 `cp` 不静默跳过链接；这里选择跟随），
/// 并用规范化路径挡住链接成环。
fn copy_dir_inner(
    source: &Path,
    dest: &Path,
    visited: &mut std::collections::HashSet<PathBuf>,
) -> std::io::Result<()> {
    if let Ok(canonical) = std::fs::canonicalize(source) {
        if !visited.insert(canonical) {
            return Ok(());
        }
    }
    std::fs::create_dir_all(dest)?;
    for entry in std::fs::read_dir(source)? {
        let entry = entry?;
        let target = dest.join(entry.file_name());
        let file_type = entry.file_type()?;
        // 链接按目标类型处理（symlink_metadata 与 metadata 的差别就在这里）；断链无法跟随就跳过。
        let (is_dir, is_file) = if file_type.is_symlink() {
            match std::fs::metadata(entry.path()) {
                Ok(meta) => (meta.is_dir(), meta.is_file()),
                Err(_) => continue,
            }
        } else {
            (file_type.is_dir(), file_type.is_file())
        };
        if is_dir {
            copy_dir_inner(&entry.path(), &target, visited)?;
        } else if is_file {
            std::fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

/// 把 `source` 复制成 `<root>/<name>`；同名文件夹已存在就拒绝，不合并也不覆盖。
pub fn copy_skill_folder(source: &Path, root: &Path, name: &str) -> Result<PathBuf, String> {
    let dest = root.join(name);
    if exists(&dest) {
        return Err(format!(
            "a skill folder named \"{name}\" already exists in the target"
        ));
    }
    if is_inside(&dest, source) {
        return Err("the target is inside the folder being added".into());
    }
    std::fs::create_dir_all(root).map_err(|error| error.to_string())?;
    copy_dir(source, &dest).map_err(|error| error.to_string())?;
    Ok(dest)
}

struct Pending {
    token: String,
    folder: PathBuf,
    name: String,
}

fn pending() -> &'static Mutex<Option<Pending>> {
    static PENDING: OnceLock<Mutex<Option<Pending>>> = OnceLock::new();
    PENDING.get_or_init(|| Mutex::new(None))
}

pub fn pick_folder(folder: &Path) -> Result<SkillCandidate, String> {
    *pending().lock() = None;
    let (name, description) = read_skill_folder(folder)?;
    let token = uuid::Uuid::new_v4().to_string();
    *pending().lock() = Some(Pending {
        token: token.clone(),
        folder: folder.to_path_buf(),
        name: name.clone(),
    });
    Ok(SkillCandidate {
        token,
        folder_name: folder
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default(),
        name,
        description,
    })
}

pub fn add_pending(token: &str, target: &str, places: &SkillPlaces) -> Result<String, String> {
    let mut guard = pending().lock();
    let pending = guard
        .as_ref()
        .ok_or_else(|| "no folder is selected".to_string())?;
    if pending.token != token {
        return Err("no folder is selected".into());
    }
    let (name, _) = read_skill_folder(&pending.folder)?;
    if name != pending.name {
        return Err("the skill changed after it was selected".into());
    }
    let root = skills_root(target, places);
    copy_skill_folder(&pending.folder, &root, &pending.name)?;
    let name = pending.name.clone();
    *guard = None;
    Ok(name)
}

fn runner_at(state: &AppState, cwd: PathBuf) -> Result<OmpRunner, String> {
    OmpRunner::new(state, &cwd, Duration::from_millis(SKILL_TIMEOUT_MS))
}

pub fn handle_list(state: &AppState, args: &[Value]) -> Result<Value, String> {
    let project = project_path(state, args.first().unwrap_or(&Value::Null))?;
    let run_list = match &project {
        Some(project) => runner_at(state, PathBuf::from(project.as_str()))?,
        None => runner_at(state, service_cwd(state)?)?,
    };
    let run_config = runner_at(state, service_cwd(state)?)?;
    let entries = list_skill_entries(
        &run_list,
        &run_config,
        &state.paths.home,
        project.as_deref(),
    )?;
    serde_json::to_value(entries).map_err(|error| error.to_string())
}

pub fn handle_set_enabled(state: &AppState, args: &[Value]) -> Result<Value, String> {
    let name = arg_string(args.first().unwrap_or(&Value::Null), "name", 200, false)?;
    let enabled = arg_bool(args.get(1).unwrap_or(&Value::Null), "enabled")?;
    let runner = runner_at(state, service_cwd(state)?)?;
    set_skill_enabled(&runner, &name, enabled)?;
    Ok(Value::Null)
}

pub fn handle_remove(state: &AppState, args: &[Value]) -> Result<Value, String> {
    let name = arg_string(args.first().unwrap_or(&Value::Null), "name", 200, false)?;
    let scope = arg_one_of(
        args.get(1).unwrap_or(&Value::Null),
        "scope",
        &["user", "project"],
    )?;
    let project = project_path(state, args.get(2).unwrap_or(&Value::Null))?;
    if scope == "project" && project.is_none() {
        return Err("项目范围的 skill 需要 projectId".into());
    }
    let runner = match &project {
        Some(project) => runner_at(state, PathBuf::from(project.as_str()))?,
        None => runner_at(state, service_cwd(state)?)?,
    };
    remove_skill(&runner, &name, &scope, project.as_deref())?;
    Ok(Value::Null)
}

pub fn handle_pick(app: &tauri::AppHandle) -> Result<Value, String> {
    use tauri_plugin_dialog::DialogExt;
    let Some(folder) = app.dialog().file().blocking_pick_folder() else {
        return Ok(Value::Null);
    };
    let path = folder.into_path().map_err(|error| error.to_string())?;
    let candidate = pick_folder(&path)?;
    serde_json::to_value(candidate).map_err(|error| error.to_string())
}

pub fn handle_add(state: &AppState, args: &[Value]) -> Result<Value, String> {
    let token = arg_string(args.first().unwrap_or(&Value::Null), "token", 100, false)?;
    let target = arg_one_of(
        args.get(1).unwrap_or(&Value::Null),
        "target",
        &["shared", "omp"],
    )?;
    let scope = arg_one_of(
        args.get(2).unwrap_or(&Value::Null),
        "scope",
        &["user", "project"],
    )?;
    let project = project_path(state, args.get(3).unwrap_or(&Value::Null))?;
    if scope == "project" && project.is_none() {
        return Err("项目范围的 skill 需要 projectId".into());
    }
    let places = SkillPlaces {
        home: state.paths.home.clone(),
        agent_dir: agent_dir(state),
        project: if scope == "project" {
            project.map(PathBuf::from)
        } else {
            None
        },
    };
    let name = add_pending(&token, &target, &places)?;
    Ok(json!({ "name": name }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sources_and_plugin_providers() {
        assert_eq!(
            parse_source("native:user"),
            ("native".into(), "user".into())
        );
        assert_eq!(
            parse_source("agents:project"),
            ("agents".into(), "project".into())
        );
        assert_eq!(parse_source("weird"), ("weird".into(), "user".into()));
        assert!(is_plugin_provider("claude-plugins"));
        assert!(!is_plugin_provider("agents"));
    }

    #[test]
    fn toggles_disabled_entries() {
        let entries = vec!["context-file:x".to_string(), "skill:a".to_string()];
        let off = with_skill_enabled(&entries, "b", false);
        assert_eq!(off, vec!["context-file:x", "skill:a", "skill:b"]);
        let on = with_skill_enabled(&off, "a", true);
        assert_eq!(on, vec!["context-file:x", "skill:b"]);
        assert_eq!(disabled_skill_names(&off), vec!["a", "b"]);
    }

    #[test]
    fn parses_skill_lists() {
        let stdout = r#"✔ loaded
{"skills":[{"name":"x","description":" d ","filePath":"/h/skills/x/SKILL.md","baseDir":"/h/skills/x","source":"agents:user"}],"warnings":[]}"#;
        let skills = parse_skill_list(stdout).expect("skills");
        assert_eq!(skills.len(), 1);
        assert_eq!(skills[0].name, "x");
        assert_eq!(skills[0].description, "d");
        assert_eq!(skills[0].base_dir, "/h/skills/x");
    }

    #[test]
    fn parses_disabled_extensions() {
        let stdout = r#"{"key":"disabledExtensions","value":["skill:a","context-file:b"]}"#;
        assert_eq!(
            parse_disabled_extensions(stdout).expect("disabled"),
            vec!["skill:a", "context-file:b"]
        );
    }

    #[test]
    fn displays_home_paths() {
        let home = Path::new("/home/me");
        assert_eq!(
            display_path(Path::new("/home/me/.agents/skills/x"), home),
            "~/.agents/skills/x"
        );
        assert_eq!(display_path(Path::new("/home/me"), home), "~");
        assert_eq!(display_path(Path::new("/tmp/x"), home), "/tmp/x");
    }

    #[test]
    fn reads_skill_folders() {
        let dir = std::env::temp_dir().join(format!("omp-skill-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("SKILL.md"),
            "---\nname: demo\ndescription: does things\n---\n\nBody\n",
        )
        .unwrap();
        assert_eq!(
            read_skill_folder(&dir).expect("folder"),
            ("demo".into(), "does things".into())
        );
        std::fs::write(dir.join("SKILL.md"), "---\nname: demo\n---\n").unwrap();
        assert!(read_skill_folder(&dir).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn copies_skill_folders_without_overwriting() {
        let base = std::env::temp_dir().join(format!("omp-skill-test-{}", uuid::Uuid::new_v4()));
        let source = base.join("src");
        std::fs::create_dir_all(&source).unwrap();
        std::fs::write(
            source.join("SKILL.md"),
            "---\nname: demo\ndescription: d\n---\n",
        )
        .unwrap();
        let root = base.join("target");
        let dest = copy_skill_folder(&source, &root, "demo").expect("copy");
        assert!(dest.join("SKILL.md").is_file());
        assert!(copy_skill_folder(&source, &root, "demo").is_err());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn follows_symlinks_when_copying_skill_folders() {
        let base = std::env::temp_dir().join(format!("omp-skill-test-{}", uuid::Uuid::new_v4()));
        let source = base.join("src");
        std::fs::create_dir_all(&source).unwrap();
        std::fs::write(source.join("real.txt"), "linked contents").unwrap();
        let link = source.join("linked.txt");
        // 创建符号链接需要权限（Windows 还要开发者模式）：拿不到就跳过这条平台相关的断言。
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_file(source.join("real.txt"), &link).is_ok();
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(source.join("real.txt"), &link).is_ok();
        #[cfg(not(any(windows, unix)))]
        let linked = false;
        if linked {
            let root = base.join("target");
            let dest = copy_skill_folder(&source, &root, "demo").expect("copy");
            assert_eq!(
                std::fs::read_to_string(dest.join("linked.txt")).expect("followed link"),
                "linked contents"
            );
        }
        let _ = std::fs::remove_dir_all(&base);
    }
}
