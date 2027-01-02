//! macOS / Linux：启动时问一次登录 shell 的 PATH，把它的条目合并进当前进程。
//! 从 Finder / Dock / 桌面菜单启动的应用 PATH 往往只有系统目录，找不到 Homebrew、bun、~/.local/bin 里的 omp / git / gh。
//! 参考版 src/main/platform/darwin/login-path.ts。
#[cfg(unix)]
use std::time::Duration;

#[cfg(any(unix, test))]
const START_MARKER: &str = "__OMP_STUDIO_PATH_START__";
#[cfg(any(unix, test))]
const END_MARKER: &str = "__OMP_STUDIO_PATH_END__";
#[cfg(unix)]
const TIMEOUT: Duration = Duration::from_secs(3);

/// 取出两个标记之间的内容（用最后一对：登录 shell 会往 stdout 打 motd、nvm 提示之类的杂质）。
/// 没有标记或内容为空返回 None。
#[cfg(any(unix, test))]
pub fn parse_login_path(output: &str) -> Option<String> {
    let end = output.rfind(END_MARKER)?;
    let start = output[..end].rfind(START_MARKER)?;
    let value = output[start + START_MARKER.len()..end].trim();
    if value.is_empty() {
        None
    } else {
        Some(value.to_string())
    }
}

/// 登录 shell 的条目放前面，再接当前 PATH 里它没有的条目；空条目丢掉，重复条目只留第一个。
#[cfg(any(unix, test))]
pub fn merge_paths(login_path: &str, current_path: Option<&str>) -> String {
    let mut seen = std::collections::HashSet::new();
    let mut merged: Vec<&str> = Vec::new();
    for entry in login_path
        .split(':')
        .chain(current_path.unwrap_or("").split(':'))
    {
        if entry.is_empty() || !seen.insert(entry) {
            continue;
        }
        merged.push(entry);
    }
    merged.join(":")
}

/// 用 `$SHELL`（没有就 macOS 的 /bin/zsh、Linux 的 /bin/bash）取登录 shell 的 PATH 并合并；
/// 最多等 3 秒，超时或失败记日志并保留原 PATH。
#[cfg(unix)]
pub fn fix() {
    let shell = std::env::var("SHELL")
        .ok()
        .filter(|shell| !shell.trim().is_empty())
        .unwrap_or_else(|| {
            if cfg!(target_os = "macos") {
                "/bin/zsh".to_string()
            } else {
                "/bin/bash".to_string()
            }
        });
    match run_login_shell(&shell) {
        Ok(output) => match parse_login_path(&output) {
            Some(login_path) => {
                let current = std::env::var("PATH").ok();
                let merged = merge_paths(&login_path, current.as_deref());
                std::env::set_var("PATH", &merged);
                log::info!("login path: merged PATH from {shell}");
            }
            None => {
                log::warn!("login path: the login shell printed no PATH; keeping the current one")
            }
        },
        Err(error) => log::warn!(
            "login path: reading PATH from the login shell failed; keeping the current one: {error}"
        ),
    }
}

#[cfg(not(unix))]
pub fn fix() {}

#[cfg(unix)]
fn run_login_shell(shell: &str) -> Result<String, String> {
    use std::io::Read;
    use std::process::{Command, Stdio};
    use std::time::Instant;

    // -i：zsh 把 PATH 写在 ~/.zshrc 的用户也能取到；-l：~/.zprofile。参数是数组，不经 shell 拼接。
    let script =
        format!("printf '%s' '{START_MARKER}'; printf '%s' \"$PATH\"; printf '%s' '{END_MARKER}'");
    let mut child = Command::new(shell)
        .arg("-ilc")
        .arg(script)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("spawn {shell} failed: {error}"))?;
    let Some(mut stdout) = child.stdout.take() else {
        return Err("the login shell has no stdout".into());
    };
    // 登录脚本可能拉起常驻进程继承 stdout；1 MiB 上限 + 3 秒总期限都不能只约束 shell 本身。
    const MAX_OUTPUT: u64 = 1024 * 1024;
    let reader = std::thread::spawn(move || {
        let mut buffer = Vec::new();
        let mut limited = stdout.take(MAX_OUTPUT);
        let _ = limited.read_to_end(&mut buffer);
        buffer
    });
    let deadline = Instant::now() + TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("{shell} -ilc timed out"));
            }
            Err(error) => return Err(error.to_string()),
        }
    };
    while !reader.is_finished() {
        if Instant::now() >= deadline {
            let _ = child.kill();
            return Err(format!(
                "{shell} -ilc kept its output open past the deadline"
            ));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let bytes = reader.join().unwrap_or_default();
    if !status.success() {
        return Err(format!("{shell} -ilc exited with {status}"));
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_last_marker_pair_between_shell_noise() {
        let output = format!(
            "motd line\n{START_MARKER}/usr/local/bin:/usr/bin{END_MARKER}\nnvm: node not found\n{START_MARKER}/opt/homebrew/bin:/usr/bin{END_MARKER}\ntrailing\n"
        );
        assert_eq!(
            parse_login_path(&output).as_deref(),
            Some("/opt/homebrew/bin:/usr/bin")
        );
    }

    #[test]
    fn rejects_missing_empty_and_unterminated_output() {
        assert_eq!(parse_login_path("no markers here"), None);
        assert_eq!(
            parse_login_path(&format!("{START_MARKER}   {END_MARKER}")),
            None
        );
        assert_eq!(parse_login_path(&format!("{START_MARKER}/usr/bin")), None);
        assert_eq!(
            parse_login_path(&format!("{END_MARKER}{START_MARKER}/usr/bin")),
            None
        );
    }

    #[test]
    fn merges_login_entries_first_and_drops_empty_or_duplicate_ones() {
        assert_eq!(
            merge_paths(
                "/opt/homebrew/bin::/usr/bin",
                Some("/usr/bin:/usr/local/bin::")
            ),
            "/opt/homebrew/bin:/usr/bin:/usr/local/bin"
        );
        assert_eq!(merge_paths("/usr/bin", None), "/usr/bin");
        assert_eq!(merge_paths("/usr/bin", Some("")), "/usr/bin");
        assert_eq!(merge_paths("", Some("/usr/bin")), "/usr/bin");
    }
}
