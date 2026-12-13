// "生成提交信息"：跑 `omp commit --dry-run --no-changelog`，从它的输出里取出提交信息，填进提交框。
// 只看已暂存的改动；一个都没暂存时 omp 会自己 `git add` 全部（dry-run 也一样），所以没有暂存内容时根本不运行它。
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use parking_lot::Mutex;
use regex::Regex;

use super::exec::{self, require_repo_root, RunError, RunOptions};
use super::status::status_at;
use super::types::GitCommitMessageResult;

const GENERATE_TIMEOUT: Duration = Duration::from_secs(3 * 60);
const MESSAGE_MARKER: &str = "Generated commit message:\n";
const SPLIT_MARKER: &str = "Split commit plan (dry run):\n";

fn ansi_regex() -> &'static Regex {
    static ANSI: OnceLock<Regex> = OnceLock::new();
    ANSI.get_or_init(|| {
        Regex::new(r"\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)|\x1b\[[0-?]*[ -/]*[@-~]|\x1b[@-Z\\-_]")
            .expect("ANSI regex")
    })
}

fn strip_ansi(text: &str) -> String {
    ansi_regex().replace_all(text, "").into_owned()
}

#[derive(Debug, PartialEq, Eq)]
pub struct ParsedCommitOutput {
    pub title: String,
    pub body: String,
    /// omp 建议拆成几个提交；单个提交为 null。
    pub split: Option<u64>,
}

/// 把 git 提交信息拆成摘要（第一行）和说明（空行之后的其余部分）；`composeCommitMessage` 的逆运算。
pub fn split_commit_message(message: &str) -> (String, String) {
    let text = message.replace("\r\n", "\n");
    let text = text.trim();
    match text.find('\n') {
        None => (text.to_string(), String::new()),
        Some(at) => (
            text[..at].trim().to_string(),
            text[at + 1..].trim().to_string(),
        ),
    }
}

fn commit_marker_regex() -> &'static Regex {
    static COMMIT: OnceLock<Regex> = OnceLock::new();
    COMMIT.get_or_init(|| Regex::new(r"(?m)^Commit \d+:\n").expect("commit marker regex"))
}

fn changes_marker_regex() -> &'static Regex {
    static CHANGES: OnceLock<Regex> = OnceLock::new();
    CHANGES.get_or_init(|| Regex::new(r"(?m)^Changes: ").expect("changes marker regex"))
}

/// 从 `omp commit --dry-run` 的 stdout 取提交信息；没有识别出信息返回 null。
pub fn parse_omp_commit_output(stdout: &str) -> Option<ParsedCommitOutput> {
    let text = strip_ansi(stdout).replace("\r\n", "\n");
    if let Some(at) = text.rfind(MESSAGE_MARKER) {
        let message = text[at + MESSAGE_MARKER.len()..].trim();
        if message.is_empty() {
            return None;
        }
        let (title, body) = split_commit_message(message);
        return Some(ParsedCommitOutput {
            title,
            body,
            split: None,
        });
    }
    let at = text.rfind(SPLIT_MARKER)?;
    // "Commit 1:\n<信息>\nChanges: a.txt, b.txt\nCommit 2:\n…"；信息在 "Commit N:" 和 "Changes:" 行之间。
    let commits: Vec<String> = commit_marker_regex()
        .split(&text[at + SPLIT_MARKER.len()..])
        .skip(1)
        .map(|chunk| match changes_marker_regex().find(chunk) {
            Some(found) => chunk[..found.start()].trim().to_string(),
            None => chunk.trim().to_string(),
        })
        .filter(|message| !message.is_empty())
        .collect();
    let first = commits.first()?;
    let (title, body) = split_commit_message(first);
    Some(ParsedCommitOutput {
        title,
        body,
        split: Some(commits.len() as u64),
    })
}

/// stderr 里最有用的一行：omp 的错误行（`error: …` / `Agent error: …`），没有就取最后一行非空行。
fn error_line(stderr: &str) -> String {
    let text = strip_ansi(stderr);
    let lines: Vec<&str> = text
        .split('\n')
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    let tagged = lines
        .iter()
        .find(|line| {
            let lower = line.to_ascii_lowercase();
            lower.starts_with("error:") || lower.starts_with("agent error:")
        })
        .copied()
        .or_else(|| lines.last().copied())
        .unwrap_or("");
    tagged.chars().take(500).collect()
}

fn generations() -> &'static Mutex<HashMap<String, Arc<AtomicBool>>> {
    static GENERATING: OnceLock<Mutex<HashMap<String, Arc<AtomicBool>>>> = OnceLock::new();
    GENERATING.get_or_init(|| Mutex::new(HashMap::new()))
}

struct Generation {
    id: String,
}

impl Generation {
    fn begin(id: &str) -> Result<(Self, Arc<AtomicBool>), String> {
        let mut map = generations().lock();
        if map.contains_key(id) {
            return Err("a commit message is already being generated for this task".into());
        }
        let flag = Arc::new(AtomicBool::new(false));
        map.insert(id.to_string(), Arc::clone(&flag));
        Ok((Self { id: id.to_string() }, flag))
    }
}

impl Drop for Generation {
    fn drop(&mut self) {
        generations().lock().remove(&self.id);
    }
}

pub fn cancel_generation(task_id: &str) {
    if let Some(flag) = generations().lock().get(task_id) {
        flag.store(true, Ordering::SeqCst);
    }
}

fn omp_env(omp_path: &str) -> Vec<(String, String)> {
    let mut env = vec![
        ("NO_COLOR".to_string(), "1".to_string()),
        ("FORCE_COLOR".to_string(), "0".to_string()),
    ];
    if let Some(parent) = Path::new(omp_path).parent() {
        let key = std::env::vars()
            .map(|(key, _)| key)
            .find(|key| key.eq_ignore_ascii_case("PATH"))
            .unwrap_or_else(|| "PATH".to_string());
        let current = std::env::var(&key).unwrap_or_default();
        let separator = if cfg!(windows) { ";" } else { ":" };
        env.push((
            key,
            format!("{}{separator}{current}", parent.to_string_lossy()),
        ));
    }
    env
}

/// 用 omp 为已暂存的改动生成提交信息。没有已暂存的改动时不运行 omp（它会自己暂存全部）。
pub fn generate_commit_message(
    cwd: &str,
    omp_path: &str,
    prefix: &[String],
    task_id: &str,
) -> Result<GitCommitMessageResult, String> {
    let root = require_repo_root(cwd)?;
    let (_generation, cancel) = Generation::begin(task_id)?;
    let status = status_at(&root)?;
    if !status.files.iter().any(|file| {
        file.staged.is_some() && file.staged != Some(super::types::GitChangeKind::Conflicted)
    }) {
        return Ok(GitCommitMessageResult::NothingStaged);
    }
    let mut args = prefix.to_vec();
    args.extend([
        "commit".to_string(),
        "--dry-run".to_string(),
        "--no-changelog".to_string(),
    ]);
    let output = exec::run(RunOptions {
        program: omp_path,
        args,
        cwd: Some(&root),
        env: omp_env(omp_path),
        input: None,
        timeout: GENERATE_TIMEOUT,
        stdout_cap: 4 * 1024 * 1024,
        cancel: Some(&cancel),
    });
    let output = match output {
        Ok(output) => output,
        Err(RunError::Cancelled) => return Ok(GitCommitMessageResult::Cancelled),
        Err(RunError::TimedOut(program)) => return Err(format!("{program} timed out")),
        Err(RunError::NotFound(program)) => {
            return Err(format!("failed to start {program}: command was not found"))
        }
        Err(error) => return Err(error.message()),
    };
    if output.code != 0 {
        let stderr = output.stderr.to_ascii_lowercase();
        if stderr.contains("no model available") || stderr.contains("no api key available") {
            return Ok(GitCommitMessageResult::NoModel);
        }
        let line = error_line(&output.stderr);
        let message = if line.is_empty() {
            format!("omp exited with code {}", output.code)
        } else {
            line
        };
        return Ok(GitCommitMessageResult::Failed { message });
    }
    let Some(parsed) = parse_omp_commit_output(&String::from_utf8_lossy(&output.stdout)) else {
        return Ok(GitCommitMessageResult::Failed {
            message: "omp did not print a commit message".into(),
        });
    };
    Ok(GitCommitMessageResult::Generated {
        title: parsed.title,
        body: parsed.body,
        split: parsed.split,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // omp 18.12.6 `omp commit --dry-run --no-changelog` 的真实 stdout。
    const REAL_OUTPUT: &str = "● Resolving model...\n  └─ DeepSeek V4 Flash\n● Discovering context files...\n  └─ (none found)\n● Starting commit agent...\n● I'll start by inspecting the staged changes.\n GitOverview\n  ⎿ staged: true\n    └ include_untracked: false\n ProposeCommit\n  ⎿ type: feat\n    └ summary: added greet function to a.txt\n● Proposed commit:\n\n  \x1b[38;2;42;48;56m```\x1b[39m\n    feat: added greet function to a.txt\n\n    Appended a greet function entry to a.txt.\n  \x1b[38;2;42;48;56m```\x1b[39m\n\n  \x1b[38;2;0;180;255m- \x1b[39mSingle staged file (a.txt, +1 line), so no split was needed.\n● agent finished (4 messages, 3 tools)\n\nGenerated commit message:\nfeat: added greet function to a.txt\n\n- Appended a greet function entry to a.txt.\n";

    #[test]
    fn parses_real_output() {
        assert_eq!(
            parse_omp_commit_output(REAL_OUTPUT),
            Some(ParsedCommitOutput {
                title: "feat: added greet function to a.txt".into(),
                body: "- Appended a greet function entry to a.txt.".into(),
                split: None,
            })
        );
    }

    #[test]
    fn parses_title_only_crlf_and_chinese_body() {
        assert_eq!(
            parse_omp_commit_output("x\r\nGenerated commit message:\r\nfix: 修复\r\n"),
            Some(ParsedCommitOutput {
                title: "fix: 修复".into(),
                body: String::new(),
                split: None,
            })
        );
        assert_eq!(
            parse_omp_commit_output("Generated commit message:\nfeat: a\n\n- 一\n- 二\n\n- 三\n"),
            Some(ParsedCommitOutput {
                title: "feat: a".into(),
                body: "- 一\n- 二\n\n- 三".into(),
                split: None,
            })
        );
    }

    #[test]
    fn parses_split_plan_first_commit_and_count() {
        let out = "● x\n\nSplit commit plan (dry run):\nCommit 1:\nfeat: 先做这个\n\n- 第一件事\nChanges: a.txt\nCommit 2:\nfix: 再做那个\nChanges: b c.txt (all)\n";
        assert_eq!(
            parse_omp_commit_output(out),
            Some(ParsedCommitOutput {
                title: "feat: 先做这个".into(),
                body: "- 第一件事".into(),
                split: Some(2),
            })
        );
    }

    #[test]
    fn no_message_returns_none() {
        assert!(parse_omp_commit_output("● Resolving model...\nNo changes to commit.\n").is_none());
        assert!(parse_omp_commit_output("Generated commit message:\n\n").is_none());
        assert!(parse_omp_commit_output("").is_none());
    }

    #[test]
    fn splits_commit_message() {
        assert_eq!(
            split_commit_message("标题\n\n第一段\n\n第二段\n"),
            ("标题".into(), "第一段\n\n第二段".into())
        );
        assert_eq!(
            split_commit_message("只有标题"),
            ("只有标题".into(), String::new())
        );
        assert_eq!(
            split_commit_message("标题\r\n\r\n正文\r\n"),
            ("标题".into(), "正文".into())
        );
        assert_eq!(split_commit_message(""), (String::new(), String::new()));
    }

    #[test]
    fn error_line_prefers_tagged_line() {
        assert_eq!(
            error_line("progress\nAgent error: the model timed out\nmore"),
            "Agent error: the model timed out"
        );
        assert_eq!(error_line("progress\nlast line\n"), "last line");
    }
}
