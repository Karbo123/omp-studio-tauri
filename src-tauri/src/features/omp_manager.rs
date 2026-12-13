// omp-studio 自管的 omp：发现 PATH 上的 / 自管副本、问接管、构建服务下载校验、切换版本、用户 PATH。
// 状态机与 Electron 版 omp-manager 一致（docs/architecture/omp-install.md）：discovering → (只有脚本形式的 ask_takeover) → missing/ready/unusable/error。
// 自管目录：Windows `%LOCALAPPDATA%\omp-studio\omp`，mac `~/Library/Application Support/omp-studio/omp`；
//   <root>/manager.json          {"manager":"omp-studio","name":"omp-studio"}
//   <root>/versions/<版本>.exe    保留最近 3 个
//   <root>/bin/omp.exe           当前版本（用户 PATH 指向 bin）
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, LazyLock, OnceLock};
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Manager};

use crate::events;
use crate::state::AppState;

const DEFAULT_BUILD_URL: &str = "https://build.stencil.so";
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(900);
const UPDATE_INTERVAL: Duration = Duration::from_secs(60 * 60);
const LOCK_STALE: Duration = Duration::from_secs(30 * 60);
const KEEP_VERSIONS: usize = 3;
const MAX_STEP_MEM: u64 = 4 * (1 << 20);

/// 正在运行的发现/安装/更新：同一时间只做一个（和 Electron 的 #installing / #running 一致）。
static OPERATION: Mutex<()> = Mutex::new(());
static TAKEOVER: LazyLock<Mutex<Option<Sender<bool>>>> = LazyLock::new(|| Mutex::new(None));
static CURRENT_CANCEL: LazyLock<Mutex<Option<Arc<AtomicBool>>>> =
    LazyLock::new(|| Mutex::new(None));
/// 本次运行里后台更新装上的版本（给 stagedUpdate）。
static STAGED_UPDATE: LazyLock<Mutex<Option<String>>> = LazyLock::new(|| Mutex::new(None));
static UPDATE_TIMER: OnceLock<()> = OnceLock::new();

#[derive(Clone, Debug)]
pub struct Patch {
    pub url: String,
    pub size: u64,
    pub sha256: String,
    pub from_sha256: String,
}

#[derive(Clone, Debug)]
pub struct Build {
    pub version: String,
    pub size: u64,
    pub sha256: String,
    pub url: String,
    pub patch: Option<Patch>,
}

enum InstallError {
    Download(String),
    Verify(String),
    Install(String),
}

impl InstallError {
    fn message(self) -> String {
        match self {
            InstallError::Download(message)
            | InstallError::Verify(message)
            | InstallError::Install(message) => message,
        }
    }

    fn stage(&self) -> &'static str {
        match self {
            InstallError::Download(_) => "download",
            InstallError::Verify(_) => "verify",
            InstallError::Install(_) => "install",
        }
    }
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
        return state
            .paths
            .home
            .join("Library/Application Support/omp-studio/omp");
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        state.paths.home.join(".local/share/omp-studio/omp")
    }
}

fn exe_name() -> &'static str {
    if cfg!(windows) {
        "omp.exe"
    } else {
        "omp"
    }
}

fn bin_exe(root: &Path) -> PathBuf {
    root.join("bin").join(exe_name())
}

fn versions_dir(root: &Path) -> PathBuf {
    root.join("versions")
}

fn version_exe(root: &Path, version: &str) -> PathBuf {
    versions_dir(root).join(format!(
        "{version}{}",
        if cfg!(windows) { ".exe" } else { "" }
    ))
}

pub fn managed_install(state: &AppState) -> Option<crate::omp::OmpInstall> {
    let exe = bin_exe(&managed_root(state));
    if !exe.is_file() {
        return None;
    }
    crate::omp::inspect_omp(&crate::omp::strip_verbatim(&exe.to_string_lossy())).ok()
}

pub fn managed_status(state: &AppState) -> Option<Value> {
    let install = managed_install(state)?;
    let root = managed_root(state);
    let bin = root.join("bin");
    Some(json!({
        "state": "ready",
        "source": { "kind": "studio_managed", "onUserPath": on_user_path(&bin) },
        "path": install.path,
        "version": install.version,
        "belowMinimum": crate::omp::below_minimum(&install.version),
        "stagedUpdate": STAGED_UPDATE.lock().clone(),
    }))
}

fn target() -> &'static str {
    if cfg!(windows) {
        if cfg!(target_arch = "aarch64") {
            "windows-arm64"
        } else {
            "windows-x86_64"
        }
    } else if cfg!(target_os = "macos") {
        if cfg!(target_arch = "aarch64") {
            "macos-arm64"
        } else {
            "macos-x86_64"
        }
    } else if cfg!(target_arch = "aarch64") {
        "linux-arm64"
    } else {
        "linux-x86_64"
    }
}

fn base_url() -> String {
    std::env::var("PI_BUILD_URL")
        .unwrap_or_else(|_| DEFAULT_BUILD_URL.into())
        .trim_end_matches('/')
        .to_string()
}

fn base_host() -> String {
    let base = base_url();
    url::Url::parse(&base)
        .ok()
        .and_then(|url| url.host_str().map(str::to_string))
        .unwrap_or(base)
}

fn agent(state: &AppState, timeout: Duration, url: &str) -> ureq::AgentBuilder {
    let mut builder = ureq::AgentBuilder::new().timeout(timeout);
    if let Some(proxy) = crate::system_proxy::resolve(state.settings.proxy().as_deref(), url) {
        if let Ok(proxy) = ureq::Proxy::new(&proxy) {
            builder = builder.proxy(proxy);
        }
    }
    builder
}

/// 查构建服务最新版（带 `from_version` 时应答可能附补丁；只认 `format: "file"`）。
pub fn fetch_build(from_version: Option<&str>, proxy: Option<&str>) -> Result<Build, String> {
    let base = base_url();
    let mut url = format!("{base}/api/products/omp/latest/{}?channel=stable", target());
    if let Some(version) = from_version {
        url.push_str("&from_version=");
        url.push_str(
            &percent_encoding::utf8_percent_encode(version, percent_encoding::NON_ALPHANUMERIC)
                .to_string(),
        );
    }
    let explicit = proxy.is_some_and(|proxy| !proxy.trim().is_empty());
    // 设置里的显式代理优先；空着跟随系统代理（参考版是 Chromium 的 mode: system）。
    let resolved = crate::system_proxy::resolve(proxy, &url);
    let request = |proxy: Option<&str>| -> Result<ureq::Response, String> {
        let mut builder = ureq::AgentBuilder::new().timeout(Duration::from_secs(30));
        if let Some(proxy) = proxy.and_then(|proxy| ureq::Proxy::new(proxy).ok()) {
            builder = builder.proxy(proxy);
        }
        builder
            .build()
            .get(&url)
            .set("Accept", "application/json")
            .set("User-Agent", "omp-studio")
            .call()
            .map_err(|error| match error {
                ureq::Error::Status(404, _) => {
                    format!("no omp build is published for {}", target())
                }
                ureq::Error::Status(code, _) => format!("build service answered {code}"),
                other => other.to_string(),
            })
    };
    let mut fetched = request(resolved.as_deref());
    // 系统代理不通时退回直连（Chromium 的代理回退）；用户显式设置的代理不绕过。
    if fetched.is_err() && !explicit && resolved.is_some() {
        log::info!("build service: the system proxy failed, retrying directly");
        fetched = request(None);
    }
    let response = fetched?;
    let value: Value = response.into_json().map_err(|error| error.to_string())?;
    let version = value
        .get("build")
        .and_then(|build| build.get("version"))
        .and_then(Value::as_str)
        .ok_or_else(|| {
            "the build service answer is missing version, file or download".to_string()
        })?;
    let file = value.get("file");
    let size = file
        .and_then(|file| file.get("size"))
        .and_then(Value::as_u64)
        .ok_or_else(|| {
            "the build service answer is missing version, file or download".to_string()
        })?;
    let sha256 = file
        .and_then(|file| file.get("sha256"))
        .and_then(Value::as_str)
        .ok_or_else(|| "the build service answer is missing version, file or download".to_string())?
        .to_lowercase();
    let download = value
        .get("download")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            "the build service answer is missing version, file or download".to_string()
        })?;
    let url = url::Url::parse(&base)
        .and_then(|base| base.join(download))
        .map_err(|error| error.to_string())?
        .to_string();
    Ok(Build {
        version: version.to_string(),
        size,
        sha256,
        url,
        patch: parse_patch(value.get("patch"), &base),
    })
}

fn parse_patch(patch: Option<&Value>, base: &str) -> Option<Patch> {
    let patch = patch?;
    if patch.get("format").and_then(Value::as_str) != Some("file") {
        return None;
    }
    let url = patch.get("url").and_then(Value::as_str)?;
    let size = patch.get("size").and_then(Value::as_u64)?;
    let sha256 = patch.get("sha256").and_then(Value::as_str)?.to_lowercase();
    let from_sha256 = patch
        .get("from_sha256")
        .and_then(Value::as_str)?
        .to_lowercase();
    Some(Patch {
        url: url::Url::parse(base).ok()?.join(url).ok()?.to_string(),
        size,
        sha256,
        from_sha256,
    })
}

fn set_status(app: &AppHandle, state: &AppState, status: Value) {
    if status.get("state").and_then(Value::as_str) == Some("ready") {
        crate::features::omp_config::start_startup_defaults(app);
        start_update_timer(app);
    }
    *state.omp.write() = status.clone();
    events::emit(app, "ompStatus", status);
}

pub fn status(state: &AppState) -> Value {
    state.omp.read().clone()
}

// ---------- 状态文件：问过接管没有 ----------

type TakeoverRecord = Map<String, Value>;

fn takeover_key(path: &str) -> String {
    if cfg!(windows) {
        path.to_ascii_lowercase()
    } else {
        path.to_string()
    }
}

fn read_takeover(file: &Path) -> TakeoverRecord {
    let mut record = Map::new();
    let Ok(text) = std::fs::read_to_string(file) else {
        return record;
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return record;
    };
    let Some(takeover) = value.get("takeover").and_then(Value::as_object) else {
        return record;
    };
    for (key, value) in takeover {
        if matches!(value.as_str(), Some("accepted") | Some("declined")) {
            record.insert(key.clone(), value.clone());
        }
    }
    record
}

fn write_takeover(file: &Path, record: &TakeoverRecord) {
    let value = json!({ "takeover": record });
    if let Err(error) = crate::settings::write_json_atomic(file, &value) {
        log::warn!("writing the omp takeover state failed: {error}");
    }
}

fn remember_takeover(state: &AppState, path: &str, accepted: bool) {
    let file = state.paths.user_data.join("omp-studio-state.json");
    let mut record = read_takeover(&file);
    record.insert(
        takeover_key(path),
        Value::String(if accepted { "accepted" } else { "declined" }.into()),
    );
    write_takeover(&file, &record);
}

fn forget_takeover(state: &AppState, path: &str) {
    let file = state.paths.user_data.join("omp-studio-state.json");
    let mut record = read_takeover(&file);
    record.remove(&takeover_key(path));
    write_takeover(&file, &record);
}

// ---------- 用户 PATH（HKCU\Environment\Path） ----------

#[cfg(windows)]
fn read_user_path_raw() -> Option<(String, winreg::enums::RegType)> {
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;
    let environment = RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey("Environment")
        .ok()?;
    let raw = environment.get_raw_value("Path").ok()?;
    let units: Vec<u16> = raw
        .bytes
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .take_while(|unit| *unit != 0)
        .collect();
    Some((String::from_utf16_lossy(&units), raw.vtype))
}

#[cfg(not(windows))]
fn read_user_path_raw() -> Option<(String, ())> {
    None
}

fn expand_variables(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        if let Some(end) = after.find('%') {
            let name = &after[..end];
            let value = std::env::vars_os()
                .find(|(key, _)| key.to_string_lossy().eq_ignore_ascii_case(name))
                .map(|(_, value)| value.to_string_lossy().into_owned());
            match value {
                Some(value) => out.push_str(&value),
                None => {
                    out.push('%');
                    out.push_str(name);
                    out.push('%');
                }
            }
            rest = &after[end + 1..];
        } else {
            out.push_str(&rest[start..]);
            return out;
        }
    }
    out.push_str(rest);
    out
}

fn normalize_dir(dir: &str) -> String {
    let trimmed = dir.trim().trim_matches('"');
    expand_variables(trimmed)
        .trim_end_matches(['\\', '/'])
        .to_ascii_lowercase()
}

fn path_entries(raw: &str) -> Vec<&str> {
    raw.split(';')
        .filter(|entry| !entry.trim().is_empty())
        .collect()
}

fn user_path_contains(bin: &Path) -> bool {
    let Some((raw, _)) = read_user_path_raw() else {
        return false;
    };
    let wanted = normalize_dir(&bin.to_string_lossy());
    path_entries(&raw)
        .iter()
        .any(|entry| normalize_dir(entry) == wanted)
}

fn on_user_path(bin: &Path) -> bool {
    user_path_contains(bin)
}

/// 自管 bin 放到用户 PATH 最前面；写之前把原值备份到 userData（写坏 PATH 的风险对策）。
#[cfg(windows)]
fn add_bin_to_user_path(state: &AppState, bin: &Path) -> Result<bool, String> {
    use winreg::enums::{HKEY_CURRENT_USER, REG_EXPAND_SZ, REG_SZ};
    use winreg::RegKey;

    let wanted = bin.to_string_lossy().into_owned();
    let wanted_key = normalize_dir(&wanted);
    let current = read_user_path_raw();
    if let Some((raw, _)) = current.as_ref() {
        if path_entries(raw)
            .first()
            .is_some_and(|entry| normalize_dir(entry) == wanted_key)
        {
            return Ok(false);
        }
    }
    let environment = RegKey::predef(HKEY_CURRENT_USER)
        .create_subkey("Environment")
        .map(|(key, _)| key)
        .map_err(|error| error.to_string())?;
    let (raw, vtype) = current.unwrap_or((String::new(), REG_EXPAND_SZ));
    let backup_dir = state.paths.user_data.clone();
    std::fs::create_dir_all(&backup_dir).map_err(|error| error.to_string())?;
    let stamp = chrono::Local::now().format("%Y-%m-%dT%H-%M-%S");
    let backup = backup_dir.join(format!("path-backup-{stamp}.txt"));
    std::fs::write(&backup, &raw).map_err(|error| error.to_string())?;
    let mut entries: Vec<String> = path_entries(&raw)
        .into_iter()
        .filter(|entry| normalize_dir(entry) != wanted_key)
        .map(str::to_string)
        .collect();
    entries.insert(0, wanted);
    let next = entries.join(";");
    let mut bytes: Vec<u8> = Vec::new();
    for unit in next.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    bytes.extend_from_slice(&[0, 0]);
    let vtype = if matches!(vtype, REG_SZ | REG_EXPAND_SZ) {
        vtype
    } else {
        REG_EXPAND_SZ
    };
    environment
        .set_raw_value("Path", &winreg::RegValue { bytes, vtype })
        .map_err(|error| error.to_string())?;
    Ok(true)
}

#[cfg(not(windows))]
fn add_bin_to_user_path(_state: &AppState, _bin: &Path) -> Result<bool, String> {
    // 参考版 userPath = null：非 Windows 不改用户 PATH，也不算错误；自管 bin 通过子进程 PATH 前置使用。
    Ok(false)
}

fn add_managed_bin(state: &AppState) -> Result<bool, String> {
    add_bin_to_user_path(state, &managed_root(state).join("bin"))
}

// ---------- 判断用哪个 omp ----------

struct PathScan {
    kind: ScanKind,
}

enum ScanKind {
    None,
    Script(String),
    Exe(crate::omp::OmpInstall),
}

enum Decision {
    Use {
        path: String,
        version: String,
        source: Value,
    },
    UseManaged {
        reason: ManagedReason,
    },
    AskTakeover {
        path: String,
        version: Option<String>,
        launchable: bool,
        manager_name: Option<String>,
    },
    Unusable {
        path: String,
    },
}

#[derive(PartialEq)]
enum ManagedReason {
    Missing,
    /// PATH 上没有 omp，但自管副本可用：直接用，不问安装。
    Managed,
    Takeover,
}

fn scan_path() -> Result<PathScan, String> {
    // 参考版在扫描前等账号扩展和登录 shell PATH 准备完；否则登录 shell 才有的 omp
    // 会被判成缺失/旧版本，事后给 spawn 加门也纠正不了已经选出的路径。
    crate::startup_gate::spawns_ready();
    match crate::omp::find_omp_on_path() {
        Err(unsupported) => Ok(PathScan {
            kind: ScanKind::Script(unsupported.path),
        }),
        Ok(None) => Ok(PathScan {
            kind: ScanKind::None,
        }),
        Ok(Some(path)) => {
            let install = crate::omp::inspect_omp(&path)?;
            Ok(PathScan {
                kind: ScanKind::Exe(install),
            })
        }
    }
}

fn is_studio_manager(install: &crate::omp::OmpInstall) -> bool {
    install.manager_id.as_deref() == Some("omp-studio")
}

fn resolve(
    scan: &PathScan,
    managed: Option<&crate::omp::OmpInstall>,
    record: &TakeoverRecord,
) -> Decision {
    match &scan.kind {
        // PATH 上没有 omp：有可用的自管副本就直接用它（常见于用户自己把 bin 从 PATH 拿掉），
        // 两者都缺才是"缺失"，让用户点一键安装。
        ScanKind::None => Decision::UseManaged {
            reason: if managed.is_some() {
                ManagedReason::Managed
            } else {
                ManagedReason::Missing
            },
        },
        ScanKind::Exe(install) if is_studio_manager(install) => Decision::Use {
            path: install.path.clone(),
            version: install.version.clone(),
            source: json!({ "kind": "studio_managed", "onUserPath": true }),
        },
        // 用户自己装的和别的管理者（Tern 等）管理的可执行 omp：默认直接用 PATH 上第一个，
        // 不再弹接管。想改由 omp-studio 管理的去设置 → 关于 → omp。
        // 以前同意过接管的（accepted）仍尊重记录，用自管副本。
        ScanKind::Exe(install) => {
            if record
                .get(&takeover_key(&install.path))
                .and_then(Value::as_str)
                == Some("accepted")
            {
                return Decision::UseManaged {
                    reason: ManagedReason::Takeover,
                };
            }
            Decision::Use {
                path: install.path.clone(),
                version: install.version.clone(),
                source: match &install.manager_name {
                    Some(name) => {
                        json!({ "kind": "managed_by_other", "managerName": name })
                    }
                    None => json!({ "kind": "user_installed" }),
                },
            }
        }
        // 脚本形式（npm 的 omp.cmd 等）启动不了：第一次发现时问要不要装一份官方版。
        // 拒绝后是 unusable；同意或以前记录为 accepted 时用自管副本。
        ScanKind::Script(path) => match record.get(&takeover_key(path)).and_then(Value::as_str) {
            Some("accepted") => Decision::UseManaged {
                reason: ManagedReason::Takeover,
            },
            Some("declined") => Decision::Unusable { path: path.clone() },
            _ => Decision::AskTakeover {
                path: path.clone(),
                version: None,
                launchable: false,
                manager_name: None,
            },
        },
    }
}

// ---------- 发现流程 ----------

pub fn start(app: &AppHandle) {
    set_status(
        app,
        &app.state::<AppState>(),
        json!({ "state": "discovering" }),
    );
    let handle = app.clone();
    std::thread::spawn(move || {
        let _guard = OPERATION.lock();
        let Some(state) = handle.try_state::<AppState>() else {
            return;
        };
        run_discovery(&handle, &state);
    });
}

/// 等到有可用的 omp：ready 时返回；发现/接管/下载期间一直等。
pub fn ensure_ready(app: &AppHandle) -> Result<Value, String> {
    let state = app.state::<AppState>();
    crate::features::omp_config::wait_omp_ready(&state).map(|ready| {
        json!({
            "path": ready.path,
            "managedBin": if status(&state).get("source").and_then(|source| source.get("kind")).and_then(Value::as_str) == Some("studio_managed") {
                Some(managed_root(&state).join("bin").to_string_lossy().into_owned())
            } else {
                None
            },
        })
    })
}

fn run_discovery(app: &AppHandle, state: &AppState) {
    // 未打包的测试可以指定假 omp：当作"别人管理的 omp"，不查 PATH、不跑 --version。
    match crate::omp::test_omp_override() {
        Err(error) => {
            set_error(app, state, "discover", &error);
            return;
        }
        Ok(Some(test)) => {
            set_status(
                app,
                state,
                json!({
                    "state": "ready",
                    "source": { "kind": "managed_by_other", "managerName": "test" },
                    "path": test.command,
                    "version": crate::omp::MIN_OMP_VERSION,
                    "belowMinimum": false,
                    "stagedUpdate": Value::Null,
                }),
            );
            return;
        }
        Ok(None) => {}
    }
    set_status(app, state, json!({ "state": "discovering" }));
    let root = managed_root(state);
    sweep_old_binaries(&root);
    let state_file = state.paths.user_data.join("omp-studio-state.json");
    let record = read_takeover(&state_file);
    let mut record = record;
    // 只有这次运行里刚同意接管 / 刚下载安装才改用户 PATH；之后启动发现 bin 被拿走不再悄悄加回。
    let mut fresh_path = false;
    loop {
        let scan = match scan_path() {
            Ok(scan) => scan,
            Err(error) => {
                set_error(app, state, "discover", &error);
                return;
            }
        };
        let managed = managed_install(state);
        match resolve(&scan, managed.as_ref(), &record) {
            Decision::Use {
                path,
                version,
                source,
            } => {
                let source = fill_on_user_path(source, &root);
                set_status(
                    app,
                    state,
                    json!({
                        "state": "ready",
                        "source": source,
                        "path": path,
                        "version": version,
                        "belowMinimum": crate::omp::below_minimum(&version),
                        "stagedUpdate": STAGED_UPDATE.lock().clone(),
                    }),
                );
                return;
            }
            Decision::Unusable { path } => {
                set_status(
                    app,
                    state,
                    json!({ "state": "unusable", "path": path, "reason": "script_launcher" }),
                );
                return;
            }
            Decision::AskTakeover {
                path,
                version,
                launchable,
                manager_name,
            } => {
                set_status(
                    app,
                    state,
                    json!({
                        "state": "ask_takeover",
                        "path": path,
                        "version": version,
                        "launchable": launchable,
                        "managerName": manager_name,
                    }),
                );
                let (tx, rx) = std::sync::mpsc::channel();
                *TAKEOVER.lock() = Some(tx);
                let accepted = rx.recv().unwrap_or(false);
                *TAKEOVER.lock() = None;
                fresh_path = accepted;
                record.insert(
                    takeover_key(&path),
                    Value::String(if accepted { "accepted" } else { "declined" }.into()),
                );
                write_takeover(&state_file, &record);
            }
            Decision::UseManaged { reason } => {
                if reason == ManagedReason::Missing {
                    // PATH 上没有 omp：下载要用户点了才开始；先把构建服务的版本/大小写上。
                    set_missing(app, state);
                    return;
                }
                if managed.is_none() {
                    if download_and_install(app, state, None, None).is_none() {
                        return;
                    }
                    fresh_path = true;
                }
                let Some(install) = managed_install(state) else {
                    set_error(app, state, "install", "the installed omp cannot be started");
                    return;
                };
                if fresh_path {
                    if let Err(error) = add_managed_bin(state) {
                        set_error(app, state, "path", &error);
                        return;
                    }
                }
                let bin = root.join("bin");
                set_status(
                    app,
                    state,
                    json!({
                        "state": "ready",
                        "source": { "kind": "studio_managed", "onUserPath": on_user_path(&bin) },
                        "path": install.path,
                        "version": install.version,
                        "belowMinimum": crate::omp::below_minimum(&install.version),
                        "stagedUpdate": STAGED_UPDATE.lock().clone(),
                    }),
                );
                return;
            }
        }
    }
}

fn fill_on_user_path(mut source: Value, root: &Path) -> Value {
    if source.get("kind").and_then(Value::as_str) == Some("studio_managed") {
        if let Some(object) = source.as_object_mut() {
            object.insert("onUserPath".into(), json!(on_user_path(&root.join("bin"))));
        }
    }
    source
}

fn set_missing(app: &AppHandle, state: &AppState) {
    set_status(
        app,
        state,
        json!({ "state": "missing", "version": null, "sizeBytes": null, "source": base_host() }),
    );
    // 构建信息的网络请求不占着 OPERATION 锁 / 发现流程：放到后台，回来时状态还是 missing 才补版本和大小。
    let handle = app.clone();
    std::thread::spawn(move || {
        let Some(state) = handle.try_state::<AppState>() else {
            return;
        };
        if let Ok(build) = fetch_build(None, state.settings.proxy().as_deref()) {
            if status(&state).get("state").and_then(Value::as_str) == Some("missing") {
                set_status(
                    &handle,
                    &state,
                    json!({
                        "state": "missing",
                        "version": build.version,
                        "sizeBytes": build.size,
                        "source": base_host(),
                    }),
                );
            }
        }
    });
}

fn set_error(app: &AppHandle, state: &AppState, stage: &str, message: &str) {
    set_status(
        app,
        state,
        json!({ "state": "error", "stage": stage, "message": message }),
    );
}

// ---------- 安装 ----------

fn set_cancel_token() -> Arc<AtomicBool> {
    let token = Arc::new(AtomicBool::new(false));
    *CURRENT_CANCEL.lock() = Some(Arc::clone(&token));
    token
}

fn clear_cancel_token() {
    *CURRENT_CANCEL.lock() = None;
}

pub fn cancel(_state: &AppState) {
    if let Some(token) = CURRENT_CANCEL.lock().as_ref() {
        token.store(true, Ordering::SeqCst);
    }
}

fn download_and_install(
    app: &AppHandle,
    state: &AppState,
    from_version: Option<&str>,
    from_exe: Option<&Path>,
) -> Option<crate::omp::OmpInstall> {
    set_status(
        app,
        state,
        json!({ "state": "installing", "version": null, "receivedBytes": 0, "totalBytes": null }),
    );
    let cancel = set_cancel_token();
    let result = (|| -> Option<crate::omp::OmpInstall> {
        let build = match fetch_build(from_version, state.settings.proxy().as_deref()) {
            Ok(build) => build,
            Err(error) => {
                set_error(app, state, "download", &error);
                return None;
            }
        };
        set_status(
            app,
            state,
            json!({
                "state": "installing",
                "version": build.version,
                "receivedBytes": 0,
                "totalBytes": build.size,
            }),
        );
        let _lock = match UpdateLock::acquire(&managed_root(state)) {
            Ok(lock) => lock,
            Err(error) => {
                set_error(app, state, "install", &error);
                return None;
            }
        };
        match install_build(app, state, &build, from_exe, &cancel, true) {
            Ok(install) => Some(install),
            Err(error) => {
                if cancel.load(Ordering::SeqCst) {
                    set_missing(app, state);
                } else {
                    set_error(app, state, error.stage(), &error.message());
                }
                None
            }
        }
    })();
    clear_cancel_token();
    result
}

fn install_build(
    app: &AppHandle,
    state: &AppState,
    build: &Build,
    from_exe: Option<&Path>,
    cancel: &Arc<AtomicBool>,
    show_progress: bool,
) -> Result<crate::omp::OmpInstall, InstallError> {
    let root = managed_root(state);
    std::fs::create_dir_all(versions_dir(&root))
        .map_err(|error| InstallError::Install(error.to_string()))?;
    std::fs::create_dir_all(root.join("bin"))
        .map_err(|error| InstallError::Install(error.to_string()))?;
    let target = version_exe(&root, &build.version);
    if !target.is_file() {
        let mut patched = false;
        if let (Some(patch), Some(from_exe)) = (build.patch.as_ref(), from_exe) {
            match install_from_patch(
                app,
                state,
                build,
                patch,
                from_exe,
                &target,
                cancel,
                show_progress,
            ) {
                Ok(result) => patched = result,
                Err(error) if cancel.load(Ordering::SeqCst) => {
                    return Err(InstallError::Download(error))
                }
                // 补丁不适用 / 数据对不上：退回全量下载。
                Err(_) => patched = false,
            }
        }
        if !patched {
            download_verified(
                app,
                state,
                &build.url,
                build.size,
                &build.sha256,
                &target,
                Some(&build.version),
                cancel,
                show_progress,
            )?;
        }
    }
    make_executable(&target).map_err(InstallError::Install)?;
    std::fs::write(
        root.join("manager.json"),
        "{\"manager\":\"omp-studio\",\"name\":\"omp-studio\"}\n",
    )
    .map_err(|error| InstallError::Install(error.to_string()))?;
    activate(&root, &build.version).map_err(InstallError::Install)?;
    prune(&root, &build.version);
    let exe = bin_exe(&root);
    crate::omp::inspect_omp(&crate::omp::strip_verbatim(&exe.to_string_lossy()))
        .map_err(InstallError::Install)
}

fn progress(app: &AppHandle, state: &AppState, version: &str, received: u64, total: u64) {
    set_status(
        app,
        state,
        json!({
            "state": "installing",
            "version": version,
            "receivedBytes": received,
            "totalBytes": total,
        }),
    );
}

/// Windows 上 rename 覆盖刚写过的文件可能短暂失败（杀软 / 索引）；参考版 renameWithRetry。
fn rename_retry(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut last: Option<std::io::Error> = None;
    for attempt in 0..8 {
        match std::fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(error) if attempt < 7 => {
                last = Some(error);
                std::thread::sleep(std::time::Duration::from_millis(25 * (attempt + 1)));
            }
            Err(error) => return Err(error),
        }
    }
    Err(last.unwrap_or_else(|| std::io::Error::other("rename failed")))
}

fn download_verified(
    app: &AppHandle,
    state: &AppState,
    url: &str,
    size: u64,
    sha256: &str,
    dest: &Path,
    version: Option<&str>,
    cancel: &Arc<AtomicBool>,
    show_progress: bool,
) -> Result<(), InstallError> {
    let partial = PathBuf::from(format!("{}.partial", dest.display()));
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| InstallError::Install(error.to_string()))?;
    }
    let no_explicit = state
        .settings
        .proxy()
        .map_or(true, |proxy| proxy.trim().is_empty());
    let has_system_proxy = crate::system_proxy::resolve(None, url).is_some();
    let fetch = || {
        agent(state, DOWNLOAD_TIMEOUT, url)
            .build()
            .get(url)
            .call()
            .map_err(|error| InstallError::Download(error.to_string()))
    };
    let mut response = fetch();
    // 系统代理不通时退回直连；用户显式设置的代理不绕过。
    if response.is_err() && no_explicit && has_system_proxy {
        log::info!("omp download: the system proxy failed, retrying directly");
        response = ureq::AgentBuilder::new()
            .timeout(DOWNLOAD_TIMEOUT)
            .build()
            .get(url)
            .call()
            .map_err(|error| InstallError::Download(error.to_string()));
    }
    let response = response?;
    let mut reader = response.into_reader();
    let mut file = std::fs::File::create(&partial)
        .map_err(|error| InstallError::Install(error.to_string()))?;
    let mut hasher = Sha256::new();
    let mut received: u64 = 0;
    let mut last = Instant::now();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        if cancel.load(Ordering::SeqCst) {
            drop(file);
            let _ = std::fs::remove_file(&partial);
            return Err(InstallError::Download("cancelled".into()));
        }
        let read = reader
            .read(&mut buffer)
            .map_err(|error| InstallError::Download(error.to_string()))?;
        if read == 0 {
            break;
        }
        file.write_all(&buffer[..read])
            .map_err(|error| InstallError::Download(error.to_string()))?;
        hasher.update(&buffer[..read]);
        received += read as u64;
        if show_progress && last.elapsed() >= Duration::from_millis(100) && received < size {
            last = Instant::now();
            if let Some(version) = version {
                progress(app, state, version, received, size);
            }
        }
    }
    file.flush()
        .map_err(|error| InstallError::Install(error.to_string()))?;
    drop(file);
    if received != size {
        let _ = std::fs::remove_file(&partial);
        return Err(InstallError::Verify(format!(
            "size mismatch: expected {size} bytes, got {received}"
        )));
    }
    let digest = format!("{:x}", hasher.finalize());
    if digest != sha256.to_lowercase() {
        let _ = std::fs::remove_file(&partial);
        return Err(InstallError::Verify("sha256 mismatch".into()));
    }
    rename_retry(&partial, dest).map_err(|error| InstallError::Install(error.to_string()))
}

/// 下补丁（约 30 MB）并应用到 fromExe；不适用或任何一步失败返回 false，退回全量下载。
fn install_from_patch(
    app: &AppHandle,
    state: &AppState,
    build: &Build,
    patch: &Patch,
    from_exe: &Path,
    target: &Path,
    cancel: &Arc<AtomicBool>,
    show_progress: bool,
) -> Result<bool, String> {
    let patch_file = PathBuf::from(format!("{}.patch", target.display()));
    let partial = PathBuf::from(format!("{}.partial", target.display()));
    let result = (|| -> Result<bool, String> {
        let (_, from_sha) = hash_file(from_exe)?;
        if from_sha != patch.from_sha256 {
            return Ok(false);
        }
        if let Err(error) = download_verified(
            app,
            state,
            &patch.url,
            patch.size,
            &patch.sha256,
            &patch_file,
            None,
            cancel,
            show_progress,
        ) {
            let message = error.message();
            if cancel.load(Ordering::SeqCst) {
                return Err(message);
            }
            log::warn!("omp patch download failed, downloading the full build instead: {message}");
            return Ok(false);
        }
        if let Err(error) = apply_single_stream_patch(from_exe, &patch_file, &partial) {
            if cancel.load(Ordering::SeqCst) {
                return Err(error);
            }
            log::warn!("omp patch update failed, downloading the full build instead: {error}");
            return Ok(false);
        }
        let (size, sha) = hash_file(&partial)?;
        if size != build.size || sha != build.sha256 {
            return Err("the patched file does not match the build".into());
        }
        rename_retry(&partial, target).map_err(|error| error.to_string())?;
        Ok(true)
    })();
    let _ = std::fs::remove_file(&patch_file);
    let _ = std::fs::remove_file(&partial);
    result
}

fn hash_file(path: &Path) -> Result<(u64, String), String> {
    let mut file = std::fs::File::open(path).map_err(|error| error.to_string())?;
    let mut hasher = Sha256::new();
    let mut size = 0u64;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer).map_err(|error| error.to_string())?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        size += read as u64;
    }
    Ok((size, format!("{:x}", hasher.finalize())))
}

fn make_executable(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
            .map_err(|error| error.to_string())?;
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

fn activate(root: &Path, version: &str) -> Result<(), String> {
    let bin_dir = root.join("bin");
    std::fs::create_dir_all(&bin_dir).map_err(|error| error.to_string())?;
    let staging = bin_dir.join(format!(".{}.new-{}", exe_name(), std::process::id()));
    std::fs::copy(version_exe(root, version), &staging).map_err(|error| error.to_string())?;
    make_executable(&staging)?;
    let target = bin_dir.join(exe_name());
    let old = bin_dir.join(format!(".{}.old-{}", exe_name(), crate::omp::now_ms()));
    let had_old = target.exists();
    if had_old {
        rename_retry(&target, &old).map_err(|error| error.to_string())?;
    }
    if let Err(error) = rename_retry(&staging, &target) {
        if had_old {
            let _ = rename_retry(&old, &target);
        }
        let _ = std::fs::remove_file(&staging);
        return Err(error.to_string());
    }
    let _ = std::fs::remove_file(&old);
    Ok(())
}

fn version_name_regex() -> &'static regex::Regex {
    static PATTERN: OnceLock<regex::Regex> = OnceLock::new();
    PATTERN.get_or_init(|| regex::Regex::new(r"^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?$").unwrap())
}

/// versions/ 里只留最近 3 个（当前版本一定保留）；临时的 .partial 和补丁一并删掉。
fn prune(root: &Path, current: &str) {
    let Ok(entries) = std::fs::read_dir(versions_dir(root)) else {
        return;
    };
    let mut versions: Vec<String> = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.ends_with(".partial") || name.ends_with(".patch") {
            let _ = std::fs::remove_file(entry.path());
            continue;
        }
        let stem = name.strip_suffix(".exe").unwrap_or(&name).to_string();
        if version_name_regex().is_match(&stem) {
            versions.push(stem);
        }
    }
    versions.sort_by(|a, b| crate::omp::compare_versions(b, a).cmp(&0));
    let mut keep: Vec<String> = vec![current.to_string()];
    for version in versions {
        if keep.len() >= KEEP_VERSIONS {
            break;
        }
        if !keep.iter().any(|kept| kept == &version) {
            keep.push(version);
        }
    }
    let Ok(entries) = std::fs::read_dir(versions_dir(root)) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let stem = name.strip_suffix(".exe").unwrap_or(&name).to_string();
        if version_name_regex().is_match(&stem) && !keep.iter().any(|kept| kept == &stem) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// 删 bin 里换下来的旧 exe；还有进程在用的删不掉，留到下次启动。
fn sweep_old_binaries(root: &Path) {
    let Ok(entries) = std::fs::read_dir(root.join("bin")) else {
        return;
    };
    let old_prefix = format!(".{}.old-", exe_name());
    let new_prefix = format!(".{}.new-", exe_name());
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with(&old_prefix) || name.starts_with(&new_prefix) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

// ---------- update.lock ----------

struct UpdateLock {
    file: PathBuf,
}

impl Drop for UpdateLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.file);
    }
}

impl UpdateLock {
    fn acquire(root: &Path) -> Result<Self, String> {
        std::fs::create_dir_all(root).map_err(|error| error.to_string())?;
        let file = root.join("update.lock");
        for attempt in 0..2 {
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&file)
            {
                Ok(mut handle) => {
                    let _ = handle.write_all(std::process::id().to_string().as_bytes());
                    return Ok(Self { file });
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    let owner = std::fs::read_to_string(&file)
                        .ok()
                        .and_then(|text| text.trim().parse::<u32>().ok());
                    let age = std::fs::metadata(&file)
                        .and_then(|meta| meta.modified())
                        .ok()
                        .and_then(|modified| modified.elapsed().ok());
                    let alive = owner.is_some_and(process_alive);
                    if alive && age.is_some_and(|age| age < LOCK_STALE) {
                        return Err("another omp-studio is updating omp right now".into());
                    }
                    let _ = std::fs::remove_file(&file);
                    if attempt == 1 {
                        return Err(error.to_string());
                    }
                }
                Err(error) => return Err(error.to_string()),
            }
        }
        Err("could not acquire the update lock".into())
    }
}

fn process_alive(pid: u32) -> bool {
    crate::process::process_alive(pid)
}

// ---------- 命令入口 ----------

pub fn install_omp(app: &AppHandle, state: &AppState) -> Result<(), String> {
    let _guard = OPERATION.lock();
    if status(state).get("state").and_then(Value::as_str) != Some("missing") {
        return Err("omp is not waiting to be installed".into());
    }
    let Some(install) = download_and_install(app, state, None, None) else {
        return Ok(());
    };
    if let Err(error) = add_managed_bin(state) {
        set_error(app, state, "path", &error);
        return Ok(());
    }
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
            "stagedUpdate": STAGED_UPDATE.lock().clone(),
        }),
    );
    Ok(())
}

pub fn retry(app: &AppHandle, state: &AppState) -> Result<(), String> {
    let _guard = OPERATION.lock();
    let current = status(state);
    if matches!(
        current.get("state").and_then(Value::as_str),
        Some("installing") | Some("discovering") | Some("ask_takeover")
    ) {
        return Ok(());
    }
    if current.get("state").and_then(Value::as_str) == Some("unusable") {
        if let Some(path) = current.get("path").and_then(Value::as_str) {
            forget_takeover(state, path);
        }
    }
    run_discovery(app, state);
    Ok(())
}

pub fn answer_takeover(app: &AppHandle, accept: bool) -> Result<(), String> {
    let sender = TAKEOVER.lock().take();
    let Some(sender) = sender else {
        return Err("omp-studio is not asking about taking over omp".into());
    };
    let _ = sender.send(accept);
    // 发现线程回答后继续跑（可能接着下载）：等它离开 ask_takeover。
    let deadline = Instant::now() + Duration::from_secs(15 * 60);
    loop {
        let state = app.state::<AppState>();
        let current = status(&state);
        if current.get("state").and_then(Value::as_str) != Some("ask_takeover") {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err("the omp takeover answer timed out".into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

pub fn check_update(app: &AppHandle, state: &AppState) -> Result<Value, String> {
    let _guard = OPERATION.lock();
    let current = status(state);
    if current.get("state").and_then(Value::as_str) != Some("ready") {
        return Err("omp is not ready; nothing to check".into());
    }
    let version = current
        .get("version")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let managed = current
        .get("source")
        .and_then(|source| source.get("kind"))
        .and_then(Value::as_str)
        == Some("studio_managed");
    let build = fetch_build(
        managed.then_some(version.as_str()),
        state.settings.proxy().as_deref(),
    )?;
    if crate::omp::compare_versions(&build.version, &version) <= 0 {
        let mut next = current.as_object().cloned().unwrap_or_default();
        next.insert("availableVersion".into(), Value::Null);
        set_status(app, state, Value::Object(next));
        return Ok(json!({ "installedVersion": null, "availableVersion": null }));
    }
    if !managed {
        let mut next = current.as_object().cloned().unwrap_or_default();
        next.insert("availableVersion".into(), json!(build.version));
        set_status(app, state, Value::Object(next));
        return Ok(json!({ "installedVersion": null, "availableVersion": build.version }));
    }
    // 后台下载不切到 installing（那会把界面换成准备页），做完直接把 ready 的版本换掉。
    let cancel = set_cancel_token();
    let root = managed_root(state);
    let result = (|| -> Result<crate::omp::OmpInstall, InstallError> {
        let _lock = UpdateLock::acquire(&root).map_err(InstallError::Install)?;
        install_build(app, state, &build, Some(&bin_exe(&root)), &cancel, false)
    })();
    clear_cancel_token();
    let install = result.map_err(|error| error.message())?;
    *STAGED_UPDATE.lock() = Some(install.version.clone());
    let mut next = current.as_object().cloned().unwrap_or_default();
    next.insert("version".into(), json!(install.version));
    next.insert(
        "belowMinimum".into(),
        json!(crate::omp::below_minimum(&install.version)),
    );
    next.insert("stagedUpdate".into(), json!(install.version));
    next.insert("availableVersion".into(), Value::Null);
    set_status(app, state, Value::Object(next));
    start_update_timer(app);
    Ok(json!({ "installedVersion": install.version, "availableVersion": null }))
}

pub fn take_over(app: &AppHandle, state: &AppState) -> Result<(), String> {
    let _guard = OPERATION.lock();
    let current = status(state);
    if current.get("state").and_then(Value::as_str) != Some("ready") {
        return Err("omp is not ready".into());
    }
    if current
        .get("source")
        .and_then(|source| source.get("kind"))
        .and_then(Value::as_str)
        == Some("studio_managed")
    {
        return Err("only an omp that omp-studio does not manage yet can be taken over".into());
    }
    let path = current
        .get("path")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let version = current
        .get("version")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let install = if let Some(install) = managed_install(state) {
        install
    } else {
        let cancel = set_cancel_token();
        let built = fetch_build(Some(&version), state.settings.proxy().as_deref());
        let result = built.and_then(|build| {
            let root = managed_root(state);
            let _lock = UpdateLock::acquire(&root)?;
            install_build(app, state, &build, Some(Path::new(&path)), &cancel, false)
                .map_err(|error| error.message())
        });
        clear_cancel_token();
        result?
    };
    // 先改 PATH 再记"已同意"：PATH 改失败就照旧用原来的 omp，按钮还在，可以再点。
    add_managed_bin(state)?;
    remember_takeover(state, &path, true);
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
            "stagedUpdate": STAGED_UPDATE.lock().clone(),
        }),
    );
    start_update_timer(app);
    Ok(())
}

pub fn add_to_path(state: &AppState) -> Result<(), String> {
    let mut current = status(state);
    if current
        .get("source")
        .and_then(|source| source.get("kind"))
        .and_then(Value::as_str)
        != Some("studio_managed")
    {
        return Err("only the omp that omp-studio manages can be added to the user PATH".into());
    }
    add_managed_bin(state)?;
    if let Some(source) = current.get_mut("source").and_then(Value::as_object_mut) {
        source.insert("onUserPath".into(), json!(true));
    }
    *state.omp.write() = current;
    Ok(())
}

pub fn upgrade_path(app: &AppHandle, state: &AppState) -> Result<Value, String> {
    let _guard = OPERATION.lock();
    let current = status(state);
    if current.get("state").and_then(Value::as_str) != Some("ready") {
        return Err("omp is not ready".into());
    }
    if current
        .get("source")
        .and_then(|source| source.get("kind"))
        .and_then(Value::as_str)
        != Some("user_installed")
    {
        return Err("omp update is only run for an omp the user installed and kept".into());
    }
    let path = current
        .get("path")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let output = run_omp_update(&path)?;
    let install = crate::omp::inspect_omp(&path).ok();
    if let Some(install) = install {
        let mut next = current.as_object().cloned().unwrap_or_default();
        next.insert("version".into(), json!(install.version));
        next.insert(
            "belowMinimum".into(),
            json!(crate::omp::below_minimum(&install.version)),
        );
        let available = current.get("availableVersion").and_then(Value::as_str);
        let keep = available
            .filter(|available| crate::omp::compare_versions(available, &install.version) > 0)
            .map(str::to_string);
        next.insert(
            "availableVersion".into(),
            keep.map(Value::String).unwrap_or(Value::Null),
        );
        set_status(app, state, Value::Object(next));
    }
    Ok(json!({ "exitCode": output.0, "output": output.1 }))
}

fn run_omp_update(path: &str) -> Result<(i32, String), String> {
    crate::startup_gate::spawns_ready();
    let mut command = Command::new(path);
    command
        .arg("update")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // 自己的进程组：看门狗按组收尾，不会连带 studio 自己。
        command.process_group(0);
    }
    let mut child = command
        .spawn()
        .map_err(|error| format!("failed to start {path}: {error}"))?;
    // 和别的 omp 子进程一样归 studio 的 Job：主进程被强杀时随它退出。
    let _job = crate::tsp::session::assign_to_own_job(child.id());
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let out_reader = std::thread::spawn(move || {
        let mut text = String::new();
        if let Some(mut stdout) = stdout {
            let _ = stdout.read_to_string(&mut text);
        }
        text
    });
    let err_reader = std::thread::spawn(move || {
        let mut text = String::new();
        if let Some(mut stderr) = stderr {
            let _ = stderr.read_to_string(&mut text);
        }
        text
    });
    let deadline = Instant::now() + Duration::from_secs(600);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("omp update timed out after 600s".into());
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(error) => return Err(format!("waiting for omp update failed: {error}")),
        }
    };
    let stdout = out_reader.join().unwrap_or_default();
    let stderr = err_reader.join().unwrap_or_default();
    // Electron 版：`${stdout}${stderr}`.trim()。
    let output = format!("{stdout}{stderr}").trim().to_string();
    Ok((status.code().unwrap_or(-1), output))
}

fn start_update_timer(app: &AppHandle) {
    if UPDATE_TIMER.set(()).is_err() {
        return;
    }
    let handle = app.clone();
    std::thread::spawn(move || {
        // ready 之后马上先查一次，之后每小时一次。
        loop {
            {
                let Some(state) = handle.try_state::<AppState>() else {
                    return;
                };
                if status(&state).get("state").and_then(Value::as_str) == Some("ready") {
                    if let Err(error) = check_update(&handle, &state) {
                        log::warn!("omp background update check failed: {error}");
                    }
                }
            }
            std::thread::sleep(UPDATE_INTERVAL);
        }
    });
}

// ---------- HDiffPatch 单流补丁（HDIFFSF20，不压缩） ----------

struct SliceCursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> SliceCursor<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn take(&mut self, length: usize) -> Result<&'a [u8], String> {
        if self.pos + length > self.data.len() {
            return Err("HDiffPatch patch data is truncated".into());
        }
        let slice = &self.data[self.pos..self.pos + length];
        self.pos += length;
        Ok(slice)
    }
}

fn unpack_uint(buf: &[u8], pos: &mut usize, end: usize, tag_bits: u32) -> Result<u64, String> {
    if *pos >= end {
        return Err("HDiffPatch varint is out of bounds".into());
    }
    let mut code = buf[*pos] as u64;
    *pos += 1;
    let data_bits = 7 - tag_bits;
    let mut value = code & ((1u64 << data_bits) - 1);
    if code & (1u64 << data_bits) != 0 {
        loop {
            if value > (u64::MAX / 128) {
                return Err("HDiffPatch varint exceeds 2^53".into());
            }
            if *pos >= end {
                return Err("HDiffPatch varint is out of bounds".into());
            }
            code = buf[*pos] as u64;
            *pos += 1;
            value = value * 128 + (code & 0x7f);
            if code & 0x80 == 0 {
                break;
            }
        }
    }
    Ok(value)
}

struct Rle0<'a> {
    code: &'a [u8],
    pos: usize,
    len0: u64,
    lenv: u64,
    need_decode0: bool,
}

impl<'a> Rle0<'a> {
    fn new(code: &'a [u8]) -> Self {
        Self {
            code,
            pos: 0,
            len0: 0,
            lenv: 0,
            need_decode0: true,
        }
    }

    fn add(&mut self, out: &mut [u8]) -> Result<(), String> {
        let mut offset = 0usize;
        while offset < out.len() {
            if self.len0 > 0 {
                let take = (self.len0 as usize).min(out.len() - offset);
                self.len0 -= take as u64;
                offset += take;
            } else if self.lenv > 0 {
                let take = (self.lenv as usize).min(out.len() - offset);
                if self.pos + take > self.code.len() {
                    return Err("HDiffPatch rle0 delta data is out of bounds".into());
                }
                for index in 0..take {
                    out[offset + index] =
                        out[offset + index].wrapping_add(self.code[self.pos + index]);
                }
                self.pos += take;
                self.lenv -= take as u64;
                offset += take;
            } else if self.need_decode0 {
                self.need_decode0 = false;
                self.len0 = unpack_uint(self.code, &mut self.pos, self.code.len(), 0)?;
            } else {
                self.need_decode0 = true;
                let lenv = unpack_uint(self.code, &mut self.pos, self.code.len(), 0)?;
                if lenv > (self.code.len() - self.pos) as u64 {
                    return Err("HDiffPatch rle0 byte data is out of bounds".into());
                }
                self.lenv = lenv;
            }
        }
        Ok(())
    }
}

struct PatchHeader {
    compress_type: String,
    new_data_size: u64,
    old_data_size: u64,
    cover_count: u64,
    step_mem_size: u64,
    uncompressed_size: u64,
    compressed_size: u64,
    data_pos: usize,
}

fn parse_patch_header(patch: &[u8]) -> Result<PatchHeader, String> {
    let end = patch.len();
    let mut pos = 0usize;
    let read_type = |pos: &mut usize, end_tag: u8| -> Result<String, String> {
        let start = *pos;
        let Some(index) = patch[start..].iter().position(|byte| *byte == end_tag) else {
            return Err("not an HDiffPatch single-stream patch (missing separator)".into());
        };
        *pos = start + index + 1;
        Ok(String::from_utf8_lossy(&patch[start..start + index]).into_owned())
    };
    let magic = read_type(&mut pos, b'&')?;
    if magic != "HDIFFSF20" {
        return Err("not an HDiffPatch single-stream patch (bad magic)".into());
    }
    let compress_type = read_type(&mut pos, 0)?;
    let new_data_size = unpack_uint(patch, &mut pos, end, 0)?;
    let old_data_size = unpack_uint(patch, &mut pos, end, 0)?;
    let cover_count = unpack_uint(patch, &mut pos, end, 0)?;
    let step_mem_size = unpack_uint(patch, &mut pos, end, 0)?;
    let uncompressed_size = unpack_uint(patch, &mut pos, end, 0)?;
    let compressed_size = unpack_uint(patch, &mut pos, end, 0)?;
    if compressed_size > uncompressed_size {
        return Err("HDiffPatch patch is corrupt (compressed size)".into());
    }
    if step_mem_size > new_data_size.saturating_add(MAX_STEP_MEM)
        || step_mem_size > uncompressed_size.saturating_add(MAX_STEP_MEM)
    {
        return Err("HDiffPatch patch is corrupt (step size)".into());
    }
    Ok(PatchHeader {
        compress_type,
        new_data_size,
        old_data_size,
        cover_count,
        step_mem_size,
        uncompressed_size,
        compressed_size,
        data_pos: pos,
    })
}

/// 把 HDiffPatch 单流补丁应用到 oldPath，写到 outPath。数据段支持原样和 zstd 压缩。
fn apply_single_stream_patch(
    old_path: &Path,
    patch_path: &Path,
    out_path: &Path,
) -> Result<(), String> {
    let patch = std::fs::read(patch_path).map_err(|error| error.to_string())?;
    let header = parse_patch_header(&patch)?;
    if !header.compress_type.is_empty() && header.compress_type != "zstd" {
        return Err(format!(
            "unsupported HDiffPatch compression type: {}",
            header.compress_type
        ));
    }
    let compressed = header.compressed_size != 0;
    if compressed && header.compress_type.is_empty() {
        return Err("HDiffPatch declares compressed data without a compression type".into());
    }
    if header.new_data_size > usize::MAX as u64 {
        return Err("HDiffPatch output is too large".into());
    }
    let data_len = if compressed {
        header.compressed_size
    } else {
        header.uncompressed_size
    };
    let data_len = usize::try_from(data_len).map_err(|_| "HDiffPatch patch is too large")?;
    if header.data_pos.saturating_add(data_len) > patch.len() {
        return Err("HDiffPatch patch file is truncated".into());
    }
    let raw = &patch[header.data_pos..header.data_pos + data_len];
    let decompressed;
    let data = if compressed {
        let mut decoder = zstd::stream::read::Decoder::with_buffer(std::io::Cursor::new(raw))
            .map_err(|error| format!("HDiffPatch zstd decoder failed: {error}"))?;
        // 补丁可能用长窗口压缩；zstd 默认上限 27 会让这类补丁每次都退回整包。
        decoder
            .window_log_max(31)
            .map_err(|error| format!("HDiffPatch zstd window failed: {error}"))?;
        let mut output = Vec::new();
        decoder
            .read_to_end(&mut output)
            .map_err(|error| format!("HDiffPatch zstd decompression failed: {error}"))?;
        if output.len() as u64 != header.uncompressed_size {
            return Err(format!(
                "HDiffPatch decompressed size does not match the patch: expected {}, got {}",
                header.uncompressed_size,
                output.len()
            ));
        }
        decompressed = output;
        decompressed.as_slice()
    } else {
        raw
    };
    let mut cursor = SliceCursor::new(data);
    let mut old = std::fs::File::open(old_path).map_err(|error| error.to_string())?;
    let old_size = old.metadata().map(|meta| meta.len()).unwrap_or(0);
    if old_size != header.old_data_size {
        return Err(format!(
            "old file size {old_size} does not match the patch's {}",
            header.old_data_size
        ));
    }
    let mut out = std::io::BufWriter::with_capacity(
        1 << 20,
        std::fs::File::create(out_path).map_err(|error| error.to_string())?,
    );
    let mut written: u64 = 0;
    let mut cover_count = header.cover_count;
    let mut cur_old: i64 = 0;
    let mut cur_new: i64 = 0;
    let mut cur_length: u64 = 0;
    let mut old_chunk = vec![0u8; 1 << 20];
    while cover_count > 0 {
        let buf_cover_size = unpack_uint(data, &mut cursor.pos, data.len(), 0)? as usize;
        let buf_rle_size = unpack_uint(data, &mut cursor.pos, data.len(), 0)? as usize;
        if buf_cover_size as u64 > header.step_mem_size
            || buf_rle_size as u64 > header.step_mem_size
            || (buf_cover_size + buf_rle_size) as u64 > header.step_mem_size
        {
            return Err("HDiffPatch step buffer exceeds stepMemSize".into());
        }
        let step = cursor.take(buf_cover_size + buf_rle_size)?;
        let covers = &step[..buf_cover_size];
        let mut rle = Rle0::new(&step[buf_cover_size..]);
        let mut cover_pos = 0usize;
        while cover_pos != buf_cover_size {
            let old_inc_sign = covers[cover_pos] >> 7;
            let last_old_end = cur_old + cur_length as i64;
            let last_new_end = cur_new + cur_length as i64;
            let old_inc = unpack_uint(covers, &mut cover_pos, buf_cover_size, 1)? as i64;
            cur_old = if old_inc_sign == 0 {
                last_old_end + old_inc
            } else {
                last_old_end - old_inc
            };
            cur_new = last_new_end + unpack_uint(covers, &mut cover_pos, buf_cover_size, 0)? as i64;
            cur_length = unpack_uint(covers, &mut cover_pos, buf_cover_size, 0)?;
            if cur_new > last_new_end {
                let added = (cur_new - last_new_end) as usize;
                let bytes = cursor.take(added)?;
                out.write_all(bytes).map_err(|error| error.to_string())?;
                written += added as u64;
            }
            cover_count -= 1;
            if cur_length > 0 {
                if cur_old < 0
                    || cur_old as u64 > old_size
                    || cur_length > old_size - cur_old as u64
                {
                    return Err("HDiffPatch cover is outside the old file".into());
                }
                let mut old_pos = cur_old as u64;
                let mut left = cur_length;
                while left > 0 {
                    let take = (left as usize).min(old_chunk.len());
                    old.seek(SeekFrom::Start(old_pos))
                        .map_err(|error| error.to_string())?;
                    old.read_exact(&mut old_chunk[..take])
                        .map_err(|error| error.to_string())?;
                    rle.add(&mut old_chunk[..take])?;
                    out.write_all(&old_chunk[..take])
                        .map_err(|error| error.to_string())?;
                    written += take as u64;
                    old_pos += take as u64;
                    left -= take as u64;
                }
            } else if cover_count != 0 {
                return Err("HDiffPatch zero-length cover can only be last".into());
            }
        }
    }
    out.flush().map_err(|error| error.to_string())?;
    if written != header.new_data_size {
        return Err("HDiffPatch output does not match the patch's newDataSize".into());
    }
    if cursor.pos != data.len() {
        return Err("HDiffPatch patch has leftover or missing data".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scan_exe(path: &str, manager_id: Option<&str>, manager_name: Option<&str>) -> PathScan {
        PathScan {
            kind: ScanKind::Exe(crate::omp::OmpInstall {
                path: path.into(),
                version: "19.4.8".into(),
                manager_id: manager_id.map(str::to_string),
                manager_name: manager_name.map(str::to_string),
            }),
        }
    }

    #[test]
    fn launchable_omp_is_used_without_a_takeover_prompt() {
        let record = serde_json::Map::new();
        match resolve(&scan_exe("C:\\omp\\omp.exe", None, None), None, &record) {
            Decision::Use {
                path,
                version,
                source,
            } => {
                assert_eq!(path, "C:\\omp\\omp.exe");
                assert_eq!(version, "19.4.8");
                assert_eq!(source, json!({ "kind": "user_installed" }));
            }
            _ => panic!("a launchable user omp should be used directly"),
        }
    }

    #[test]
    fn launchable_other_manager_omp_is_used_without_a_takeover_prompt() {
        match resolve(
            &scan_exe("C:\\Tern\\omp.exe", Some("tern"), Some("Tern")),
            None,
            &serde_json::Map::new(),
        ) {
            Decision::Use { source, .. } => assert_eq!(
                source,
                json!({ "kind": "managed_by_other", "managerName": "Tern" })
            ),
            _ => panic!("a launchable Tern omp should be used directly"),
        }
    }

    #[test]
    fn accepted_takeover_still_uses_the_managed_copy() {
        let path = "C:\\omp\\omp.exe";
        let mut record = serde_json::Map::new();
        record.insert(takeover_key(path), json!("accepted"));
        assert!(matches!(
            resolve(&scan_exe(path, None, None), None, &record),
            Decision::UseManaged {
                reason: ManagedReason::Takeover
            }
        ));
    }

    #[test]
    fn missing_from_path_uses_a_working_managed_copy() {
        let managed = crate::omp::OmpInstall {
            path: "C:\\studio\\omp\\bin\\omp.exe".into(),
            version: "19.4.8".into(),
            manager_id: None,
            manager_name: None,
        };
        let scan = PathScan {
            kind: ScanKind::None,
        };
        assert!(matches!(
            resolve(&scan, Some(&managed), &serde_json::Map::new()),
            Decision::UseManaged {
                reason: ManagedReason::Managed
            }
        ));
        assert!(matches!(
            resolve(&scan, None, &serde_json::Map::new()),
            Decision::UseManaged {
                reason: ManagedReason::Missing
            }
        ));
    }

    #[test]
    fn only_script_launchers_ask_and_declining_makes_them_unusable() {
        let scan = PathScan {
            kind: ScanKind::Script("C:\\npm\\omp.cmd".into()),
        };
        match resolve(&scan, None, &serde_json::Map::new()) {
            Decision::AskTakeover {
                path,
                version,
                launchable,
                manager_name,
            } => {
                assert_eq!(path, "C:\\npm\\omp.cmd");
                assert_eq!(version, None);
                assert!(!launchable);
                assert_eq!(manager_name, None);
            }
            _ => panic!("a script launcher should ask to install an official omp"),
        }
        let mut record = serde_json::Map::new();
        record.insert(takeover_key("C:\\npm\\omp.cmd"), json!("declined"));
        assert!(matches!(
            resolve(&scan, None, &record),
            Decision::Unusable { .. }
        ));
    }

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
        let build = fetch_build(None, None).expect("build service");
        assert!(!build.version.is_empty());
        assert!(build.size > 0);
        assert_eq!(build.sha256.len(), 64);
        assert!(build.url.starts_with("http"));
    }

    #[test]
    fn applies_a_zstd_single_stream_patch() {
        // HDiffPatch 的 varint 是高位在前的 base-128：首字节是最高 7 位，非末字节最高位置 1。
        fn pack_uint(out: &mut Vec<u8>, value: u64) {
            let mut digits = vec![(value & 0x7f) as u8];
            let mut rest = value >> 7;
            while rest != 0 {
                digits.push((rest & 0x7f) as u8);
                rest >>= 7;
            }
            digits.reverse();
            let last = digits.len() - 1;
            for (index, byte) in digits.into_iter().enumerate() {
                out.push(if index == last { byte } else { byte | 0x80 });
            }
        }
        let root = std::env::temp_dir().join(format!("omp-hpatch-zstd-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let old = vec![b'A'; 1000];
        let old_path = root.join("old.exe");
        let patch_path = root.join("update.patch");
        let out_path = root.join("new.exe");
        std::fs::write(&old_path, &old).unwrap();

        // 1000 个一字节 cover 复制 old 的下一字节，再按格式追加长度为 0 的终止 cover。
        let mut covers = Vec::new();
        for _ in 0..1000 {
            covers.push(0);
            covers.push(0);
            covers.push(1);
        }
        covers.extend_from_slice(&[0, 0, 0]);
        let mut rle = Vec::new();
        pack_uint(&mut rle, 1000); // 1000 个覆盖字节的 new-old 差值都是 0
        let mut data = Vec::new();
        pack_uint(&mut data, covers.len() as u64);
        pack_uint(&mut data, rle.len() as u64);
        data.extend_from_slice(&covers);
        data.extend_from_slice(&rle);
        let compressed = zstd::stream::encode_all(&data[..], 3).unwrap();
        assert!(compressed.len() <= data.len());
        let mut patch = b"HDIFFSF20&zstd\0".to_vec();
        pack_uint(&mut patch, old.len() as u64);
        pack_uint(&mut patch, old.len() as u64);
        pack_uint(&mut patch, 1001);
        pack_uint(&mut patch, (covers.len() + rle.len()) as u64);
        pack_uint(&mut patch, data.len() as u64);
        pack_uint(&mut patch, compressed.len() as u64);
        patch.extend_from_slice(&compressed);
        std::fs::write(&patch_path, patch).unwrap();
        apply_single_stream_patch(&old_path, &patch_path, &out_path).expect("zstd patch");
        assert_eq!(std::fs::read(&out_path).unwrap(), old);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    #[ignore = "downloads the published omp patch; set OMP_REAL_BASE_EXE to the matching old omp.exe"]
    fn applies_the_real_build_feed_patch() {
        let Some(base) = std::env::var_os("OMP_REAL_BASE_EXE") else {
            eprintln!("OMP_REAL_BASE_EXE is not set; skipping the real feed patch check");
            return;
        };
        let build = fetch_build(Some("19.4.8"), None).expect("build feed");
        let patch = build.patch.as_ref().expect("published patch");
        let root = std::env::temp_dir().join(format!("omp-real-patch-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let patch_path = root.join("update.patch");
        let response = ureq::get(&patch.url)
            .timeout(Duration::from_secs(120))
            .call()
            .expect("download patch");
        let mut reader = response.into_reader();
        let mut file = std::fs::File::create(&patch_path).unwrap();
        std::io::copy(&mut reader, &mut file).unwrap();
        drop(file);
        let (patch_size, patch_sha) = hash_file(&patch_path).unwrap();
        assert_eq!(patch_size, patch.size);
        assert_eq!(patch_sha, patch.sha256);
        let (_, base_sha) = hash_file(Path::new(&base)).unwrap();
        assert_eq!(base_sha, patch.from_sha256);

        let output = root.join("omp-new.exe");
        apply_single_stream_patch(Path::new(&base), &patch_path, &output).expect("apply patch");
        let (size, sha) = hash_file(&output).unwrap();
        assert_eq!(size, build.size);
        assert_eq!(sha, build.sha256);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn parses_only_complete_patches() {
        let patch = json!({
            "format": "file",
            "url": "/patch.bin",
            "size": 10,
            "sha256": "AABB",
            "from_sha256": "CCDD"
        });
        let parsed = parse_patch(Some(&patch), "https://example.com").expect("patch");
        assert_eq!(parsed.url, "https://example.com/patch.bin");
        assert_eq!(parsed.sha256, "aabb");
        assert!(parse_patch(Some(&json!({ "format": "bsdiff" })), "https://example.com").is_none());
    }
}
