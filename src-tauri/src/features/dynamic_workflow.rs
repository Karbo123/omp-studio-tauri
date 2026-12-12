// 内嵌的 omp-dynamic-workflows 插件：随 Studio 打包，用户打开 Dynamic Workflow 时
// 才写到 <HOME>/<PI_CONFIG_DIR>/plugins/node_modules/omp-dynamic-workflows，并启用/停用
// omp 的插件登记。只在用户明确打开开关时写 ~/.omp；已经存在的插件（包括用户自己
// 安装的版本或开发目录）一律不覆盖。
use std::path::{Path, PathBuf};

use include_dir::{include_dir, Dir};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};

use crate::settings::write_json_atomic;
use crate::state::AppState;

const PLUGIN_NAME: &str = "omp-dynamic-workflows";
const PLUGIN_VERSION: &str = "0.1.0";
const LOCK_FILE: &str = "omp-plugins.lock.json";
const ENTRY_FILE: &str = "extensions/workflow.js";

static ASSETS: Dir<'static> = include_dir!("$CARGO_MANIFEST_DIR/resources/omp-dynamic-workflows");
static INSTALL_LOCK: Mutex<()> = Mutex::new(());

/// 用户级插件目录。项目和 agent 目录都可能被环境变量改写，但 omp 的插件登记
/// 始终在 `<HOME>/<PI_CONFIG_DIR>/plugins`（docs/architecture/plugins.md）。
pub fn plugins_root(state: &AppState) -> PathBuf {
    state
        .paths
        .home
        .join(crate::features::workflows::config_dir())
        .join("plugins")
}

fn plugin_dir(root: &Path) -> PathBuf {
    root.join("node_modules").join(PLUGIN_NAME)
}

fn lock_path(root: &Path) -> PathBuf {
    root.join(LOCK_FILE)
}

fn installed(root: &Path) -> bool {
    let dir = plugin_dir(root);
    dir.join("package.json").is_file() && dir.join(ENTRY_FILE).is_file()
}

fn collect_files<'a>(dir: &'a Dir<'a>, out: &mut Vec<&'a include_dir::File<'a>>) {
    for file in dir.files() {
        out.push(file);
    }
    for child in dir.dirs() {
        collect_files(child, out);
    }
}

/// 把编译进 exe 的文件写成一个完整的插件目录。先写同级的临时目录再改名，
/// 失败时不会让 `node_modules/omp-dynamic-workflows` 处于半安装状态。
fn install(root: &Path) -> Result<PathBuf, String> {
    let dir = plugin_dir(root);
    if installed(root) {
        return Ok(dir);
    }
    if let Ok(metadata) = std::fs::symlink_metadata(&dir) {
        if metadata.file_type().is_symlink() {
            return Err(format!(
                "{} is a broken symlink; remove it before enabling Dynamic Workflow",
                dir.display()
            ));
        }
        return Err(format!(
            "{} already exists but is not a complete plugin; remove it before enabling Dynamic Workflow",
            dir.display()
        ));
    }

    let parent = root.join("node_modules");
    std::fs::create_dir_all(&parent).map_err(|error| error.to_string())?;
    let staging = parent.join(format!(".omp-dynamic-workflows-{}", uuid::Uuid::new_v4()));
    if staging.exists() {
        std::fs::remove_dir_all(&staging).map_err(|error| error.to_string())?;
    }
    std::fs::create_dir_all(&staging).map_err(|error| error.to_string())?;

    let mut files = Vec::new();
    collect_files(&ASSETS, &mut files);
    for file in files {
        let relative = file.path();
        if relative
            .components()
            .any(|component| matches!(component, std::path::Component::ParentDir))
        {
            let _ = std::fs::remove_dir_all(&staging);
            return Err("bundled workflow plugin contains an invalid path".into());
        }
        let target = staging.join(relative);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|error| {
                let _ = std::fs::remove_dir_all(&staging);
                error.to_string()
            })?;
        }
        std::fs::write(&target, file.contents()).map_err(|error| {
            let _ = std::fs::remove_dir_all(&staging);
            error.to_string()
        })?;
    }

    match std::fs::rename(&staging, &dir) {
        Ok(()) => Ok(dir),
        Err(error) => {
            let _ = std::fs::remove_dir_all(&staging);
            // 另一个线程/进程刚装好：不要报一次无意义的失败。
            if installed(root) {
                Ok(dir)
            } else {
                Err(format!(
                    "installing the bundled workflow plugin failed: {error}"
                ))
            }
        }
    }
}

fn update_lock(root: &Path, enabled: bool) -> Result<(), String> {
    let file = lock_path(root);
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if !enabled {
                return Ok(());
            }
            String::new()
        }
        Err(error) => return Err(format!("reading {} failed: {error}", file.display())),
    };
    let mut value = if text.trim().is_empty() {
        json!({ "plugins": {}, "settings": {} })
    } else {
        serde_json::from_str::<Value>(&text)
            .map_err(|error| format!("{} is not valid JSON: {error}", file.display()))?
    };
    let object = value
        .as_object_mut()
        .ok_or_else(|| format!("{} is not a JSON object", file.display()))?;
    let plugins = object
        .entry("plugins".to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    let plugins = plugins
        .as_object_mut()
        .ok_or_else(|| format!("{}: plugins is not an object", file.display()))?;
    if enabled {
        let record = plugins
            .entry(PLUGIN_NAME.to_string())
            .or_insert_with(|| Value::Object(Map::new()));
        let record = record
            .as_object_mut()
            .ok_or_else(|| format!("{}: plugin record is not an object", file.display()))?;
        record
            .entry("version".to_string())
            .or_insert_with(|| Value::String(PLUGIN_VERSION.into()));
        record.insert("enabled".into(), Value::Bool(true));
    } else if let Some(record) = plugins.get_mut(PLUGIN_NAME) {
        let record = record
            .as_object_mut()
            .ok_or_else(|| format!("{}: plugin record is not an object", file.display()))?;
        record.insert("enabled".into(), Value::Bool(false));
    } else {
        return Ok(());
    }
    write_json_atomic(&file, &value).map_err(|error| error.to_string())
}

fn set_enabled_at(root: &Path, enabled: bool) -> Result<(), String> {
    if enabled {
        install(root)?;
    }
    update_lock(root, enabled)
}

/// 开关写设置时调用：打开先装/启用，关闭先停用。调用方负责持久化
/// StudioSettings.dynamicWorkflowEnabled。
pub fn set_enabled(state: &AppState, enabled: bool) -> Result<(), String> {
    let _guard = INSTALL_LOCK.lock();
    set_enabled_at(&plugins_root(state), enabled)
}

/// 启动时如果设置是打开的，补齐上次没装成功的插件（例如用户目录被清理）。
pub fn ensure_if_enabled(state: &AppState) -> Result<(), String> {
    if !state.settings.get().dynamic_workflow_enabled {
        return Ok(());
    }
    set_enabled(state, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root() -> PathBuf {
        std::env::temp_dir().join(format!(
            "omp-studio-workflow-plugin-{}",
            uuid::Uuid::new_v4()
        ))
    }

    #[test]
    fn installs_the_embedded_plugin_and_disables_it_without_deleting_files() {
        let root = temp_root();
        set_enabled_at(&root, true).expect("install");
        let dir = plugin_dir(&root);
        assert!(dir.join("package.json").is_file());
        assert!(dir.join(ENTRY_FILE).is_file());
        assert!(dir.join("web/dist/index.html").is_file());
        assert!(dir.join("node_modules/acorn/package.json").is_file());
        let lock: Value =
            serde_json::from_str(&std::fs::read_to_string(lock_path(&root)).expect("lock"))
                .expect("lock json");
        assert_eq!(lock["plugins"][PLUGIN_NAME]["enabled"], json!(true));

        set_enabled_at(&root, true).expect("idempotent install");
        set_enabled_at(&root, false).expect("disable");
        assert!(dir.is_dir());
        let lock: Value =
            serde_json::from_str(&std::fs::read_to_string(lock_path(&root)).expect("lock"))
                .expect("lock json");
        assert_eq!(lock["plugins"][PLUGIN_NAME]["enabled"], json!(false));
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn keeps_an_existing_user_plugin() {
        let root = temp_root();
        let dir = plugin_dir(&root);
        std::fs::create_dir_all(dir.join("extensions")).unwrap();
        std::fs::write(dir.join("package.json"), "{\"name\":\"user-copy\"}").unwrap();
        std::fs::write(dir.join(ENTRY_FILE), "export default 1;\n").unwrap();
        set_enabled_at(&root, true).expect("use existing");
        let package = std::fs::read_to_string(dir.join("package.json")).unwrap();
        assert_eq!(package, "{\"name\":\"user-copy\"}");
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn enabling_preserves_existing_registry_metadata() {
        let root = temp_root();
        let dir = plugin_dir(&root);
        std::fs::create_dir_all(dir.join("extensions")).unwrap();
        std::fs::write(dir.join("package.json"), "{}").unwrap();
        std::fs::write(dir.join(ENTRY_FILE), "export default 1;\n").unwrap();
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            lock_path(&root),
            r#"{"plugins":{"omp-dynamic-workflows":{"version":"9.9.9","enabledFeatures":["x"],"enabled":false}},"settings":{"a":1}}"#,
        )
        .unwrap();
        set_enabled_at(&root, true).expect("enable");
        let lock: Value =
            serde_json::from_str(&std::fs::read_to_string(lock_path(&root)).expect("lock"))
                .expect("lock json");
        assert_eq!(lock["plugins"][PLUGIN_NAME]["version"], json!("9.9.9"));
        assert_eq!(
            lock["plugins"][PLUGIN_NAME]["enabledFeatures"],
            json!(["x"])
        );
        assert_eq!(lock["settings"]["a"], json!(1));
        assert_eq!(lock["plugins"][PLUGIN_NAME]["enabled"], json!(true));
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn refuses_to_overwrite_an_incomplete_plugin_directory() {
        let root = temp_root();
        let dir = plugin_dir(&root);
        std::fs::create_dir_all(&dir).unwrap();
        let error = set_enabled_at(&root, true).expect_err("must not overwrite");
        assert!(error.contains("not a complete plugin"), "{error}");
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn malformed_lock_is_reported_not_overwritten() {
        let root = temp_root();
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(lock_path(&root), "{").unwrap();
        let error = set_enabled_at(&root, false).expect_err("must not overwrite");
        assert!(error.contains("not valid JSON"), "{error}");
        assert_eq!(std::fs::read_to_string(lock_path(&root)).unwrap(), "{");
        std::fs::remove_dir_all(root).ok();
    }
}
