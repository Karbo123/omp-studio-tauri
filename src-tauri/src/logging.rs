// 日志：userData/logs/studio.log，按天一个文件；和 Electron 版的 log.ts 一样只记本地文件，不上报。
// 脱敏（home 路径、密钥）在写入前做，诊断导出只打包最近几天的日志。
use std::fs::{create_dir_all, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;

use std::sync::OnceLock;

use regex::Regex;

static REDACT: OnceLock<Redactor> = OnceLock::new();

struct Redactor {
    home: Vec<String>,
    user: Option<String>,
    patterns: Vec<(Regex, &'static str)>,
}

impl Redactor {
    fn new(home: &std::path::Path) -> Self {
        let home = home.to_string_lossy().into_owned();
        let slashed = home.replace('\\', "/");
        let mut forms: Vec<String> = vec![home.clone(), slashed.clone(), home.replace('\\', "\\\\")];
        forms.sort();
        forms.dedup();
        let user = std::env::var("USERNAME").ok().or_else(|| std::env::var("USER").ok()).filter(|user| !user.is_empty());
        let patterns = vec![
            (Regex::new(r#"(https?://[^\s?#"'<>]+)\?[^\s"'<>]*"#).unwrap(), "$1?<redacted>"),
            (Regex::new(r"(?i)\b(Bearer|Basic)\s+[A-Za-z0-9._~+/=-]+").unwrap(), "$1 <redacted>"),
            (Regex::new(r"\bsk-[A-Za-z0-9_-]{8,}").unwrap(), "sk-<redacted>"),
            (Regex::new(r#"(?i)\b([A-Za-z_-]*(?:api[_-]?key|token|secret|password|authorization)[A-Za-z_-]*)(["']?\s*[:=]\s*["']?)[^\s"',;&]+"#).unwrap(), "$1$2<redacted>"),
        ];
        Self { home: forms, user, patterns }
    }

    fn apply(&self, text: &str) -> String {
        let mut out = text.to_string();
        for form in &self.home {
            if !form.is_empty() {
                out = out.replace(form, "~");
                out = out.replace(&form.to_ascii_lowercase(), "~");
            }
        }
        if let Some(user) = &self.user {
            if user.len() >= 3 {
                out = out.replace(user, "<user>");
            }
        }
        for (pattern, replacement) in &self.patterns {
            out = pattern.replace_all(&out, *replacement).into_owned();
        }
        out
    }
}

pub fn redact_text(text: &str) -> String {
    REDACT.get().map(|redactor| redactor.apply(text)).unwrap_or_else(|| text.to_string())
}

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
        let line = format!(
            "{} {:5} {} — {}\n",
            now_stamp(),
            record.level(),
            record.target(),
            redact_text(&record.args().to_string())
        );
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

pub fn init(logs_dir: PathBuf, home: &std::path::Path) {
    let _ = create_dir_all(&logs_dir);
    let _ = REDACT.set(Redactor::new(home));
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
