// 任务 worktree：信息、合并回基分支、setup 脚本和用户确认记录。
// 创建 worktree 在任务创建（pool）里做；这里只处理已存在 worktree 的操作。
use std::collections::HashMap;
use std::path::Path;
use std::sync::OnceLock;

use parking_lot::Mutex;
use serde_json::Value;
use sha1::{Digest, Sha1};
use sha2::Sha256;

use crate::settings::{read_json_file, write_json_atomic};
use crate::state::AppState;
use crate::tasks::registry::path_key;

use super::exec::{
    self, current_branch, find_repo, git_raw, git_text, head_commit, RepoLookup,
    DEFAULT_STDOUT_CAP, DEFAULT_TIMEOUT,
};
use super::status::status_at;
use super::types::{GitMergeResult, MergeBlockedReason, TaskWorktreeInfo, WorktreeSetupInfo};

/// 真实路径比较（符号链接 / junction 解析）；解析不了时退回词法 path_key。
fn real_path_key(path: &str) -> String {
    std::fs::canonicalize(path)
        .map(|path| path_key(&path.to_string_lossy()))
        .unwrap_or_else(|_| path_key(path))
}

/// 项目目录必须正好是仓库根：任务的 cwd 就是 worktree 根，子目录项目没法一一对应。
fn require_repo_root_project(project_path: &str) -> Result<String, String> {
    match find_repo(project_path)? {
        RepoLookup::GitMissing => Err("git was not found on PATH".into()),
        RepoLookup::NotGit => Err("worktrees need a git repository".into()),
        RepoLookup::Ok { root } => {
            if real_path_key(project_path) != real_path_key(&root) {
                return Err(
                    "the project folder must be the repository root to use a worktree".into(),
                );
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

pub fn worktree_info(
    repo_root: &str,
    branch: &str,
    base_branch: &str,
) -> Result<TaskWorktreeInfo, String> {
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
        String::from_utf8_lossy(&output.stdout)
            .trim()
            .parse()
            .unwrap_or(0)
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

    let conflicts: Vec<String> =
        git_text(repo_root, &["diff", "--name-only", "--diff-filter=U", "-z"])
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

fn read_consent(state: &AppState) -> Result<ConsentRecords, String> {
    read_consent_file(&consent_file(state))
}

fn read_consent_file(file: &std::path::Path) -> Result<ConsentRecords, String> {
    let text = match std::fs::read_to_string(file) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(HashMap::new()),
        Err(error) => return Err(format!("reading {} failed: {error}", file.display())),
    };
    let value: Value = serde_json::from_str(&text)
        .map_err(|error| format!("{} is not valid JSON: {error}", file.display()))?;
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
    Ok(records)
}

pub fn setup_approved(state: &AppState, project_path: &str, sha256: &str) -> bool {
    read_consent(state)
        .map(|records| {
            records
                .get(&path_key(project_path))
                .is_some_and(|hashes| hashes.iter().any(|hash| hash == sha256))
        })
        // 读失败按“未确认”处理（安全方向），但不会在写入时覆盖文件。
        .unwrap_or(false)
}

/// 记下这个项目的这份脚本内容已确认（写入串行，原子替换）。
pub fn approve_setup(state: &AppState, project_path: &str, sha256: &str) -> Result<(), String> {
    let _guard = consent_lock().lock();
    // 坏文件 / I/O 失败必须原样保留，不能被下一次确认覆盖成空表。
    let mut records = read_consent(state)?;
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
    fn repo_hash_uses_sha1_of_the_resolved_lowercase_path() {
        let hash = repo_hash("C:/work/My Project");
        assert_eq!(hash.len(), 7);
        assert!(hash.bytes().all(|byte| byte.is_ascii_hexdigit()));
        #[cfg(windows)]
        assert_eq!(hash, repo_hash(r"c:\WORK\my project\..\My Project"));
    }

    #[test]
    fn finds_setup_script_and_hashes_content() {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("omp-studio-setup-{}-{stamp}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".omp-studio")).unwrap();
        let name = if cfg!(windows) {
            "setup.ps1"
        } else {
            "setup.sh"
        };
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

// ───────── 创建 / 移除 / 清理 ─────────

pub struct CreatedWorktree {
    pub path: String,
    pub branch: String,
    pub base_branch: String,
}

const BRANCH_PREFIX: &str = "studio/";
const SETUP_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(600);
const SETUP_TAIL: usize = 2000;

fn expand_home(state: &AppState, value: &str) -> Option<std::path::PathBuf> {
    let expanded = if value == "~" || value.starts_with("~/") || value.starts_with("~\\") {
        state.paths.home.join(
            value
                .trim_start_matches('~')
                .trim_start_matches(['/', '\\']),
        )
    } else {
        std::path::PathBuf::from(value)
    };
    expanded.is_absolute().then_some(expanded)
}

fn worktrees_dir(state: &AppState, repo_root: &str) -> Result<std::path::PathBuf, String> {
    if let Ok(value) = std::env::var("OMP_WORKTREE_DIR") {
        if let Some(dir) = expand_home(state, &value) {
            return Ok(dir);
        }
    }
    let omp_path = state
        .omp
        .read()
        .get("path")
        .and_then(Value::as_str)
        .map(str::to_string);
    if let Some(path) = omp_path {
        // 参考版 runOmp：120s、NO_COLOR / FORCE_COLOR=0；超时或 spawn 失败让创建失败，而不是悄悄换目录。
        let output = exec::run(exec::RunOptions {
            program: &path,
            args: vec![
                "config".into(),
                "get".into(),
                "worktree.base".into(),
                "--json".into(),
            ],
            cwd: Some(repo_root),
            env: vec![
                ("NO_COLOR".into(), "1".into()),
                ("FORCE_COLOR".into(), "0".into()),
            ],
            input: None,
            timeout: std::time::Duration::from_secs(120),
            stdout_cap: 1024 * 1024,
            cancel: None,
        })
        .map_err(|error| format!("reading worktree.base failed: {}", error.message()))?;
        if output.code == 0 {
            if let Ok(value) = serde_json::from_slice::<Value>(&output.stdout) {
                let value = value
                    .get("value")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if let Some(dir) = expand_home(state, value) {
                    return Ok(dir);
                }
            }
        }
    }
    Ok(state.paths.home.join(".omp").join("wt"))
}

/// 词法解析路径（对齐 Node 的 `path.resolve`）：不碰磁盘、不产生 Windows `\\?\` 前缀。
fn lexical_resolve(path: &str) -> std::path::PathBuf {
    let path = Path::new(path);
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    let mut out = std::path::PathBuf::new();
    for component in absolute.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// 目录名里的仓库哈希：和 Electron 版 repo.ts 一样取 `sha1(pathKey(repoRoot))` 的前 7 位。
fn repo_hash(repo_root: &str) -> String {
    let key = lexical_resolve(repo_root).to_string_lossy().into_owned();
    let key = if cfg!(windows) {
        key.to_lowercase()
    } else {
        key
    };
    let mut hasher = Sha1::new();
    hasher.update(key.as_bytes());
    format!("{:x}", hasher.finalize())[..7].to_string()
}

fn tail_chars(text: &str, limit: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    chars[chars.len().saturating_sub(limit)..].iter().collect()
}

fn run_omp_worktree_add(
    omp_path: &str,
    repo_root: &str,
    branch: &str,
    path: &str,
) -> Result<(), String> {
    if let Some(parent) = Path::new(path).parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let output = exec::run_tail(
        omp_path,
        vec![
            "worktree".into(),
            "add".into(),
            "-C".into(),
            repo_root.into(),
            "-b".into(),
            branch.into(),
            "-q".into(),
            path.into(),
            "HEAD".into(),
        ],
        Some(repo_root),
        vec![
            ("NO_COLOR".into(), "1".into()),
            ("FORCE_COLOR".into(), "0".into()),
        ],
        std::time::Duration::from_secs(120),
        16 * 1024,
    )
    .map_err(|error| error.message())?;
    if output.code != 0 {
        let message = format!(
            "{}\n{}",
            output.stderr.trim(),
            String::from_utf8_lossy(&output.stdout).trim()
        );
        return Err(format!(
            "omp worktree add failed: {}",
            tail_chars(message.trim(), SETUP_TAIL)
        ));
    }
    Ok(())
}

fn run_setup_script(
    script: &SetupScript,
    repo_root: &str,
    worktree_path: &str,
) -> Result<(), String> {
    let file = Path::new(repo_root).join(&script.name);
    let file = file.to_string_lossy().into_owned();
    let (program, args): (&str, Vec<String>) = if file.ends_with(".ps1") {
        (
            "powershell.exe",
            vec![
                "-NoLogo".into(),
                "-NoProfile".into(),
                "-NonInteractive".into(),
                "-ExecutionPolicy".into(),
                "Bypass".into(),
                "-File".into(),
                file.clone(),
            ],
        )
    } else if file.ends_with(".cmd") {
        // exec::run 会在 Windows 上给 cmd.exe /d /s /c 的脚本参数套两层引号。
        (
            "cmd.exe",
            vec!["/d".into(), "/s".into(), "/c".into(), file.clone()],
        )
    } else {
        ("sh", vec![file.clone()])
    };
    let output = exec::run_tail(
        program,
        args,
        Some(worktree_path),
        vec![
            ("OMP_STUDIO_PROJECT_DIR".into(), repo_root.into()),
            ("OMP_STUDIO_WORKTREE_DIR".into(), worktree_path.into()),
        ],
        SETUP_TIMEOUT,
        SETUP_TAIL * 4,
    )
    .map_err(|error| error.message())?;
    if output.code != 0 {
        let text = format!(
            "{}\n{}",
            output.stderr,
            String::from_utf8_lossy(&output.stdout)
        );
        return Err(format!(
            "{} failed (exit {}): {}",
            script.name,
            output.code,
            tail_chars(text.trim(), SETUP_TAIL)
        ));
    }
    Ok(())
}

/// 从当前 HEAD 建 `studio/<slug>` 分支和 worktree，按用户确认过的 setup 脚本初始化。
/// 失败时回滚，不留半成品。
pub fn create_worktree(state: &AppState, project_path: &str) -> Result<CreatedWorktree, String> {
    let repo_root = require_repo_root_project(project_path)?;
    if !exec::has_commits(&repo_root)? {
        return Err(
            "the repository has no commits yet; commit once before using a worktree".into(),
        );
    }
    let base_branch = exec::current_branch(&repo_root)?.ok_or_else(|| {
        "the repository is on a detached HEAD; check out a branch before using a worktree"
            .to_string()
    })?;
    let approved = find_setup_script(&repo_root);
    if let Some(script) = &approved {
        if !setup_approved(state, project_path, &script.sha256) {
            return Err(format!("setup script not approved: {}", script.name));
        }
    }
    let omp_path = {
        let status = state.omp.read();
        if status.get("state").and_then(Value::as_str) != Some("ready") {
            return Err("omp is not ready".to_string());
        }
        status
            .get("path")
            .and_then(Value::as_str)
            .map(str::to_string)
    }
    .ok_or_else(|| "omp is not ready".to_string())?;
    let slug = uuid::Uuid::new_v4().to_string()[..8].to_string();
    let branch = format!("{BRANCH_PREFIX}{slug}");
    let path = worktrees_dir(state, &repo_root)?.join(format!("{slug}-{}", repo_hash(&repo_root)));
    let path_text = path.to_string_lossy().into_owned();
    run_omp_worktree_add(&omp_path, &repo_root, &branch, &path_text)?;
    if let Some(script) = approved {
        let current = find_setup_script(&repo_root);
        if current.as_ref().map(|current| &current.sha256) != Some(&script.sha256) {
            let _ = remove_worktree(&repo_root, &path_text, &branch);
            return Err(format!("setup script not approved: {}", script.name));
        }
        if let Err(error) = run_setup_script(&script, &repo_root, &path_text) {
            let _ = remove_worktree(&repo_root, &path_text, &branch);
            return Err(error);
        }
    }
    Ok(CreatedWorktree {
        path: path_text,
        branch,
        base_branch,
    })
}

struct RegisteredWorktree {
    path: String,
    branch: Option<String>,
}

fn list_worktrees(repo_root: &str) -> Result<Vec<RegisteredWorktree>, String> {
    let text = exec::git_text(repo_root, &["worktree", "list", "--porcelain", "-z"])
        .map_err(|error| error.message())?;
    let mut out = Vec::new();
    let mut current: Option<RegisteredWorktree> = None;
    for field in text.split('\0') {
        if let Some(path) = field.strip_prefix("worktree ") {
            if let Some(entry) = current.take() {
                out.push(entry);
            }
            current = Some(RegisteredWorktree {
                path: path.to_string(),
                branch: None,
            });
        } else if let Some(branch) = field.strip_prefix("branch refs/heads/") {
            if let Some(entry) = current.as_mut() {
                entry.branch = Some(branch.to_string());
            }
        }
    }
    if let Some(entry) = current {
        out.push(entry);
    }
    Ok(out)
}

fn path_identity(path: &str) -> String {
    std::fs::canonicalize(path)
        .map(|path| path_key(&path.to_string_lossy()))
        .unwrap_or_else(|_| path_key(path))
}

fn registered_worktree(repo_root: &str, worktree_path: &str, branch: &str) -> Result<bool, String> {
    if !branch.starts_with(BRANCH_PREFIX) {
        return Err("refusing to delete a branch that is not a studio branch".into());
    }
    if let Some(found) = list_worktrees(repo_root)?
        .into_iter()
        .find(|entry| path_identity(&entry.path) == path_identity(worktree_path))
    {
        if found.branch.as_deref() != Some(branch) {
            return Err("refusing to remove a worktree that is not on the task's branch".into());
        }
        return Ok(true);
    }
    if Path::new(worktree_path).exists() {
        return Err("refusing to remove a directory that is not a registered worktree".into());
    }
    Ok(false)
}

/// 参考版 rmWithRetry 只重试占用类错误：EBUSY / EPERM / EACCES / ENOTEMPTY。
fn retryable_remove_error(error: &std::io::Error) -> bool {
    // Windows：ACCESS_DENIED 5、SHARING_VIOLATION 32、DIR_NOT_EMPTY 145；Unix：EPERM 1、EACCES 13、EBUSY 16、ENOTEMPTY 39。
    matches!(error.raw_os_error(), Some(1 | 5 | 13 | 16 | 32 | 39 | 145))
}

fn remove_dir_retry(path: &str) -> Result<(), String> {
    for attempt in 0..8 {
        match std::fs::remove_dir_all(path) {
            Ok(()) => return Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) if attempt < 7 && retryable_remove_error(&error) => {
                std::thread::sleep(std::time::Duration::from_millis(50 * (attempt + 1)))
            }
            Err(error) => return Err(error.to_string()),
        }
    }
    Ok(())
}

/// 移除 worktree（含未提交改动）和分支；目录已经不在也清理分支。
pub fn remove_worktree(repo_root: &str, worktree_path: &str, branch: &str) -> Result<(), String> {
    if registered_worktree(repo_root, worktree_path, branch)? {
        // git 执行失败（启动失败 / 超时）时不能继续删目录：删除没被确认。
        exec::git_raw(
            repo_root,
            &["worktree", "remove", "--force", worktree_path],
            None,
            exec::DEFAULT_TIMEOUT,
            exec::DEFAULT_STDOUT_CAP,
        )
        .map_err(|error| error.message())?;
        exec::git_raw(
            repo_root,
            &["worktree", "prune"],
            None,
            exec::DEFAULT_TIMEOUT,
            exec::DEFAULT_STDOUT_CAP,
        )
        .map_err(|error| error.message())?;
        remove_dir_retry(worktree_path)?;
    }
    exec::git_raw(
        repo_root,
        &["worktree", "prune"],
        None,
        exec::DEFAULT_TIMEOUT,
        exec::DEFAULT_STDOUT_CAP,
    )
    .map_err(|error| error.message())?;
    let exists = exec::git_raw(
        repo_root,
        &[
            "rev-parse",
            "-q",
            "--verify",
            &format!("refs/heads/{branch}"),
        ],
        None,
        exec::DEFAULT_TIMEOUT,
        exec::DEFAULT_STDOUT_CAP,
    )
    .map(|output| output.code == 0)
    .map_err(|error| error.message())?;
    if exists {
        let output = exec::git_raw(
            repo_root,
            &["branch", "-D", "--end-of-options", branch],
            None,
            exec::DEFAULT_TIMEOUT,
            exec::DEFAULT_STDOUT_CAP,
        )
        .map_err(|error| error.message())?;
        if output.code != 0 {
            // branch -D 被拒（分支在别的 worktree 检出、ref 被锁……）不能当成功：参考版会抛 GitError。
            return Err(exec::failure_message(&output));
        }
    }
    Ok(())
}

/// 清理没有任务记录引用的 `studio/` worktree；只删干净且已合入 HEAD 的。
pub fn cleanup_orphan_worktrees(
    repo_root: &str,
    referenced: &[String],
) -> Result<crate::features::git::types::WorktreeCleanupResult, String> {
    exec::git_raw(
        repo_root,
        &["worktree", "prune"],
        None,
        exec::DEFAULT_TIMEOUT,
        exec::DEFAULT_STDOUT_CAP,
    )
    .map_err(|error| error.message())?;
    let used: std::collections::HashSet<String> =
        referenced.iter().map(|path| path_identity(path)).collect();
    let mut result = crate::features::git::types::WorktreeCleanupResult::default();
    for entry in list_worktrees(repo_root)? {
        let Some(branch) = entry.branch else { continue };
        if path_identity(&entry.path) == path_identity(repo_root)
            || !branch.starts_with(BRANCH_PREFIX)
        {
            continue;
        }
        if used.contains(&path_identity(&entry.path)) {
            continue;
        }
        let name = Path::new(&entry.path)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| entry.path.clone());
        if !status_at(&entry.path)?.files.is_empty() {
            result.kept.push(crate::features::git::types::WorktreeKept {
                name,
                reason: crate::features::git::types::WorktreeKeptReason::Dirty,
            });
            continue;
        }
        let merged = match exec::git_raw(
            repo_root,
            &["merge-base", "--is-ancestor", &branch, "HEAD"],
            None,
            exec::DEFAULT_TIMEOUT,
            exec::DEFAULT_STDOUT_CAP,
        ) {
            Ok(output) => output.code == 0,
            // 执行失败不是“未合入”：不能把错误伪装成保留理由。
            Err(error) => return Err(error.message()),
        };
        if !merged {
            result.kept.push(crate::features::git::types::WorktreeKept {
                name,
                reason: crate::features::git::types::WorktreeKeptReason::Unmerged,
            });
            continue;
        }
        remove_worktree(repo_root, &entry.path, &branch)?;
        result.removed.push(name);
    }
    Ok(result)
}

#[cfg(test)]
mod lifecycle_tests {
    use super::*;
    use std::process::Command;

    fn git(cwd: &std::path::Path, args: &[&str]) -> bool {
        Command::new("git")
            .args(args)
            .current_dir(cwd)
            .output()
            .map(|output| output.status.success())
            .unwrap_or(false)
    }

    fn repo() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("omp-studio-wt-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(git(&dir, &["init", "-q"]));
        assert!(git(&dir, &["config", "user.email", "test@example.com"]));
        assert!(git(&dir, &["config", "user.name", "test"]));
        std::fs::write(dir.join("a.txt"), "a").unwrap();
        assert!(git(&dir, &["add", "a.txt"]));
        assert!(git(&dir, &["commit", "-q", "-m", "init"]));
        dir
    }

    #[test]
    fn creates_and_removes_a_real_worktree() {
        if std::env::var("STUDIO_REAL_OMP").as_deref() != Ok("1") {
            return;
        }
        let omp = match crate::omp::find_omp_on_path() {
            Ok(Some(path)) => path,
            _ => return,
        };
        let root = repo();
        let temp = std::env::temp_dir().join(format!("omp-studio-home-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(temp.join(".omp")).unwrap();
        let paths = crate::paths::Paths {
            user_data: temp.join("data"),
            home: temp.clone(),
            omp_agent_dir: temp.join(".omp"),
            chats_dir: temp.join("chats"),
            logs_dir: temp.join("logs"),
        };
        std::fs::create_dir_all(&paths.user_data).unwrap();
        let state = AppState::new(paths, "test".into(), false);
        *state.omp.write() = serde_json::json!({ "state": "ready", "path": omp });
        let created = create_worktree(&state, &root.to_string_lossy()).unwrap();
        assert!(std::path::Path::new(&created.path).exists());
        assert!(created.branch.starts_with("studio/"));
        remove_worktree(&root.to_string_lossy(), &created.path, &created.branch).unwrap();
        assert!(!std::path::Path::new(&created.path).exists());
        let _ = std::fs::remove_dir_all(&temp);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn cleans_only_clean_unreferenced_studio_worktrees() {
        let root = repo();
        let root_text = root.to_string_lossy().into_owned();
        let wt = root.join("..").join(format!("wt-{}", uuid::Uuid::new_v4()));
        assert!(git(
            &root,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "studio/clean",
                wt.to_str().unwrap(),
                "HEAD"
            ]
        ));
        let result = cleanup_orphan_worktrees(&root_text, &[]).unwrap();
        assert_eq!(result.removed.len(), 1);
        assert!(!wt.exists());

        let wt2 = root.join("..").join(format!("wt-{}", uuid::Uuid::new_v4()));
        assert!(git(
            &root,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "studio/dirty",
                wt2.to_str().unwrap(),
                "HEAD"
            ]
        ));
        std::fs::write(wt2.join("b.txt"), "b").unwrap();
        let result = cleanup_orphan_worktrees(&root_text, &[]).unwrap();
        assert!(result.removed.is_empty());
        assert_eq!(result.kept.len(), 1);
        assert!(matches!(
            result.kept[0].reason,
            crate::features::git::types::WorktreeKeptReason::Dirty
        ));
        remove_worktree(&root_text, wt2.to_str().unwrap(), "studio/dirty").unwrap();

        let wt3 = root.join("..").join(format!("wt-{}", uuid::Uuid::new_v4()));
        assert!(git(
            &root,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "studio/used",
                wt3.to_str().unwrap(),
                "HEAD"
            ]
        ));
        let result =
            cleanup_orphan_worktrees(&root_text, &[wt3.to_string_lossy().into_owned()]).unwrap();
        assert!(result.removed.is_empty());
        assert!(result.kept.is_empty());
        assert!(wt3.exists());

        remove_worktree(&root_text, wt3.to_str().unwrap(), "studio/used").unwrap();
        let _ = std::fs::remove_dir_all(root);
    }
}
