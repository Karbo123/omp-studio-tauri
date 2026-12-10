// 任务 worktree：信息、合并回基分支、setup 脚本和用户确认记录。
// 创建 worktree 在任务创建（pool）里做；这里只处理已存在 worktree 的操作。
use std::collections::HashMap;
use std::path::Path;
use std::sync::OnceLock;

use parking_lot::Mutex;
use sha2::{Digest, Sha256};

use crate::settings::{read_json_file, write_json_atomic};
use crate::state::AppState;
use crate::tasks::registry::path_key;

use super::exec::{
    self, current_branch, find_repo, git_raw, git_text, head_commit, RepoLookup, DEFAULT_STDOUT_CAP,
    DEFAULT_TIMEOUT,
};
use super::status::status_at;
use super::types::{GitMergeResult, MergeBlockedReason, TaskWorktreeInfo, WorktreeSetupInfo};

/// 项目目录必须正好是仓库根：任务的 cwd 就是 worktree 根，子目录项目没法一一对应。
fn require_repo_root_project(project_path: &str) -> Result<String, String> {
    match find_repo(project_path)? {
        RepoLookup::GitMissing => Err("git was not found on PATH".into()),
        RepoLookup::NotGit => Err("worktrees need a git repository".into()),
        RepoLookup::Ok { root } => {
            if path_key(project_path) != path_key(&root) {
                return Err("the project folder must be the repository root to use a worktree".into());
            }
            Ok(root)
        }
    }
}

/// 项目目录能不能开 worktree 任务（git 可用、目录正好是仓库根）。
pub fn is_repo_root_project(project_path: &str) -> bool {
    require_repo_root_project(project_path).is_ok()
}

// ───────── setup 脚本 ─────────

pub struct SetupScript {
    /// 相对仓库根的文件名，界面据此提示"创建时会运行 xxx"。
    pub name: String,
    /// 文件内容的 sha256（十六进制）：用户的确认按它记，内容变了要重新确认。
    pub sha256: String,
}

/// 项目级 setup 脚本：仓库根下 `.omp-studio/setup.ps1`（Windows）、`setup.cmd`（Windows）、`setup.sh`（其他系统），
/// 按这个顺序取第一个存在的。
pub fn find_setup_script(repo_root: &str) -> Option<SetupScript> {
    let names: &[&str] = if cfg!(windows) {
        &["setup.ps1", "setup.cmd"]
    } else {
        &["setup.sh"]
    };
    for name in names {
        let file = Path::new(repo_root).join(".omp-studio").join(name);
        if let Ok(bytes) = std::fs::read(&file) {
            let mut hasher = Sha256::new();
            hasher.update(&bytes);
            return Some(SetupScript {
                name: format!(".omp-studio/{name}"),
                sha256: format!("{:x}", hasher.finalize()),
            });
        }
    }
    None
}

// ───────── 信息 ─────────

pub fn worktree_info(repo_root: &str, branch: &str, base_branch: &str) -> Result<TaskWorktreeInfo, String> {
    let range = format!("{base_branch}..{branch}");
    let output = git_raw(
        repo_root,
        &["rev-list", "--count", "--end-of-options", &range],
        None,
        DEFAULT_TIMEOUT,
        DEFAULT_STDOUT_CAP,
    )
    .map_err(|error| error.message())?;
    let commits_ahead = if output.code == 0 {
        String::from_utf8_lossy(&output.stdout).trim().parse().unwrap_or(0)
    } else {
        0
    };
    Ok(TaskWorktreeInfo {
        branch: branch.to_string(),
        base_branch: base_branch.to_string(),
        commits_ahead,
    })
}

// ───────── 合并 ─────────

/// 在主仓库里把 worktree 分支合进基分支（`git merge --no-edit`，能快进就快进）。
/// 冲突时 `merge --abort` 退回合并前的状态并报告冲突文件，不做任何自动解决。
pub fn merge_worktree(
    repo_root: &str,
    worktree_path: &str,
    branch: &str,
    base_branch: &str,
) -> Result<GitMergeResult, String> {
    let checked_out = current_branch(repo_root)?;
    if checked_out.as_deref() != Some(base_branch) {
        return Ok(GitMergeResult::Blocked {
            reason: MergeBlockedReason::BaseNotCheckedOut,
            current_branch: Some(checked_out),
        });
    }
    if !status_at(worktree_path)?.files.is_empty() {
        return Ok(GitMergeResult::Blocked {
            reason: MergeBlockedReason::WorktreeDirty,
            current_branch: None,
        });
    }
    if status_at(repo_root)?
        .files
        .iter()
        .any(|file| file.unstaged != Some(super::types::GitChangeKind::Untracked))
    {
        return Ok(GitMergeResult::Blocked {
            reason: MergeBlockedReason::BaseDirty,
            current_branch: None,
        });
    }
    if worktree_info(repo_root, branch, base_branch)?.commits_ahead == 0 {
        return Ok(GitMergeResult::NothingToMerge);
    }

    let output = git_raw(
        repo_root,
        &["merge", "--no-edit", "--end-of-options", branch],
        None,
        DEFAULT_TIMEOUT,
        DEFAULT_STDOUT_CAP,
    )
    .map_err(|error| error.message())?;
    if output.code == 0 {
        return Ok(GitMergeResult::Merged {
            commit: head_commit(repo_root)?,
        });
    }

    let conflicts: Vec<String> = git_text(
        repo_root,
        &["diff", "--name-only", "--diff-filter=U", "-z"],
    )
    .map_err(|error| error.message())?
    .split('\0')
    .filter(|path| !path.is_empty())
    .map(str::to_string)
    .collect();
    // 无论什么原因失败，都不能把主仓库留在合并中途。
    let merge_head = git_raw(
        repo_root,
        &["rev-parse", "-q", "--verify", "MERGE_HEAD"],
        None,
        DEFAULT_TIMEOUT,
        DEFAULT_STDOUT_CAP,
    )
    .map_err(|error| error.message())?;
    if merge_head.code == 0 {
        exec::git(repo_root, &["merge", "--abort"]).map_err(|error| error.message())?;
    }
    if !conflicts.is_empty() {
        return Ok(GitMergeResult::Conflict { files: conflicts });
    }
    Err(super::exec::failure_message(&output))
}

// ───────── setup 确认记录 ─────────

type ConsentRecords = HashMap<String, Vec<String>>;

fn consent_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

fn consent_file(state: &AppState) -> std::path::PathBuf {
    state.paths.user_data.join("setup-consent.json")
}

fn read_consent(state: &AppState) -> ConsentRecords {
    let Some(value) = read_json_file(&consent_file(state)) else {
        return HashMap::new();
    };
    let mut records = ConsentRecords::new();
    if let Some(object) = value.as_object() {
        for (key, value) in object {
            if let Some(items) = value.as_array() {
                let hashes: Vec<String> = items
                    .iter()
                    .filter_map(|item| item.as_str().map(str::to_string))
                    .collect();
                records.insert(key.clone(), hashes);
            }
        }
    }
    records
}

pub fn setup_approved(state: &AppState, project_path: &str, sha256: &str) -> bool {
    read_consent(state)
        .get(&path_key(project_path))
        .is_some_and(|hashes| hashes.iter().any(|hash| hash == sha256))
}

/// 记下这个项目的这份脚本内容已确认（写入串行，原子替换）。
pub fn approve_setup(state: &AppState, project_path: &str, sha256: &str) -> Result<(), String> {
    let _guard = consent_lock().lock();
    let mut records = read_consent(state);
    let key = path_key(project_path);
    let known = records.entry(key).or_default();
    if known.iter().any(|hash| hash == sha256) {
        return Ok(());
    }
    known.push(sha256.to_string());
    write_json_atomic(&consent_file(state), &records).map_err(|error| error.to_string())
}

/// setup 脚本信息（渲染进程据此决定要不要弹确认框）。
pub fn setup_info(state: &AppState, project_path: &str) -> Option<WorktreeSetupInfo> {
    let script = find_setup_script(project_path)?;
    Some(WorktreeSetupInfo {
        approved: setup_approved(state, project_path, &script.sha256),
        name: script.name,
        sha256: script.sha256,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn finds_setup_script_and_hashes_content() {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "omp-studio-setup-{}-{stamp}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".omp-studio")).unwrap();
        let name = if cfg!(windows) { "setup.ps1" } else { "setup.sh" };
        std::fs::write(dir.join(".omp-studio").join(name), "echo hello\n").unwrap();
        let script = find_setup_script(dir.to_str().unwrap()).unwrap();
        assert_eq!(script.name, format!(".omp-studio/{name}"));
        assert_eq!(script.sha256.len(), 64);
        assert!(script.sha256.bytes().all(|byte| byte.is_ascii_hexdigit()));
        // 没有 .omp-studio 的目录不是仓库，也不能开 worktree。
        assert!(!is_repo_root_project(dir.to_str().unwrap()));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
