// omp-studio 自管的 omp：构建服务下载、校验、切换版本、用户 PATH。规则见 docs/architecture/omp-install.md。
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::Duration;

use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Manager};

use crate::events;
use crate::state::AppState;

const DEFAULT_BUILD_URL: &str = "https://build.stencil.so";
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(900);

pub struct Build {
    pub version: String,
    pub size: u64,
    pub sha256: String,
    pub url: String,
}

pub fn managed_root(state: &AppState) -> PathBuf {
    if let Ok(root) = std::env::var("STUDIO_OMP_HOME") {
        if !root.is_empty() {
            return PathBuf::from(root);
        }
    }
    if std::env::var_os("STUDIO_USER_DATA").is_some() {
        return state.paths.user_data.join("omp");
    }
    #[cfg(windows)]
    {
        if let Some(base) = std::env::var_os("LOCALAPPDATA") {
            return PathBuf::from(base).join("omp-studio").join("omp");
        }
        return state.paths.home.join("AppData/Local/omp-studio/omp");
    }
    #[cfg(target_os = "macos")]
    {
        return state.paths.home.join("Library/Application Support/omp-studio/omp");
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        state.paths.home.join(".local/share/omp-studio/omp")
    }
}

fn exe_name() -> &'static str {
    if cfg!(windows) { "omp.exe" } else { "omp" }
}

fn bin_exe(root: &Path) -> PathBuf {
    root.join("bin").join(exe_name())
}

fn versions_dir(root: &Path) -> PathBuf {
    root.join("versions")
}

fn version_exe(root: &Path, version: &str) -> PathBuf {
    versions_dir(root).join(format!("{version}{}", if cfg!(windows) { ".exe" } else { "" }))
}

pub fn managed_install(state: &AppState) -> Option<crate::omp::OmpInstall> {
    let exe = bin_exe(&managed_root(state));
    if !exe.is_file() {
        return None;
    }
    crate::omp::inspect_omp(&exe.to_string_lossy()).ok()
}

fn on_user_path(bin: &Path) -> bool {
    std::env::var_os("PATH").is_some_and(|path| {
        std::env::split_paths(&path).any(|entry| entry == bin)
    })
}

pub fn managed_status(state: &AppState) -> Option<Value> {
    let install = managed_install(state)?;
    let bin = managed_root(state).join("bin");
    Some(json!({
        "state": "ready",
        "source": { "kind": "studio_managed", "onUserPath": on_user_path(&bin) },
        "path": install.path,
        "version": install.version,
        "belowMinimum": crate::omp::below_minimum(&install.version),
        "stagedUpdate": Value::Null,
    }))
}

fn target() -> &'static str {
    if cfg!(windows) {
        if cfg!(target_arch = "aarch64") { "windows-arm64" } else { "windows-x86_64" }
    } else if cfg!(target_os = "macos") {
        if cfg!(target_arch = "aarch64") { "macos-arm64" } else { "macos-x86_64" }
    } else if cfg!(target_arch = "aarch64") {
        "linux-arm64"
    } else {
        "linux-x86_64"
    }
}

fn base_url() -> String {
    std::env::var("PI_BUILD_URL").unwrap_or_else(|_| DEFAULT_BUILD_URL.into()).trim_end_matches('/').to_string()
}

pub fn fetch_build(from_version: Option<&str>) -> Result<Build, String> {
    let base = base_url();
    let mut url = format!("{base}/api/products/omp/latest/{}?channel=stable", target());
    if let Some(version) = from_version {
        url.push_str("&from_version=");
        url.push_str(&percent_encoding::utf8_percent_encode(version, percent_encoding::NON_ALPHANUMERIC).to_string());
    }
    let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(30)).build();
    let response = agent
        .get(&url)
        .set("Accept", "application/json")
        .set("User-Agent", "omp-studio")
        .call()
        .map_err(|error| match error {
            ureq::Error::Status(404, _) => format!("no omp build is published for {}", target()),
            ureq::Error::Status(code, _) => format!("build service answered {code}"),
            other => other.to_string(),
        })?;
    let value: Value = response.into_json().map_err(|error| error.to_string())?;
    let version = value
        .get("build")
        .and_then(|build| build.get("version"))
        .and_then(Value::as_str)
        .ok_or_else(|| "the build service answer is missing the version".to_string())?;
    let file = value.get("file").ok_or_else(|| "the build service answer is missing the file".to_string())?;
    let size = file.get("size").and_then(Value::as_u64).ok_or_else(|| "the build has no size".to_string())?;
    let sha256 = file
        .get("sha256")
        .and_then(Value::as_str)
        .ok_or_else(|| "the build has no sha256".to_string())?
        .to_lowercase();
    let download = value
        .get("download")
        .and_then(Value::as_str)
        .ok_or_else(|| "the build has no download URL".to_string())?;
    let url = url::Url::parse(&base)
        .and_then(|base| base.join(download))
        .map_err(|error| error.to_string())?
        .to_string();
    Ok(Build {
        version: version.to_string(),
        size,
        sha256,
        url,
    })
}

fn download(build: &Build, dest: &Path, app: &AppHandle, cancel: &std::sync::atomic::AtomicBool) -> Result<(), String> {
    let partial = dest.with_extension(format!("{}.partial", dest.extension().and_then(|ext| ext.to_str()).unwrap_or("")));
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let agent = ureq::AgentBuilder::new().timeout(DOWNLOAD_TIMEOUT).build();
    let response = agent.get(&build.url).call().map_err(|error| error.to_string())?;
    let mut reader = response.into_reader();
    let mut file = std::fs::File::create(&partial).map_err(|error| error.to_string())?;
    let mut hasher = Sha256::new();
    let mut received: u64 = 0;
    let mut last = std::time::Instant::now();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        if cancel.load(Ordering::SeqCst) {
            drop(file);
            let _ = std::fs::remove_file(&partial);
            return Err("cancelled".into());
        }
        let read = reader.read(&mut buffer).map_err(|error| error.to_string())?;
        if read == 0 {
            break;
        }
        file.write_all(&buffer[..read]).map_err(|error| error.to_string())?;
        hasher.update(&buffer[..read]);
        received += read as u64;
        if last.elapsed() >= Duration::from_millis(100) || received == build.size {
            last = std::time::Instant::now();
            if let Some(state) = app.try_state::<AppState>() {
                set_status(
                    app,
                    &state,
                    json!({
                        "state": "installing",
                        "version": build.version,
                        "receivedBytes": received,
                        "totalBytes": build.size,
                    }),
                );
            }
        }
    }
    file.flush().map_err(|error| error.to_string())?;
    drop(file);
    if received != build.size {
        let _ = std::fs::remove_file(&partial);
        return Err(format!("size mismatch: expected {} bytes, got {received}", build.size));
    }
    let digest = format!("{:x}", hasher.finalize());
    if digest != build.sha256 {
        let _ = std::fs::remove_file(&partial);
        return Err("sha256 mismatch".into());
    }
    std::fs::rename(&partial, dest).map_err(|error| error.to_string())?;
    Ok(())
}

fn activate(root: &Path, version: &str) -> Result<(), String> {
    let bin_dir = root.join("bin");
    std::fs::create_dir_all(&bin_dir).map_err(|error| error.to_string())?;
    let staging = bin_dir.join(format!(".{}.new-{}", exe_name(), std::process::id()));
    std::fs::copy(version_exe(root, version), &staging).map_err(|error| error.to_string())?;
    let target = bin_dir.join(exe_name());
    let old = bin_dir.join(format!(".{}.old-{}", exe_name(), crate::omp::now_ms()));
    let had_old = target.exists();
    if had_old {
        std::fs::rename(&target, &old).map_err(|error| error.to_string())?;
    }
    if let Err(error) = std::fs::rename(&staging, &target) {
        if had_old {
            let _ = std::fs::rename(&old, &target);
        }
        let _ = std::fs::remove_file(&staging);
        return Err(error.to_string());
    }
    let _ = std::fs::remove_file(&old);
    Ok(())
}

fn prune(root: &Path, current: &str) {
    let Ok(entries) = std::fs::read_dir(versions_dir(root)) else { return };
    let mut versions: Vec<String> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let name = name.strip_suffix(".exe").unwrap_or(&name).to_string();
            name.split('.').next().is_some_and(|part| part.chars().all(|ch| ch.is_ascii_digit())).then_some(name)
        })
        .collect();
    versions.sort_by(|a, b| crate::omp::compare_versions(a, b).cmp(&0));
    let mut keep: Vec<String> = versions.iter().rev().take(3).cloned().collect();
    if !keep.iter().any(|version| version == current) {
        keep.push(current.to_string());
    }
    for version in versions {
        if !keep.iter().any(|kept| kept == &version) {
            let _ = std::fs::remove_file(version_exe(root, &version));
        }
    }
}

pub fn install_build(
    app: &AppHandle,
    state: &AppState,
    build: &Build,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<crate::omp::OmpInstall, String> {
    let root = managed_root(state);
    std::fs::create_dir_all(versions_dir(&root)).map_err(|error| error.to_string())?;
    let target = version_exe(&root, &build.version);
    if !target.is_file() {
        download(build, &target, app, cancel)?;
    }
    std::fs::write(
        root.join("manager.json"),
        "{\"manager\":\"omp-studio\",\"name\":\"omp-studio\"}\n",
    )
    .map_err(|error| error.to_string())?;
    activate(&root, &build.version)?;
    prune(&root, &build.version);
    let exe = bin_exe(&root);
    crate::omp::inspect_omp(&exe.to_string_lossy())
}

fn set_status(app: &AppHandle, state: &AppState, status: Value) {
    *state.omp.write() = status.clone();
    events::emit(app, "ompStatus", status);
}

pub fn cancel(state: &AppState) {
    state.omp_install_cancel.store(true, Ordering::SeqCst);
}

pub fn install_omp(app: &AppHandle, state: &AppState) -> Result<(), String> {
    let status = state.omp.read().clone();
    if status.get("state").and_then(Value::as_str) != Some("missing") {
        return Err("omp is not waiting to be installed".into());
    }
    state.omp_install_cancel.store(false, Ordering::SeqCst);
    let app = app.clone();
    std::thread::spawn(move || {
        let Some(state) = app.try_state::<AppState>() else { return };
        set_status(
            &app,
            &state,
            json!({ "state": "installing", "version": null, "receivedBytes": 0, "totalBytes": null }),
        );
        let build = match fetch_build(None) {
            Ok(build) => build,
            Err(error) => {
                set_status(&app, &state, json!({ "state": "error", "stage": "download", "message": error }));
                return;
            }
        };
        set_status(
            &app,
            &state,
            json!({ "state": "installing", "version": build.version, "receivedBytes": 0, "totalBytes": build.size }),
        );
        match install_build(&app, &state, &build, &state.omp_install_cancel) {
            Ok(install) => {
                let bin = managed_root(&state).join("bin");
                set_status(
                    &app,
                    &state,
                    json!({
                        "state": "ready",
                        "source": { "kind": "studio_managed", "onUserPath": on_user_path(&bin) },
                        "path": install.path,
                        "version": install.version,
                        "belowMinimum": crate::omp::below_minimum(&install.version),
                        "stagedUpdate": Value::Null,
                    }),
                );
            }
            Err(error) if error == "cancelled" => {
                set_status(&app, &state, json!({ "state": "missing", "version": null, "sizeBytes": null, "source": "https://build.stencil.so/" }));
            }
            Err(error) => {
                let stage = if error.contains("mismatch") { "verify" } else { "install" };
                set_status(&app, &state, json!({ "state": "error", "stage": stage, "message": error }));
            }
        }
    });
    Ok(())
}

pub fn retry(app: &AppHandle, state: &AppState) -> Result<(), String> {
    let status = managed_status(state).unwrap_or_else(crate::omp::discover_status);
    set_status(app, state, status);
    Ok(())
}

pub fn check_update(app: &AppHandle, state: &AppState) -> Result<Value, String> {
    let status = state.omp.read().clone();
    if status.get("state").and_then(Value::as_str) != Some("ready") {
        return Err("omp is not ready; nothing to check".into());
    }
    let current = status.get("version").and_then(Value::as_str).unwrap_or_default().to_string();
    let path = status.get("path").and_then(Value::as_str).unwrap_or_default().to_string();
    let managed = status
        .get("source")
        .and_then(|source| source.get("kind"))
        .and_then(Value::as_str)
        == Some("studio_managed");
    let build = fetch_build(managed.then_some(current.as_str()))?;
    if crate::omp::compare_versions(&build.version, &current) <= 0 {
        if let Some(mut next) = status.as_object().cloned() {
            next.insert("availableVersion".into(), Value::Null);
            set_status(app, state, Value::Object(next));
        }
        return Ok(json!({ "installedVersion": null, "availableVersion": null }));
    }
    if !managed {
        let mut next = status.as_object().cloned().unwrap_or_default();
        next.insert("availableVersion".into(), json!(build.version));
        set_status(app, state, Value::Object(next));
        return Ok(json!({ "installedVersion": null, "availableVersion": build.version }));
    }
    let install = install_build(app, state, &build, &state.omp_install_cancel)?;
    let bin = managed_root(state).join("bin");
    set_status(
        app,
        state,
        json!({
            "state": "ready",
            "source": { "kind": "studio_managed", "onUserPath": on_user_path(&bin) },
            "path": install.path,
            "version": install.version,
            "belowMinimum": crate::omp::below_minimum(&install.version),
            "stagedUpdate": install.version,
            "availableVersion": Value::Null,
        }),
    );
    let _ = path;
    Ok(json!({ "installedVersion": install.version, "availableVersion": null }))
}

pub fn upgrade_path(app: &AppHandle, state: &AppState) -> Result<Value, String> {
    let status = state.omp.read().clone();
    if status.get("state").and_then(Value::as_str) != Some("ready") {
        return Err("omp is not ready".into());
    }
    let source = status.get("source").and_then(|source| source.get("kind")).and_then(Value::as_str);
    if source != Some("user_installed") {
        return Err("omp update is only run for an omp the user installed and kept".into());
    }
    let path = status.get("path").and_then(Value::as_str).unwrap_or_default().to_string();
    let output = crate::features::git::exec::run(crate::features::git::exec::RunOptions {
        program: &path,
        args: vec!["update".into()],
        cwd: Some(&state.paths.user_data.to_string_lossy()),
        env: Vec::new(),
        input: None,
        timeout: Duration::from_secs(600),
        stdout_cap: 4 * 1024 * 1024,
        cancel: None,
    })
    .map_err(|error| error.message())?;
    let install = crate::omp::inspect_omp(&path).ok();
    if let Some(install) = install {
        let mut next = status.as_object().cloned().unwrap_or_default();
        next.insert("version".into(), json!(install.version));
        next.insert("belowMinimum".into(), json!(crate::omp::below_minimum(&install.version)));
        next.insert("availableVersion".into(), Value::Null);
        set_status(app, state, Value::Object(next));
    }
    Ok(json!({
        "exitCode": output.code,
        "output": format!("{}\n{}", output.stderr, String::from_utf8_lossy(&output.stdout)).trim().to_string(),
    }))
}

pub fn take_over(app: &AppHandle, state: &AppState) -> Result<(), String> {
    let status = state.omp.read().clone();
    if status.get("state").and_then(Value::as_str) != Some("ready") {
        return Err("omp is not ready".into());
    }
    if status.get("source").and_then(|source| source.get("kind")).and_then(Value::as_str) == Some("studio_managed") {
        return Err("omp is already managed by omp-studio".into());
    }
    let build = fetch_build(None)?;
    let install = install_build(app, state, &build, &state.omp_install_cancel)?;
    add_bin_to_path(state)?;
    set_status(
        app,
        state,
        json!({
            "state": "ready",
            "source": { "kind": "studio_managed", "onUserPath": true },
            "path": install.path,
            "version": install.version,
            "belowMinimum": crate::omp::below_minimum(&install.version),
            "stagedUpdate": Value::Null,
        }),
    );
    Ok(())
}

pub fn mark_on_user_path(state: &AppState) {
    let mut status = state.omp.read().clone();
    if let Some(source) = status.get_mut("source").and_then(Value::as_object_mut) {
        source.insert("onUserPath".into(), json!(true));
    }
    *state.omp.write() = status;
}

pub fn add_to_path(state: &AppState) -> Result<(), String> {
    let status = state.omp.read().clone();
    if status.get("source").and_then(|source| source.get("kind")).and_then(Value::as_str) != Some("studio_managed") {
        return Err("only the omp that omp-studio manages can be added to the user PATH".into());
    }
    add_bin_to_path(state)?;
    mark_on_user_path(state);
    Ok(())
}

fn add_bin_to_path(state: &AppState) -> Result<(), String> {
    let bin = managed_root(state).join("bin");
    #[cfg(windows)]
    {
        use winreg::enums::{HKEY_CURRENT_USER, KEY_READ, KEY_WRITE};
        use winreg::RegKey;
        let environment = RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey_with_flags("Environment", KEY_READ | KEY_WRITE)
            .map_err(|error| error.to_string())?;
        let current: String = environment.get_value("Path").unwrap_or_default();
        let mut parts: Vec<String> = current.split(';').filter(|part| !part.trim().is_empty()).map(str::to_string).collect();
        let wanted = bin.to_string_lossy().into_owned();
        parts.retain(|part| !part.eq_ignore_ascii_case(&wanted));
        parts.insert(0, wanted);
        let mut bytes: Vec<u8> = Vec::new();
        for unit in parts.join(";").encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        bytes.extend_from_slice(&[0, 0]);
        environment
            .set_raw_value("Path", &winreg::RegValue { bytes, vtype: winreg::enums::RegType::REG_EXPAND_SZ })
            .map_err(|error| error.to_string())?;
        return Ok(());
    }
    #[cfg(not(windows))]
    {
        let _ = bin;
        Err("this platform does not support editing the user PATH".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn activates_and_prunes_versions() {
        let root = std::env::temp_dir().join(format!("omp-manager-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(versions_dir(&root)).unwrap();
        for version in ["1.0.0", "1.0.1", "1.0.2", "1.0.3"] {
            std::fs::write(version_exe(&root, version), version).unwrap();
        }
        activate(&root, "1.0.3").unwrap();
        assert!(bin_exe(&root).is_file());
        prune(&root, "1.0.3");
        assert!(version_exe(&root, "1.0.3").is_file());
        assert!(!version_exe(&root, "1.0.0").is_file());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn fetches_the_latest_build_from_the_service() {
        if std::env::var("STUDIO_REAL_OMP").as_deref() != Ok("1") {
            return;
        }
        let build = fetch_build(None).expect("build service");
        assert!(!build.version.is_empty());
        assert!(build.size > 0);
        assert_eq!(build.sha256.len(), 64);
        assert!(build.url.starts_with("http"));
    }
}
