// 评审文件树每行的 `+a −d`：`git diff --numstat -z` 的解析，加上未跟踪文件的行数。
// 已有 hunk 的单文件 diff 能算出同样的数，但文件树要给所有文件显示，逐个取 diff 要起 N 个 git 进程；
// numstat 一次出全部（暂存、未暂存各一次），未跟踪文件直接数行。
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::UNIX_EPOCH;

use parking_lot::Mutex;

use super::diff::looks_binary;
use super::exec::{git, require_repo_root};
use super::status::status_at;
use super::types::{GitChangeKind, GitChangeStat};

const GIT_DIFF_MAX_BYTES: u64 = 2 * 1024 * 1024;

/// 解析 `git diff --numstat -z`：普通项 `<add>\t<del>\t<path>\0`；重命名/复制项 `<add>\t<del>\t\0<旧路径>\0<新路径>\0`。
/// 二进制文件是 `-\t-`，没有行数，跳过。
pub fn parse_numstat(text: &str, area: &str) -> Vec<GitChangeStat> {
    let parts: Vec<&str> = text.split('\0').collect();
    let mut stats = Vec::new();
    let mut at = 0usize;
    while at < parts.len() {
        let entry = parts[at];
        at += 1;
        if entry.is_empty() {
            continue;
        }
        let mut fields = entry.splitn(3, '\t');
        let added = fields.next().unwrap_or("");
        let removed = fields.next().unwrap_or("");
        let Some(mut path) = fields.next() else {
            continue;
        };
        if path.is_empty() {
            // 重命名：旧路径、新路径各占一段。
            at += 1;
            path = parts.get(at).copied().unwrap_or("");
            at += 1;
        }
        if added == "-" || path.is_empty() {
            continue;
        }
        let (Ok(added), Ok(removed)) = (added.parse::<u64>(), removed.parse::<u64>()) else {
            continue;
        };
        stats.push(GitChangeStat {
            area: area.to_string(),
            path: path.to_string(),
            added,
            removed,
        });
    }
    stats
}

/// 一个新文件的行数：和 `diff_of_new_file` 的分法一致（末尾换行不多算一行，空文件 0 行）。
pub fn count_lines(content: &[u8]) -> u64 {
    if content.is_empty() {
        return 0;
    }
    let newlines = content.iter().filter(|byte| **byte == b'\n').count() as u64;
    if content.last() == Some(&b'\n') {
        newlines
    } else {
        newlines + 1
    }
}

#[derive(Clone, Copy)]
struct CachedCount {
    mtime_nanos: u128,
    size: u64,
    added: Option<u64>,
}

fn untracked_cache() -> &'static Mutex<HashMap<PathBuf, CachedCount>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, CachedCount>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn remember_count(file: &Path, entry: CachedCount) {
    let mut cache = untracked_cache().lock();
    cache.remove(file);
    cache.insert(file.to_path_buf(), entry);
    if cache.len() > 4096 {
        if let Some(oldest) = cache.keys().next().cloned() {
            cache.remove(&oldest);
        }
    }
}

fn modified_nanos(metadata: &std::fs::Metadata) -> u128 {
    metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos())
        .unwrap_or_default()
}

fn read_capped(file: &Path, cap: u64) -> std::io::Result<Option<Vec<u8>>> {
    let handle = std::fs::File::open(file)?;
    let mut bytes = Vec::new();
    handle.take(cap + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > cap {
        Ok(None)
    } else {
        Ok(Some(bytes))
    }
}

fn untracked_stat(root: &str, rel: &str) -> Result<Option<GitChangeStat>, String> {
    // status 里的路径同样不可信：先做词法校验，落在仓库内才碰磁盘。
    let rel = super::review::check_repo_path(root, rel)?;
    let file = Path::new(root).join(&rel);
    let stat = |added: u64| GitChangeStat {
        area: "untracked".into(),
        path: rel.clone(),
        added,
        removed: 0,
    };
    let metadata = match std::fs::symlink_metadata(&file) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            untracked_cache().lock().remove(&file);
            return Ok(None);
        }
        Err(error) => return Err(error.to_string()),
    };
    // 符号链接不跟随：行数是链接指向文字的行数，和 `get_file_diff` 一致。
    if metadata.file_type().is_symlink() {
        let target = std::fs::read_link(&file).map_err(|error| error.to_string())?;
        let text = target.to_string_lossy();
        return Ok(Some(stat(count_lines(text.as_bytes()))));
    }
    if !metadata.is_file() || metadata.len() > GIT_DIFF_MAX_BYTES {
        untracked_cache().lock().remove(&file);
        return Ok(None);
    }
    let mtime_nanos = modified_nanos(&metadata);
    let size = metadata.len();
    let cached = { untracked_cache().lock().get(&file).copied() };
    if let Some(cached) = cached {
        if cached.mtime_nanos == mtime_nanos && cached.size == size {
            remember_count(&file, cached);
            return Ok(cached.added.map(stat));
        }
    }
    let content = match read_capped(&file, GIT_DIFF_MAX_BYTES) {
        Ok(Some(content)) => content,
        Ok(None) => {
            untracked_cache().lock().remove(&file);
            return Ok(None);
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            untracked_cache().lock().remove(&file);
            return Ok(None);
        }
        Err(error) => return Err(error.to_string()),
    };
    let added = if looks_binary(&content) {
        None
    } else {
        Some(count_lines(&content))
    };
    remember_count(
        &file,
        CachedCount {
            mtime_nanos,
            size,
            added,
        },
    );
    Ok(added.map(stat))
}

/// 所有改动文件（两侧各算一项）的 `+a −d`；没有行数的（二进制、过大）不在结果里。
pub fn get_change_stats(cwd: &str) -> Result<Vec<GitChangeStat>, String> {
    let root = require_repo_root(cwd)?;
    let (staged, unstaged, status) = std::thread::scope(|scope| {
        let staged = scope.spawn(|| {
            git(
                &root,
                &[
                    "diff",
                    "--no-color",
                    "--no-ext-diff",
                    "--no-textconv",
                    "--cached",
                    "-M",
                    "--numstat",
                    "-z",
                ],
            )
        });
        let unstaged = scope.spawn(|| {
            git(
                &root,
                &[
                    "diff",
                    "--no-color",
                    "--no-ext-diff",
                    "--no-textconv",
                    "--no-renames",
                    "--numstat",
                    "-z",
                ],
            )
        });
        let status = scope.spawn(|| status_at(&root));
        (
            staged.join().expect("staged numstat"),
            unstaged.join().expect("unstaged numstat"),
            status.join().expect("git status"),
        )
    });
    let staged = staged.map_err(|error| error.message())?;
    let unstaged = unstaged.map_err(|error| error.message())?;
    let status = status?;
    let mut stats = parse_numstat(&String::from_utf8_lossy(&staged), "staged");
    stats.extend(parse_numstat(
        &String::from_utf8_lossy(&unstaged),
        "unstaged",
    ));
    // 参考版 untracked.ts 用 32 路并发数行；分块保持 status 里的顺序，出错按原顺序抛出。
    let untracked: Vec<_> = status
        .files
        .iter()
        .filter(|file| file.unstaged == Some(GitChangeKind::Untracked))
        .collect();
    let chunk = untracked.len().div_ceil(32).max(1);
    let root_ref = root.as_str();
    let counted = std::thread::scope(|scope| {
        let handles: Vec<_> = untracked
            .chunks(chunk)
            .map(|part| {
                scope.spawn(move || {
                    part.iter()
                        .map(|file| untracked_stat(root_ref, &file.path))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|handle| handle.join().expect("untracked stat reader"))
            .collect::<Vec<_>>()
    });
    for stat in counted {
        if let Some(stat) = stat? {
            stats.push(stat);
        }
    }
    Ok(stats)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_plain_entries_with_spaces_and_chinese() {
        let stats = parse_numstat("3\t1\tsrc 目录/文件 一.txt\0", "unstaged");
        assert_eq!(stats.len(), 1);
        assert_eq!(stats[0].area, "unstaged");
        assert_eq!(stats[0].path, "src 目录/文件 一.txt");
        assert_eq!((stats[0].added, stats[0].removed), (3, 1));
    }

    #[test]
    fn skips_binary_and_takes_rename_new_path() {
        let text = [
            "-\t-\tbin.dat\0",
            "2\t0\t\0旧 名.txt\0新 名.txt\0",
            "1\t1\tb.txt\0",
        ]
        .join("");
        let stats = parse_numstat(&text, "staged");
        assert_eq!(stats.len(), 2);
        assert_eq!(stats[0].path, "新 名.txt");
        assert_eq!((stats[0].added, stats[0].removed), (2, 0));
        assert_eq!(stats[1].path, "b.txt");
    }

    #[test]
    fn empty_output_is_empty() {
        assert!(parse_numstat("", "staged").is_empty());
    }

    #[test]
    fn counts_lines_like_new_file_diff() {
        assert_eq!(count_lines(b""), 0);
        assert_eq!(count_lines(b"\n"), 1);
        assert_eq!(count_lines(b"a"), 1);
        assert_eq!(count_lines(b"a\n"), 1);
        assert_eq!(count_lines(b"a\nb"), 2);
        assert_eq!(count_lines(b"a\n\nb\n"), 3);
        assert_eq!(count_lines(b"\n\n\n"), 3);
        assert_eq!(count_lines(b"a\r\nb\r\n"), 2);
        assert_eq!(count_lines(b"a\r\nb\r"), 2);
    }
}
