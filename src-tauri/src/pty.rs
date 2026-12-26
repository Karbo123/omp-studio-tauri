// Windows 上 portable-pty 0.9.0 用系统 ConPTY：系统版本会吞掉 APC（omp 的 TSP 整帧收不到），
// 而且 `PSEUDOCONSOLE_INHERIT_CURSOR` 让 ConPTY 启动时先发 `ESC[6n` 问宿主光标，宿主不回就压住全部子进程输出。
// 参考版 Electron 靠 node-pty 自带的 ConPTY（`useConptyDll`）绕开；这里把 node-pty 1.1.0 的 conpty.dll + OpenConsole.exe
// 内嵌进二进制，启动时解到 userData/conpty 并前置到 PATH，让 portable-pty 的 `load_conpty()` 先找到它。
// ConPTY 的启动光标查询（`ESC[6n`）由 TSP 解析层回 CPR，内置终端由 xterm.js 回。
use std::path::Path;

#[cfg(windows)]
use std::path::PathBuf;

const CONPTY_REVISION: &str = "node-pty-1.1.0";

#[cfg(windows)]
const CONPTY_DLL: &[u8] = include_bytes!("../resources/conpty/conpty.dll");
#[cfg(windows)]
const OPEN_CONSOLE: &[u8] = include_bytes!("../resources/conpty/OpenConsole.exe");

/// 解出内嵌的 ConPTY 并把目录放到 PATH 最前；必须在第一次创建 PTY 之前调用。
pub fn prepare_conpty(user_data: &Path) {
    #[cfg(windows)]
    if let Err(error) = windows::extract_and_prepend(user_data) {
        log::warn!(
            "pty: preparing the bundled ConPTY failed, falling back to the system one: {error}"
        );
    }
    #[cfg(not(windows))]
    let _ = user_data;
}

#[cfg(windows)]
mod windows {
    use super::*;
    use std::fs;
    use std::io;

    fn file_matches(path: &Path, bytes: &[u8]) -> bool {
        fs::metadata(path)
            .map(|meta| meta.len() == bytes.len() as u64)
            .unwrap_or(false)
    }

    fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
        let temp = path.with_extension("tmp");
        fs::write(&temp, bytes)?;
        if path.exists() {
            let _ = fs::remove_file(path);
        }
        fs::rename(&temp, path)
    }

    pub fn extract_and_prepend(user_data: &Path) -> io::Result<()> {
        let dir = user_data.join("conpty");
        fs::create_dir_all(&dir)?;
        let dll = dir.join("conpty.dll");
        let open_console = dir.join("OpenConsole.exe");
        let marker = dir.join("revision");
        let revision_ok = fs::read_to_string(&marker)
            .map(|value| value.trim() == CONPTY_REVISION)
            .unwrap_or(false);
        if !revision_ok
            || !file_matches(&dll, CONPTY_DLL)
            || !file_matches(&open_console, OPEN_CONSOLE)
        {
            write_atomic(&dll, CONPTY_DLL)?;
            write_atomic(&open_console, OPEN_CONSOLE)?;
            fs::write(&marker, CONPTY_REVISION)?;
        }
        prepend_path(&dir)?;
        log::info!("pty: using bundled ConPTY at {}", dir.display());
        Ok(())
    }

    fn prepend_path(dir: &Path) -> io::Result<()> {
        let key = std::env::vars_os()
            .find(|(name, _)| name.to_string_lossy().eq_ignore_ascii_case("PATH"))
            .map(|(name, _)| name)
            .unwrap_or_else(|| "Path".into());
        let current = std::env::var_os(&key).unwrap_or_default();
        let mut entries: Vec<PathBuf> = vec![dir.to_path_buf()];
        entries
            .extend(std::env::split_paths(&current).filter(|entry| !entry.as_os_str().is_empty()));
        let joined = std::env::join_paths(entries)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
        std::env::set_var(&key, joined);
        Ok(())
    }
}
