// 找 PATH 上的 omp，读版本和管理者。规则见 docs/architecture/omp-install.md「发现 PATH 上的 omp」。
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

/// 支持的最低 omp 版本：`omp session lease` 从 18.14.1 起才有。
pub const MIN_OMP_VERSION: &str = "18.14.1";

pub struct OmpInstall {
    pub path: String,
    pub version: String,
    /// manager.json 的 `manager` 字段（如 `omp-studio`、`tern`）；用户自装为 None。
    pub manager_id: Option<String>,
    pub manager_name: Option<String>,
}

/// PATH 上第一个 omp 是脚本启动器（npm 的 omp.cmd 等），不用 shell 起不来。
pub struct UnsupportedLauncher {
    pub path: String,
}

fn env_var_ci(name: &str) -> Option<String> {
    std::env::vars_os()
        .find(|(key, _)| key.to_string_lossy().eq_ignore_ascii_case(name))
        .map(|(_, value)| value.to_string_lossy().into_owned())
}

/// 按 PATH 顺序找第一个 `omp`，和用户在终端里敲 `omp` 得到的是同一个。找不到返回 None。
/// Windows 上第一个命中的不是 `.exe`/`.com` 时报 UnsupportedLauncher，不跳过它去找后面的。
pub fn find_omp_on_path() -> Result<Option<String>, UnsupportedLauncher> {
    let is_windows = cfg!(windows);
    let path_var = env_var_ci("PATH").unwrap_or_default();
    let dirs: Vec<std::path::PathBuf> = std::env::split_paths(&path_var)
        .filter(|part| !part.as_os_str().is_empty())
        .collect();
    let extensions: Vec<String> = if is_windows {
        env_var_ci("PATHEXT")
            .unwrap_or_else(|| ".COM;.EXE;.BAT;.CMD".into())
            .split(';')
            .filter(|ext| !ext.is_empty())
            .map(|ext| ext.to_ascii_lowercase())
            .collect()
    } else {
        vec![String::new()]
    };
    for dir in &dirs {
        for ext in &extensions {
            let candidate = dir.join(format!("omp{ext}"));
            if !candidate.is_file() || !is_executable(&candidate) {
                continue;
            }
            let resolved = std::fs::canonicalize(&candidate).unwrap_or(candidate);
            let resolved_text = strip_verbatim(&resolved.to_string_lossy());
            if is_windows {
                let extension = Path::new(&resolved_text)
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                if extension != "exe" && extension != "com" {
                    return Err(UnsupportedLauncher {
                        path: resolved_text,
                    });
                }
            }
            return Ok(Some(resolved_text));
        }
    }
    Ok(None)
}

/// 起子进程并收集输出；超过 timeout 当作失败（子进程留给它自己退出，`omp --version` 的输出很小）。
fn run_capture(program: &str, args: &[&str], timeout: Duration) -> Result<String, String> {
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let child = command
        .spawn()
        .map_err(|error| format!("spawn {program} failed: {error}"))?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let output = child.wait_with_output();
        let _ = tx.send(output);
    });
    match rx.recv_timeout(timeout) {
        Ok(Ok(output)) => {
            if !output.status.success() {
                let stderr = String::from_utf8_lossy(&output.stderr);
                return Err(format!(
                    "`{program} {}` exited with {}: {stderr}",
                    args.join(" "),
                    output.status
                ));
            }
            Ok(String::from_utf8_lossy(&output.stdout).into_owned())
        }
        Ok(Err(error)) => Err(format!("`{program}` failed: {error}")),
        Err(_) => Err(format!("`{program} {}` timed out", args.join(" "))),
    }
}

fn run_version(exe_path: &str) -> Result<String, String> {
    let output = run_capture(exe_path, &["--version"], Duration::from_secs(15))?;
    parse_version_output(&output).ok_or_else(|| {
        format!(
            "unexpected `omp --version` output: {}",
            output.chars().take(200).collect::<String>()
        )
    })
}

/// `omp --version` 的实测输出以 `omp/<版本>` 开头。
pub fn parse_version_output(output: &str) -> Option<String> {
    output.lines().find_map(|line| {
        line.strip_prefix("omp/").map(|rest| {
            rest.split_whitespace()
                .next()
                .unwrap_or_default()
                .to_string()
        })
    })
}

/// Windows 的 canonicalize 返回 `\\?\C:\...`；显示、比较、写进状态都用普通路径。
pub fn strip_verbatim(path: &str) -> String {
    if let Some(rest) = path.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{rest}");
    }
    path.strip_prefix(r"\\?\").unwrap_or(path).to_string()
}

/// 与 omp 自己的判断一致：exe 上两级目录的 manager.json 里 `manager` 是字符串就算受管，显示名取 `name`。
fn read_manager(exe_path: &str) -> Option<(String, String)> {
    let exe = Path::new(exe_path);
    let file = exe.parent()?.parent()?.join("manager.json");
    let text = std::fs::read_to_string(file).ok()?;
    let value: Value = serde_json::from_str(&text).ok()?;
    let manager = value.get("manager")?.as_str()?;
    let name = value.get("name").and_then(Value::as_str).unwrap_or(manager);
    Some((manager.to_string(), name.to_string()))
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .map(|meta| meta.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn is_executable(_path: &Path) -> bool {
    true
}

pub fn inspect_omp(exe_path: &str) -> Result<OmpInstall, String> {
    let version = run_version(exe_path)?;
    let manager = read_manager(exe_path);
    Ok(OmpInstall {
        path: exe_path.to_string(),
        version,
        manager_id: manager.as_ref().map(|(id, _)| id.clone()),
        manager_name: manager.map(|(_, name)| name),
    })
}

pub fn compare_versions(a: &str, b: &str) -> i32 {
    let split = |value: &str| -> (Vec<i64>, Option<String>) {
        let (core, pre) = match value.split_once('-') {
            Some((core, pre)) => (core, Some(pre.to_string())),
            None => (value, None),
        };
        let parts = core
            .split('.')
            .map(|part| part.parse::<i64>().unwrap_or(0))
            .collect();
        (parts, pre)
    };
    let (parts_a, pre_a) = split(a);
    let (parts_b, pre_b) = split(b);
    for index in 0..parts_a.len().max(parts_b.len()) {
        let left = parts_a.get(index).copied().unwrap_or(0);
        let right = parts_b.get(index).copied().unwrap_or(0);
        if left != right {
            return if left < right { -1 } else { 1 };
        }
    }
    match (pre_a, pre_b) {
        (None, None) => 0,
        (None, Some(_)) => 1,
        (Some(_), None) => -1,
        (Some(left), Some(right)) => {
            if left == right {
                0
            } else if left < right {
                -1
            } else {
                1
            }
        }
    }
}

pub fn below_minimum(version: &str) -> bool {
    compare_versions(version, MIN_OMP_VERSION) < 0
}

/// 启动时的发现结果，形状对应 shared/ipc.ts 的 OmpStatus。
pub fn discover_status() -> Value {
    match find_omp_on_path() {
        Err(unsupported) => json!({
            "state": "unusable",
            "path": unsupported.path,
            "reason": "script_launcher"
        }),
        Ok(None) => json!({
            "state": "missing",
            "version": null,
            "sizeBytes": null,
            "source": "https://build.stencil.so/omp/",
        }),
        Ok(Some(path)) => match inspect_omp(&path) {
            Ok(install) => {
                let source = match &install.manager_name {
                    Some(name) => json!({ "kind": "managed_by_other", "managerName": name }),
                    None => json!({ "kind": "user_installed" }),
                };
                json!({
                    "state": "ready",
                    "source": source,
                    "path": install.path,
                    "version": install.version,
                    "belowMinimum": below_minimum(&install.version),
                    "stagedUpdate": null,
                })
            }
            Err(message) => json!({
                "state": "error",
                "stage": "discover",
                "message": message,
            }),
        },
    }
}

pub fn omp_exe(path: &str) -> PathBuf {
    PathBuf::from(path)
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or_else(|_| Instant::now().elapsed().as_millis() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_output() {
        assert_eq!(
            parse_version_output("omp/18.19.0\n"),
            Some("18.19.0".into())
        );
        assert_eq!(
            parse_version_output("omp/18.19.0-canary.1 extra\n"),
            Some("18.19.0-canary.1".into())
        );
        assert_eq!(parse_version_output("18.19.0\n"), None);
    }

    #[test]
    fn versions_compare() {
        assert!(compare_versions("18.14.1", "18.14.0") > 0);
        assert!(compare_versions("18.9.0", "18.14.1") < 0);
        assert!(compare_versions("18.14.1-canary.1", "18.14.1") < 0);
        assert!(below_minimum("18.13.9"));
        assert!(!below_minimum("18.14.1"));
        assert!(!below_minimum("19.0.0"));
    }
}
