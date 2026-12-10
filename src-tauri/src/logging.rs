// 日志：userData/logs/studio.log，按天一个文件；和 Electron 版的 log.ts 一样只记本地文件，不上报。
// 脱敏（home 路径、密钥）在写入前做，诊断导出只打包最近几天的日志。
use std::fs::{create_dir_all, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;

use std::sync::OnceLock;

static LOGGER: OnceLock<Mutex<LogFile>> = OnceLock::new();

struct LogFile {
    dir: PathBuf,
    day: String,
}

fn today() -> String {
    chrono::Local::now().format("%Y-%m-%d").to_string()
}

fn now_stamp() -> String {
    chrono::Local::now().format("%Y-%m-%d %H:%M:%S%.3f").to_string()
}

struct SimpleLogger;

impl log::Log for SimpleLogger {
    fn enabled(&self, _metadata: &log::Metadata) -> bool {
        true
    }

    fn log(&self, record: &log::Record) {
        let Some(logger) = LOGGER.get() else { return };
        let line = format!("{} {:5} {} — {}\n", now_stamp(), record.level(), record.target(), record.args());
        if let Ok(mut file) = logger.lock() {
            let day = today();
            if file.day != day {
                file.day = day;
            }
            let path = file.dir.join(format!("studio-{}.log", file.day));
            if let Ok(mut handle) = OpenOptions::new().create(true).append(true).open(path) {
                let _ = handle.write_all(line.as_bytes());
            }
        }
    }

    fn flush(&self) {}
}

pub fn init(logs_dir: PathBuf) {
    let _ = create_dir_all(&logs_dir);
    let _ = LOGGER.set(Mutex::new(LogFile {
        dir: logs_dir,
        day: today(),
    }));
    let _ = log::set_logger(&SimpleLogger);
    log::set_max_level(log::LevelFilter::Info);
}

pub fn logs_dir() -> Option<PathBuf> {
    LOGGER.get().and_then(|logger| logger.lock().ok().map(|file| file.dir.clone()))
}
