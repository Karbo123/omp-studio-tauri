// 列分支、切换分支（Git 菜单"切换分支…"）：`git switch`，不带 force、不 stash；本地改动会被覆盖时 git 拒绝，原话带回界面。
// 本地分支和远端分支都按主进程现列的为准，不信渲染进程传来的名字；新建的名字先过 `git check-ref-format`。
use super::exec::{
    current_branch, failure_message, git_raw, git_text, require_repo_root, DEFAULT_STDOUT_CAP,
    DEFAULT_TIMEOUT,
};
use super::types::{GitBranches, GitRemoteBranch, GitSwitchResult};

/// 切换分支的目标（IPC 校验后传入）：已有的本地分支、远端分支（建同名本地分支跟踪它）、从当前提交新建的分支。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SwitchTarget {
    Local { name: String },
    Remote { ref_name: String },
    Create { name: String },
}

/// 把 `for-each-ref --format=%(refname)` 的输出拆成本地和远端分支：远端按已配置的 remote 名认前缀
/// （remote 名里可以有斜杠，取最长的那个），`<remote>/HEAD` 不列；本地有同名分支的远端分支不列。
pub fn parse_branches(refs: &str, remotes: &str, current: Option<String>) -> GitBranches {
    let remote_names: Vec<&str> = remotes
        .split('\n')
        .filter(|line| !line.is_empty())
        .collect();
    let mut local = Vec::new();
    let mut remote = Vec::new();
    for reference in refs.split('\n').filter(|line| !line.is_empty()) {
        if let Some(name) = reference.strip_prefix("refs/heads/") {
            local.push(name.to_string());
            continue;
        }
        let Some(short) = reference.strip_prefix("refs/remotes/") else {
            continue;
        };
        let owner = remote_names
            .iter()
            .filter_map(|remote_name| {
                short
                    .strip_prefix(remote_name)
                    .and_then(|rest| rest.strip_prefix('/'))
                    .map(|name| (*remote_name, name))
            })
            .max_by_key(|(remote_name, _)| remote_name.len());
        let Some((_, name)) = owner else {
            continue;
        };
        if !name.is_empty() && name != "HEAD" {
            remote.push(GitRemoteBranch {
                ref_name: short.to_string(),
                name: name.to_string(),
            });
        }
    }
    remote.retain(|branch| !local.contains(&branch.name));
    GitBranches {
        current,
        local,
        remote,
    }
}

/// 任务目录仓库的分支：本地分支按最近提交排在前面，remote 只列本地没有同名分支的远端分支。
pub fn list_branches(cwd: &str) -> Result<GitBranches, String> {
    let root = require_repo_root(cwd)?;
    let refs = git_text(
        &root,
        &[
            "for-each-ref",
            "--sort=-committerdate",
            "--format=%(refname)",
            "refs/heads",
            "refs/remotes",
        ],
    )
    .map_err(|error| error.message())?;
    let remotes = git_text(&root, &["remote"]).map_err(|error| error.message())?;
    let current = current_branch(&root)?;
    Ok(parse_branches(&refs, &remotes, current))
}

/// 能当新分支名：`refs/heads/<name>` 是合法的引用名，且不以 `-` 开头（会被当成选项）。
fn valid_branch_name(root: &str, name: &str) -> Result<bool, String> {
    if name.is_empty() || name.starts_with('-') {
        return Ok(false);
    }
    let output = git_raw(
        root,
        &["check-ref-format", &format!("refs/heads/{name}")],
        None,
        DEFAULT_TIMEOUT,
        DEFAULT_STDOUT_CAP,
    )
    .map_err(|error| error.message())?;
    Ok(output.code == 0)
}

/// 切到 target：本地分支直接切；远端分支建同名本地分支并跟踪它；新分支从当前提交建。
/// `--no-guess` 不做 DWIM；不带 force、不 stash，本地改动会被覆盖时 git 拒绝并返回 `failed` + 原话。
pub fn switch_branch(cwd: &str, target: &SwitchTarget) -> Result<GitSwitchResult, String> {
    let root = require_repo_root(cwd)?;
    let branches = list_branches(&root)?;
    let (branch, args): (String, Vec<String>) = match target {
        SwitchTarget::Local { name } => {
            if !branches.local.contains(name) {
                return Err("unknown local branch".into());
            }
            // --end-of-options：仓库里若真有一个以 - 开头的分支名，也不会被当成选项。
            (
                name.clone(),
                vec![
                    "switch".into(),
                    "--no-guess".into(),
                    "--end-of-options".into(),
                    name.clone(),
                ],
            )
        }
        SwitchTarget::Remote { ref_name } => {
            let Some(found) = branches
                .remote
                .iter()
                .find(|branch| &branch.ref_name == ref_name)
            else {
                return Err("unknown remote branch".into());
            };
            (
                found.name.clone(),
                vec![
                    "switch".into(),
                    "--no-guess".into(),
                    "--create".into(),
                    found.name.clone(),
                    "--track".into(),
                    "--end-of-options".into(),
                    found.ref_name.clone(),
                ],
            )
        }
        SwitchTarget::Create { name } => {
            let branch = name.trim().to_string();
            if !valid_branch_name(&root, &branch)? {
                return Ok(GitSwitchResult::Failed {
                    message: format!("\"{branch}\" is not a valid branch name"),
                });
            }
            if branches.local.contains(&branch) {
                return Ok(GitSwitchResult::Failed {
                    message: format!("branch \"{branch}\" already exists"),
                });
            }
            (
                branch.clone(),
                vec![
                    "switch".into(),
                    "--no-guess".into(),
                    "--create".into(),
                    branch,
                ],
            )
        }
    };
    let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let output = git_raw(&root, &arg_refs, None, DEFAULT_TIMEOUT, DEFAULT_STDOUT_CAP)
        .map_err(|error| error.message())?;
    if output.code == 0 {
        return Ok(GitSwitchResult::Switched { branch });
    }
    let message = failure_message(&output);
    log::warn!("git switch failed: {message}");
    Ok(GitSwitchResult::Failed { message })
}

/// worktree 任务的分支固定（合并回基分支、丢弃都认它）；omp 跑着或等你确认时不换掉它脚下的文件。
pub fn task_switch_block(has_worktree: bool, status: &str) -> Option<&'static str> {
    if has_worktree {
        return Some("a worktree task stays on its own branch");
    }
    if matches!(status, "running" | "needs_you") {
        return Some("wait until the task stops before switching branches");
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            let dir =
                std::env::temp_dir().join(format!("omp-studio-branches-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn git(dir: &Path, args: &[&str], date: Option<&str>) -> String {
        let mut command = Command::new("git");
        command.args(args).current_dir(dir);
        if let Some(date) = date {
            command
                .env("GIT_AUTHOR_DATE", date)
                .env("GIT_COMMITTER_DATE", date);
        }
        let output = command.output().expect("git should run");
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout)
            .trim_end()
            .to_string()
    }

    fn fresh_repo(scratch: &Path, name: &str) -> PathBuf {
        let dir = scratch.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        git(&dir, &["init", "-q", "-b", "main"], None);
        git(&dir, &["config", "user.email", "test@example.com"], None);
        git(&dir, &["config", "user.name", "test"], None);
        std::fs::write(dir.join("a.txt"), "a").unwrap();
        git(&dir, &["add", "a.txt"], None);
        git(&dir, &["commit", "-q", "-m", "init"], None);
        dir
    }

    fn bare_remote(scratch: &Path, name: &str) -> PathBuf {
        let remote = scratch.join(name);
        std::fs::create_dir_all(&remote).unwrap();
        git(&remote, &["init", "-q", "--bare", "-b", "main"], None);
        remote
    }

    #[test]
    fn parses_remote_prefixes_with_slashes_and_skips_head_and_local_names() {
        let refs = [
            "refs/heads/main",
            "refs/heads/功能",
            "refs/remotes/origin/main",
            "refs/remotes/origin/feature/x",
            "refs/remotes/origin/HEAD",
            "refs/remotes/team/x/shared",
            "refs/remotes/team/x/main",
        ]
        .join("\n");
        // team 是 team/x 的前缀：要按最长的 remote 名认，不能把 team/x/shared 算成 team 下的 x/shared。
        let branches = parse_branches(&refs, "origin\nteam\nteam/x\n", Some("main".into()));
        assert_eq!(branches.local, vec!["main", "功能"]);
        assert_eq!(
            branches.remote,
            vec![
                GitRemoteBranch {
                    ref_name: "origin/feature/x".into(),
                    name: "feature/x".into(),
                },
                GitRemoteBranch {
                    ref_name: "team/x/shared".into(),
                    name: "shared".into(),
                },
            ]
        );
    }

    #[test]
    fn lists_local_by_recent_commit_and_remote_branches_not_local() {
        let scratch = Scratch::new();
        let dir = fresh_repo(&scratch.0, "仓库 1");
        let remote = bare_remote(&scratch.0, "远端 1.git");
        let dir_text = dir.to_str().unwrap();
        git(
            &dir,
            &["remote", "add", "origin", remote.to_str().unwrap()],
            None,
        );
        git(&dir, &["push", "-q", "origin", "main"], None);
        git(&dir, &["switch", "-q", "-c", "功能/新"], None);
        std::fs::write(dir.join("a.txt"), "changed\n").unwrap();
        // 提交时间定在将来：和模板仓库的提交不会落在同一秒，排序是确定的。
        git(&dir, &["commit", "-qam", "新"], Some("2099-01-01T00:00:00"));
        git(&dir, &["push", "-q", "origin", "功能/新:远端独有"], None);
        git(&dir, &["remote", "set-head", "origin", "main"], None);
        git(&dir, &["fetch", "-q", "origin"], None);

        let branches = list_branches(dir_text).unwrap();
        assert_eq!(branches.current.as_deref(), Some("功能/新"));
        assert_eq!(branches.local, vec!["功能/新", "main"]);
        assert_eq!(
            branches.remote,
            vec![GitRemoteBranch {
                ref_name: "origin/远端独有".into(),
                name: "远端独有".into(),
            }]
        );
    }

    #[test]
    fn switches_local_creates_branch_and_tracks_remote() {
        let scratch = Scratch::new();
        let dir = fresh_repo(&scratch.0, "仓库 2");
        let dir_text = dir.to_str().unwrap();
        git(&dir, &["branch", "旧-分支"], None);

        assert_eq!(
            switch_branch(
                dir_text,
                &SwitchTarget::Local {
                    name: "旧-分支".into()
                }
            )
            .unwrap(),
            GitSwitchResult::Switched {
                branch: "旧-分支".into()
            }
        );
        assert_eq!(git(&dir, &["branch", "--show-current"], None), "旧-分支");

        assert_eq!(
            switch_branch(
                dir_text,
                &SwitchTarget::Create {
                    name: "  feature/x  ".into()
                }
            )
            .unwrap(),
            GitSwitchResult::Switched {
                branch: "feature/x".into()
            }
        );
        assert_eq!(git(&dir, &["branch", "--show-current"], None), "feature/x");

        let remote = bare_remote(&scratch.0, "远端 2.git");
        git(
            &dir,
            &["remote", "add", "origin", remote.to_str().unwrap()],
            None,
        );
        git(&dir, &["push", "-q", "origin", "main:只在远端"], None);
        git(&dir, &["fetch", "-q", "origin"], None);
        assert_eq!(
            switch_branch(
                dir_text,
                &SwitchTarget::Remote {
                    ref_name: "origin/只在远端".into()
                }
            )
            .unwrap(),
            GitSwitchResult::Switched {
                branch: "只在远端".into()
            }
        );
        assert_eq!(git(&dir, &["branch", "--show-current"], None), "只在远端");
        assert_eq!(
            git(
                &dir,
                &["rev-parse", "--abbrev-ref", "只在远端@{upstream}"],
                None
            ),
            "origin/只在远端"
        );
    }

    #[test]
    fn refuses_when_uncommitted_changes_would_be_overwritten() {
        let scratch = Scratch::new();
        let dir = fresh_repo(&scratch.0, "仓库 3");
        let dir_text = dir.to_str().unwrap();
        git(&dir, &["switch", "-q", "-c", "other"], None);
        std::fs::write(dir.join("a.txt"), "other\n").unwrap();
        git(&dir, &["commit", "-qam", "other"], None);
        git(&dir, &["switch", "-q", "main"], None);
        std::fs::write(dir.join("a.txt"), "未提交的改动\n").unwrap();

        let result = switch_branch(
            dir_text,
            &SwitchTarget::Local {
                name: "other".into(),
            },
        )
        .unwrap();
        match result {
            GitSwitchResult::Failed { message } => {
                assert!(
                    message.contains("would be overwritten"),
                    "message: {message}"
                );
            }
            other => panic!("expected failed, got {other:?}"),
        }
        assert_eq!(git(&dir, &["branch", "--show-current"], None), "main");
        assert_eq!(git(&dir, &["diff", "--name-only"], None), "a.txt");
        assert_eq!(
            std::fs::read_to_string(dir.join("a.txt")).unwrap(),
            "未提交的改动\n"
        );
    }

    #[test]
    fn rejects_invalid_existing_and_unknown_targets() {
        let scratch = Scratch::new();
        let dir = fresh_repo(&scratch.0, "仓库 4");
        let dir_text = dir.to_str().unwrap();
        for name in ["a..b", "with space", "-f", "@{-1}", "   "] {
            match switch_branch(dir_text, &SwitchTarget::Create { name: name.into() }).unwrap() {
                GitSwitchResult::Failed { message } => {
                    assert!(
                        message.contains("is not a valid branch name"),
                        "{name}: {message}"
                    );
                }
                other => panic!("{name}: expected failed, got {other:?}"),
            }
        }
        match switch_branch(
            dir_text,
            &SwitchTarget::Create {
                name: "main".into(),
            },
        )
        .unwrap()
        {
            GitSwitchResult::Failed { message } => {
                assert!(message.contains("already exists"), "message: {message}");
            }
            other => panic!("expected failed, got {other:?}"),
        }
        assert_eq!(
            git(&dir, &["branch", "--format=%(refname:short)"], None),
            "main"
        );
        assert!(
            switch_branch(dir_text, &SwitchTarget::Local { name: "-f".into() })
                .unwrap_err()
                .contains("unknown local branch")
        );
        assert!(switch_branch(
            dir_text,
            &SwitchTarget::Remote {
                ref_name: "origin/x".into()
            }
        )
        .unwrap_err()
        .contains("unknown remote branch"));
    }

    #[test]
    fn blocks_worktree_and_busy_tasks_only() {
        assert_eq!(
            task_switch_block(true, "idle"),
            Some("a worktree task stays on its own branch")
        );
        assert_eq!(
            task_switch_block(false, "running"),
            Some("wait until the task stops before switching branches")
        );
        assert_eq!(
            task_switch_block(false, "needs_you"),
            Some("wait until the task stops before switching branches")
        );
        assert_eq!(task_switch_block(false, "idle"), None);
        assert_eq!(task_switch_block(false, "stopped"), None);
        assert_eq!(task_switch_block(false, "error"), None);
    }
}
