// 起子进程并收集输出：git、omp CLI、系统命令共用。Windows 上不弹控制台窗口；超时后结束进程。
use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub struct CommandOutput {
    pub code: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl CommandOutput {
    pub fn stdout_text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    pub fn stderr_text(&self) -> String {
        String::from_utf8_lossy(&self.stderr).into_owned()
    }
}

pub struct CommandSpec<'a> {
    pub program: &'a str,
    pub args: Vec<String>,
    pub cwd: Option<&'a str>,
    pub env: Vec<(String, String)>,
    pub input: Option<Vec<u8>>,
    pub timeout: Duration,
}

impl<'a> CommandSpec<'a> {
    pub fn new(program: &'a str, args: Vec<String>) -> Self {
        Self {
            program,
            args,
            cwd: None,
            env: Vec::new(),
            input: None,
            timeout: Duration::from_secs(30),
        }
    }
}

pub fn run(spec: CommandSpec<'_>) -> Result<CommandOutput, String> {
    crate::startup_gate::spawns_ready();
    let mut command = Command::new(spec.program);
    command
        .args(&spec.args)
        .stdin(if spec.input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(cwd) = spec.cwd {
        command.current_dir(cwd);
    }
    for (key, value) in &spec.env {
        command.env(key, value);
    }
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
        .map_err(|error| format!("failed to start {}: {error}", spec.program))?;
    // 一次性命令（omp config、更新检查、版本探测等）也放进 Job：studio 崩溃时系统回收子进程。
    let child_pid = child.id();
    #[cfg(windows)]
    let job = crate::tsp::session::assign_to_own_job(child_pid);
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let stdout_reader = stdout.map(|mut stream| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = stream.read_to_end(&mut bytes);
            bytes
        })
    });
    let stderr_reader = stderr.map(|mut stream| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = stream.read_to_end(&mut bytes);
            bytes
        })
    });
    if let Some(input) = spec.input {
        if let Some(mut stdin) = child.stdin.take() {
            std::thread::spawn(move || {
                let _ = stdin.write_all(&input);
            });
        }
    }
    let deadline = Instant::now() + spec.timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if Instant::now() >= deadline {
                    // 超时不能只杀根：继承 stdout/stderr 的后代会把管道一直占着。
                    terminate_tree(child_pid);
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!(
                        "{} timed out after {:?}",
                        spec.program, spec.timeout
                    ));
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(error) => return Err(format!("waiting for {} failed: {error}", spec.program)),
        }
    };
    // 根进程退出后，后代仍可能占着管道；给收尾一个统一的 2 秒期限。
    let drain_deadline = Instant::now() + Duration::from_secs(2);
    let (stdout, stdout_held) = join_reader(stdout_reader, drain_deadline);
    let (stderr, stderr_held) = join_reader(stderr_reader, drain_deadline);
    if stdout_held || stderr_held {
        // Windows 的 Job 关闭会结束仍在组里的后代；Unix 再按进程树补一次。
        #[cfg(windows)]
        drop(job);
        terminate_tree(child_pid);
    }
    Ok(CommandOutput {
        code: status.code().unwrap_or(-1),
        stdout,
        stderr,
    })
}

/// 跑一条命令，要求退出码为 0；失败时把 stderr 当错误信息（git / omp 的原话）。
pub fn run_ok(spec: CommandSpec<'_>) -> Result<CommandOutput, String> {
    let output = run(spec)?;
    if output.code != 0 {
        let message = output.stderr_text().trim().to_string();
        let message = if message.is_empty() {
            format!("command failed with exit code {}", output.code)
        } else {
            message
        };
        return Err(message);
    }
    Ok(output)
}

/// 进程还在不在。
/// Windows 上还要问退出码：PID 会被复用，只 OpenProcess 成功不足以说明原进程还在。
#[cfg(windows)]
pub fn process_alive(pid: u32) -> bool {
    use windows::Win32::Foundation::{
        CloseHandle, GetLastError, ERROR_ACCESS_DENIED, STILL_ACTIVE,
    };
    use windows::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    match unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) } {
        Ok(handle) => {
            let mut code = 0u32;
            let ok = unsafe { GetExitCodeProcess(handle, &mut code) };
            let _ = unsafe { CloseHandle(handle) };
            ok.is_ok() && code == STILL_ACTIVE.0 as u32
        }
        // ERROR_ACCESS_DENIED 也说明进程还在（有些系统进程只让问到这一步）。
        Err(_) => (unsafe { GetLastError() }) == ERROR_ACCESS_DENIED,
    }
}

/// 进程还在不在：`kill(pid, 0)`；EPERM = 进程在但没权限发信号，也算活着。
#[cfg(unix)]
pub fn process_alive(pid: u32) -> bool {
    if pid == 0 || pid > i32::MAX as u32 {
        return false;
    }
    if unsafe { libc::kill(pid as libc::pid_t, 0) } == 0 {
        return true;
    }
    std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

#[cfg(not(any(windows, unix)))]
pub fn process_alive(_pid: u32) -> bool {
    false
}

/// POSIX 看门狗：主进程被强杀时结束 omp 的进程组和组里进程的后代（对应 Windows 的 Job Object）。
/// 主进程正常退出时由 Drop 收掉，不会误杀可能被复用的 pid。
#[cfg(unix)]
pub fn start_watchdog(pgid: u32) -> Option<()> {
    if pgid <= 1 {
        return None;
    }
    // 参数全是整数，不拼用户输入；脚本和参考版 platform/posix/watchdog.ts 一致。
    const SCRIPT: &str = r#"seen=0; miss=0
while kill -s 0 "$1" 2>/dev/null; do
  if kill -s 0 -- "-$2" 2>/dev/null; then
    seen=1
  else
    [ "$seen" = 1 ] && exit 0
    miss=$((miss + 1))
    [ "$miss" -ge 5 ] && exit 0
  fi
  sleep 1
done
kill -s STOP -- "-$2" 2>/dev/null
tree=$(ps -A -o pid=,ppid=,pgid= | awk -v group="$2" '
  { pid[NR] = $1; parent[NR] = $2; if ($3 == group) keep[$1] = 1 }
  END {
    do {
      added = 0
      for (i = 1; i <= NR; i++) if (!(pid[i] in keep) && (parent[i] in keep)) { keep[pid[i]] = 1; added = 1 }
    } while (added)
    for (p in keep) if (p + 0 > 1) print p
  }')
kill -s KILL -- "-$2" 2>/dev/null
for p in $tree; do kill -s KILL "$p" 2>/dev/null; done
exit 0
"#;
    use std::os::unix::process::CommandExt;
    match std::process::Command::new("/bin/sh")
        .args([
            "-c",
            SCRIPT,
            "omp-studio-watchdog",
            &std::process::id().to_string(),
            &pgid.to_string(),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
    {
        // 看门狗按主进程 pid / 进程组收尾；这里保留并回收 Child，避免长时间运行积累僵尸进程。
        Ok(mut child) => {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            Some(())
        }
        Err(error) => {
            log::warn!("watchdog: failed to run: {error}");
            None
        }
    }
}

/// Windows 的进程树清理：绝对路径的系统 taskkill、隐藏窗口、最多等 5 秒。
/// 不能依赖 PATH（启动门/登录 shell 会改它），也不能无界等待清理助手。
#[cfg(windows)]
fn windows_kill_tree(pid: u32) {
    use std::os::windows::process::CommandExt;
    use std::process::Stdio;
    if pid == 0 {
        return;
    }
    let program = std::env::var_os("SystemRoot")
        .map(|root| {
            std::path::PathBuf::from(root)
                .join("System32")
                .join("taskkill.exe")
        })
        .filter(|path| path.is_file())
        .unwrap_or_else(|| std::path::PathBuf::from("taskkill.exe"));
    let mut helper = match std::process::Command::new(program)
        .args(["/T", "/F", "/PID", &pid.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(0x0800_0000)
        .spawn()
    {
        Ok(helper) => helper,
        Err(error) => {
            log::warn!("taskkill could not be started for pid {pid}: {error}");
            return;
        }
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        match helper.try_wait() {
            Ok(Some(_)) => return,
            Ok(None) => {}
            Err(_) => return,
        }
        if std::time::Instant::now() >= deadline {
            log::warn!("taskkill for pid {pid} did not finish in 5s; abandoning the helper");
            let _ = helper.kill();
            let _ = helper.wait();
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// 有界的进程树清理：Windows 走系统 taskkill + 5 秒上限；Unix 保持调用方的 ps + SIGKILL 实现。
pub fn kill_tree_bounded(pid: u32) {
    #[cfg(windows)]
    windows_kill_tree(pid);
    #[cfg(not(windows))]
    let _ = pid;
}

/// 结束整棵进程树（两个平台都用各自已有的实现）。
pub fn terminate_tree(pid: u32) {
    #[cfg(windows)]
    windows_kill_tree(pid);
    #[cfg(unix)]
    crate::tsp::session::kill_tree(pid);
    #[cfg(not(any(windows, unix)))]
    let _ = pid;
}

/// 等读者线程，最多到截止时间；管道仍被后代持有时放弃尾部，不能无界 join。
pub(crate) fn join_reader(
    handle: Option<std::thread::JoinHandle<Vec<u8>>>,
    deadline: Instant,
) -> (Vec<u8>, bool) {
    let Some(handle) = handle else {
        return (Vec::new(), false);
    };
    while !handle.is_finished() {
        if Instant::now() >= deadline {
            log::warn!("a child process kept its output pipe open; dropping the unread tail");
            return (Vec::new(), true);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    (handle.join().unwrap_or_default(), false)
}

/// 启动本进程的父进程 PID（测试隔离的 orphan guard 用）。
#[cfg(windows)]
pub fn parent_process_id() -> Option<u32> {
    use windows::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).ok()?;
        if snapshot == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let own = std::process::id();
        let mut parent = None;
        let mut current = Process32FirstW(snapshot, &mut entry).is_ok();
        while current {
            if entry.th32ProcessID == own {
                parent = Some(entry.th32ParentProcessID);
                break;
            }
            current = Process32NextW(snapshot, &mut entry).is_ok();
        }
        let _ = CloseHandle(snapshot);
        parent.filter(|pid| *pid != 0)
    }
}

#[cfg(unix)]
pub fn parent_process_id() -> Option<u32> {
    let pid = unsafe { libc::getppid() };
    (pid > 0).then_some(pid as u32)
}

#[cfg(not(any(windows, unix)))]
pub fn parent_process_id() -> Option<u32> {
    None
}
