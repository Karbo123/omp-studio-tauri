// 运行 git / gh / omp：参数数组、不经 shell；输出按字节收（diff 和文件内容不一定是 UTF-8）。
// 和 crate::process 的差别：这里需要区分"PATH 上没有这个命令"（getGitStatus 的类型化结果）、
// stdout 上限（diff 超过 GIT_DIFF_MAX_BYTES 就结束进程）和取消（生成提交信息）。
use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(120);
/// 父进程退出后最多再等这么久收 stdout/stderr（继承管道的孙进程可能把 read 拖住）。
const PIPE_DRAIN_TIMEOUT: Duration = Duration::from_secs(2);
const STDERR_TAIL: usize = 64 * 1024;
pub const DEFAULT_STDOUT_CAP: usize = 64 * 1024 * 1024;

pub struct Output {
    pub code: i32,
    pub stdout: Vec<u8>,
    pub stderr: String,
}

#[derive(Debug)]
pub enum RunError {
    NotFound(String),
    TooLarge,
    TimedOut(String),
    Cancelled,
    Failed(String),
}

impl RunError {
    pub fn message(&self) -> String {
        match self {
            RunError::NotFound(program) => format!("{program} was not found on PATH"),
            RunError::TooLarge => "command output is too large".into(),
            RunError::TimedOut(program) => format!("{program} timed out"),
            RunError::Cancelled => "cancelled".into(),
            RunError::Failed(message) => message.clone(),
        }
    }
}

pub struct RunOptions<'a> {
    pub program: &'a str,
    pub args: Vec<String>,
    pub cwd: Option<&'a str>,
    pub env: Vec<(String, String)>,
    pub input: Option<Vec<u8>>,
    pub timeout: Duration,
    pub stdout_cap: usize,
    pub cancel: Option<&'a AtomicBool>,
}

fn push_tail(buffer: &mut Vec<u8>, chunk: &[u8], limit: usize) {
    buffer.extend_from_slice(chunk);
    if buffer.len() > limit {
        let drop = buffer.len() - limit;
        buffer.drain(..drop);
    }
}

fn terminate(child: &mut std::process::Child) {
    // Windows 上 child.kill() 只杀外壳；git / omp 可能还有子进程，按进程树结束。
    crate::tsp::session::kill_tree(child.id());
    let _ = child.kill();
    let _ = child.wait();
}

/// 脚本路径交给 cmd.exe 时的参数：/s 让 cmd 只剥最外层引号，所以路径要套两层引号，
/// 空格、括号、& 才不会被 cmd 拆开（和 Electron 版的 `windowsVerbatimArguments` 一致）。
fn cmd_script_arg(script: &str) -> String {
    format!("\"\"{script}\"\"")
}

pub fn run(options: RunOptions<'_>) -> Result<Output, RunError> {
    run_with(options, None)
}

/// 只保留 stdout/stderr 末尾 `tail` 字节：输出再多也不失败（setup 脚本的错误信息只要结尾）。
pub fn run_tail(
    program: &str,
    args: Vec<String>,
    cwd: Option<&str>,
    env: Vec<(String, String)>,
    timeout: Duration,
    tail: usize,
) -> Result<Output, RunError> {
    run_with(
        RunOptions {
            program,
            args,
            cwd,
            env,
            input: None,
            timeout,
            stdout_cap: 0,
            cancel: None,
        },
        Some(tail),
    )
}

fn run_with(options: RunOptions<'_>, keep_tail: Option<usize>) -> Result<Output, RunError> {
    crate::startup_gate::spawns_ready();
    let mut command = Command::new(options.program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // cmd /s /c 自己剥一层引号；脚本路径作为 raw arg 传，路径里的空格和括号不会被 Rust 再套一层。
        if options.program.eq_ignore_ascii_case("cmd.exe")
            && options.args.len() >= 4
            && options.args[0] == "/d"
            && options.args[1] == "/s"
            && options.args[2] == "/c"
        {
            command.args(&options.args[..3]);
            command.raw_arg(cmd_script_arg(&options.args[3]));
            if options.args.len() > 4 {
                command.args(&options.args[4..]);
            }
        } else {
            command.args(&options.args);
        }
    }
    #[cfg(not(windows))]
    command.args(&options.args);
    command
        .stdin(if options.input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(cwd) = options.cwd {
        command.current_dir(cwd);
    }
    for (key, value) in &options.env {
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
    let mut child = command.spawn().map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            RunError::NotFound(options.program.to_string())
        } else {
            RunError::Failed(format!("failed to start {}: {error}", options.program))
        }
    })?;
    // 主进程被强杀时由系统回收 git 子进程（正常退出时 handle 随函数结束关闭，进程已退出，无影响）。
    #[cfg(windows)]
    let _job = crate::tsp::session::assign_to_own_job(child.id());

    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let overflow = Arc::new(AtomicBool::new(false));
    let cap = options.stdout_cap;
    let overflow_flag = Arc::clone(&overflow);
    // 输出写在共享缓冲里：父进程退出后如果孙进程还握着管道，至少能拿到已经读到的部分。
    let stdout_bytes = Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
    let (stdout_tx, stdout_rx) = std::sync::mpsc::channel::<()>();
    let stdout_reader = stdout.map(|mut stream| {
        let overflow_flag = Arc::clone(&overflow_flag);
        let sink = Arc::clone(&stdout_bytes);
        std::thread::spawn(move || {
            let mut chunk = [0u8; 8192];
            loop {
                match stream.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(read) => {
                        let mut bytes = sink.lock().unwrap_or_else(|poison| poison.into_inner());
                        if let Some(limit) = keep_tail {
                            push_tail(&mut bytes, &chunk[..read], limit);
                        } else if bytes.len().saturating_add(read) > cap {
                            let room = cap.saturating_sub(bytes.len());
                            bytes.extend_from_slice(&chunk[..room]);
                            overflow_flag.store(true, Ordering::SeqCst);
                            break;
                        } else {
                            bytes.extend_from_slice(&chunk[..read]);
                        }
                    }
                }
            }
            let _ = stdout_tx.send(());
        })
    });
    let stderr_tail = keep_tail.unwrap_or(STDERR_TAIL);
    let stderr_bytes = Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
    let (stderr_tx, stderr_rx) = std::sync::mpsc::channel::<()>();
    let stderr_reader = stderr.map(|mut stream| {
        let sink = Arc::clone(&stderr_bytes);
        std::thread::spawn(move || {
            let mut chunk = [0u8; 8192];
            loop {
                match stream.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(read) => {
                        let mut bytes = sink.lock().unwrap_or_else(|poison| poison.into_inner());
                        push_tail(&mut bytes, &chunk[..read], stderr_tail);
                    }
                }
            }
            let _ = stderr_tx.send(());
        })
    });
    if let Some(input) = options.input {
        if let Some(mut stdin) = child.stdin.take() {
            std::thread::spawn(move || {
                let _ = stdin.write_all(&input);
            });
        }
    }

    let deadline = Instant::now() + options.timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if options
                    .cancel
                    .is_some_and(|flag| flag.load(Ordering::SeqCst))
                {
                    terminate(&mut child);
                    return Err(RunError::Cancelled);
                }
                if overflow.load(Ordering::SeqCst) {
                    terminate(&mut child);
                    return Err(RunError::TooLarge);
                }
                if Instant::now() >= deadline {
                    terminate(&mut child);
                    return Err(RunError::TimedOut(options.program.to_string()));
                }
                std::thread::sleep(Duration::from_millis(15));
            }
            Err(error) => {
                return Err(RunError::Failed(format!(
                    "waiting for {} failed: {error}",
                    options.program
                )))
            }
        }
    };

    // 父进程退出不等于管道关上了：继承管道的子进程（git 钩子、setup 里 start 的后台进程）能把 read 拖住。
    // 最多再等 PIPE_DRAIN_TIMEOUT，拿已经读到的输出——git 命令结束要能被退出链和 UI 看到。
    if stdout_rx.recv_timeout(PIPE_DRAIN_TIMEOUT).is_err() {
        log::warn!(
            "{} left a child holding its stdout; using the output read so far",
            options.program
        );
    }
    if stderr_rx.recv_timeout(PIPE_DRAIN_TIMEOUT).is_err() {
        log::warn!(
            "{} left a child holding its stderr; using the output read so far",
            options.program
        );
    }
    let _ = stdout_reader;
    let _ = stderr_reader;
    let stdout = std::mem::take(
        &mut *stdout_bytes
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()),
    );
    let stderr = std::mem::take(
        &mut *stderr_bytes
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()),
    );
    if overflow.load(Ordering::SeqCst) {
        return Err(RunError::TooLarge);
    }
    Ok(Output {
        code: status.code().unwrap_or(-1),
        stdout,
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
    })
}

pub enum GitError {
    Missing,
    TooLarge,
    Failed(String),
}

impl GitError {
    pub fn message(&self) -> String {
        match self {
            GitError::Missing => "git was not found on PATH".into(),
            GitError::TooLarge => "command output is too large".into(),
            GitError::Failed(message) => message.clone(),
        }
    }
}

fn git_env() -> Vec<(String, String)> {
    vec![
        ("GIT_TERMINAL_PROMPT".into(), "0".into()),
        ("GCM_INTERACTIVE".into(), "never".into()),
        ("GIT_EDITOR".into(), "true".into()),
        ("GIT_OPTIONAL_LOCKS".into(), "0".into()),
        ("LC_ALL".into(), "C".into()),
    ]
}

/// 运行 git，不检查退出码。全局参数：路径不转义、pathspec 按字面。
pub fn git_raw(
    cwd: &str,
    args: &[&str],
    input: Option<Vec<u8>>,
    timeout: Duration,
    stdout_cap: usize,
) -> Result<Output, GitError> {
    let mut all: Vec<String> = vec![
        "-c".into(),
        "core.quotepath=off".into(),
        "--literal-pathspecs".into(),
    ];
    all.extend(args.iter().map(|arg| (*arg).to_string()));
    match run(RunOptions {
        program: "git",
        args: all,
        cwd: Some(cwd),
        env: git_env(),
        input,
        timeout,
        stdout_cap,
        cancel: None,
    }) {
        Ok(output) => Ok(output),
        Err(RunError::NotFound(_)) => Err(GitError::Missing),
        Err(RunError::TooLarge) => Err(GitError::TooLarge),
        Err(error) => Err(GitError::Failed(error.message())),
    }
}

pub fn failure_message(output: &Output) -> String {
    let stderr = output.stderr.trim();
    let message = if !stderr.is_empty() {
        stderr.to_string()
    } else {
        let stdout = String::from_utf8_lossy(&output.stdout);
        let text = stdout.trim();
        if text.is_empty() {
            format!("exit code {}", output.code)
        } else {
            text.to_string()
        }
    };
    message.chars().take(4000).collect()
}

/// 运行 git，非 0 退出返回 stderr（没有则 stdout）的原话。
pub fn git(cwd: &str, args: &[&str]) -> Result<Vec<u8>, GitError> {
    let output = git_raw(cwd, args, None, DEFAULT_TIMEOUT, DEFAULT_STDOUT_CAP)?;
    if output.code != 0 {
        return Err(GitError::Failed(failure_message(&output)));
    }
    Ok(output.stdout)
}

fn strip_one_eol(text: &str) -> &str {
    if let Some(text) = text.strip_suffix("\r\n") {
        text
    } else if let Some(text) = text.strip_suffix('\n') {
        text
    } else {
        text
    }
}

/// 运行 git，返回去掉末尾换行的 UTF-8 文本。
pub fn git_text(cwd: &str, args: &[&str]) -> Result<String, GitError> {
    let bytes = git(cwd, args)?;
    let text = String::from_utf8_lossy(&bytes);
    Ok(strip_one_eol(&text).to_string())
}

#[derive(Debug)]
pub enum RepoLookup {
    GitMissing,
    NotGit,
    Ok { root: String },
}

/// 定位仓库根。目录不存在时 spawn 也会报 ENOENT，会被误认成"没有 git"，所以先确认目录在。
pub fn find_repo(cwd: &str) -> Result<RepoLookup, String> {
    std::fs::metadata(cwd).map_err(|error| error.to_string())?;
    let output = match git_raw(
        cwd,
        &["rev-parse", "--show-toplevel"],
        None,
        DEFAULT_TIMEOUT,
        DEFAULT_STDOUT_CAP,
    ) {
        Ok(output) => output,
        Err(GitError::Missing) => return Ok(RepoLookup::GitMissing),
        Err(error) => return Err(error.message()),
    };
    if output.code == 0 {
        let root = String::from_utf8_lossy(&output.stdout).trim().to_string();
        return Ok(RepoLookup::Ok { root });
    }
    if output.stderr.contains("not a git repository") {
        return Ok(RepoLookup::NotGit);
    }
    Err(failure_message(&output))
}

pub fn require_repo_root(cwd: &str) -> Result<String, String> {
    match find_repo(cwd)? {
        RepoLookup::GitMissing => Err("git was not found on PATH".into()),
        RepoLookup::NotGit => Err("the task directory is not a git repository".into()),
        RepoLookup::Ok { root } => Ok(root),
    }
}

/// 当前分支名；detached HEAD 返回 null。
pub fn current_branch(root: &str) -> Result<Option<String>, String> {
    let output = git_raw(
        root,
        &["symbolic-ref", "--short", "-q", "HEAD"],
        None,
        DEFAULT_TIMEOUT,
        DEFAULT_STDOUT_CAP,
    )
    .map_err(|error| error.message())?;
    if output.code == 0 {
        Ok(Some(
            String::from_utf8_lossy(&output.stdout).trim().to_string(),
        ))
    } else {
        Ok(None)
    }
}

/// 推送用的 remote：分支已配置 remote 就用它；否则只有一个 remote 用它，多个时取 origin；都没有是 null。
pub fn push_remote(root: &str, branch: &str) -> Result<(Option<String>, bool), String> {
    let key = format!("branch.{branch}.remote");
    let configured = git_raw(
        root,
        &["config", "--get", &key],
        None,
        DEFAULT_TIMEOUT,
        DEFAULT_STDOUT_CAP,
    )
    .map_err(|error| error.message())?;
    if configured.code == 0 {
        return Ok((
            Some(
                String::from_utf8_lossy(&configured.stdout)
                    .trim()
                    .to_string(),
            ),
            true,
        ));
    }
    let text = git_text(root, &["remote"]).map_err(|error| error.message())?;
    let remotes: Vec<&str> = text.split('\n').filter(|line| !line.is_empty()).collect();
    let remote = if remotes.len() == 1 {
        Some(remotes[0].to_string())
    } else if remotes.contains(&"origin") {
        Some("origin".to_string())
    } else {
        None
    };
    Ok((remote, false))
}

/// HEAD 是否指向一个提交（新仓库还没有任何提交时为 false）。
pub fn has_commits(root: &str) -> Result<bool, String> {
    let output = git_raw(
        root,
        &["rev-parse", "--verify", "-q", "HEAD"],
        None,
        DEFAULT_TIMEOUT,
        DEFAULT_STDOUT_CAP,
    )
    .map_err(|error| error.message())?;
    Ok(output.code == 0)
}

pub fn head_commit(root: &str) -> Result<String, String> {
    git_text(root, &["rev-parse", "HEAD"]).map_err(|error| error.message())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wraps_cmd_scripts_in_two_quote_layers() {
        assert_eq!(
            cmd_script_arg(r"C:\repo with space (1)\setup.cmd"),
            "\"\"C:\\repo with space (1)\\setup.cmd\"\""
        );
    }

    #[test]
    fn strips_one_trailing_newline() {
        assert_eq!(strip_one_eol("main\n"), "main");
        assert_eq!(strip_one_eol("main\r\n"), "main");
        assert_eq!(strip_one_eol("main"), "main");
        assert_eq!(strip_one_eol("a\n\n"), "a\n");
    }

    #[cfg(windows)]
    #[test]
    fn returns_when_a_grandchild_keeps_the_pipe_open() {
        // Start-Process -NoNewWindow 让 ping 继承 stdout/stderr 继续跑；没有限时收尾时这里会等 ping 自己结束。
        // 子进程跑 120 秒，断言只等 25 秒：CI 冷启动 powershell 本身可能十几秒，30 秒的 ping 余量不够。
        let started = Instant::now();
        let output = run_with(
            RunOptions {
                program: "powershell",
                args: vec![
                    "-NoProfile".into(),
                    "-Command".into(),
                    "Write-Output 'parent-done'; Start-Process -NoNewWindow ping -ArgumentList '-n','120','127.0.0.1'; exit 0"
                        .into(),
                ],
                cwd: None,
                env: Vec::new(),
                input: None,
                timeout: Duration::from_secs(120),
                stdout_cap: DEFAULT_STDOUT_CAP,
                cancel: None,
            },
            None,
        )
        .unwrap();
        assert_eq!(output.code, 0);
        // 限时收尾不是"放弃输出"：父进程退出前写的内容仍要带回来。
        assert!(
            String::from_utf8_lossy(&output.stdout).contains("parent-done"),
            "stdout collected before the drain timeout was lost: {:?}",
            String::from_utf8_lossy(&output.stdout)
        );
        assert!(
            started.elapsed() < Duration::from_secs(25),
            "the pipe drain waited for the grandchild: {:?}",
            started.elapsed()
        );
    }
}
