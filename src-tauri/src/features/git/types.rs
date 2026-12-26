// 评审和 git 操作对渲染进程返回的类型：字段名和 src/shared/git.ts 一一对应（camelCase，kind 标签）。
use serde::Serialize;

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum GitChangeKind {
    Added,
    Modified,
    Deleted,
    Renamed,
    Copied,
    Typechange,
    Untracked,
    Conflicted,
}

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct GitFileChange {
    pub path: String,
    pub old_path: Option<String>,
    pub staged: Option<GitChangeKind>,
    pub unstaged: Option<GitChangeKind>,
}

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct GitBranchInfo {
    pub head: Option<String>,
    pub oid: Option<String>,
    pub upstream: Option<String>,
    pub ahead: u64,
    pub behind: u64,
}

#[derive(Serialize, Debug)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GitStatus {
    GitMissing,
    NotGit,
    Ok {
        branch: GitBranchInfo,
        files: Vec<GitFileChange>,
        #[serde(rename = "canPush")]
        can_push: bool,
    },
}

#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DiffLineKind {
    Context,
    Add,
    Del,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct GitDiffLine {
    pub kind: DiffLineKind,
    pub old_no: Option<u64>,
    pub new_no: Option<u64>,
    pub text: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub no_eol: bool,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct GitDiffHunk {
    pub header: String,
    pub old_start: u64,
    pub old_lines: u64,
    pub new_start: u64,
    pub new_lines: u64,
    pub lines: Vec<GitDiffLine>,
}

#[derive(Serialize, Debug)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GitFileDiff {
    Text {
        hunks: Vec<GitDiffHunk>,
        added: u64,
        removed: u64,
    },
    Binary,
    TooLarge,
}

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct GitChangeStat {
    pub area: String,
    pub path: String,
    pub added: u64,
    pub removed: u64,
}

#[derive(Serialize, Debug)]
#[serde(rename_all = "snake_case")]
pub enum MergeBlockedReason {
    WorktreeDirty,
    BaseDirty,
    BaseNotCheckedOut,
}

#[derive(Serialize, Debug)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GitMergeResult {
    Merged {
        commit: String,
    },
    NothingToMerge,
    Conflict {
        files: Vec<String>,
    },
    Blocked {
        reason: MergeBlockedReason,
        #[serde(rename = "currentBranch", skip_serializing_if = "Option::is_none")]
        current_branch: Option<Option<String>>,
    },
}

/// 本地没有同名分支的远端分支（ref 如 `origin/feature`，选它 = 建同名本地分支跟踪它）。
#[derive(Serialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct GitRemoteBranch {
    #[serde(rename = "ref")]
    pub ref_name: String,
    pub name: String,
}

/// 切换分支对话框的选项：本地分支按最近提交排在前面；remote 是本地没有同名分支的远端分支。
#[derive(Serialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct GitBranches {
    pub current: Option<String>,
    pub local: Vec<String>,
    pub remote: Vec<GitRemoteBranch>,
}

/// `git switch` 的结果；不带 force，本地改动会被覆盖时 git 拒绝，message 是 git 的原话。
#[derive(Serialize, Debug, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GitSwitchResult {
    Switched { branch: String },
    Failed { message: String },
}

#[derive(Serialize, Debug)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GitCommitResult {
    Committed { commit: String },
    NothingToCommit,
    Failed { message: String },
}

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct GitLastCommit {
    pub commit: String,
    pub message: String,
    pub pushed: bool,
}

#[derive(Serialize, Debug)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GitCommitMessageResult {
    Generated {
        title: String,
        body: String,
        split: Option<u64>,
    },
    NothingStaged,
    Cancelled,
    NoModel,
    Failed {
        message: String,
    },
}

#[derive(Serialize, Debug)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GitPushResult {
    Pushed { remote: String, branch: String },
    NoRemote,
    DetachedHead,
    Rejected { message: String },
    Failed { message: String },
}

#[derive(Serialize, Debug)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GitPullRequestResult {
    Created { url: String },
    GhUnavailable,
    GhUnauthenticated,
    Failed { message: String },
}

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct TaskWorktreeInfo {
    pub branch: String,
    pub base_branch: String,
    pub commits_ahead: u64,
}

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct DraftGitInfo {
    pub branch: Option<String>,
}

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeSetupInfo {
    pub name: String,
    pub sha256: String,
    pub approved: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn serializes_status_like_the_renderer_contract() {
        let status = GitStatus::Ok {
            branch: GitBranchInfo {
                head: Some("main".into()),
                oid: None,
                upstream: None,
                ahead: 0,
                behind: 0,
            },
            files: vec![GitFileChange {
                path: "a b.txt".into(),
                old_path: None,
                staged: None,
                unstaged: Some(GitChangeKind::Untracked),
            }],
            can_push: true,
        };
        assert_eq!(
            serde_json::to_value(status).unwrap(),
            json!({
                "kind": "ok",
                "branch": { "head": "main", "oid": null, "upstream": null, "ahead": 0, "behind": 0 },
                "files": [{ "path": "a b.txt", "oldPath": null, "staged": null, "unstaged": "untracked" }],
                "canPush": true
            })
        );
    }

    #[test]
    fn serializes_branches_and_switch_result_like_the_renderer_contract() {
        let branches = GitBranches {
            current: Some("main".into()),
            local: vec!["main".into()],
            remote: vec![GitRemoteBranch {
                ref_name: "origin/feature".into(),
                name: "feature".into(),
            }],
        };
        assert_eq!(
            serde_json::to_value(branches).unwrap(),
            json!({
                "current": "main",
                "local": ["main"],
                "remote": [{ "ref": "origin/feature", "name": "feature" }]
            })
        );
        assert_eq!(
            serde_json::to_value(GitSwitchResult::Switched {
                branch: "功能".into()
            })
            .unwrap(),
            json!({ "kind": "switched", "branch": "功能" })
        );
        assert_eq!(
            serde_json::to_value(GitSwitchResult::Failed {
                message: "nope".into()
            })
            .unwrap(),
            json!({ "kind": "failed", "message": "nope" })
        );
    }

    #[test]
    fn serializes_diff_with_no_eol_and_merge_block_reason() {
        let diff = GitFileDiff::Text {
            hunks: vec![GitDiffHunk {
                header: "@@ -0,0 +1 @@".into(),
                old_start: 0,
                old_lines: 0,
                new_start: 1,
                new_lines: 1,
                lines: vec![GitDiffLine {
                    kind: DiffLineKind::Add,
                    old_no: None,
                    new_no: Some(1),
                    text: "x".into(),
                    no_eol: true,
                }],
            }],
            added: 1,
            removed: 0,
        };
        assert_eq!(
            serde_json::to_value(diff).unwrap(),
            json!({
                "kind": "text",
                "hunks": [{
                    "header": "@@ -0,0 +1 @@",
                    "oldStart": 0, "oldLines": 0, "newStart": 1, "newLines": 1,
                    "lines": [{ "kind": "add", "oldNo": null, "newNo": 1, "text": "x", "noEol": true }]
                }],
                "added": 1, "removed": 0
            })
        );
        assert_eq!(
            serde_json::to_value(GitMergeResult::Blocked {
                reason: MergeBlockedReason::BaseNotCheckedOut,
                current_branch: Some(None),
            })
            .unwrap(),
            json!({ "kind": "blocked", "reason": "base_not_checked_out", "currentBranch": null })
        );
        assert_eq!(
            serde_json::to_value(GitMergeResult::Blocked {
                reason: MergeBlockedReason::WorktreeDirty,
                current_branch: None,
            })
            .unwrap(),
            json!({ "kind": "blocked", "reason": "worktree_dirty" })
        );
    }
}

#[derive(Serialize, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeCleanupResult {
    pub removed: Vec<String>,
    pub kept: Vec<WorktreeKept>,
}

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeKept {
    pub name: String,
    pub reason: WorktreeKeptReason,
}

#[derive(Serialize, Debug)]
#[serde(rename_all = "snake_case")]
pub enum WorktreeKeptReason {
    Dirty,
    Unmerged,
}
