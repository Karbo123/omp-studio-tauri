// `git status --porcelain=v2 -z --branch` 的解析。-z 下路径不转义，中文和空格都原样。
use std::collections::HashMap;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use parking_lot::Mutex;

use super::exec::{find_repo, git, push_remote, RepoLookup};
use super::types::{GitBranchInfo, GitChangeKind, GitFileChange, GitStatus};

pub struct StatusData {
    pub branch: GitBranchInfo,
    pub files: Vec<GitFileChange>,
}

fn kind_by_code(code: u8) -> Option<GitChangeKind> {
    match code {
        b'M' => Some(GitChangeKind::Modified),
        b'T' => Some(GitChangeKind::Typechange),
        b'A' => Some(GitChangeKind::Added),
        b'D' => Some(GitChangeKind::Deleted),
        b'R' => Some(GitChangeKind::Renamed),
        b'C' => Some(GitChangeKind::Copied),
        _ => None,
    }
}

/// 取第 n 个空格之后的全部内容（路径本身可能含空格，所以不能整行 split）。
fn after_fields(entry: &str, n: usize) -> String {
    let mut index = None;
    let mut from = 0usize;
    for _ in 0..n {
        match entry[from..].find(' ') {
            Some(offset) => {
                let at = from + offset;
                index = Some(at);
                from = at + 1;
            }
            None => {
                index = None;
                break;
            }
        }
    }
    match index {
        Some(at) => entry[at + 1..].to_string(),
        None => String::new(),
    }
}

fn parse_ahead_behind(value: &str) -> Option<(u64, u64)> {
    let rest = value.strip_prefix('+')?;
    let (ahead, behind) = rest.split_once(" -")?;
    if ahead.is_empty() || !ahead.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    if behind.is_empty() || !behind.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    Some((ahead.parse().ok()?, behind.parse().ok()?))
}

pub fn parse_status_v2(text: &str) -> StatusData {
    let mut branch = GitBranchInfo {
        head: None,
        oid: None,
        upstream: None,
        ahead: 0,
        behind: 0,
    };
    let mut files = Vec::new();
    let mut parts = text.split('\0').peekable();
    while let Some(entry) = parts.next() {
        if entry.is_empty() {
            continue;
        }
        if let Some(rest) = entry.strip_prefix("# ") {
            let (key, value) = match rest.split_once(' ') {
                Some((key, value)) => (key, value),
                None => (rest, ""),
            };
            match key {
                "branch.oid" => {
                    branch.oid = if value == "(initial)" {
                        None
                    } else {
                        Some(value.to_string())
                    }
                }
                "branch.head" => {
                    branch.head = if value == "(detached)" {
                        None
                    } else {
                        Some(value.to_string())
                    }
                }
                "branch.upstream" => branch.upstream = Some(value.to_string()),
                "branch.ab" => {
                    if let Some((ahead, behind)) = parse_ahead_behind(value) {
                        branch.ahead = ahead;
                        branch.behind = behind;
                    }
                }
                _ => {}
            }
        } else if entry.starts_with("1 ") {
            let bytes = entry.as_bytes();
            files.push(GitFileChange {
                path: after_fields(entry, 8),
                old_path: None,
                staged: kind_by_code(bytes.get(2).copied().unwrap_or(b'.')),
                unstaged: kind_by_code(bytes.get(3).copied().unwrap_or(b'.')),
            });
        } else if entry.starts_with("2 ") {
            // 重命名/复制：原路径是下一段。
            let bytes = entry.as_bytes();
            let staged = kind_by_code(bytes.get(2).copied().unwrap_or(b'.'));
            let unstaged = kind_by_code(bytes.get(3).copied().unwrap_or(b'.'));
            let path = after_fields(entry, 9);
            let old_path = parts.next().map(str::to_string);
            files.push(GitFileChange {
                path,
                old_path,
                staged,
                unstaged,
            });
        } else if entry.starts_with("u ") {
            files.push(GitFileChange {
                path: after_fields(entry, 10),
                old_path: None,
                staged: Some(GitChangeKind::Conflicted),
                unstaged: Some(GitChangeKind::Conflicted),
            });
        } else if entry.starts_with("? ") {
            files.push(GitFileChange {
                path: entry[2..].to_string(),
                old_path: None,
                staged: None,
                unstaged: Some(GitChangeKind::Untracked),
            });
        }
        // "! " 是被忽略的文件，只有 --ignored 才会出现，这里没传。
    }
    StatusData { branch, files }
}

/// 在仓库根上取状态（--untracked-files=all：未跟踪目录展开成文件，评审要逐文件看）。
pub fn status_at(root: &str) -> Result<StatusData, String> {
    let raw = git(
        root,
        &[
            "status",
            "--porcelain=v2",
            "-z",
            "--branch",
            "--untracked-files=all",
        ],
    )
    .map_err(|error| error.message())?;
    Ok(parse_status_v2(&String::from_utf8_lossy(&raw)))
}

const CAN_PUSH_TTL: Duration = Duration::from_secs(10);

fn can_push_cache() -> &'static Mutex<HashMap<String, (Instant, bool)>> {
    static CACHE: OnceLock<Mutex<HashMap<String, (Instant, bool)>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn can_push_from(root: &str, branch: &GitBranchInfo) -> Result<bool, String> {
    let Some(head) = branch.head.as_deref() else {
        return Ok(false);
    };
    // 有上游就一定配了 remote，状态里已经有，不用再问 git。
    if branch.upstream.is_some() {
        return Ok(true);
    }
    let key = format!("{root}\0{head}");
    {
        let mut cache = can_push_cache().lock();
        if let Some((at, value)) = cache.get(&key) {
            if at.elapsed() < CAN_PUSH_TTL {
                return Ok(*value);
            }
            cache.remove(&key);
        }
    }
    let (remote, _) = push_remote(root, head)?;
    let value = remote.is_some();
    can_push_cache().lock().insert(key, (Instant::now(), value));
    Ok(value)
}

/// 仓库状态；不在仓库里或没有 git 是正常的类型化结果，不抛错。
pub fn get_git_status(cwd: &str) -> Result<GitStatus, String> {
    let root = match find_repo(cwd)? {
        RepoLookup::GitMissing => return Ok(GitStatus::GitMissing),
        RepoLookup::NotGit => return Ok(GitStatus::NotGit),
        RepoLookup::Ok { root } => root,
    };
    let status = status_at(&root)?;
    let can_push = can_push_from(&root, &status.branch)?;
    Ok(GitStatus::Ok {
        branch: status.branch,
        files: status.files,
        can_push,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_branch_rename_conflict_and_spaces() {
        let text = [
            "# branch.oid abc",
            "# branch.head main",
            "# branch.upstream origin/main",
            "# branch.ab +2 -1",
            "1 .M N... 100644 100644 100644 h1 h2 带 空格/文件.txt",
            "2 R. N... 100644 100644 100644 h1 h2 R100 新 名.txt",
            "旧 名.txt",
            "u UU N... 100644 100644 100644 100644 h1 h2 h3 冲突.txt",
            "? 未跟踪.txt",
            "",
        ]
        .join("\0");
        let status = parse_status_v2(&text);
        assert_eq!(status.branch.head.as_deref(), Some("main"));
        assert_eq!(status.branch.oid.as_deref(), Some("abc"));
        assert_eq!(status.branch.upstream.as_deref(), Some("origin/main"));
        assert_eq!((status.branch.ahead, status.branch.behind), (2, 1));
        assert_eq!(status.files.len(), 4);
        assert_eq!(status.files[0].path, "带 空格/文件.txt");
        assert_eq!(status.files[0].staged, None);
        assert_eq!(status.files[0].unstaged, Some(GitChangeKind::Modified));
        assert_eq!(status.files[1].path, "新 名.txt");
        assert_eq!(status.files[1].old_path.as_deref(), Some("旧 名.txt"));
        assert_eq!(status.files[1].staged, Some(GitChangeKind::Renamed));
        assert_eq!(status.files[2].staged, Some(GitChangeKind::Conflicted));
        assert_eq!(status.files[2].unstaged, Some(GitChangeKind::Conflicted));
        assert_eq!(status.files[3].unstaged, Some(GitChangeKind::Untracked));
    }

    #[test]
    fn unborn_repo_has_null_oid() {
        let status = parse_status_v2("# branch.oid (initial)\0# branch.head main\0");
        assert_eq!(status.branch.oid, None);
        assert_eq!(status.branch.head.as_deref(), Some("main"));
    }

    #[test]
    fn detached_head_is_null() {
        let status = parse_status_v2("# branch.oid abc\0# branch.head (detached)\0");
        assert_eq!(status.branch.head, None);
    }

    #[test]
    fn ahead_behind_needs_both_numbers() {
        assert_eq!(parse_ahead_behind("+2 -1"), Some((2, 1)));
        assert_eq!(parse_ahead_behind("+0 -0"), Some((0, 0)));
        assert_eq!(parse_ahead_behind("+2"), None);
        assert_eq!(parse_ahead_behind("x -1"), None);
    }
}
