// git 和评审的命令分发。命令处理在 features/git/ 下的模块里；这里只做参数校验、取任务上下文和分发。
use serde::Serialize;
use serde_json::Value;
use tauri::AppHandle;

use crate::state::AppState;
use crate::tasks::pool::TaskPool;
use crate::tasks::registry::TaskRecord;

mod branches;
mod commit_message;
mod diff;
pub(crate) mod exec;
mod numstat;
mod pull_request_url;
mod remote;
mod review;
mod review_comments;
mod status;
mod types;
mod validate;
pub(crate) mod worktree;

use types::DraftGitInfo;

fn at(args: &[Value], index: usize) -> Value {
    args.get(index).cloned().unwrap_or(Value::Null)
}

fn json_value<T: Serialize>(value: T) -> Result<Value, String> {
    serde_json::to_value(value).map_err(|error| error.to_string())
}

fn pool(state: &AppState) -> Result<&std::sync::Arc<TaskPool>, String> {
    state
        .pool
        .get()
        .ok_or_else(|| "task pool is not ready".to_string())
}

fn task_cwd(pool: &TaskPool, task_id: &str) -> Result<String, String> {
    Ok(pool.runner(task_id)?.cwd())
}

fn project_path(pool: &TaskPool, project_id: &str) -> Result<String, String> {
    pool.list_projects()
        .into_iter()
        .find(|project| project.id == project_id)
        .map(|project| project.path)
        .ok_or_else(|| format!("unknown project {project_id}"))
}

fn worktree_fields(record: &TaskRecord) -> Option<(String, String, String)> {
    match (
        record.worktree_path.as_ref(),
        record.worktree_branch.as_ref(),
        record.worktree_base.as_ref(),
    ) {
        (Some(path), Some(branch), Some(base)) => {
            Some((path.clone(), branch.clone(), base.clone()))
        }
        _ => None,
    }
}

fn task_path_arg(args: &[Value], index: usize) -> Result<String, String> {
    validate::string(&at(args, index), "path", 1024, false)
}

fn null_ok(result: Result<(), String>) -> Result<Value, String> {
    result.map(|_| Value::Null)
}

fn get_status(state: &AppState, task: &Value) -> Result<Value, String> {
    let task_id = validate::task_id(task)?;
    let cwd = task_cwd(pool(state)?, &task_id)?;
    json_value(status::get_git_status(&cwd)?)
}

fn get_file_diff(state: &AppState, args: &[Value]) -> Result<Value, String> {
    let task_id = validate::task_id(&at(args, 0))?;
    let path = task_path_arg(args, 1)?;
    let area = validate::one_of(&at(args, 2), "area", &["staged", "unstaged", "untracked"])?;
    let context = validate::one_of(&at(args, 3), "context", &["hunks", "file"])?;
    let ignore_whitespace = validate::boolean(&at(args, 4), "ignoreWhitespace")?;
    let cwd = task_cwd(pool(state)?, &task_id)?;
    json_value(review::get_file_diff(
        &cwd,
        &path,
        &area,
        context == "file",
        ignore_whitespace,
    )?)
}

fn get_change_stats(state: &AppState, task: &Value) -> Result<Value, String> {
    let task_id = validate::task_id(task)?;
    let cwd = task_cwd(pool(state)?, &task_id)?;
    json_value(numstat::get_change_stats(&cwd)?)
}

fn stage_file(state: &AppState, args: &[Value]) -> Result<Value, String> {
    let task_id = validate::task_id(&at(args, 0))?;
    let path = task_path_arg(args, 1)?;
    let cwd = task_cwd(pool(state)?, &task_id)?;
    null_ok(review::stage_file(&cwd, &path))
}

fn unstage_file(state: &AppState, args: &[Value]) -> Result<Value, String> {
    let task_id = validate::task_id(&at(args, 0))?;
    let path = task_path_arg(args, 1)?;
    let cwd = task_cwd(pool(state)?, &task_id)?;
    null_ok(review::unstage_file(&cwd, &path))
}

fn discard_file(state: &AppState, args: &[Value]) -> Result<Value, String> {
    let task_id = validate::task_id(&at(args, 0))?;
    let path = task_path_arg(args, 1)?;
    let cwd = task_cwd(pool(state)?, &task_id)?;
    null_ok(review::discard_file(&cwd, &path))
}

fn stage_hunk(state: &AppState, args: &[Value]) -> Result<Value, String> {
    let task_id = validate::task_id(&at(args, 0))?;
    let path = task_path_arg(args, 1)?;
    let hunk = validate::hunk_ref(&at(args, 2))?;
    let cwd = task_cwd(pool(state)?, &task_id)?;
    null_ok(review::stage_hunk(&cwd, &path, &hunk))
}

fn unstage_hunk(state: &AppState, args: &[Value]) -> Result<Value, String> {
    let task_id = validate::task_id(&at(args, 0))?;
    let path = task_path_arg(args, 1)?;
    let hunk = validate::hunk_ref(&at(args, 2))?;
    let cwd = task_cwd(pool(state)?, &task_id)?;
    null_ok(review::unstage_hunk(&cwd, &path, &hunk))
}

fn discard_hunk(state: &AppState, args: &[Value]) -> Result<Value, String> {
    let task_id = validate::task_id(&at(args, 0))?;
    let path = task_path_arg(args, 1)?;
    let hunk = validate::hunk_ref(&at(args, 2))?;
    let cwd = task_cwd(pool(state)?, &task_id)?;
    null_ok(review::discard_hunk(&cwd, &path, &hunk))
}

fn stage_lines(state: &AppState, args: &[Value]) -> Result<Value, String> {
    let task_id = validate::task_id(&at(args, 0))?;
    let path = task_path_arg(args, 1)?;
    let reference = validate::lines_ref(&at(args, 2))?;
    let cwd = task_cwd(pool(state)?, &task_id)?;
    null_ok(review::stage_lines(&cwd, &path, &reference))
}

fn unstage_lines(state: &AppState, args: &[Value]) -> Result<Value, String> {
    let task_id = validate::task_id(&at(args, 0))?;
    let path = task_path_arg(args, 1)?;
    let reference = validate::lines_ref(&at(args, 2))?;
    let cwd = task_cwd(pool(state)?, &task_id)?;
    null_ok(review::unstage_lines(&cwd, &path, &reference))
}

fn discard_lines(state: &AppState, args: &[Value]) -> Result<Value, String> {
    let task_id = validate::task_id(&at(args, 0))?;
    let path = task_path_arg(args, 1)?;
    let reference = validate::lines_ref(&at(args, 2))?;
    let cwd = task_cwd(pool(state)?, &task_id)?;
    null_ok(review::discard_lines(&cwd, &path, &reference))
}

fn commit(state: &AppState, args: &[Value]) -> Result<Value, String> {
    let task_id = validate::task_id(&at(args, 0))?;
    let message = validate::string(&at(args, 1), "message", 20_000, false)?;
    let stage_all = validate::boolean(&at(args, 2), "stageAll")?;
    let amend = validate::boolean(&at(args, 3), "amend")?;
    let cwd = task_cwd(pool(state)?, &task_id)?;
    json_value(remote::commit(&cwd, &message, stage_all, amend)?)
}

fn last_commit(state: &AppState, task: &Value) -> Result<Value, String> {
    let task_id = validate::task_id(task)?;
    let cwd = task_cwd(pool(state)?, &task_id)?;
    json_value(remote::last_commit(&cwd)?)
}

fn draft_git(state: &AppState, project: &Value) -> Result<Value, String> {
    let project_id = validate::project_id(project)?;
    let pool = pool(state)?;
    let path = project_path(pool, &project_id)?;
    if !worktree::is_repo_root_project(&path) {
        return Ok(Value::Null);
    }
    let branch = exec::current_branch(&path)?;
    json_value(DraftGitInfo { branch })
}

fn push(state: &AppState, task: &Value) -> Result<Value, String> {
    let task_id = validate::task_id(task)?;
    let cwd = task_cwd(pool(state)?, &task_id)?;
    json_value(remote::push(&cwd)?)
}

fn list_branches(state: &AppState, task: &Value) -> Result<Value, String> {
    let task_id = validate::task_id(task)?;
    let cwd = task_cwd(pool(state)?, &task_id)?;
    json_value(branches::list_branches(&cwd)?)
}

// worktree 任务的分支是固定的 studio/…（合并回基分支、丢弃都认它）；omp 干活时不换掉它脚下的文件。界面同样不给入口。
fn switch_branch(state: &AppState, args: &[Value]) -> Result<Value, String> {
    let task_id = validate::task_id(&at(args, 0))?;
    let pool = pool(state)?;
    let runner = pool.runner(&task_id)?;
    let record = runner.record();
    if let Some(reason) =
        branches::task_switch_block(worktree_fields(&record).is_some(), &runner.status())
    {
        return Err(reason.to_string());
    }
    let target = validate::switch_target(&at(args, 1))?;
    let result = branches::switch_branch(&runner.cwd(), &target)?;
    let outcome = match &result {
        types::GitSwitchResult::Switched { .. } => "switched",
        types::GitSwitchResult::Failed { .. } => "failed",
    };
    log::info!("git switch: {outcome}");
    json_value(result)
}

fn create_pull_request(state: &AppState, args: &[Value]) -> Result<Value, String> {
    let task_id = validate::task_id(&at(args, 0))?;
    let input_value = at(args, 1);
    let input = validate::record(&input_value, "input")?;
    let title = validate::string(
        input.get("title").unwrap_or(&Value::Null),
        "input.title",
        300,
        false,
    )?;
    let body = validate::string(
        input.get("body").unwrap_or(&Value::Null),
        "input.body",
        60_000,
        true,
    )?;
    let pool = pool(state)?;
    let runner = pool.runner(&task_id)?;
    let record = runner.record();
    let cwd = runner.cwd();
    json_value(remote::create_pull_request(
        &cwd,
        &title,
        &body,
        record.worktree_base,
    )?)
}

fn open_task_pull_request(
    app: &AppHandle,
    state: &AppState,
    task: &Value,
) -> Result<Value, String> {
    let task_id = validate::task_id(task)?;
    let pool = pool(state)?;
    let runner = pool.runner(&task_id)?;
    let number = runner
        .pr_number()
        .ok_or_else(|| "this task has no pull request".to_string())?;
    let url = pull_request_url::task_pull_request_url(&runner.cwd(), number)?;
    open::that(&url).map_err(|error| error.to_string())?;
    let _ = app;
    Ok(Value::Null)
}

fn send_review_comments(state: &AppState, args: &[Value]) -> Result<Value, String> {
    let task_id = validate::task_id(&at(args, 0))?;
    let mut comments = validate::review_comments(&at(args, 1))?;
    // 评论里的文件路径最终会出现在发给 agent 的消息里，agent 会据此读文件：必须落在任务的仓库内。
    let when_busy = validate::one_of(&at(args, 2), "whenBusy", &["steer", "followUp"])?;
    let pool = pool(state)?;
    let cwd = task_cwd(pool, &task_id)?;
    let root = exec::require_repo_root(&cwd)?;
    for comment in &mut comments {
        comment.file = review::check_repo_path(&root, &comment.file)?;
    }
    let text = review_comments::format_review_comments(&comments, &state.locale())?;
    pool.send_prompt_with(&task_id, &text, &when_busy)?;
    Ok(Value::Null)
}

fn generate_commit_message(state: &AppState, task: &Value) -> Result<Value, String> {
    let task_id = validate::task_id(task)?;
    let cwd = task_cwd(pool(state)?, &task_id)?;
    let (omp_path, prefix) = match crate::omp::test_command_override("STUDIO_TEST_COMMIT_OMP")? {
        Some(over) => (over.command, over.args),
        None => {
            let status = state.omp.read();
            let path = if status.get("state").and_then(Value::as_str) == Some("ready") {
                status
                    .get("path")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            } else {
                None
            }
            .ok_or_else(|| "omp is not ready".to_string())?;
            (path, Vec::new())
        }
    };
    json_value(commit_message::generate_commit_message(
        &cwd, &omp_path, &prefix, &task_id,
    )?)
}

fn cancel_commit_message(_state: &AppState, task: &Value) -> Result<Value, String> {
    let task_id = validate::task_id(task)?;
    commit_message::cancel_generation(&task_id);
    Ok(Value::Null)
}

fn get_task_worktree(state: &AppState, task: &Value) -> Result<Value, String> {
    let task_id = validate::task_id(task)?;
    let pool = pool(state)?;
    let record = pool.runner(&task_id)?.record();
    let Some((_, branch, base)) = worktree_fields(&record) else {
        return Ok(Value::Null);
    };
    let project = project_path(pool, &record.project_id)?;
    json_value(worktree::worktree_info(&project, &branch, &base)?)
}

fn merge_task_worktree(state: &AppState, task: &Value) -> Result<Value, String> {
    let task_id = validate::task_id(task)?;
    let pool = pool(state)?;
    let record = pool.runner(&task_id)?.record();
    let Some((path, branch, base)) = worktree_fields(&record) else {
        return Err("the task has no worktree".into());
    };
    let project = project_path(pool, &record.project_id)?;
    json_value(worktree::merge_worktree(&project, &path, &branch, &base)?)
}

fn get_worktree_setup_script(state: &AppState, project: &Value) -> Result<Value, String> {
    let project_id = validate::project_id(project)?;
    let path = project_path(pool(state)?, &project_id)?;
    match worktree::setup_info(state, &path) {
        Some(info) => json_value(info),
        None => Ok(Value::Null),
    }
}

fn approve_worktree_setup(state: &AppState, args: &[Value]) -> Result<Value, String> {
    let project_id = validate::project_id(&at(args, 0))?;
    let sha256 = validate::string(&at(args, 1), "sha256", 64, false)?;
    let path = project_path(pool(state)?, &project_id)?;
    // 只确认用户看到的那份：脚本已经变了（或没了）就拒绝，界面重新取、重新问。
    let script = worktree::find_setup_script(&path);
    match script {
        Some(script) if script.sha256 == sha256 => {
            worktree::approve_setup(state, &path, &sha256)?;
            log::info!("worktree setup script approved");
            Ok(Value::Null)
        }
        _ => Err("the setup script changed; review it again".into()),
    }
}

// openTaskPullRequest / cleanupOrphanWorktrees / discardTaskWorktree 由本文件和任务池分发。
pub fn dispatch(
    _app: &AppHandle,
    state: &AppState,
    name: &str,
    args: &[Value],
) -> Option<Result<Value, String>> {
    Some(match name {
        "getGitStatus" => get_status(state, &at(args, 0)),
        "getGitFileDiff" => get_file_diff(state, args),
        "getGitChangeStats" => get_change_stats(state, &at(args, 0)),
        "stageGitFile" => stage_file(state, args),
        "unstageGitFile" => unstage_file(state, args),
        "discardGitFile" => discard_file(state, args),
        "stageGitHunk" => stage_hunk(state, args),
        "unstageGitHunk" => unstage_hunk(state, args),
        "discardGitHunk" => discard_hunk(state, args),
        "stageGitLines" => stage_lines(state, args),
        "unstageGitLines" => unstage_lines(state, args),
        "discardGitLines" => discard_lines(state, args),
        "commitGit" => commit(state, args),
        "getLastCommit" => last_commit(state, &at(args, 0)),
        "getDraftGit" => draft_git(state, &at(args, 0)),
        "pushGit" => push(state, &at(args, 0)),
        "listGitBranches" => list_branches(state, &at(args, 0)),
        "switchGitBranch" => switch_branch(state, args),
        "createPullRequest" => create_pull_request(state, args),
        "openTaskPullRequest" => open_task_pull_request(_app, state, &at(args, 0)),
        "sendReviewComments" => send_review_comments(state, args),
        "generateCommitMessage" => generate_commit_message(state, &at(args, 0)),
        "cancelCommitMessage" => cancel_commit_message(state, &at(args, 0)),
        "getTaskWorktree" => get_task_worktree(state, &at(args, 0)),
        "mergeTaskWorktree" => merge_task_worktree(state, &at(args, 0)),
        "getWorktreeSetupScript" => get_worktree_setup_script(state, &at(args, 0)),
        "approveWorktreeSetup" => approve_worktree_setup(state, args),
        _ => return None,
    })
}
