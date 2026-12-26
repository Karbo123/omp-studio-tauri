// 评审：文件 diff、暂存/取消暂存/丢弃（整文件、单个 hunk、hunk 里选中的行）。
// 丢弃不问确认：确认由界面做。所有路径相对仓库根，先做词法校验；
// 要读写磁盘的（未跟踪文件的 diff 和丢弃）还要求它确实出现在 git status 的未跟踪列表里。
use std::collections::BTreeSet;
use std::io::Read;
use std::path::Path;

use super::diff::{
    build_hunk_patch, build_line_patch, diff_of_new_file, looks_binary, split_raw_diff,
    to_file_diff, LinePatchDirection, RawDiff,
};
use super::exec::{self, failure_message, git, require_repo_root, GitError, DEFAULT_TIMEOUT};
use super::status::status_at;
use super::types::{GitFileChange, GitFileDiff};

pub const GIT_DIFF_MAX_BYTES: usize = 2 * 1024 * 1024;

pub struct HunkRef {
    pub index: usize,
    pub header: String,
}

pub struct LinesRef {
    pub index: usize,
    pub header: String,
    pub lines: Vec<usize>,
}

fn is_drive_relative(rel: &str) -> bool {
    let bytes = rel.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

fn normalize_relative(rel: &str) -> Result<String, String> {
    if rel.is_empty() || rel.contains('\0') {
        return Err("invalid path".into());
    }
    if rel.starts_with('/')
        || rel.starts_with('\\')
        || Path::new(rel).is_absolute()
        || is_drive_relative(rel)
    {
        return Err("path must be relative to the task directory".into());
    }
    let mut parts: Vec<&str> = Vec::new();
    for component in rel.split(['/', '\\']) {
        match component {
            "" | "." => {}
            ".." => {
                if parts.pop().is_none() {
                    return Err("path escapes the task directory".into());
                }
            }
            other => parts.push(other),
        }
    }
    if parts.is_empty() {
        return Err("path escapes the task directory".into());
    }
    let normalized = parts.join("/");
    // Windows/macOS 的文件系统不区分大小写：`.GIT/config` 也是 .git 内部。
    let lower = normalized.to_ascii_lowercase();
    if lower == ".git" || lower.starts_with(".git/") {
        return Err("path is inside .git".into());
    }
    Ok(normalized)
}

/// 校验渲染进程给的路径：相对、不越界、不碰 .git。返回仓库根下的正斜杠路径。
pub fn check_repo_path(_root: &str, rel: &str) -> Result<String, String> {
    normalize_relative(rel)
}

fn find_entry(root: &str, rel: &str) -> Result<GitFileChange, String> {
    status_at(root)?
        .files
        .into_iter()
        .find(|file| file.path == rel)
        .ok_or_else(|| format!("{rel} has no changes"))
}

enum RawBytes {
    TooLarge,
    Bytes(Vec<u8>),
}

/// 改动块视图的上下文行数（hunk 级暂存/丢弃也认这个，见 load_hunk_patch）。
const HUNK_CONTEXT: usize = 3;
/// 整个文件视图的上下文行数：大到所有改动连成一个 hunk（文件上限 2 MiB，行数远小于它）。
const FILE_CONTEXT: usize = 1_000_000;

const DIFF_FLAGS: [&str; 6] = [
    "diff",
    "--no-color",
    "--no-ext-diff",
    "--no-textconv",
    "--src-prefix=a/",
    "--dst-prefix=b/",
];

/// 取已跟踪文件一侧的原始 diff；输出超过上限返回 TooLarge。
/// ignoreWhitespace（`-w`）只给界面显示用：hunk / 行级操作永远用不带它的 diff。
fn read_tracked_diff(
    root: &str,
    entry: &GitFileChange,
    area: &str,
    context: usize,
    ignore_whitespace: bool,
) -> Result<RawBytes, String> {
    let mut args: Vec<String> = DIFF_FLAGS.iter().map(|flag| (*flag).to_string()).collect();
    if ignore_whitespace {
        args.push("-w".into());
    }
    args.push(format!("-U{context}"));
    if area == "staged" {
        args.push("--cached".into());
        args.push("-M".into());
    }
    args.push("--".into());
    if area == "staged" {
        if let Some(old_path) = &entry.old_path {
            args.push(old_path.clone());
        }
    }
    args.push(entry.path.clone());
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let output = match exec::git_raw(root, &refs, None, DEFAULT_TIMEOUT, GIT_DIFF_MAX_BYTES) {
        Ok(output) => output,
        Err(GitError::TooLarge) => return Ok(RawBytes::TooLarge),
        Err(error) => return Err(error.message()),
    };
    if output.code != 0 {
        return Err(failure_message(&output));
    }
    Ok(RawBytes::Bytes(output.stdout))
}

fn read_capped(file: &Path, cap: u64) -> Result<Option<Vec<u8>>, String> {
    let handle = std::fs::File::open(file).map_err(|error| error.to_string())?;
    let mut bytes = Vec::new();
    handle
        .take(cap + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    if bytes.len() as u64 > cap {
        Ok(None)
    } else {
        Ok(Some(bytes))
    }
}

fn untracked_diff(root: &str, rel: &str) -> Result<GitFileDiff, String> {
    let file = Path::new(root).join(rel);
    let metadata = std::fs::symlink_metadata(&file).map_err(|error| error.to_string())?;
    // 符号链接不跟随（链接目标可能在仓库外）：显示链接指向的文字，和 git 的做法一致。
    if metadata.file_type().is_symlink() {
        let target = std::fs::read_link(&file).map_err(|error| error.to_string())?;
        return Ok(diff_of_new_file(target.to_string_lossy().as_bytes()));
    }
    if !metadata.is_file() {
        return Err(format!("{rel} is not a regular file"));
    }
    if metadata.len() > GIT_DIFF_MAX_BYTES as u64 {
        return Ok(GitFileDiff::TooLarge);
    }
    let content = match read_capped(&file, GIT_DIFF_MAX_BYTES as u64)? {
        Some(content) => content,
        None => return Ok(GitFileDiff::TooLarge),
    };
    Ok(if looks_binary(&content) {
        GitFileDiff::Binary
    } else {
        diff_of_new_file(&content)
    })
}

pub fn get_file_diff(
    cwd: &str,
    rel: &str,
    area: &str,
    file_context: bool,
    ignore_whitespace: bool,
) -> Result<GitFileDiff, String> {
    let root = require_repo_root(cwd)?;
    let file = check_repo_path(&root, rel)?;
    let entry = find_entry(&root, &file)?;
    if area == "untracked" {
        if entry.unstaged != Some(super::types::GitChangeKind::Untracked) {
            return Err(format!("{file} is tracked"));
        }
        return untracked_diff(&root, &file);
    }
    let context = if file_context {
        FILE_CONTEXT
    } else {
        HUNK_CONTEXT
    };
    let raw = read_tracked_diff(&root, &entry, area, context, ignore_whitespace)?;
    match raw {
        RawBytes::TooLarge => Ok(GitFileDiff::TooLarge),
        RawBytes::Bytes(bytes) => {
            let raw = split_raw_diff(&bytes);
            to_file_diff(raw.as_ref())
        }
    }
}

// ───────── 文件级 ─────────

pub fn stage_file(cwd: &str, rel: &str) -> Result<(), String> {
    let root = require_repo_root(cwd)?;
    let file = check_repo_path(&root, rel)?;
    let entry = find_entry(&root, &file)?;
    if entry.staged == Some(super::types::GitChangeKind::Conflicted) {
        return Err("resolve the conflict in the editor first, then stage the file".into());
    }
    git(&root, &["add", "--", &file])
        .map(|_| ())
        .map_err(|error| error.message())
}

pub fn unstage_file(cwd: &str, rel: &str) -> Result<(), String> {
    let root = require_repo_root(cwd)?;
    let file = check_repo_path(&root, rel)?;
    let entry = find_entry(&root, &file)?;
    let mut paths: Vec<&str> = Vec::new();
    if let Some(old_path) = &entry.old_path {
        paths.push(old_path);
    }
    paths.push(&file);
    // 新仓库还没有 HEAD，`restore --staged` 不可用。
    if exec::has_commits(&root)? {
        let mut args = vec!["restore", "--staged", "--"];
        args.extend(paths);
        git(&root, &args)
            .map(|_| ())
            .map_err(|error| error.message())
    } else {
        let mut args = vec!["rm", "--cached", "-q", "--"];
        args.extend(paths);
        git(&root, &args)
            .map(|_| ())
            .map_err(|error| error.message())
    }
}

/// 丢弃整个（已跟踪的）文件会不会把它从磁盘删掉（`git rm -f`），而不是退回上一次提交：仓库还没有提交，或者它是新加进暂存区的
/// （staged 为 added / copied）。和渲染进程 shared/git.ts 的 discardRemovesFile 同一条规则：确认框和这里不会对不上。
fn discard_removes_file(staged: Option<super::types::GitChangeKind>, has_commits: bool) -> bool {
    !has_commits
        || matches!(
            staged,
            Some(super::types::GitChangeKind::Added | super::types::GitChangeKind::Copied)
        )
}

/// 把文件的所有改动（暂存的和没暂存的）退回 HEAD；未跟踪的文件直接删除。
pub fn discard_file(cwd: &str, rel: &str) -> Result<(), String> {
    let root = require_repo_root(cwd)?;
    let file = check_repo_path(&root, rel)?;
    let entry = find_entry(&root, &file)?;
    if entry.unstaged == Some(super::types::GitChangeKind::Untracked) {
        let target = Path::new(&root).join(&file);
        // 父目录经符号链接解析后必须仍在仓库内（目录符号链接可能把路径带出仓库）；
        // 目标本身不解析：未跟踪的符号链接只删链接，不动它指向的文件。
        let real_root = std::fs::canonicalize(&root).map_err(|error| error.to_string())?;
        let parent = target.parent().ok_or_else(|| "invalid path".to_string())?;
        let real_parent = std::fs::canonicalize(parent).map_err(|error| error.to_string())?;
        if real_parent.strip_prefix(&real_root).is_err() {
            return Err("path escapes the repository".into());
        }
        let metadata = std::fs::symlink_metadata(&target).map_err(|error| error.to_string())?;
        if metadata.is_dir() {
            return Err(format!("{file} is a directory"));
        }
        match std::fs::remove_file(&target) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.to_string()),
        }
        return Ok(());
    }
    if entry.staged == Some(super::types::GitChangeKind::Conflicted) {
        return Err("resolve the conflict first".into());
    }
    let in_head = exec::has_commits(&root)?;
    if discard_removes_file(entry.staged, in_head) {
        return git(&root, &["rm", "-f", "-q", "--", &file])
            .map(|_| ())
            .map_err(|error| error.message());
    }
    if entry.staged == Some(super::types::GitChangeKind::Renamed) {
        if let Some(old_path) = &entry.old_path {
            git(&root, &["rm", "-f", "-q", "--", &file]).map_err(|error| error.message())?;
            return git(
                &root,
                &[
                    "restore",
                    "--source=HEAD",
                    "--staged",
                    "--worktree",
                    "--",
                    old_path,
                ],
            )
            .map(|_| ())
            .map_err(|error| error.message());
        }
    }
    git(
        &root,
        &[
            "restore",
            "--source=HEAD",
            "--staged",
            "--worktree",
            "--",
            &file,
        ],
    )
    .map(|_| ())
    .map_err(|error| error.message())
}

// ───────── hunk 级 ─────────

/// 重新取 diff 并确认第 index 个 hunk 还是界面看到的那个；diff 变过就拒绝，免得改错地方。
fn load_raw_hunk(
    root: &str,
    rel: &str,
    area: &str,
    reference: &HunkRef,
) -> Result<RawDiff, String> {
    let file = check_repo_path(root, rel)?;
    let entry = find_entry(root, &file)?;
    if entry.unstaged == Some(super::types::GitChangeKind::Untracked) {
        return Err("untracked files have no hunks; stage the whole file".into());
    }
    if entry.staged == Some(super::types::GitChangeKind::Conflicted) {
        return Err("resolve the conflict first".into());
    }
    let raw = match read_tracked_diff(root, &entry, area, HUNK_CONTEXT, false)? {
        RawBytes::TooLarge => return Err("the diff is too large for hunk operations".into()),
        RawBytes::Bytes(bytes) => {
            split_raw_diff(&bytes).ok_or_else(|| "binary files have no hunks".to_string())?
        }
    };
    let header = raw.hunks.get(reference.index).and_then(|hunk| {
        let end = hunk
            .iter()
            .position(|byte| *byte == b'\n')
            .unwrap_or(hunk.len());
        Some(String::from_utf8_lossy(&hunk[..end]).into_owned())
    });
    if header.as_deref() != Some(reference.header.as_str()) {
        return Err("the file changed since the diff was loaded; refresh and try again".into());
    }
    Ok(raw)
}

fn apply_patch(root: &str, args: &[&str], patch: Vec<u8>) -> Result<(), String> {
    let output = exec::git_raw(
        root,
        args,
        Some(patch),
        DEFAULT_TIMEOUT,
        exec::DEFAULT_STDOUT_CAP,
    )
    .map_err(|error| error.message())?;
    if output.code != 0 {
        return Err(failure_message(&output));
    }
    Ok(())
}

pub fn stage_hunk(cwd: &str, rel: &str, reference: &HunkRef) -> Result<(), String> {
    let root = require_repo_root(cwd)?;
    let raw = load_raw_hunk(&root, rel, "unstaged", reference)?;
    let patch = build_hunk_patch(&raw, reference.index)?;
    apply_patch(
        &root,
        &["apply", "--cached", "--whitespace=nowarn", "-"],
        patch,
    )
}

pub fn unstage_hunk(cwd: &str, rel: &str, reference: &HunkRef) -> Result<(), String> {
    let root = require_repo_root(cwd)?;
    let raw = load_raw_hunk(&root, rel, "staged", reference)?;
    let patch = build_hunk_patch(&raw, reference.index)?;
    apply_patch(
        &root,
        &["apply", "--cached", "-R", "--whitespace=nowarn", "-"],
        patch,
    )
}

/// 丢弃一个没暂存的 hunk（工作区退回暂存区）。已暂存的 hunk 要先在界面里取消暂存，这里不处理。
pub fn discard_hunk(cwd: &str, rel: &str, reference: &HunkRef) -> Result<(), String> {
    let root = require_repo_root(cwd)?;
    let raw = load_raw_hunk(&root, rel, "unstaged", reference)?;
    let patch = build_hunk_patch(&raw, reference.index)?;
    apply_patch(&root, &["apply", "-R", "--whitespace=nowarn", "-"], patch)
}

// ───────── 行级 ─────────

fn load_lines_patch(
    root: &str,
    rel: &str,
    area: &str,
    reference: &LinesRef,
    direction: LinePatchDirection,
) -> Result<Vec<u8>, String> {
    let hunk_ref = HunkRef {
        index: reference.index,
        header: reference.header.clone(),
    };
    let raw = load_raw_hunk(root, rel, area, &hunk_ref)?;
    let selected: BTreeSet<usize> = reference.lines.iter().copied().collect();
    build_line_patch(&raw, reference.index, &selected, direction)
}

/// 暂存 hunk 里选中的行（工作区 diff 的子集应用到索引）。
pub fn stage_lines(cwd: &str, rel: &str, reference: &LinesRef) -> Result<(), String> {
    let root = require_repo_root(cwd)?;
    let patch = load_lines_patch(
        &root,
        rel,
        "unstaged",
        reference,
        LinePatchDirection::Forward,
    )?;
    apply_patch(
        &root,
        &["apply", "--cached", "--whitespace=nowarn", "-"],
        patch,
    )
}

/// 取消暂存 hunk 里选中的行（暂存区 diff 的子集从索引里反向撤掉）。
pub fn unstage_lines(cwd: &str, rel: &str, reference: &LinesRef) -> Result<(), String> {
    let root = require_repo_root(cwd)?;
    let patch = load_lines_patch(&root, rel, "staged", reference, LinePatchDirection::Reverse)?;
    apply_patch(
        &root,
        &["apply", "--cached", "-R", "--whitespace=nowarn", "-"],
        patch,
    )
}

/// 丢弃没暂存的 hunk 里选中的行（工作区 diff 的子集反向应用到工作区）。
pub fn discard_lines(cwd: &str, rel: &str, reference: &LinesRef) -> Result<(), String> {
    let root = require_repo_root(cwd)?;
    let patch = load_lines_patch(
        &root,
        rel,
        "unstaged",
        reference,
        LinePatchDirection::Reverse,
    )?;
    apply_patch(&root, &["apply", "-R", "--whitespace=nowarn", "-"], patch)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_escapes_absolute_and_git_internal() {
        for bad in [
            "../x.txt",
            "a/../../x",
            "C:/x",
            "/x",
            "\\\\server\\share",
            ".git/config",
            ".git",
            "",
            ".",
            "a/..",
        ] {
            assert!(normalize_relative(bad).is_err(), "{bad}");
        }
        assert_eq!(
            normalize_relative("src 目录/文件 一.txt").unwrap(),
            "src 目录/文件 一.txt"
        );
        assert_eq!(normalize_relative("a/../b.txt").unwrap(), "b.txt");
        assert_eq!(
            normalize_relative(".GIT/config").unwrap_err(),
            "path is inside .git"
        );
        assert_eq!(normalize_relative("..cache/x").unwrap(), "..cache/x");
    }
}

#[cfg(test)]
mod operation_tests {
    use super::*;
    use crate::features::git::types::{DiffLineKind, GitDiffHunk, GitFileDiff};
    use std::path::Path;
    use std::process::Command;

    fn git(cwd: &Path, args: &[&str]) -> bool {
        Command::new("git")
            .args(args)
            .current_dir(cwd)
            .output()
            .map(|output| output.status.success())
            .unwrap_or(false)
    }

    fn git_out(cwd: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .args(args)
            .current_dir(cwd)
            .output()
            .expect("run git");
        assert!(output.status.success(), "git {args:?} failed");
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    fn repo() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("omp-studio-review-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(git(&dir, &["init", "-q"]));
        assert!(git(&dir, &["config", "user.email", "test@example.com"]));
        assert!(git(&dir, &["config", "user.name", "test"]));
        assert!(git(&dir, &["config", "core.autocrlf", "false"]));
        std::fs::write(
            dir.join("file.txt"),
            "one\ntwo\nthree\nfour\nfive\nsix\nseven\neight\nnine\nten\n",
        )
        .unwrap();
        assert!(git(&dir, &["add", "file.txt"]));
        assert!(git(&dir, &["commit", "-q", "-m", "init"]));
        dir
    }

    #[test]
    fn discard_removes_file_matches_the_shared_rule() {
        use super::super::types::GitChangeKind::{Added, Copied, Modified};
        use super::discard_removes_file;
        assert!(discard_removes_file(None, false));
        assert!(!discard_removes_file(None, true));
        assert!(discard_removes_file(Some(Added), true));
        assert!(discard_removes_file(Some(Copied), true));
        assert!(!discard_removes_file(Some(Modified), true));
    }

    fn hunks(dir: &Path, area: &str) -> Vec<GitDiffHunk> {
        match get_file_diff(&dir.to_string_lossy(), "file.txt", area, false, false).unwrap() {
            GitFileDiff::Text { hunks, .. } => hunks,
            other => panic!("expected text diff, got {other:?}"),
        }
    }

    fn pair(hunk: &GitDiffHunk, old_no: u64, new_no: u64) -> Vec<usize> {
        let del = hunk
            .lines
            .iter()
            .position(|line| line.kind == DiffLineKind::Del && line.old_no == Some(old_no))
            .expect("deleted line");
        let add = hunk
            .lines
            .iter()
            .position(|line| line.kind == DiffLineKind::Add && line.new_no == Some(new_no))
            .expect("added line");
        vec![del, add]
    }

    #[test]
    fn stages_unstages_and_discards_hunks_and_lines() {
        let dir = repo();
        let file = dir.join("file.txt");
        std::fs::write(
            &file,
            "one\nTWO\nthree\nfour\nfive\nsix\nseven\neight\nnine\nTEN\n",
        )
        .unwrap();

        let unstaged = hunks(&dir, "unstaged");
        assert_eq!(unstaged.len(), 2);
        stage_hunk(
            &dir.to_string_lossy(),
            "file.txt",
            &HunkRef {
                index: 0,
                header: unstaged[0].header.clone(),
            },
        )
        .unwrap();
        let staged = git_out(&dir, &["diff", "--cached", "--", "file.txt"]);
        assert!(staged.contains("+TWO"), "{staged}");
        assert!(!staged.contains("TEN"), "{staged}");
        let unstaged = git_out(&dir, &["diff", "--", "file.txt"]);
        assert!(unstaged.contains("+TEN"), "{unstaged}");
        assert!(!unstaged.contains("TWO"), "{unstaged}");

        let staged_hunks = hunks(&dir, "staged");
        assert_eq!(staged_hunks.len(), 1);
        unstage_hunk(
            &dir.to_string_lossy(),
            "file.txt",
            &HunkRef {
                index: 0,
                header: staged_hunks[0].header.clone(),
            },
        )
        .unwrap();
        assert!(git_out(&dir, &["diff", "--cached", "--", "file.txt"]).is_empty());

        let unstaged = hunks(&dir, "unstaged");
        assert_eq!(unstaged.len(), 2);
        discard_hunk(
            &dir.to_string_lossy(),
            "file.txt",
            &HunkRef {
                index: 0,
                header: unstaged[0].header.clone(),
            },
        )
        .unwrap();
        let content = std::fs::read_to_string(&file).unwrap();
        assert!(content.contains("two\n"), "{content}");
        assert!(content.contains("TEN\n"), "{content}");

        assert!(git(&dir, &["checkout", "--", "file.txt"]));
        std::fs::write(
            &file,
            "one\nTWO\nTHREE\nfour\nfive\nsix\nseven\neight\nnine\nten\n",
        )
        .unwrap();
        let unstaged = hunks(&dir, "unstaged");
        assert_eq!(unstaged.len(), 1);
        stage_lines(
            &dir.to_string_lossy(),
            "file.txt",
            &LinesRef {
                index: 0,
                header: unstaged[0].header.clone(),
                lines: pair(&unstaged[0], 2, 2),
            },
        )
        .unwrap();
        let staged = git_out(&dir, &["diff", "--cached", "--", "file.txt"]);
        assert!(staged.contains("+TWO"), "{staged}");
        assert!(!staged.contains("THREE"), "{staged}");
        let unstaged = git_out(&dir, &["diff", "--", "file.txt"]);
        assert!(unstaged.contains("+THREE"), "{unstaged}");
        assert!(!unstaged.contains("+TWO"), "{unstaged}");

        let staged_hunks = hunks(&dir, "staged");
        assert_eq!(staged_hunks.len(), 1);
        unstage_lines(
            &dir.to_string_lossy(),
            "file.txt",
            &LinesRef {
                index: 0,
                header: staged_hunks[0].header.clone(),
                lines: pair(&staged_hunks[0], 2, 2),
            },
        )
        .unwrap();
        assert!(git_out(&dir, &["diff", "--cached", "--", "file.txt"]).is_empty());

        let unstaged = hunks(&dir, "unstaged");
        assert_eq!(unstaged.len(), 1);
        discard_lines(
            &dir.to_string_lossy(),
            "file.txt",
            &LinesRef {
                index: 0,
                header: unstaged[0].header.clone(),
                lines: pair(&unstaged[0], 3, 3),
            },
        )
        .unwrap();
        let content = std::fs::read_to_string(&file).unwrap();
        assert!(content.contains("TWO\n"), "{content}");
        assert!(content.contains("three\n"), "{content}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
