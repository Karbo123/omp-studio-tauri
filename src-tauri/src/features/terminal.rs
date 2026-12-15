// 内置终端：每个标签键（`<任务 id 或草稿键>\u001f<标签 id>`）一个 pty，重新打开时复用还活着的那个；
// 同一任务 / 草稿可以开多个标签，按基础键解析 cwd，归档 / 结束 / 交接时整组处理。
// 和 Electron 版 src/main/terminal/terminal-manager.ts + runtime.ts 对齐：输出进有界 backlog、按 16ms 合批发
// terminalData、隐藏面板只退订不杀进程、close 先 taskkill 整棵树再 pty.kill；每个 shell 放进自己的 Job Object。
// cwd 由主进程按键解析（任务的有效目录，或草稿的项目目录 / chats 目录），渲染进程不传路径。
mod backlog;
mod batcher;
mod input;
mod shell;

use std::collections::HashMap;
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};
use serde_json::{json, Value};
use tauri::AppHandle;

use crate::events;
use crate::state::AppState;

use backlog::{Backlog, Utf8Stream};
use batcher::Batcher;
use shell::ShellChoice;

const BACKLOG_CHARS: usize = 256 * 1024;
/// taskkill 之后等退出事件多久；到点还没退出才 `pty.kill()`。
const KILL_GRACE: Duration = Duration::from_millis(2_000);
/// shell 退出后等读线程把最后一段输出读完的时间。
const READER_GRACE: Duration = Duration::from_millis(500);
const EXIT_POLL: Duration = Duration::from_millis(50);
const SHUTDOWN_POLL: Duration = Duration::from_millis(100);

#[cfg(windows)]
type Job = crate::tsp::session::JobHandle;
#[cfg(not(windows))]
type Job = ();

fn assign_job(pid: u32) -> Option<Job> {
    crate::tsp::session::assign_to_own_job(pid)
}

/// 读线程写 backlog / 入批，和 open 取快照 + 重新订阅要串行，否则复用时可能重复或漏掉一段输出。
struct OutputSink {
    backlog: Mutex<Backlog>,
    lock: Mutex<()>,
    batcher: Batcher,
    reader_done: AtomicBool,
}

impl OutputSink {
    fn deliver(&self, data: &str) {
        if data.is_empty() {
            return;
        }
        let _guard = self.lock.lock();
        self.backlog.lock().append(data);
        self.batcher.push(data);
    }

    /// 复用还活着的终端：丢掉还没发出去的批次（已经在 backlog 里），重新订阅，返回回放缓冲。
    fn reopen(&self) -> String {
        let _guard = self.lock.lock();
        self.batcher.discard();
        self.batcher.set_subscribed(true);
        self.backlog.lock().snapshot()
    }
}

struct Session {
    app: AppHandle,
    /// 当前的键：草稿的终端交给任务后会变，事件出口读这个。
    key: Arc<Mutex<String>>,
    pid: u32,
    cwd: String,
    shell: String,
    writer: Mutex<Box<dyn Write + Send>>,
    master: Mutex<Box<dyn MasterPty + Send>>,
    child: Arc<Mutex<Box<dyn Child + Send + Sync>>>,
    out: Arc<OutputSink>,
    /// 关 shell 的 Job 句柄；没放进 Job 时是空操作。
    job: Mutex<Option<Job>>,
}

impl Session {
    fn reopen(&self, cols: u16, rows: u16) -> Value {
        let backlog = self.out.reopen();
        self.resize(cols, rows);
        json!({
            "cwd": self.cwd,
            "shell": self.shell,
            "reopened": true,
            "backlog": backlog,
        })
    }

    fn write(&self, data: &str) {
        let mut writer = self.writer.lock();
        if let Err(error) = writer.write_all(data.as_bytes()) {
            log::warn!("terminal: write failed: {error}");
        }
    }

    fn resize(&self, cols: u16, rows: u16) {
        let master = self.master.lock();
        if let Err(error) = master.resize(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        }) {
            // shell 刚好退出的瞬间 resize 会失败；退出事件随后就到，这里只记一笔。
            log::warn!("terminal: resize failed: {error}");
        }
    }

    fn start_io(
        self: &Arc<Self>,
        reader: Box<dyn Read + Send>,
        manager: Weak<Mutex<TerminalManager>>,
    ) {
        let out = Arc::clone(&self.out);
        std::thread::spawn(move || read_output(reader, out));
        let weak = Arc::downgrade(self);
        let child = Arc::clone(&self.child);
        std::thread::spawn(move || watch_exit(child, weak, manager));
    }

    fn release_job(&self) {
        drop(self.job.lock().take());
    }

    /// 结束整棵进程树；不发 terminalExit（调用方就是发起者，已经知道）。返回时进程树已经结束。
    fn shutdown(&self) {
        self.out.batcher.stop();
        // Windows: 终端 shell 里启动的 omp 共享 daemon 会脱离 Job（BREAKAWAY_OK），
        // 这里只结束本终端 Job 里的进程，避免 taskkill /T 按 PPID 误杀共享 daemon。
        #[cfg(windows)]
        let job_terminated = self.job.lock().as_ref().is_some_and(|job| job.terminate());
        #[cfg(not(windows))]
        let job_terminated = false;
        if !job_terminated {
            crate::tsp::session::kill_tree(self.pid);
        }
        let deadline = Instant::now() + KILL_GRACE;
        loop {
            let exited = {
                let mut child = self.child.lock();
                !matches!(child.try_wait(), Ok(None))
            };
            if exited || Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        // 退出之后再 kill：没被 taskkill 结束的（树没杀掉）由它结束，退出线程的句柄也在这里释放。
        {
            let mut child = self.child.lock();
            let _ = child.kill();
        }
        self.release_job();
    }
}

/// 终端的标签键格式和渲染进程 `src/shared/ipc.ts` 的 `terminalSlotKey` 一致。
const SLOT_SEP: char = '\u{1f}';

fn slot_base(key: &str) -> &str {
    key.rsplit_once(SLOT_SEP).map_or(key, |(base, _)| base)
}

fn rekey_slot_key(key: &str, to_base: &str) -> String {
    match key.rsplit_once(SLOT_SEP) {
        Some((_, tab)) => format!("{to_base}{SLOT_SEP}{tab}"),
        None => to_base.to_owned(),
    }
}

/// 从管理器里摘掉一个基础键下的全部终端标签（任务归档 / 退出 / 草稿清理用）；调用方释放锁后再 shutdown。
fn take_base_sessions(manager: &mut TerminalManager, base: &str) -> Vec<Arc<Session>> {
    let keys: Vec<String> = manager
        .entries
        .keys()
        .filter(|key| slot_base(key) == base)
        .cloned()
        .collect();
    keys.into_iter()
        .filter_map(|key| manager.entries.remove(&key))
        .collect()
}

#[derive(Default)]
struct TerminalManager {
    entries: HashMap<String, Arc<Session>>,
    /// closeAll 之后（应用在退出）：不再起新的 shell，否则它不在 closeAll 等的那批里，成为孤儿。
    closed: bool,
}

impl TerminalManager {
    fn remove_session(&mut self, target: &Arc<Session>) -> Option<String> {
        let key = self
            .entries
            .iter()
            .find(|(_, entry)| Arc::ptr_eq(entry, target))
            .map(|(key, _)| key.clone())?;
        self.entries.remove(&key);
        Some(key)
    }

    /// 草稿建出任务后把草稿的全部终端标签交给任务：同一个 shell、同一份 backlog，标签后缀保持不变。
    /// 草稿没有终端、或任务已有同名标签时什么也不动，返回 false。
    fn rekey(&mut self, from: &str, to: &str) -> bool {
        let moves: Vec<(String, String)> = self
            .entries
            .keys()
            .filter(|key| slot_base(key) == from)
            .map(|key| (key.clone(), rekey_slot_key(key, to)))
            .collect();
        if moves.is_empty() {
            return false;
        }
        if moves
            .iter()
            .any(|(old, new)| old != new && self.entries.contains_key(new))
        {
            return false;
        }
        for (old, new) in moves {
            let Some(session) = self.entries.remove(&old) else {
                continue;
            };
            // 还没发出去的输出以旧键发出去，渲染进程还在旧键上订阅。
            session.out.batcher.flush();
            *session.key.lock() = new.clone();
            self.entries.insert(new, session);
        }
        true
    }

    fn drain(&mut self) -> Vec<Arc<Session>> {
        self.closed = true;
        self.entries.drain().map(|(_, session)| session).collect()
    }
}

static MANAGER: OnceLock<Arc<Mutex<TerminalManager>>> = OnceLock::new();

fn manager(state: &AppState) -> Arc<Mutex<TerminalManager>> {
    MANAGER
        .get_or_init(|| {
            let manager = Arc::new(Mutex::new(TerminalManager::default()));
            let shutting_down = Arc::clone(&state.shutting_down);
            let weak = Arc::downgrade(&manager);
            // 退出路径：RunEvent::ExitRequested 把 shutting_down 置真，这里结束所有终端。
            // 主进程被强杀时由每个 shell 自己的 Job Object 兜底。
            std::thread::spawn(move || {
                while !shutting_down.load(Ordering::SeqCst) {
                    std::thread::sleep(SHUTDOWN_POLL);
                }
                let Some(manager) = weak.upgrade() else {
                    return;
                };
                let sessions = manager.lock().drain();
                for session in sessions {
                    session.shutdown();
                }
            });
            manager
        })
        .clone()
}

fn read_output(mut reader: Box<dyn Read + Send>, out: Arc<OutputSink>) {
    let mut decoder = Utf8Stream::new();
    let mut buffer = [0u8; 16 * 1024];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(length) => {
                let text = decoder.push(&buffer[..length]);
                out.deliver(&text);
            }
            Err(error) => {
                log::debug!("terminal reader stopped: {error}");
                break;
            }
        }
    }
    let tail = decoder.finish();
    out.deliver(&tail);
    out.reader_done.store(true, Ordering::SeqCst);
}

fn watch_exit(
    child: Arc<Mutex<Box<dyn Child + Send + Sync>>>,
    weak: Weak<Session>,
    manager: Weak<Mutex<TerminalManager>>,
) {
    let exit_code = loop {
        std::thread::sleep(EXIT_POLL);
        let mut guard = child.lock();
        match guard.try_wait() {
            Ok(Some(status)) => break i64::from(status.exit_code()),
            Ok(None) => {}
            Err(error) => {
                log::warn!("terminal: waiting for the shell failed: {error}");
                break 0;
            }
        }
    };
    let Some(session) = weak.upgrade() else {
        return;
    };
    let Some(manager) = manager.upgrade() else {
        session.out.batcher.stop();
        return;
    };
    // 主动 close 时已经摘掉并从表里删了：这里不处理。
    if !manager
        .lock()
        .entries
        .values()
        .any(|entry| Arc::ptr_eq(entry, &session))
    {
        session.out.batcher.stop();
        return;
    }
    // shell 退出后读线程可能还有最后一段输出（exit 的提示等）：等它读完再发退出事件。
    let deadline = Instant::now() + READER_GRACE;
    while !session.out.reader_done.load(Ordering::SeqCst) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    session.out.batcher.flush();
    session.out.batcher.stop();
    let key = manager.lock().remove_session(&session);
    session.release_job();
    if let Some(key) = key {
        events::emit(
            &session.app,
            "terminalExit",
            json!({ "key": key, "exitCode": exit_code }),
        );
    }
}

fn spawn_session(
    app: &AppHandle,
    key: &str,
    cwd: &str,
    shell: &ShellChoice,
    cols: u16,
    rows: u16,
    managed_bin: Option<&std::path::Path>,
) -> Result<(Arc<Session>, Box<dyn Read + Send>), String> {
    let pair = native_pty_system()
        .openpty(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        })
        .map_err(|error| format!("openpty failed: {error}"))?;
    let mut command = CommandBuilder::new(&shell.file);
    command.args(&shell.args);
    command.cwd(cwd);
    command.env("TERM", "xterm-256color");
    command.env("COLORTERM", "truecolor");
    // 自管 omp 的 bin 前置：终端里敲 `omp` 和 omp-studio 用的是同一个。
    if let Some(bin) = managed_bin {
        let current = std::env::var_os("PATH")
            .or_else(|| std::env::var_os("Path"))
            .unwrap_or_default();
        let joined = std::env::join_paths(
            std::iter::once(bin.to_path_buf()).chain(std::env::split_paths(&current)),
        );
        if let Ok(value) = joined {
            command.env("PATH", value);
        }
    }
    crate::startup_gate::spawns_ready();
    let mut child = pair
        .slave
        .spawn_command(command)
        .map_err(|error| format!("spawn {} failed: {error}", shell.name))?;
    let pid = child.process_id().unwrap_or_default();
    let job = assign_job(pid);
    #[cfg(windows)]
    if job.is_none() {
        log::warn!("terminal: could not assign the shell to the job object");
    }
    drop(pair.slave);
    let reader = match pair.master.try_clone_reader() {
        Ok(reader) => reader,
        Err(error) => {
            let _ = child.kill();
            return Err(format!("pty reader failed: {error}"));
        }
    };
    let writer = match pair.master.take_writer() {
        Ok(writer) => writer,
        Err(error) => {
            let _ = child.kill();
            return Err(format!("pty writer failed: {error}"));
        }
    };
    log::info!("terminal spawned: {} in {cwd}", shell.name);
    let key = Arc::new(Mutex::new(key.to_owned()));
    let out = Arc::new(OutputSink {
        backlog: Mutex::new(Backlog::new(BACKLOG_CHARS)),
        lock: Mutex::new(()),
        batcher: Batcher::new(app.clone(), Arc::clone(&key)),
        reader_done: AtomicBool::new(false),
    });
    let session = Arc::new(Session {
        app: app.clone(),
        key,
        pid,
        cwd: cwd.to_owned(),
        shell: shell.name.clone(),
        writer: Mutex::new(writer),
        master: Mutex::new(pair.master),
        child: Arc::new(Mutex::new(child)),
        out,
        job: Mutex::new(job),
    });
    Ok((session, reader))
}

/// 草稿键 `new:<projectId|chats>` → 项目 id（`chats` 即无项目，内层 None）；任务键返回外层 None。
fn draft_project(key: &str) -> Option<Option<&str>> {
    key.strip_prefix("new:")
        .map(|rest| if rest == "chats" { None } else { Some(rest) })
}

/// 任务的有效目录（worktree 根或项目目录），草稿的项目目录，无项目的草稿用 chats 目录（现建）。
fn resolve_cwd(state: &AppState, key: &str) -> Result<String, String> {
    if let Some(project) = draft_project(key) {
        if let Some(project_id) = project {
            let pool = state
                .pool
                .get()
                .ok_or_else(|| "task pool is not ready".to_owned())?;
            return pool
                .list_projects()
                .into_iter()
                .find(|candidate| candidate.id == project_id)
                .map(|candidate| candidate.path)
                .ok_or_else(|| format!("unknown project {project_id}"));
        }
        std::fs::create_dir_all(&state.paths.chats_dir).map_err(|error| error.to_string())?;
        return Ok(state.paths.chats_dir.to_string_lossy().into_owned());
    }
    state
        .pool
        .get()
        .ok_or_else(|| "task pool is not ready".to_owned())?
        .task_cwd(key)
}

/// 自管 omp 的 bin 目录：只有 omp 来自 studio 自管时才前置（用户自己 PATH 上的 omp 不碰）。
fn terminal_managed_bin(state: &AppState) -> Option<std::path::PathBuf> {
    let status = state.omp.read();
    if status.get("state").and_then(Value::as_str) != Some("ready") {
        return None;
    }
    let kind = status
        .get("source")
        .and_then(|source| source.get("kind"))
        .and_then(Value::as_str);
    if kind != Some("studio_managed") {
        return None;
    }
    Some(crate::features::omp_manager::managed_root(state).join("bin"))
}

fn open_terminal(app: &AppHandle, state: &AppState, args: &[Value]) -> Result<Value, String> {
    let key = input::terminal_key(args.first().unwrap_or(&Value::Null))?;
    let (cols, rows) = input::size(
        args.get(1).unwrap_or(&Value::Null),
        args.get(2).unwrap_or(&Value::Null),
    )?;
    let manager = manager(state);
    {
        let guard = manager.lock();
        if guard.closed || state.shutting_down.load(Ordering::SeqCst) {
            return Err("the app is shutting down".to_owned());
        }
        if let Some(session) = guard.entries.get(&key).cloned() {
            drop(guard);
            return Ok(session.reopen(cols, rows));
        }
    }
    let cwd = resolve_cwd(state, slot_base(&key))?;
    if !std::path::Path::new(&cwd).is_dir() {
        return Err(
            "the task directory no longer exists, so a terminal cannot be opened there".to_owned(),
        );
    }
    // 每次开终端时读设置：改了 shell 只影响之后新开的终端。
    let probe = shell::host_probe();
    let shell = shell::resolve_shell(&probe, state.settings.get().terminal_shell.as_deref())?;
    let managed_bin = terminal_managed_bin(state);
    // 持锁起 shell：同一个键并发的 open 共用一次 spawn。
    let mut guard = manager.lock();
    if guard.closed || state.shutting_down.load(Ordering::SeqCst) {
        return Err("the app is shutting down".to_owned());
    }
    if let Some(session) = guard.entries.get(&key).cloned() {
        drop(guard);
        return Ok(session.reopen(cols, rows));
    }
    let (session, reader) =
        spawn_session(app, &key, &cwd, &shell, cols, rows, managed_bin.as_deref())?;
    guard.entries.insert(key, Arc::clone(&session));
    session.start_io(reader, Arc::downgrade(&manager));
    drop(guard);
    Ok(json!({
        "cwd": cwd,
        "shell": shell.name,
        "reopened": false,
        "backlog": "",
    }))
}

fn write_terminal(state: &AppState, args: &[Value]) -> Result<Value, String> {
    let key = input::terminal_key(args.first().unwrap_or(&Value::Null))?;
    let data = input::input(args.get(1).unwrap_or(&Value::Null))?;
    let manager = manager(state);
    let session = manager.lock().entries.get(&key).cloned();
    if let Some(session) = session {
        session.write(&data);
    }
    Ok(Value::Null)
}

fn resize_terminal(state: &AppState, args: &[Value]) -> Result<Value, String> {
    let (cols, rows) = input::size(
        args.get(1).unwrap_or(&Value::Null),
        args.get(2).unwrap_or(&Value::Null),
    )?;
    let key = input::terminal_key(args.first().unwrap_or(&Value::Null))?;
    let manager = manager(state);
    let session = manager.lock().entries.get(&key).cloned();
    if let Some(session) = session {
        session.resize(cols, rows);
    }
    Ok(Value::Null)
}

fn unsubscribe_terminal(state: &AppState, args: &[Value]) -> Result<Value, String> {
    let key = input::terminal_key(args.first().unwrap_or(&Value::Null))?;
    let manager = manager(state);
    let session = manager.lock().entries.get(&key).cloned();
    if let Some(session) = session {
        session.out.batcher.set_subscribed(false);
    }
    Ok(Value::Null)
}

fn close_terminal(state: &AppState, args: &[Value]) -> Result<Value, String> {
    let key = input::terminal_key(args.first().unwrap_or(&Value::Null))?;
    let manager = manager(state);
    let removed = {
        let mut guard = manager.lock();
        if let Some(session) = guard.entries.remove(&key) {
            vec![session]
        } else {
            take_base_sessions(&mut guard, &key)
        }
    };
    for session in removed {
        session.shutdown();
    }
    Ok(Value::Null)
}

fn rekey_terminal(state: &AppState, args: &[Value]) -> Result<Value, String> {
    let from = input::draft_key(args.first().unwrap_or(&Value::Null))?;
    let to = input::task_id(args.get(1).unwrap_or(&Value::Null))?;
    let manager = manager(state);
    let rekeyed = manager.lock().rekey(&from, &to);
    Ok(json!(rekeyed))
}

fn list_terminal_shells() -> Result<Value, String> {
    let shells = shell::detect_shells(&shell::host_probe());
    serde_json::to_value(shells).map_err(|error| error.to_string())
}

fn set_terminal_shell(app: &AppHandle, state: &AppState, args: &[Value]) -> Result<Value, String> {
    let value = args
        .first()
        .ok_or_else(|| "terminal shell 必须是字符串".to_owned())?;
    let next = if value.is_null() {
        state
            .settings
            .update_fields(|settings| settings.terminal_shell = None)
    } else {
        let wanted = input::shell_path(value)?;
        let shells = shell::detect_shells(&shell::host_probe());
        let option = shell::find_shell(&shells, shell::host_platform(), &wanted)
            .ok_or_else(|| "terminal shell 不在本机检测到的列表里".to_owned())?;
        let path = option.path.clone();
        state
            .settings
            .update_fields(|settings| settings.terminal_shell = Some(path))
    };
    events::emit_settings(app, &next);
    Ok(Value::Null)
}

fn choose_terminal_shell(app: &AppHandle, state: &AppState) -> Result<Value, String> {
    use tauri_plugin_dialog::DialogExt;
    let builder = app.dialog().file();
    #[cfg(windows)]
    let builder = builder.add_filter("Programs", &["exe"]);
    let Some(file) = builder.blocking_pick_file() else {
        return Ok(json!(false));
    };
    let path = file.into_path().map_err(|error| error.to_string())?;
    if !path.is_absolute() || !path.is_file() {
        return Err("terminal shell must be an existing absolute path".to_owned());
    }
    let next = state.settings.update_fields(|settings| {
        settings.terminal_shell = Some(path.to_string_lossy().into_owned())
    });
    events::emit_settings(app, &next);
    Ok(json!(true))
}

/// 任务归档 / 删除任务 / 丢弃 worktree 前结束该任务的终端（进程占着目录，Windows 上删不掉）。
/// 任务池在 archive / delete / dispose runner 三处调用（pool.rs），退出链的 close_all 另外兜底。
pub fn close_task_terminal(key: &str) {
    let Some(manager) = MANAGER.get() else { return };
    let removed = {
        let mut guard = manager.lock();
        take_base_sessions(&mut guard, key)
    };
    for session in removed {
        session.shutdown();
    }
}

pub fn dispatch(
    app: &AppHandle,
    state: &AppState,
    name: &str,
    args: &[Value],
) -> Option<Result<Value, String>> {
    let result = match name {
        "openTerminal" => open_terminal(app, state, args),
        "writeTerminal" => write_terminal(state, args),
        "resizeTerminal" => resize_terminal(state, args),
        "unsubscribeTerminal" => unsubscribe_terminal(state, args),
        "closeTerminal" => close_terminal(state, args),
        "rekeyTerminal" => rekey_terminal(state, args),
        "listTerminalShells" => list_terminal_shells(),
        "setTerminalShell" => set_terminal_shell(app, state, args),
        "chooseTerminalShell" => choose_terminal_shell(app, state),
        _ => return None,
    };
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draft_keys_parse_project_or_chats() {
        assert_eq!(draft_project("new:chats"), Some(None));
        assert_eq!(draft_project("new:project-1"), Some(Some("project-1")));
        assert_eq!(draft_project("new:"), Some(Some("")));
        assert_eq!(draft_project("task-1"), None);
        assert_eq!(draft_project("new"), None);
        assert_eq!(draft_project(""), None);
    }

    #[test]
    fn slot_keys_keep_base_and_tab_suffix() {
        let slot = format!("task-1{SLOT_SEP}3");
        assert_eq!(slot_base(&slot), "task-1");
        assert_eq!(slot_base("task-1"), "task-1");
        assert_eq!(
            rekey_slot_key(&slot, "task-2"),
            format!("task-2{SLOT_SEP}3")
        );
        assert_eq!(rekey_slot_key("task-1", "task-2"), "task-2");
        // 标签 id 里即使带点什么也只按最后一个分隔符切，不会把基础键切坏。
        let weird = format!("new:project-1{SLOT_SEP}a{SLOT_SEP}2");
        assert_eq!(slot_base(&weird), format!("new:project-1{SLOT_SEP}a"));
        assert_eq!(
            rekey_slot_key(&format!("new:project-1{SLOT_SEP}3"), "task-9"),
            format!("task-9{SLOT_SEP}3")
        );
    }
}
