// 终端起哪个 shell、带什么参数。和 Electron 版 src/main/terminal/shell.ts 对齐：平台、环境、PATH 探测
// 都由调用方传入，纯逻辑可以直接单测（不碰真实文件系统）。
use std::collections::HashMap;

use serde::Serialize;

/// 平台决定路径写法（Windows 的 `\`、`C:` 前缀、大小写不敏感），测试可以传非宿主平台。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Platform {
    Windows,
    MacOs,
    Linux,
}

pub fn host_platform() -> Platform {
    if cfg!(windows) {
        Platform::Windows
    } else if cfg!(target_os = "macos") {
        Platform::MacOs
    } else {
        Platform::Linux
    }
}

/// 设置里可选的一个终端 shell：给人看的名字和可执行文件的绝对路径。
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TerminalShellOption {
    pub name: String,
    pub path: String,
}

/// 检测可用 shell 要的额外能力：文件在不在、/etc/shells 的内容（读不到为空串）。
pub struct ShellProbe {
    pub platform: Platform,
    pub env: HashMap<String, String>,
    /// 在 PATH 里找可执行文件，返回绝对路径；没有返回 None。
    pub which: Box<dyn Fn(&str) -> Option<String> + Send + Sync>,
    pub exists: Box<dyn Fn(&str) -> bool + Send + Sync>,
    pub etc_shells: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellChoice {
    /// 可执行文件的绝对路径（找不到时是裸名，交给系统报错）。
    pub file: String,
    pub args: Vec<String>,
    /// 给界面显示的名字，如 `pwsh.exe`。
    pub name: String,
}

/// 本机探测：PATH 和环境变量取当前进程，/etc/shells 直接读（Windows 上读不到，空串）。
pub fn host_probe() -> ShellProbe {
    let platform = host_platform();
    let env: HashMap<String, String> = std::env::vars_os()
        .filter_map(|(key, value)| {
            Some((
                key.to_str()?.to_owned(),
                value.to_string_lossy().into_owned(),
            ))
        })
        .collect();
    let which_env = env.clone();
    ShellProbe {
        platform,
        env,
        which: Box::new(move |command| which_in_path(platform, &which_env, command)),
        exists: Box::new(|file| std::path::Path::new(file).exists()),
        etc_shells: std::fs::read_to_string("/etc/shells").unwrap_or_default(),
    }
}

fn env_get<'a>(platform: Platform, env: &'a HashMap<String, String>, key: &str) -> Option<&'a str> {
    if platform == Platform::Windows {
        env.iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(key))
            .map(|(_, value)| value.as_str())
    } else {
        env.get(key).map(String::as_str)
    }
}

fn separators(platform: Platform) -> impl Fn(char) -> bool + Copy {
    move |character| character == '/' || (platform == Platform::Windows && character == '\\')
}

fn file_name(platform: Platform, file: &str) -> String {
    let is_separator = separators(platform);
    file.rsplit(is_separator).next().unwrap_or(file).to_owned()
}

fn parent_dir(platform: Platform, file: &str) -> String {
    let is_separator = separators(platform);
    match file.rfind(is_separator) {
        Some(index) => file[..index].to_owned(),
        None => String::new(),
    }
}

fn join_path(platform: Platform, base: &str, child: &str) -> String {
    let separator = if platform == Platform::Windows {
        '\\'
    } else {
        '/'
    };
    if base.is_empty() {
        return child.to_owned();
    }
    if base.ends_with(['/', '\\']) {
        format!("{base}{child}")
    } else {
        format!("{base}{separator}{child}")
    }
}

/// 去掉 `.` / `..` 段：`path.join` 在 Electron 版里会做，这里保持一致（列出来的路径要能直接比较）。
fn normalize_path(platform: Platform, path: &str) -> String {
    let windows = platform == Platform::Windows;
    let separator = if windows { '\\' } else { '/' };
    let mut prefix = String::new();
    let mut body = path;
    if windows {
        let bytes = path.as_bytes();
        if bytes.len() >= 2 && bytes[1] == b':' {
            prefix.push_str(&path[..2]);
            prefix.push(separator);
            body = path[2..].trim_start_matches(|c| c == '\\' || c == '/');
        } else if path.starts_with('\\') || path.starts_with('/') {
            prefix.push(separator);
            body = path.trim_start_matches(|c| c == '\\' || c == '/');
        }
    } else if path.starts_with('/') {
        prefix.push('/');
        body = path.trim_start_matches('/');
    }
    let mut parts: Vec<&str> = Vec::new();
    for part in body.split(|c| c == '\\' || c == '/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    let separator_text = separator.to_string();
    let joined = parts.join(&separator_text);
    if prefix.is_empty() {
        joined
    } else if joined.is_empty() {
        prefix
    } else {
        format!("{prefix}{joined}")
    }
}

fn same_path(platform: Platform, left: &str, right: &str) -> bool {
    if platform == Platform::Windows {
        left.eq_ignore_ascii_case(right)
    } else {
        left == right
    }
}

/// 在 PATH 里找可执行文件（不看当前目录：Windows 的 CreateProcess 会先找当前目录，不能让项目里的 pwsh.exe 抢先）。
pub fn which_in_path(
    platform: Platform,
    env: &HashMap<String, String>,
    command: &str,
) -> Option<String> {
    let path = env_get(platform, env, "PATH")?;
    let delimiter = if platform == Platform::Windows {
        ';'
    } else {
        ':'
    };
    for dir in path.split(delimiter) {
        if dir.is_empty() {
            continue;
        }
        let candidate = join_path(platform, dir, command);
        if std::path::Path::new(&candidate).exists() {
            return Some(candidate);
        }
    }
    None
}

/// 按可执行文件名定启动参数：pwsh / powershell `-NoLogo`；bash / zsh / fish / sh 作登录 shell `-l`
/// （Windows 上的 bash 是 Git Bash：`--login -i`，和开始菜单里的 Git Bash 一样读 ~/.bash_profile 并进交互模式）；
/// cmd、wsl 和别的不带参数。
pub fn shell_args(platform: Platform, file: &str) -> Vec<String> {
    let base = file_name(platform, file).to_lowercase();
    let base = base.strip_suffix(".exe").unwrap_or(&base);
    match base {
        "pwsh" | "powershell" => vec!["-NoLogo".to_owned()],
        "bash" if platform == Platform::Windows => vec!["--login".to_owned(), "-i".to_owned()],
        "bash" | "zsh" | "fish" | "sh" => vec!["-l".to_owned()],
        _ => Vec::new(),
    }
}

fn push_unique(
    probe: &ShellProbe,
    found: &mut Vec<TerminalShellOption>,
    name: &str,
    file: Option<String>,
) {
    let Some(file) = file else { return };
    if !(probe.exists)(&file) {
        return;
    }
    if found
        .iter()
        .any(|option| same_path(probe.platform, &option.path, &file))
    {
        return;
    }
    found.push(TerminalShellOption {
        name: name.to_owned(),
        path: file,
    });
}

/// 设置里可选的 shell（只列存在的，按下面的顺序，同一路径只列一次）。
/// Windows：PATH 上的 pwsh、Windows PowerShell（PATH 上的或 System32 里的）、%ComSpec%（cmd）、git.exe 旁边的 Git Bash、
/// System32\wsl.exe。其他平台：/etc/shells 里列着且存在的。
pub fn detect_shells(probe: &ShellProbe) -> Vec<TerminalShellOption> {
    let mut found: Vec<TerminalShellOption> = Vec::new();
    if probe.platform == Platform::Windows {
        let system_root = env_get(probe.platform, &probe.env, "SystemRoot")
            .filter(|value| !value.is_empty())
            .unwrap_or("C:\\Windows");
        let system32 = join_path(probe.platform, system_root, "System32");
        push_unique(probe, &mut found, "PowerShell", (probe.which)("pwsh.exe"));
        let windows_powershell = (probe.which)("powershell.exe").unwrap_or_else(|| {
            let directory = join_path(probe.platform, &system32, "WindowsPowerShell");
            let directory = join_path(probe.platform, &directory, "v1.0");
            join_path(probe.platform, &directory, "powershell.exe")
        });
        push_unique(
            probe,
            &mut found,
            "Windows PowerShell",
            Some(windows_powershell),
        );
        let command_prompt = env_get(probe.platform, &probe.env, "ComSpec")
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| join_path(probe.platform, &system32, "cmd.exe"));
        push_unique(probe, &mut found, "Command Prompt", Some(command_prompt));
        if let Some(git) = (probe.which)("git.exe") {
            let dir = parent_dir(probe.platform, &git);
            let candidates = [
                normalize_path(
                    probe.platform,
                    &join_path(
                        probe.platform,
                        &join_path(probe.platform, &dir, ".."),
                        "bin/bash.exe",
                    ),
                ),
                normalize_path(
                    probe.platform,
                    &join_path(
                        probe.platform,
                        &join_path(probe.platform, &join_path(probe.platform, &dir, ".."), ".."),
                        "bin/bash.exe",
                    ),
                ),
            ];
            let bash = candidates
                .into_iter()
                .find(|candidate| (probe.exists)(candidate));
            push_unique(probe, &mut found, "Git Bash", bash);
        }
        push_unique(
            probe,
            &mut found,
            "WSL",
            Some(join_path(probe.platform, &system32, "wsl.exe")),
        );
        return found;
    }
    for line in probe.etc_shells.split('\n') {
        let file = line.trim();
        if file.starts_with('/') {
            push_unique(
                probe,
                &mut found,
                &file_name(probe.platform, file),
                Some(file.to_owned()),
            );
        }
    }
    found
}

/// 设置里选的 shell 不在检测列表里时只用来做成员判断；Windows 上路径大小写不敏感。
pub fn find_shell<'a>(
    shells: &'a [TerminalShellOption],
    platform: Platform,
    wanted: &str,
) -> Option<&'a TerminalShellOption> {
    shells
        .iter()
        .find(|option| same_path(platform, &option.path, wanted))
}

/// `preferred`（设置里选的 shell，绝对路径）为 None 时：
/// Windows：PATH 上有 pwsh.exe 用它，否则 powershell.exe（不在 PATH 时用 System32 里的）。
/// 其他平台：$SHELL（没有就 /bin/bash），带 `-l` 作登录 shell。
/// 有值时就用它（参数按文件名）；文件不在了返回 ShellMissingError 的文案。
pub fn resolve_shell(probe: &ShellProbe, preferred: Option<&str>) -> Result<ShellChoice, String> {
    if let Some(file) = preferred {
        if !(probe.exists)(file) {
            return Err(format!(
                "the terminal shell set in Settings no longer exists: {file}"
            ));
        }
        return Ok(ShellChoice {
            file: file.to_owned(),
            args: shell_args(probe.platform, file),
            name: file_name(probe.platform, file),
        });
    }
    if probe.platform == Platform::Windows {
        if let Some(pwsh) = (probe.which)("pwsh.exe") {
            return Ok(ShellChoice {
                file: pwsh,
                args: vec!["-NoLogo".to_owned()],
                name: "pwsh.exe".to_owned(),
            });
        }
        let system_root = env_get(probe.platform, &probe.env, "SystemRoot")
            .filter(|value| !value.is_empty())
            .unwrap_or("C:\\Windows");
        let file = (probe.which)("powershell.exe").unwrap_or_else(|| {
            let directory = join_path(probe.platform, system_root, "System32");
            let directory = join_path(probe.platform, &directory, "WindowsPowerShell");
            let directory = join_path(probe.platform, &directory, "v1.0");
            join_path(probe.platform, &directory, "powershell.exe")
        });
        return Ok(ShellChoice {
            file,
            args: vec!["-NoLogo".to_owned()],
            name: "powershell.exe".to_owned(),
        });
    }
    let file = env_get(probe.platform, &probe.env, "SHELL")
        .filter(|value| !value.is_empty())
        .unwrap_or("/bin/bash")
        .to_owned();
    // -l：登录 shell，读 ~/.zprofile / ~/.bash_profile，brew、bun、~/.local/bin 才在 PATH 里。
    Ok(ShellChoice {
        name: file_name(probe.platform, &file),
        args: vec!["-l".to_owned()],
        file,
    })
}

#[cfg(test)]
mod tests {
    use std::collections::{HashMap, HashSet};

    use super::*;

    fn probe(
        platform: Platform,
        env: &[(&str, &str)],
        which: &[(&str, &str)],
        existing: &[&str],
        etc_shells: &str,
    ) -> ShellProbe {
        let env: HashMap<String, String> = env
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect();
        let which: HashMap<String, String> = which
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect();
        let existing: HashSet<String> = existing.iter().map(|file| (*file).to_owned()).collect();
        ShellProbe {
            platform,
            env,
            which: Box::new(move |command| which.get(command).cloned()),
            exists: Box::new(move |file| existing.contains(file)),
            etc_shells: etc_shells.to_owned(),
        }
    }

    #[test]
    fn shell_args_follow_the_executable_name() {
        assert_eq!(
            shell_args(
                Platform::Windows,
                "C:\\Program Files\\PowerShell\\7\\pwsh.exe"
            ),
            ["-NoLogo"]
        );
        assert_eq!(
            shell_args(
                Platform::Windows,
                "C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe"
            ),
            ["-NoLogo"]
        );
        assert_eq!(
            shell_args(Platform::Windows, "C:\\Program Files\\Git\\bin\\bash.exe"),
            ["--login", "-i"]
        );
        assert_eq!(shell_args(Platform::Linux, "/usr/bin/bash"), ["-l"]);
        assert_eq!(shell_args(Platform::MacOs, "/bin/zsh"), ["-l"]);
        assert_eq!(shell_args(Platform::Linux, "/usr/bin/fish"), ["-l"]);
        assert_eq!(shell_args(Platform::Linux, "/bin/sh"), ["-l"]);
        assert_eq!(
            shell_args(Platform::Windows, "C:\\Windows\\System32\\cmd.exe"),
            Vec::<String>::new()
        );
        assert_eq!(
            shell_args(Platform::Windows, "C:\\Windows\\System32\\wsl.exe"),
            Vec::<String>::new()
        );
    }

    #[test]
    fn detect_windows_shells_in_order() {
        let probe = probe(
            Platform::Windows,
            &[
                ("SystemRoot", "C:\\Windows"),
                ("ComSpec", "C:\\Windows\\System32\\cmd.exe"),
            ],
            &[
                ("pwsh.exe", "C:\\Program Files\\PowerShell\\7\\pwsh.exe"),
                ("git.exe", "C:\\Program Files\\Git\\cmd\\git.exe"),
            ],
            &[
                "C:\\Program Files\\PowerShell\\7\\pwsh.exe",
                "C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe",
                "C:\\Windows\\System32\\cmd.exe",
                "C:\\Program Files\\Git\\cmd\\git.exe",
                "C:\\Program Files\\Git\\bin\\bash.exe",
                "C:\\Windows\\System32\\wsl.exe",
            ],
            "",
        );
        let shells = detect_shells(&probe);
        let names: Vec<&str> = shells.iter().map(|shell| shell.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "PowerShell",
                "Windows PowerShell",
                "Command Prompt",
                "Git Bash",
                "WSL"
            ]
        );
        assert_eq!(
            shells[1].path,
            "C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe"
        );
        assert_eq!(shells[3].path, "C:\\Program Files\\Git\\bin\\bash.exe");
    }

    #[test]
    fn detect_windows_uses_path_powershell_and_skips_duplicates() {
        let probe = probe(
            Platform::Windows,
            &[("SystemRoot", "C:\\Windows")],
            &[
                ("pwsh.exe", "C:\\bin\\pwsh.exe"),
                ("powershell.exe", "C:\\BIN\\PWSH.EXE"),
            ],
            &["C:\\bin\\pwsh.exe", "C:\\BIN\\PWSH.EXE"],
            "",
        );
        let shells = detect_shells(&probe);
        assert_eq!(shells.len(), 1);
        assert_eq!(shells[0].name, "PowerShell");
        assert_eq!(shells[0].path, "C:\\bin\\pwsh.exe");
    }

    #[test]
    fn detect_posix_shells_from_etc_shells() {
        let probe = probe(
            Platform::Linux,
            &[],
            &[],
            &["/bin/sh", "/usr/bin/zsh"],
            "/bin/sh\r\n/usr/bin/zsh\n/usr/bin/fish\nnot-a-path\n",
        );
        let shells = detect_shells(&probe);
        let names: Vec<&str> = shells.iter().map(|shell| shell.name.as_str()).collect();
        assert_eq!(names, ["sh", "zsh"]);
        assert_eq!(shells[1].path, "/usr/bin/zsh");
    }

    #[test]
    fn resolve_shell_auto_prefers_pwsh() {
        let probe = probe(
            Platform::Windows,
            &[("SystemRoot", "C:\\Windows")],
            &[("pwsh.exe", "C:\\Program Files\\PowerShell\\7\\pwsh.exe")],
            &["C:\\Program Files\\PowerShell\\7\\pwsh.exe"],
            "",
        );
        let shell = resolve_shell(&probe, None).unwrap();
        assert_eq!(shell.file, "C:\\Program Files\\PowerShell\\7\\pwsh.exe");
        assert_eq!(shell.args, ["-NoLogo"]);
        assert_eq!(shell.name, "pwsh.exe");
    }

    #[test]
    fn resolve_shell_falls_back_to_system_windows_powershell() {
        let probe = probe(
            Platform::Windows,
            &[("SystemRoot", "D:\\Win")],
            &[],
            &["D:\\Win\\System32\\WindowsPowerShell\\v1.0\\powershell.exe"],
            "",
        );
        let shell = resolve_shell(&probe, None).unwrap();
        assert_eq!(
            shell.file,
            "D:\\Win\\System32\\WindowsPowerShell\\v1.0\\powershell.exe"
        );
        assert_eq!(shell.args, ["-NoLogo"]);
        assert_eq!(shell.name, "powershell.exe");
    }

    #[test]
    fn resolve_shell_prefers_the_configured_file() {
        let probe = probe(
            Platform::Linux,
            &[("SHELL", "/bin/zsh")],
            &[],
            &["/opt/custom/bash", "/bin/zsh"],
            "",
        );
        let shell = resolve_shell(&probe, Some("/opt/custom/bash")).unwrap();
        assert_eq!(shell.file, "/opt/custom/bash");
        assert_eq!(shell.args, ["-l"]);
        assert_eq!(shell.name, "bash");
        assert_eq!(resolve_shell(&probe, None).unwrap().file, "/bin/zsh");
    }

    #[test]
    fn resolve_shell_rejects_a_missing_configured_file() {
        let probe = probe(Platform::Linux, &[], &[], &[], "");
        let error = resolve_shell(&probe, Some("/opt/gone/zsh")).unwrap_err();
        assert_eq!(
            error,
            "the terminal shell set in Settings no longer exists: /opt/gone/zsh"
        );
    }

    #[test]
    fn find_shell_matches_case_insensitively_on_windows() {
        let shells = vec![TerminalShellOption {
            name: "PowerShell".to_owned(),
            path: "C:\\PWsh.exe".to_owned(),
        }];
        assert!(find_shell(&shells, Platform::Windows, "c:\\pwsh.EXE").is_some());
        assert!(find_shell(&shells, Platform::Linux, "c:\\pwsh.exe").is_none());
    }

    #[test]
    fn paths_normalize_dot_segments() {
        assert_eq!(
            normalize_path(Platform::Windows, "C:\\Git\\cmd\\..\\bin\\bash.exe"),
            "C:\\Git\\bin\\bash.exe"
        );
        assert_eq!(
            normalize_path(
                Platform::Windows,
                "C:\\Git\\mingw64\\bin\\..\\..\\bin\\bash.exe"
            ),
            "C:\\Git\\bin\\bash.exe"
        );
        assert_eq!(
            normalize_path(Platform::Linux, "/usr/bin/../bin/zsh"),
            "/usr/bin/zsh"
        );
    }

    #[test]
    fn which_in_path_joins_each_directory() {
        let dir =
            std::env::temp_dir().join(format!("omp-studio-shell-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("omp-test-exe");
        std::fs::write(&file, b"").unwrap();
        let mut env = HashMap::new();
        env.insert("PATH".to_owned(), dir.to_string_lossy().into_owned());
        let platform = host_platform();
        assert_eq!(
            which_in_path(platform, &env, "omp-test-exe"),
            Some(file.to_string_lossy().into_owned())
        );
        assert_eq!(which_in_path(platform, &env, "missing-exe"), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
