// PR 号 -> 浏览器地址：由任务目录当前分支的 remote 推出，不依赖 gh。
use super::exec::{current_branch, git_text, push_remote, require_repo_root};

fn strip_scheme(text: &str) -> Option<(&str, &str)> {
    for scheme in ["https://", "http://", "ssh://", "git://"] {
        if text
            .get(..scheme.len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(scheme))
        {
            return Some((&text[..scheme.len() - 3], &text[scheme.len()..]));
        }
    }
    None
}

fn valid_port(port: &str) -> bool {
    !port.is_empty() && port.bytes().all(|byte| byte.is_ascii_digit())
}

fn repo_web_url(remote: &str) -> Option<String> {
    let text = remote.trim();
    if text.is_empty() || text.chars().any(char::is_whitespace) {
        return None;
    }
    let (host, path) = if let Some((_, rest)) = strip_scheme(text) {
        let (authority, path) = rest.split_once('/')?;
        // 凭据只在 authority 里：@ 之后的才是主机，路径里的 @ 原样保留。
        let host_port = authority
            .rsplit_once('@')
            .map(|(_, host)| host)
            .unwrap_or(authority);
        if host_port.is_empty() || host_port.contains('/') || host_port.contains('@') {
            return None;
        }
        let host = match host_port.split_once(':') {
            Some((host, port)) if valid_port(port) => host,
            Some(_) => return None,
            None => host_port,
        };
        if host.is_empty() {
            return None;
        }
        (host, path)
    } else {
        // scp 风格：git@host:owner/repo；host:port 和绝对路径都不算。
        let (user_host, path) = text.split_once(':')?;
        if path.starts_with('/') || path.is_empty() {
            return None;
        }
        let host = match user_host.split_once('@') {
            Some((user, host)) => {
                if user.is_empty() || user.contains('/') || host.contains('@') {
                    return None;
                }
                host
            }
            None => user_host,
        };
        if host.is_empty() || host.contains('/') || host.contains(':') {
            return None;
        }
        (host, path)
    };
    let mut path = path.trim_end_matches('/');
    if path
        .get(path.len().saturating_sub(4)..)
        .is_some_and(|suffix| suffix.eq_ignore_ascii_case(".git"))
    {
        path = &path[..path.len() - 4];
    }
    path = path.trim_end_matches('/');
    let parts: Vec<&str> = path.split('/').collect();
    if parts.len() < 2 || parts.iter().any(|part| part.is_empty()) {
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
    let remote = remote.ok_or_else(|| {
        "the repository has no remote to build a pull request address from".to_string()
    })?;
    let url = git_text(&root, &["remote", "get-url", &remote]).map_err(|error| error.message())?;
    pull_request_url(url.trim(), number)
        .ok_or_else(|| "the remote address is not a GitHub-style repository URL".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_web_urls() {
        assert_eq!(
            repo_web_url("git@github.com:owner/repo.git").as_deref(),
            Some("https://github.com/owner/repo")
        );
        assert_eq!(
            repo_web_url("https://user:token@github.com/owner/repo.git").as_deref(),
            Some("https://github.com/owner/repo")
        );
        assert_eq!(
            repo_web_url("ssh://git@github.com:22/owner/repo").as_deref(),
            Some("https://github.com/owner/repo")
        );
        assert_eq!(
            repo_web_url("HTTPS://GitHub.com/Owner/Repo.GIT/").as_deref(),
            Some("https://GitHub.com/Owner/Repo")
        );
        assert_eq!(
            pull_request_url("git@github.com:owner/repo.git", 12).as_deref(),
            Some("https://github.com/owner/repo/pull/12")
        );
        assert_eq!(repo_web_url("C:\\local\\repo"), None);
        assert_eq!(repo_web_url("https://github.com/owner//repo"), None);
        assert_eq!(
            repo_web_url("https://github.com/owner/repo@2.git").as_deref(),
            Some("https://github.com/owner/repo@2")
        );
        assert_eq!(repo_web_url("https://github.com:bad/owner/repo"), None);
    }
}
