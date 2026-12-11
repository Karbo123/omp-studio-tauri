// PR 号 -> 浏览器地址：由任务目录当前分支的 remote 推出，不依赖 gh。
use super::exec::{current_branch, git_text, push_remote, require_repo_root};

fn repo_web_url(remote: &str) -> Option<String> {
    let text = remote.trim();
    if text.is_empty() {
        return None;
    }
    let (host, path) = if let Some(rest) = text
        .strip_prefix("https://")
        .or_else(|| text.strip_prefix("http://"))
        .or_else(|| text.strip_prefix("ssh://"))
        .or_else(|| text.strip_prefix("git://"))
    {
        let rest = rest.split_once('@').map(|(_, rest)| rest).unwrap_or(rest);
        let (host, path) = rest.split_once('/')?;
        (host.split(':').next()?, path)
    } else {
        // scp 风格：git@host:owner/repo；host:port 不算。
        let (user_host, path) = text.split_once(':')?;
        if path.starts_with("//") {
            return None;
        }
        let host = user_host.rsplit_once('@').map(|(_, host)| host).unwrap_or(user_host);
        (host, path)
    };
    if host.is_empty() {
        return None;
    }
    let path = path.trim_end_matches('/').trim_end_matches(".git");
    let parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
    if parts.len() < 2 {
        return None;
    }
    Some(format!("https://{host}/{}", parts.join("/")))
}

pub fn pull_request_url(remote: &str, number: i64) -> Option<String> {
    Some(format!("{}/pull/{number}", repo_web_url(remote)?))
}

pub fn task_pull_request_url(cwd: &str, number: i64) -> Result<String, String> {
    let root = require_repo_root(cwd)?;
    let branch = current_branch(&root)?
        .ok_or_else(|| "HEAD is detached; there is no branch pull request".to_string())?;
    let (remote, _) = push_remote(&root, &branch)?;
    let remote = remote.ok_or_else(|| "the repository has no remote to build a pull request address from".to_string())?;
    let url = git_text(&root, &["remote", "get-url", &remote])
        .map_err(|error| error.message())?;
    pull_request_url(url.trim(), number)
        .ok_or_else(|| "the remote address is not a GitHub-style repository URL".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_web_urls() {
        assert_eq!(repo_web_url("git@github.com:owner/repo.git").as_deref(), Some("https://github.com/owner/repo"));
        assert_eq!(repo_web_url("https://user:token@github.com/owner/repo.git").as_deref(), Some("https://github.com/owner/repo"));
        assert_eq!(repo_web_url("ssh://git@github.com/owner/repo").as_deref(), Some("https://github.com/owner/repo"));
        assert_eq!(pull_request_url("git@github.com:owner/repo.git", 12).as_deref(), Some("https://github.com/owner/repo/pull/12"));
        assert_eq!(repo_web_url("C:\\local\\repo"), None);
    }
}
