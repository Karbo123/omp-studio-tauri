// 提交、推送、开 PR。永远不强推；提交信息和 PR 正文走 stdin。
use std::time::Duration;

use super::exec::{
    self, current_branch, failure_message, git, git_raw, git_text, has_commits, head_commit,
    push_remote, require_repo_root, Output, RunError, RunOptions, DEFAULT_STDOUT_CAP,
    DEFAULT_TIMEOUT,
};
use super::status::status_at;
use super::types::{GitCommitResult, GitLastCommit, GitPullRequestResult, GitPushResult};

const PUSH_TIMEOUT: Duration = Duration::from_secs(5 * 60);

fn is_rejected(message: &str) -> bool {
    message.contains("[rejected]")
        || message.contains("non-fast-forward")
        || message.contains("fetch first")
}

fn is_unauthenticated(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("gh auth login") || lower.contains("not logged in") || lower.contains("gh_token")
}

/// 提交。stageAll 为 true 时先 `git add -A`；否则只提交已暂存的内容。
/// amend 为 true 时改写 HEAD：不要求有暂存内容（只改信息也行），暂存的改动并入上一次提交。
pub fn commit(
    cwd: &str,
    message: &str,
    stage_all: bool,
    amend: bool,
) -> Result<GitCommitResult, String> {
    let root = require_repo_root(cwd)?;
    if message.trim().is_empty() {
        return Err("commit message is empty".into());
    }
    if amend && !has_commits(&root)? {
        return Ok(GitCommitResult::Failed {
            message: "there is no commit to amend".into(),
        });
    }
    if stage_all {
        git(&root, &["add", "-A"]).map_err(|error| error.message())?;
    }
    let status = status_at(&root)?;
    if status
        .files
        .iter()
        .any(|file| file.staged == Some(super::types::GitChangeKind::Conflicted))
    {
        return Ok(GitCommitResult::Failed {
            message: "resolve the merge conflicts before committing".into(),
        });
    }
    if !amend && !status.files.iter().any(|file| file.staged.is_some()) {
        return Ok(GitCommitResult::NothingToCommit);
    }
    let mut args = vec!["commit"];
    if amend {
        args.push("--amend");
    }
    args.push("-F");
    args.push("-");
    let output = git_raw(
        &root,
        &args,
        Some(message.as_bytes().to_vec()),
        DEFAULT_TIMEOUT,
        DEFAULT_STDOUT_CAP,
    )
    .map_err(|error| error.message())?;
    if output.code != 0 {
        let message = failure_message(&output);
        log::warn!("git commit failed: {message}");
        return Ok(GitCommitResult::Failed { message });
    }
    Ok(GitCommitResult::Committed {
        commit: head_commit(&root)?,
    })
}

/// 上一次提交（HEAD）的信息和是否已在远端分支里；还没有提交返回 null。
pub fn last_commit(cwd: &str) -> Result<Option<GitLastCommit>, String> {
    let root = require_repo_root(cwd)?;
    if !has_commits(&root)? {
        return Ok(None);
    }
    let (message, not_on_remote) = std::thread::scope(|scope| {
        let message = scope.spawn(|| git_text(&root, &["log", "-1", "--format=%B"]));
        let unpushed =
            scope.spawn(|| git_text(&root, &["rev-list", "-n1", "HEAD", "--not", "--remotes"]));
        (message.join(), unpushed.join())
    });
    let message = message
        .map_err(|_| "reading the last commit failed".to_string())?
        .map_err(|error| error.message())?;
    let not_on_remote = not_on_remote
        .map_err(|_| "reading the unpushed commits failed".to_string())?
        .map_err(|error| error.message())?;
    Ok(Some(GitLastCommit {
        commit: head_commit(&root)?,
        message: message.trim_end().to_string(),
        pushed: not_on_remote.is_empty(),
    }))
}

/// 推送当前分支。已有 upstream 就照它推；没有就选 remote（只有一个就用它，否则 origin）并设 upstream。
pub fn push(cwd: &str) -> Result<GitPushResult, String> {
    let root = require_repo_root(cwd)?;
    let Some(branch) = current_branch(&root)? else {
        return Ok(GitPushResult::DetachedHead);
    };
    let (remote, has_upstream) = push_remote(&root, &branch)?;
    let Some(remote) = remote else {
        return Ok(GitPushResult::NoRemote);
    };
    // 完整 refspec：分支名以 `+` 开头时 `push <remote> +foo` 会变成强推。目标取 branch.<b>.merge
    // （上游分支名可能不同），没有就用同名；没有任何 force 参数。--end-of-options 防止 remote 名被当成选项。
    let merge = if has_upstream {
        let key = format!("branch.{branch}.merge");
        let output = git_raw(
            &root,
            &["config", "--get", &key],
            None,
            DEFAULT_TIMEOUT,
            DEFAULT_STDOUT_CAP,
        )
        .map_err(|error| error.message())?;
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    } else {
        String::new()
    };
    let target = if merge.starts_with("refs/heads/") {
        merge
    } else {
        format!("refs/heads/{branch}")
    };
    let refspec = format!("refs/heads/{branch}:{target}");
    let mut args: Vec<String> = vec!["push".into()];
    if !has_upstream {
        args.push("--set-upstream".into());
    }
    args.push("--end-of-options".into());
    args.push(remote.clone());
    args.push(refspec);
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let output = git_raw(&root, &refs, None, PUSH_TIMEOUT, DEFAULT_STDOUT_CAP)
        .map_err(|error| error.message())?;
    if output.code == 0 {
        return Ok(GitPushResult::Pushed { remote, branch });
    }
    let message = failure_message(&output);
    log::warn!("git push failed: {message}");
    Ok(if is_rejected(&message) {
        GitPushResult::Rejected { message }
    } else {
        GitPushResult::Failed { message }
    })
}

fn gh_run(root: &str, args: Vec<String>, body: String) -> Result<Output, RunError> {
    exec::run(RunOptions {
        program: "gh",
        args,
        cwd: Some(root),
        env: Vec::new(),
        input: Some(body.into_bytes()),
        timeout: PUSH_TIMEOUT,
        stdout_cap: 4 * 1024 * 1024,
        cancel: None,
    })
}

/// `gh pr create`；gh 不在 PATH 上（或没登录）是类型化结果。
pub fn create_pull_request(
    cwd: &str,
    title: &str,
    body: &str,
    base: Option<String>,
) -> Result<GitPullRequestResult, String> {
    let root = require_repo_root(cwd)?;
    let Some(branch) = current_branch(&root)? else {
        return Ok(GitPullRequestResult::Failed {
            message: "HEAD is detached; check out a branch first".into(),
        });
    };
    if title.trim().is_empty() {
        return Err("PR title is empty".into());
    }
    let mut args = vec![
        "pr".to_string(),
        "create".to_string(),
        "--title".to_string(),
        title.to_string(),
        "--body-file".to_string(),
        "-".to_string(),
        "--head".to_string(),
        branch,
    ];
    if let Some(base) = base {
        args.push("--base".into());
        args.push(base);
    }
    let result = match gh_run(&root, args, body.to_string()) {
        Ok(output) => output,
        Err(RunError::NotFound(_)) => return Ok(GitPullRequestResult::GhUnavailable),
        Err(error) => return Err(error.message()),
    };
    if result.code == 0 {
        let text = String::from_utf8_lossy(&result.stdout);
        let url = text.trim().lines().last().unwrap_or("").to_string();
        return Ok(GitPullRequestResult::Created { url });
    }
    let message = failure_message(&result);
    log::warn!("gh pr create failed: {message}");
    Ok(if is_unauthenticated(&message) {
        GitPullRequestResult::GhUnauthenticated
    } else {
        GitPullRequestResult::Failed { message }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_push_rejections() {
        assert!(is_rejected("! [rejected] main -> main (non-fast-forward)"));
        assert!(is_rejected("error: failed to push some refs (fetch first)"));
        assert!(!is_rejected("fatal: could not read from remote"));
    }

    #[test]
    fn classifies_gh_auth_failures() {
        assert!(is_unauthenticated(
            "To get started with GitHub CLI, run gh auth login"
        ));
        assert!(is_unauthenticated("HTTP 401: Not logged in"));
        assert!(is_unauthenticated("set GH_TOKEN"));
        assert!(!is_unauthenticated("no git remotes found"));
    }
}
