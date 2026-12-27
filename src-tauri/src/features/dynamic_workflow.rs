// 内嵌的 omp-dynamic-workflows 插件：随 Studio 打包，用户打开 Dynamic Workflow 时
// 才写到 <HOME>/<PI_CONFIG_DIR>/plugins/node_modules/omp-dynamic-workflows，并启用/停用
// omp 的插件登记。只在用户明确打开开关时写 ~/.omp；已经存在的插件（包括用户自己
// 安装的版本或开发目录）一律不覆盖。
use std::path::{Path, PathBuf};

use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::resource_pack::{unpack, PackedFile};
use crate::settings::write_json_atomic;
use crate::state::AppState;

const PLUGIN_NAME: &str = "omp-dynamic-workflows";
const PLUGIN_VERSION: &str = "0.1.0";
const LOCK_FILE: &str = "omp-plugins.lock.json";
const MANIFEST_FILE: &str = "package.json";
const ENTRY_FILE: &str = "extensions/workflow.js";
const BUNDLE_MARKER: &str = ".omp-studio-bundle.json";
/// Studio 0.13.18 及更早版本安装的插件没有 bundle 标记；这一版唯一的变更文件是
/// src/omp-lazy.js（去掉 OMP 19.6 不支持的 @oh-my-pi 动态 import）。只刷新内容
/// 与该指纹一致的 Studio 旧副本，用户改过的/开发副本/符号链接一律保留。
const LEGACY_LAZY_FILE: &str = "src/omp-lazy.js";
const LEGACY_LAZY_SHA256: &str = "b154d9d176c281479a352834fb8a5b8316d4b2c7885642e86ae3715130bc64e4";

static BUNDLED: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/omp-dynamic-workflows.pack.zst"));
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

fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// 内嵌插件的文件列表（相对路径统一用 `/`，打包时已排序）。
fn bundle_files() -> Result<Vec<PackedFile>, String> {
    let mut files = unpack(BUNDLED, "the bundled workflow plugin")?;
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(files)
}

fn marker_value(files: &[PackedFile]) -> Value {
    let mut map = Map::new();
    for file in files {
        map.insert(file.path.clone(), Value::String(sha256_hex(&file.bytes)));
    }
    json!({ "files": Value::Object(map) })
}

/// marker 记录的文件清单和内嵌资源完全一致：目录是最新版本，或即使使用者改过
/// 文件也不动它（最新版本的 marker 直接早退不重写）。
fn marker_matches_current(marker: &Value, files: &[PackedFile]) -> bool {
    let Some(recorded) = marker.get("files").and_then(Value::as_object) else {
        return false;
    };
    recorded.len() == files.len()
        && files.iter().all(|file| {
            recorded.get(&file.path).and_then(Value::as_str)
                == Some(sha256_hex(&file.bytes).as_str())
        })
}

fn collect_existing_files(root: &Path, dir: &Path, out: &mut Vec<String>) -> Result<(), String> {
    for entry in std::fs::read_dir(dir).map_err(|error| error.to_string())? {
        let entry = entry.map_err(|error| error.to_string())?;
        let file_type = entry.file_type().map_err(|error| error.to_string())?;
        if file_type.is_symlink() {
            return Err("symlink inside plugin directory".into());
        }
        let path = entry.path();
        if file_type.is_dir() {
            collect_existing_files(root, &path, out)?;
        } else if file_type.is_file() {
            let relative = path
                .strip_prefix(root)
                .map_err(|error| error.to_string())?
                .to_string_lossy()
                .replace('\\', "/");
            if relative != BUNDLE_MARKER {
                out.push(relative);
            }
        }
    }
    Ok(())
}

/// 已存在目录是否仍是 Studio 上次安装的、未被使用者改动的原样副本。
fn existing_matches_marker(dir: &Path, marker: &Value) -> bool {
    let Some(recorded) = marker.get("files").and_then(Value::as_object) else {
        return false;
    };
    let mut actual = Vec::new();
    if collect_existing_files(dir, dir, &mut actual).is_err() {
        return false;
    }
    if actual.len() != recorded.len() {
        return false;
    }
    actual.iter().all(|relative| {
        let Some(expected) = recorded.get(relative).and_then(Value::as_str) else {
            return false;
        };
        std::fs::read(dir.join(relative))
            .map(|bytes| sha256_hex(&bytes) == expected)
            .unwrap_or(false)
    })
}

/// 0.13.18 之前由 Studio 安装、没有 marker 的旧副本：包名/版本和旧版
/// src/omp-lazy.js 的内容指纹都对上才认作可刷新的 Studio 副本。
fn legacy_managed(dir: &Path) -> bool {
    let package = std::fs::read_to_string(dir.join("package.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok());
    let Some(package) = package else {
        return false;
    };
    if package.get("name").and_then(Value::as_str) != Some(PLUGIN_NAME)
        || package.get("version").and_then(Value::as_str) != Some(PLUGIN_VERSION)
    {
        return false;
    }
    std::fs::read(dir.join(LEGACY_LAZY_FILE))
        .map(|bytes| sha256_hex(&bytes) == LEGACY_LAZY_SHA256)
        .unwrap_or(false)
}

fn write_staging(parent: &Path, files: &[PackedFile]) -> Result<PathBuf, String> {
    let staging = parent.join(format!(".omp-dynamic-workflows-{}", uuid::Uuid::new_v4()));
    if staging.exists() {
        std::fs::remove_dir_all(&staging).map_err(|error| error.to_string())?;
    }
    std::fs::create_dir_all(&staging).map_err(|error| error.to_string())?;
    for file in files {
        if Path::new(&file.path)
            .components()
            .any(|component| matches!(component, std::path::Component::ParentDir))
        {
            let _ = std::fs::remove_dir_all(&staging);
            return Err("bundled workflow plugin contains an invalid path".into());
        }
        let target = staging.join(&file.path);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|error| {
                let _ = std::fs::remove_dir_all(&staging);
                error.to_string()
            })?;
        }
        std::fs::write(&target, &file.bytes).map_err(|error| {
            let _ = std::fs::remove_dir_all(&staging);
            error.to_string()
        })?;
    }
    let marker = marker_value(files);
    let marker_text = serde_json::to_string_pretty(&marker).map_err(|error| error.to_string())?;
    std::fs::write(staging.join(BUNDLE_MARKER), marker_text).map_err(|error| {
        let _ = std::fs::remove_dir_all(&staging);
        error.to_string()
    })?;
    Ok(staging)
}

/// 用一个 staging 目录替换已确认属于 Studio 的旧插件副本；失败时把旧目录换回来。
fn replace_managed_dir(dir: &Path, staging: &Path) -> Result<(), String> {
    let parent = dir
        .parent()
        .ok_or_else(|| format!("{} has no parent directory", dir.display()))?;
    let backup = parent.join(format!(
        ".omp-dynamic-workflows-old-{}",
        uuid::Uuid::new_v4()
    ));
    std::fs::rename(dir, &backup).map_err(|error| {
        let _ = std::fs::remove_dir_all(staging);
        error.to_string()
    })?;
    match std::fs::rename(staging, dir) {
        Ok(()) => {
            let _ = std::fs::remove_dir_all(&backup);
            Ok(())
        }
        Err(error) => {
            let _ = std::fs::rename(&backup, dir);
            let _ = std::fs::remove_dir_all(staging);
            Err(format!(
                "updating the bundled workflow plugin failed: {error}"
            ))
        }
    }
}

/// 把编译进 exe 的文件写成一个完整的插件目录。先写同级的临时目录再改名，
/// 失败时不会让 `node_modules/omp-dynamic-workflows` 处于半安装状态。
/// 已存在目录：Studio 自己安装且未被改动的旧副本会升级到当前内嵌版本；
/// 用户自己安装的、开发目录、符号链接或改过的副本一律原样保留。
fn install(root: &Path) -> Result<PathBuf, String> {
    let dir = plugin_dir(root);
    let files = bundle_files()?;
    let parent = root.join("node_modules");
    if installed(root) {
        if std::fs::symlink_metadata(&dir)
            .map(|metadata| metadata.file_type().is_symlink())
            .unwrap_or(false)
        {
            return Ok(dir);
        }
        let marker = std::fs::read_to_string(dir.join(BUNDLE_MARKER))
            .ok()
            .and_then(|text| serde_json::from_str::<Value>(&text).ok());
        let managed = match marker {
            Some(marker) => {
                if marker_matches_current(&marker, &files) {
                    return Ok(dir);
                }
                existing_matches_marker(&dir, &marker)
            }
            None => legacy_managed(&dir),
        };
        if !managed {
            return Ok(dir);
        }
        std::fs::create_dir_all(&parent).map_err(|error| error.to_string())?;
        let staging = write_staging(&parent, &files)?;
        replace_managed_dir(&dir, &staging)?;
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

    std::fs::create_dir_all(&parent).map_err(|error| error.to_string())?;
    let staging = write_staging(&parent, &files)?;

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

/// 计算更新后的插件登记；无需修改时返回 `None`。先全部读完/校验再写，
/// 格式坏了不会留下半更新。
fn lock_update(root: &Path, enabled: bool) -> Result<Option<(PathBuf, Value)>, String> {
    let file = lock_path(root);
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if !enabled {
                return Ok(None);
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
        return Ok(None);
    }
    Ok(Some((file, value)))
}

/// omp 的插件加载器只接受同时出现在 `package.json` `dependencies` 与
/// `omp-plugins.lock.json` 里的插件；只有锁文件时它会打印
/// "skipping stale lockfile entry not declared in package.json" 并跳过。
/// 所以启用必须把插件名登记进 `package.json`，已有的依赖版本/其他字段原样保留。
fn manifest_update(root: &Path) -> Result<Option<(PathBuf, Value)>, String> {
    let file = root.join(MANIFEST_FILE);
    let mut value = match std::fs::read_to_string(&file) {
        Ok(text) => serde_json::from_str::<Value>(&text)
            .map_err(|error| format!("{} is not valid JSON: {error}", file.display()))?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => json!({
            "name": "omp-plugins",
            "private": true,
            "dependencies": {}
        }),
        Err(error) => return Err(format!("reading {} failed: {error}", file.display())),
    };
    let object = value
        .as_object_mut()
        .ok_or_else(|| format!("{} is not a JSON object", file.display()))?;
    let dependencies = object
        .entry("dependencies".to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    let dependencies = dependencies
        .as_object_mut()
        .ok_or_else(|| format!("{}: dependencies is not an object", file.display()))?;
    if dependencies.contains_key(PLUGIN_NAME) {
        return Ok(None);
    }
    dependencies.insert(
        PLUGIN_NAME.to_string(),
        Value::String(PLUGIN_VERSION.into()),
    );
    Ok(Some((file, value)))
}

fn set_enabled_at(root: &Path, enabled: bool) -> Result<(), String> {
    if enabled {
        install(root)?;
    }
    let manifest = if enabled {
        manifest_update(root)?
    } else {
        None
    };
    let lock = lock_update(root, enabled)?;
    if let Some((file, value)) = manifest {
        write_json_atomic(&file, &value).map_err(|error| error.to_string())?;
    }
    if let Some((file, value)) = lock {
        write_json_atomic(&file, &value).map_err(|error| error.to_string())?;
    }
    Ok(())
}

/// 开关写设置时调用：打开先装/启用，关闭先停用。调用方负责持久化
/// StudioSettings.dynamicWorkflowEnabled。
pub fn set_enabled(state: &AppState, enabled: bool) -> Result<(), String> {
    let _guard = INSTALL_LOCK.lock();
    set_enabled_at(&plugins_root(state), enabled)
}

/// 默认启用（owner request，2026-12-27）：首次启动设置就是 true，启动时安装并启用内置插件；
/// 已安装且未改动的副本按指纹跳过；用户显式关掉（false）时不安装。同时补齐上次没装成功的插件（例如用户目录被清理）。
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
        let manifest: Value = serde_json::from_str(
            &std::fs::read_to_string(root.join(MANIFEST_FILE)).expect("manifest"),
        )
        .expect("manifest json");
        assert_eq!(manifest["dependencies"][PLUGIN_NAME], json!(PLUGIN_VERSION));
        assert!(dir.join(BUNDLE_MARKER).is_file());

        set_enabled_at(&root, true).expect("idempotent install");
        set_enabled_at(&root, false).expect("disable");
        assert!(dir.is_dir());
        let lock: Value =
            serde_json::from_str(&std::fs::read_to_string(lock_path(&root)).expect("lock"))
                .expect("lock json");
        assert_eq!(lock["plugins"][PLUGIN_NAME]["enabled"], json!(false));
        // 关闭只改锁文件里的 enabled；manifest 登记保留，避免影响已安装的插件。
        let manifest: Value = serde_json::from_str(
            &std::fs::read_to_string(root.join(MANIFEST_FILE)).expect("manifest"),
        )
        .expect("manifest json");
        assert_eq!(manifest["dependencies"][PLUGIN_NAME], json!(PLUGIN_VERSION));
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
        std::fs::write(
            root.join(MANIFEST_FILE),
            r#"{"name":"omp-plugins","private":true,"custom":{"keep":true},"devDependencies":{"vite":"1"},"dependencies":{"other":"1.2.3","omp-dynamic-workflows":"9.9.9"}}"#,
        )
        .unwrap();
        set_enabled_at(&root, true).expect("enable");
        let manifest: Value = serde_json::from_str(
            &std::fs::read_to_string(root.join(MANIFEST_FILE)).expect("manifest"),
        )
        .expect("manifest json");
        assert_eq!(manifest["dependencies"]["other"], json!("1.2.3"));
        assert_eq!(
            manifest["dependencies"][PLUGIN_NAME],
            json!("9.9.9"),
            "existing dependency version must be preserved"
        );
        assert_eq!(manifest["devDependencies"]["vite"], json!("1"));
        assert_eq!(manifest["custom"]["keep"], json!(true));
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

    #[test]
    fn enabling_adds_dependency_to_existing_manifest_and_preserves_fields() {
        let root = temp_root();
        let dir = plugin_dir(&root);
        std::fs::create_dir_all(dir.join("extensions")).unwrap();
        std::fs::write(dir.join("package.json"), "{}").unwrap();
        std::fs::write(dir.join(ENTRY_FILE), "export default 1;\n").unwrap();
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join(MANIFEST_FILE),
            r#"{"name":"omp-plugins","private":true,"dependencies":{"other":"2.0.0"},"extra":{"x":1}}"#,
        )
        .unwrap();
        set_enabled_at(&root, true).expect("enable");
        let manifest: Value = serde_json::from_str(
            &std::fs::read_to_string(root.join(MANIFEST_FILE)).expect("manifest"),
        )
        .expect("manifest json");
        assert_eq!(manifest["name"], json!("omp-plugins"));
        assert_eq!(manifest["private"], json!(true));
        assert_eq!(manifest["extra"]["x"], json!(1));
        assert_eq!(manifest["dependencies"]["other"], json!("2.0.0"));
        assert_eq!(manifest["dependencies"][PLUGIN_NAME], json!(PLUGIN_VERSION));
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn upgrades_an_unmodified_legacy_studio_bundle() {
        let root = temp_root();
        set_enabled_at(&root, true).expect("install");
        let dir = plugin_dir(&root);
        // 模拟 0.13.18 之前由 Studio 安装的旧副本：没有 marker，omp-lazy.js 是旧内容。
        std::fs::remove_file(dir.join(BUNDLE_MARKER)).unwrap();
        std::fs::write(
            dir.join(LEGACY_LAZY_FILE),
            include_str!("../../tests/fixtures/omp-lazy-0.1.0.js"),
        )
        .unwrap();
        assert!(legacy_managed(&dir));
        set_enabled_at(&root, true).expect("upgrade");
        let upgraded = std::fs::read_to_string(dir.join(LEGACY_LAZY_FILE)).unwrap();
        assert!(!upgraded.contains("import(\"@oh-my-pi"));
        assert!(upgraded.contains("parseConfiguredThinkingLevel"));
        assert!(dir.join(BUNDLE_MARKER).is_file());
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn preserves_a_modified_studio_bundle() {
        let root = temp_root();
        set_enabled_at(&root, true).expect("install");
        let dir = plugin_dir(&root);
        std::fs::write(dir.join("src/omp-lazy.js"), "// user customization\n").unwrap();
        set_enabled_at(&root, true).expect("keep customization");
        assert_eq!(
            std::fs::read_to_string(dir.join("src/omp-lazy.js")).unwrap(),
            "// user customization\n"
        );
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn malformed_manifest_is_reported_not_overwritten() {
        let root = temp_root();
        let dir = plugin_dir(&root);
        std::fs::create_dir_all(dir.join("extensions")).unwrap();
        std::fs::write(dir.join("package.json"), "{}").unwrap();
        std::fs::write(dir.join(ENTRY_FILE), "export default 1;\n").unwrap();
        std::fs::write(root.join(MANIFEST_FILE), "{").unwrap();
        let error = set_enabled_at(&root, true).expect_err("must not overwrite");
        assert!(error.contains("not valid JSON"), "{error}");
        assert_eq!(
            std::fs::read_to_string(root.join(MANIFEST_FILE)).unwrap(),
            "{"
        );
        assert!(
            !lock_path(&root).exists(),
            "lock must not be written when manifest is bad"
        );
        std::fs::remove_dir_all(root).ok();
    }
}
