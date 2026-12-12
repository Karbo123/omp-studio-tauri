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
    let mut child = command
        .spawn()
        .map_err(|error| format!("failed to start {}: {error}", spec.program))?;
    // 一次性命令（omp config、更新检查、版本探测等）也放进 Job：studio 崩溃时系统回收子进程。
    #[cfg(windows)]
    let _job = crate::tsp::session::assign_to_own_job(child.id());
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
    let stdout = stdout_reader
        .and_then(|reader| reader.join().ok())
        .unwrap_or_default();
    let stderr = stderr_reader
        .and_then(|reader| reader.join().ok())
        .unwrap_or_default();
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
