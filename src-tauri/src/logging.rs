// 日志：userData/logs/studio-YYYY-MM-DD.log，按天一个文件，保留最近 14 天；和 Electron 版一样只记本地文件，不上报。
// 脱敏（家目录、用户名、密钥、URL 查询参数）在写入前做；诊断导出只打包最近几天的日志。
use std::fs::{create_dir_all, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use regex::{Regex, RegexBuilder};

const RETAIN_DAYS: i64 = 14;

static REDACT: OnceLock<Redactor> = OnceLock::new();

struct Redactor {
    home: Option<Regex>,
    user: Option<Regex>,
    patterns: Vec<(Regex, &'static str)>,
    key_value: Regex,
}

fn escape(text: &str) -> String {
    regex::escape(text)
}

/// `encodeURI(slashed)`：保留 URI 的保留字符和 `/`，其余（空格、非 ASCII）百分号编码。
fn encode_uri(text: &str) -> String {
    const UNRESERVED: &[u8] =
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789;,/?:@&=+$#-_.!~*'()";
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if UNRESERVED.contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn encode_uri_component(text: &str) -> String {
    const UNRESERVED: &[u8] =
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_.!~*'()";
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if UNRESERVED.contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

impl Redactor {
    fn new(home: &Path) -> Self {
        let user = std::env::var("USERNAME")
            .ok()
            .or_else(|| std::env::var("USER").ok())
            .filter(|user| !user.is_empty());
        Self::with_user(home, user.as_deref())
    }

    fn with_user(home: &Path, user: Option<&str>) -> Self {
        let home = home.to_string_lossy().into_owned();
        let slashed = home.replace('\\', "/");
        let mut forms = vec![
            home.clone(),
            slashed.clone(),
            home.replace('\\', "\\\\"),
            encode_uri(&slashed),
        ];
        forms.sort();
        forms.dedup();
        let home_pattern = if forms.is_empty() {
            None
        } else {
            let joined = forms
                .iter()
                .map(|form| escape(form))
                .collect::<Vec<_>>()
                .join("|");
            RegexBuilder::new(&joined)
                .case_insensitive(true)
                .build()
                .ok()
        };
        // 太短的 ASCII 用户名（如 "a"）会误伤普通单词，只换路径里的（家目录替换已经覆盖）；非 ASCII 的照换。
        let user_pattern = user.filter(|user| !user.is_empty()).and_then(|user| {
            if user.chars().count() >= 3 || !user.is_ascii() {
                let forms = [user.to_string(), encode_uri_component(user)];
                let joined = forms
                    .iter()
                    .map(|form| escape(form))
                    .collect::<Vec<_>>()
                    .join("|");
                RegexBuilder::new(&format!("(^|[^A-Za-z0-9])(?:{joined})([^A-Za-z0-9]|$)"))
                    .case_insensitive(true)
                    .build()
                    .ok()
            } else {
                None
            }
        });
        let patterns = vec![
            (
                Regex::new(r#"(https?://[^\s?#"'<>]+)\?[^\s"'<>]*"#).unwrap(),
                "$1?<redacted>",
            ),
            (
                Regex::new(r"(?i)\b(Bearer|Basic)\s+[A-Za-z0-9._~+/=-]+").unwrap(),
                "$1 <redacted>",
            ),
            (
                Regex::new(r"\bsk-[A-Za-z0-9_-]{8,}").unwrap(),
                "sk-<redacted>",
            ),
        ];
        let key_value = Regex::new(
            r#"(?i)\b([A-Za-z_-]*(?:api[_-]?key|token|secret|password|authorization)[A-Za-z_-]*)(["']?\s*[:=]\s*["']?)([^\s"',;&]*)"#,
        )
        .unwrap();
        Self {
            home: home_pattern,
            user: user_pattern,
            patterns,
            key_value,
        }
    }

    fn apply(&self, text: &str) -> String {
        let mut out = match &self.home {
            Some(pattern) => pattern.replace_all(text, "~").into_owned(),
            None => text.to_string(),
        };
        if let Some(pattern) = &self.user {
            out = pattern.replace_all(&out, "$1<user>$2").into_owned();
        }
        for (pattern, replacement) in &self.patterns {
            out = pattern.replace_all(&out, *replacement).into_owned();
        }
        // Bearer / Basic / 已经换过的 <redacted> 不再动，保持 "Bearer <redacted>" 原样。
        out = self
            .key_value
            .replace_all(&out, |captures: &regex::Captures| {
                let value = captures.get(3).map(|value| value.as_str()).unwrap_or("");
                if value.is_empty()
                    || value == "<redacted>"
                    || value.eq_ignore_ascii_case("Bearer")
                    || value.eq_ignore_ascii_case("Basic")
                {
                    captures[0].to_string()
                } else {
                    format!("{}{}<redacted>", &captures[1], &captures[2])
                }
            })
            .into_owned();
        out
    }
}

pub fn redact_text(text: &str) -> String {
    REDACT
        .get()
        .map(|redactor| redactor.apply(text))
        .unwrap_or_else(|| text.to_string())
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
    chrono::Local::now()
        .format("%Y-%m-%d %H:%M:%S%.3f")
        .to_string()
}

fn log_pattern() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| Regex::new(r"^studio-(\d{4}-\d{2}-\d{2})\.log$").unwrap())
}

/// 删掉早于 14 天的日志文件（按文件名里的日期，和当前本地日比较）。
fn prune(dir: &Path, day: &str) {
    let Ok(today) = chrono::NaiveDate::parse_from_str(day, "%Y-%m-%d") else {
        return;
    };
    let cutoff = today - chrono::Duration::days(RETAIN_DAYS - 1);
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let Some(captures) = log_pattern().captures(&name) else {
            continue;
        };
        let Some(date) = captures.get(1) else {
            continue;
        };
        let Ok(date) = chrono::NaiveDate::parse_from_str(date.as_str(), "%Y-%m-%d") else {
            continue;
        };
        if date < cutoff {
            let _ = std::fs::remove_file(entry.path());
        }
    }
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
                prune(&file.dir, &file.day);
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
    let day = today();
    prune(&logs_dir, &day);
    let _ = LOGGER.set(Mutex::new(LogFile { dir: logs_dir, day }));
    let _ = log::set_logger(&SimpleLogger);
    log::set_max_level(log::LevelFilter::Info);
}

pub fn logs_dir() -> Option<PathBuf> {
    LOGGER
        .get()
        .and_then(|logger| logger.lock().ok().map(|file| file.dir.clone()))
}

/// 现有日志文件，从新到旧（诊断导出用）。
pub fn log_files() -> Vec<PathBuf> {
    let Some(dir) = logs_dir() else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| log_pattern().is_match(name))
        })
        .collect();
    files.sort();
    files.reverse();
    files
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_bearer_prefix_and_redacts_tokens() {
        let redactor = Redactor::new(Path::new(r"C:\Users\Zhang San"));
        let out =
            redactor.apply(r#"Authorization: Bearer abc.def-123 and C:\Users\Zhang San\file"#);
        assert!(out.contains("Bearer <redacted>"));
        assert!(out.contains('~'));
    }

    #[test]
    fn redacts_percent_encoded_home_and_user() {
        let redactor = Redactor::with_user(Path::new(r"C:\Users\Zhang San"), Some("Zhang San"));
        let out = redactor.apply("file:///C:/Users/Zhang%20San/app.js and Zhang%20San");
        assert!(out.contains('~'));
        assert!(!out.contains("Zhang%20San"));
    }
}
