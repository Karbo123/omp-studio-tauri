// unified diff 的解析和单个 hunk / 选中行的补丁重建。纯函数，不碰磁盘。
// 文件内容不一定是 UTF-8，所以 diff 一律按字节切；拼回补丁时原样还原，只有给界面看的 text 才按 UTF-8 解码。
use std::collections::BTreeSet;

use super::types::{DiffLineKind, GitDiffHunk, GitDiffLine, GitFileDiff};

/// 切开的原始 diff：header 是第一个 @@ 之前的全部行；每个 hunk 含它的 @@ 行，每行以 \n 结尾。
pub struct RawDiff {
    pub header: Vec<u8>,
    pub hunks: Vec<Vec<u8>>,
}

#[derive(Debug, PartialEq, Eq)]
struct HunkHeader {
    old_start: u64,
    old_lines: u64,
    new_start: u64,
    new_lines: u64,
    consumed: usize,
}

fn parse_digits(line: &[u8], at: &mut usize) -> Option<u64> {
    let start = *at;
    let mut value: u64 = 0;
    while *at < line.len() && line[*at].is_ascii_digit() {
        value = value
            .checked_mul(10)?
            .checked_add(u64::from(line[*at] - b'0'))?;
        *at += 1;
    }
    if *at == start {
        None
    } else {
        Some(value)
    }
}

fn parse_hunk_header(line: &[u8]) -> Option<HunkHeader> {
    if !line.starts_with(b"@@ -") {
        return None;
    }
    let mut at = 4;
    let old_start = parse_digits(line, &mut at)?;
    let mut old_lines = 1;
    if line.get(at) == Some(&b',') {
        at += 1;
        old_lines = parse_digits(line, &mut at)?;
    }
    if line.get(at) != Some(&b' ') || line.get(at + 1) != Some(&b'+') {
        return None;
    }
    at += 2;
    let new_start = parse_digits(line, &mut at)?;
    let mut new_lines = 1;
    if line.get(at) == Some(&b',') {
        at += 1;
        new_lines = parse_digits(line, &mut at)?;
    }
    if line.get(at) != Some(&b' ')
        || line.get(at + 1) != Some(&b'@')
        || line.get(at + 2) != Some(&b'@')
    {
        return None;
    }
    at += 3;
    Some(HunkHeader {
        old_start,
        old_lines,
        new_start,
        new_lines,
        consumed: at,
    })
}

fn split_lines(raw: &[u8]) -> Vec<&[u8]> {
    let mut lines: Vec<&[u8]> = raw.split(|byte| *byte == b'\n').collect();
    if lines.last().is_some_and(|line| line.is_empty()) {
        lines.pop();
    }
    lines
}

/// 切开 `git diff` 的单文件输出；二进制文件（header 里是 "Binary files … differ"）返回 None。
pub fn split_raw_diff(raw: &[u8]) -> Option<RawDiff> {
    let lines = split_lines(raw);
    let mut header = Vec::new();
    let mut hunks: Vec<Vec<u8>> = Vec::new();
    let mut current: Option<Vec<u8>> = None;
    for line in lines {
        if parse_hunk_header(line).is_some() {
            if let Some(hunk) = current.take() {
                hunks.push(hunk);
            }
            let mut hunk = line.to_vec();
            hunk.push(b'\n');
            current = Some(hunk);
        } else if let Some(hunk) = current.as_mut() {
            hunk.extend_from_slice(line);
            hunk.push(b'\n');
        } else {
            if line.starts_with(b"Binary files ") || line == b"GIT binary patch" {
                return None;
            }
            header.extend_from_slice(line);
            header.push(b'\n');
        }
    }
    if let Some(hunk) = current {
        hunks.push(hunk);
    }
    Some(RawDiff { header, hunks })
}

fn parse_hunk(raw: &[u8]) -> Result<GitDiffHunk, String> {
    let lines = split_lines(raw);
    let header_line = *lines.first().ok_or_else(|| "not a hunk".to_string())?;
    let header = parse_hunk_header(header_line).ok_or_else(|| "not a hunk".to_string())?;
    let mut out: Vec<GitDiffLine> = Vec::new();
    let mut old_no = header.old_start;
    let mut new_no = header.new_start;
    for line in &lines[1..] {
        match line.first().copied() {
            Some(b'+') => {
                out.push(GitDiffLine {
                    kind: DiffLineKind::Add,
                    old_no: None,
                    new_no: Some(new_no),
                    text: String::from_utf8_lossy(&line[1..]).into_owned(),
                    no_eol: false,
                });
                new_no += 1;
            }
            Some(b'-') => {
                out.push(GitDiffLine {
                    kind: DiffLineKind::Del,
                    old_no: Some(old_no),
                    new_no: None,
                    text: String::from_utf8_lossy(&line[1..]).into_owned(),
                    no_eol: false,
                });
                old_no += 1;
            }
            Some(b'\\') => {
                if let Some(last) = out.last_mut() {
                    last.no_eol = true;
                }
            }
            _ => {
                let text = if line.is_empty() {
                    String::new()
                } else {
                    String::from_utf8_lossy(&line[1..]).into_owned()
                };
                out.push(GitDiffLine {
                    kind: DiffLineKind::Context,
                    old_no: Some(old_no),
                    new_no: Some(new_no),
                    text,
                    no_eol: false,
                });
                old_no += 1;
                new_no += 1;
            }
        }
    }
    Ok(GitDiffHunk {
        header: String::from_utf8_lossy(header_line).into_owned(),
        old_start: header.old_start,
        old_lines: header.old_lines,
        new_start: header.new_start,
        new_lines: header.new_lines,
        lines: out,
    })
}

pub fn to_file_diff(raw: Option<&RawDiff>) -> Result<GitFileDiff, String> {
    let Some(raw) = raw else {
        return Ok(GitFileDiff::Binary);
    };
    let mut hunks = Vec::with_capacity(raw.hunks.len());
    let mut added = 0u64;
    let mut removed = 0u64;
    for hunk in &raw.hunks {
        let parsed = parse_hunk(hunk)?;
        for line in &parsed.lines {
            match line.kind {
                DiffLineKind::Add => added += 1,
                DiffLineKind::Del => removed += 1,
                DiffLineKind::Context => {}
            }
        }
        hunks.push(parsed);
    }
    Ok(GitFileDiff::Text {
        hunks,
        added,
        removed,
    })
}

/// 单个 hunk 的可 `git apply` 的补丁：原 header + 这个 hunk。
pub fn build_hunk_patch(raw: &RawDiff, index: usize) -> Result<Vec<u8>, String> {
    let hunk = raw
        .hunks
        .get(index)
        .ok_or_else(|| format!("hunk {index} does not exist"))?;
    let mut patch = Vec::with_capacity(raw.header.len() + hunk.len());
    patch.extend_from_slice(&raw.header);
    patch.extend_from_slice(hunk);
    Ok(patch)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum LinePatchDirection {
    Forward,
    Reverse,
}

#[derive(Clone)]
struct PatchRow {
    mark: u8,
    body: Vec<u8>,
    marker: Option<Vec<u8>>,
}

fn marker_line(row: &[u8]) -> Vec<u8> {
    let mut marker = row.to_vec();
    marker.push(b'\n');
    marker
}

/// 只含选中行的补丁（等价于 `git add -p` 的 e 编辑）。
/// `selected` 是 hunk 里不含 "\ No newline" 行的行下标，和 `GitDiffHunk.lines` 一致。
pub fn build_line_patch(
    raw: &RawDiff,
    index: usize,
    selected: &BTreeSet<usize>,
    direction: LinePatchDirection,
) -> Result<Vec<u8>, String> {
    let hunk = raw
        .hunks
        .get(index)
        .ok_or_else(|| format!("hunk {index} does not exist"))?;
    let rows = split_lines(hunk);
    let header_row = *rows.first().ok_or_else(|| "not a hunk".to_string())?;
    let header = parse_hunk_header(header_row).ok_or_else(|| "not a hunk".to_string())?;

    let mut entries: Vec<PatchRow> = Vec::new();
    for row in &rows[1..] {
        if row.first() == Some(&b'\\') {
            if let Some(last) = entries.last_mut() {
                last.marker = Some(marker_line(row));
            }
        } else {
            let mark = match row.first() {
                Some(b'+') => b'+',
                Some(b'-') => b'-',
                _ => b' ',
            };
            let body = if row.is_empty() {
                Vec::new()
            } else {
                row[1..].to_vec()
            };
            entries.push(PatchRow {
                mark,
                body,
                marker: None,
            });
        }
    }

    for at in selected {
        match entries.get(*at) {
            Some(entry) if entry.mark != b' ' => {}
            _ => return Err("only added or removed lines can be selected".into()),
        }
    }
    if selected.is_empty() {
        return Err("no lines selected".into());
    }

    let turn_into_context = if direction == LinePatchDirection::Forward {
        b'-'
    } else {
        b'+'
    };
    let keep = |entry: &PatchRow, at: usize| -> Option<PatchRow> {
        if entry.mark == b' ' || selected.contains(&at) {
            return Some(entry.clone());
        }
        if entry.mark == turn_into_context {
            Some(PatchRow {
                mark: b' ',
                body: entry.body.clone(),
                marker: entry.marker.clone(),
            })
        } else {
            None
        }
    };

    // 一组改动（git 先列一串删除、再列一串新增）里，第 i 个删除和第 i 个新增成对交错写出：
    // 只挑一对"改第 4 行"时，新行落在旧行的位置，而不是挪到这组没选中的行（变成上下文）后面去。
    let mut kept: Vec<PatchRow> = Vec::new();
    let mut at = 0usize;
    while at < entries.len() {
        if entries[at].mark == b' ' {
            kept.push(entries[at].clone());
            at += 1;
            continue;
        }
        let mut removed: Vec<usize> = Vec::new();
        let mut added: Vec<usize> = Vec::new();
        while at < entries.len() && entries[at].mark == b'-' {
            removed.push(at);
            at += 1;
        }
        while at < entries.len() && entries[at].mark == b'+' {
            added.push(at);
            at += 1;
        }
        let count = removed.len().max(added.len());
        for i in 0..count {
            for row in [removed.get(i).copied(), added.get(i).copied()] {
                if let Some(row) = row {
                    if let Some(next) = keep(&entries[row], row) {
                        kept.push(next);
                    }
                }
            }
        }
    }

    // "\ No newline" 说的是这一侧文件的最后一行：这一行之后同一侧不能再有行。
    for (at, entry) in kept.iter().enumerate() {
        if entry.marker.is_none() {
            continue;
        }
        let later = &kept[at + 1..];
        let clash = if entry.mark == b' ' {
            !later.is_empty()
        } else {
            later
                .iter()
                .any(|next| next.mark == b' ' || next.mark == entry.mark)
        };
        if clash {
            return Err(
                "these lines cannot be applied on their own because of the missing newline at the end of the file"
                    .into(),
            );
        }
    }

    let old_count = kept.iter().filter(|entry| entry.mark != b'+').count() as u64;
    let new_count = kept.iter().filter(|entry| entry.mark != b'-').count() as u64;
    // 补丁单独对一个文件状态应用：没动的那一侧起始行不变，另一侧从同一行开始。
    // 行数为 0 的一侧，起始行写成前一行（git 的约定）。
    let first_line: i64 = if direction == LinePatchDirection::Forward {
        header.old_start as i64 + i64::from(header.old_lines == 0)
    } else {
        header.new_start as i64 + i64::from(header.new_lines == 0)
    };
    let start_of = |count: u64| -> i64 {
        if count == 0 {
            first_line - 1
        } else {
            first_line
        }
    };
    let section = &header_row[header.consumed..];
    let mut patch = Vec::with_capacity(raw.header.len() + hunk.len());
    patch.extend_from_slice(&raw.header);
    patch.extend_from_slice(
        format!(
            "@@ -{},{} +{},{} @@",
            start_of(old_count),
            old_count,
            start_of(new_count),
            new_count
        )
        .as_bytes(),
    );
    patch.extend_from_slice(section);
    patch.push(b'\n');
    for entry in &kept {
        patch.push(entry.mark);
        patch.extend_from_slice(&entry.body);
        patch.push(b'\n');
        if let Some(marker) = &entry.marker {
            patch.extend_from_slice(marker);
        }
    }
    Ok(patch)
}

/// 文件头部 8000 字节里有 NUL 就当二进制（git 自己用的判据）。
pub fn looks_binary(content: &[u8]) -> bool {
    content.iter().take(8000).any(|byte| *byte == 0)
}

/// 未跟踪文件：整个文件是一个全新增的 hunk。调用方先排除二进制和过大文件。
pub fn diff_of_new_file(content: &[u8]) -> GitFileDiff {
    let text = String::from_utf8_lossy(content);
    if text.is_empty() {
        return GitFileDiff::Text {
            hunks: Vec::new(),
            added: 0,
            removed: 0,
        };
    }
    let ends_with_newline = text.ends_with('\n');
    let mut lines: Vec<&str> = text.split('\n').collect();
    if ends_with_newline {
        lines.pop();
    }
    let mut out: Vec<GitDiffLine> = lines
        .iter()
        .enumerate()
        .map(|(index, line)| GitDiffLine {
            kind: DiffLineKind::Add,
            old_no: None,
            new_no: Some(index as u64 + 1),
            text: (*line).to_string(),
            no_eol: false,
        })
        .collect();
    if !ends_with_newline {
        if let Some(last) = out.last_mut() {
            last.no_eol = true;
        }
    }
    let count = out.len() as u64;
    let header = if count == 1 {
        "@@ -0,0 +1 @@".to_string()
    } else {
        format!("@@ -0,0 +1,{count} @@")
    };
    let hunk = GitDiffHunk {
        header,
        old_start: 0,
        old_lines: 0,
        new_start: 1,
        new_lines: count,
        lines: out,
    };
    GitFileDiff::Text {
        hunks: vec![hunk],
        added: count,
        removed: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEADER: &[u8] =
        b"diff --git a/f.txt b/f.txt\nindex 1111111..2222222 100644\n--- a/f.txt\n+++ b/f.txt\n";

    fn raw_of(hunk: &str) -> RawDiff {
        let mut bytes = HEADER.to_vec();
        bytes.extend_from_slice(hunk.as_bytes());
        split_raw_diff(&bytes).expect("text diff")
    }

    fn patch_text(hunk: &str, selected: &[usize], direction: LinePatchDirection) -> String {
        let raw = raw_of(hunk);
        let set: BTreeSet<usize> = selected.iter().copied().collect();
        let patch = build_line_patch(&raw, 0, &set, direction).expect("patch");
        String::from_utf8_lossy(&patch[HEADER.len()..]).into_owned()
    }

    const MIXED: &str = "@@ -1,4 +1,5 @@ fn\n a\n-b\n+B\n+B2\n c\n d\n";

    #[test]
    fn only_removed_line_forward() {
        assert_eq!(
            patch_text(MIXED, &[1], LinePatchDirection::Forward),
            "@@ -1,4 +1,3 @@ fn\n a\n-b\n c\n d\n"
        );
    }

    #[test]
    fn only_added_line_forward() {
        assert_eq!(
            patch_text(MIXED, &[2], LinePatchDirection::Forward),
            "@@ -1,4 +1,5 @@ fn\n a\n b\n+B\n c\n d\n"
        );
    }

    #[test]
    fn mixed_selection_forward() {
        assert_eq!(
            patch_text(MIXED, &[1, 3], LinePatchDirection::Forward),
            "@@ -1,4 +1,4 @@ fn\n a\n-b\n+B2\n c\n d\n"
        );
    }

    #[test]
    fn reverse_turns_unselected_adds_into_context() {
        assert_eq!(
            patch_text(MIXED, &[3], LinePatchDirection::Reverse),
            "@@ -1,4 +1,5 @@ fn\n a\n B\n+B2\n c\n d\n"
        );
        assert_eq!(
            patch_text(MIXED, &[1], LinePatchDirection::Reverse),
            "@@ -1,6 +1,5 @@ fn\n a\n-b\n B\n B2\n c\n d\n"
        );
    }

    #[test]
    fn pure_add_starts_at_previous_line() {
        assert_eq!(
            patch_text(
                "@@ -0,0 +1,2 @@\n+x\n+y\n",
                &[1],
                LinePatchDirection::Forward
            ),
            "@@ -0,0 +1,1 @@\n+y\n"
        );
    }

    #[test]
    fn missing_newline_marker_follows_its_line() {
        let hunk = "@@ -1,2 +1,2 @@\n one\n-two\n\\ No newline at end of file\n+two changed\n\\ No newline at end of file\n";
        assert_eq!(
            patch_text(hunk, &[1], LinePatchDirection::Forward),
            "@@ -1,2 +1,1 @@\n one\n-two\n\\ No newline at end of file\n"
        );
        assert_eq!(patch_text(hunk, &[1, 2], LinePatchDirection::Forward), hunk);
        let raw = raw_of(hunk);
        let set: BTreeSet<usize> = [2].into_iter().collect();
        let error = build_line_patch(&raw, 0, &set, LinePatchDirection::Forward).unwrap_err();
        assert!(error.contains("newline"));
    }

    #[test]
    fn crlf_bytes_are_preserved() {
        let hunk = "@@ -1,3 +1,3 @@\n a\r\n-b\r\n+B\r\n c\r\n";
        assert_eq!(patch_text(hunk, &[1, 2], LinePatchDirection::Forward), hunk);
        assert_eq!(
            patch_text(hunk, &[2], LinePatchDirection::Forward),
            "@@ -1,3 +1,4 @@\n a\r\n b\r\n+B\r\n c\r\n"
        );
    }

    #[test]
    fn rejects_context_and_out_of_range_and_empty() {
        let raw = raw_of(MIXED);
        for selected in [vec![0usize], vec![9]] {
            let set: BTreeSet<usize> = selected.into_iter().collect();
            let error = build_line_patch(&raw, 0, &set, LinePatchDirection::Forward).unwrap_err();
            assert!(error.contains("added or removed"));
        }
        let error =
            build_line_patch(&raw, 0, &BTreeSet::new(), LinePatchDirection::Forward).unwrap_err();
        assert!(error.contains("no lines"));
    }

    #[test]
    fn parses_hunks_with_line_numbers() {
        let raw =
            split_raw_diff(b"diff --git a/f b/f\n--- a/f\n+++ b/f\n@@ -1,2 +1,2 @@\n a\n-b\n+B\n")
                .expect("text");
        let diff = to_file_diff(Some(&raw)).expect("parse");
        let GitFileDiff::Text {
            hunks,
            added,
            removed,
        } = diff
        else {
            panic!("expected text");
        };
        assert_eq!((added, removed), (1, 1));
        assert_eq!(hunks[0].header, "@@ -1,2 +1,2 @@");
        assert_eq!(hunks[0].lines[0].old_no, Some(1));
        assert_eq!(hunks[0].lines[0].new_no, Some(1));
        assert_eq!(hunks[0].lines[1].old_no, Some(2));
        assert_eq!(hunks[0].lines[1].new_no, None);
        assert_eq!(hunks[0].lines[2].old_no, None);
        assert_eq!(hunks[0].lines[2].new_no, Some(2));
    }

    #[test]
    fn binary_diff_is_none() {
        assert!(split_raw_diff(b"diff --git a/x b/x\nBinary files a/x and b/x differ\n").is_none());
        assert!(split_raw_diff(b"diff --git a/x b/x\nGIT binary patch\n").is_none());
    }

    #[test]
    fn new_file_diff_shapes() {
        let GitFileDiff::Text {
            hunks,
            added,
            removed,
        } = diff_of_new_file(b"a\nb\n")
        else {
            panic!("expected text");
        };
        assert_eq!((added, removed), (2, 0));
        assert_eq!(hunks[0].header, "@@ -0,0 +1,2 @@");
        assert_eq!(hunks[0].lines[1].new_no, Some(2));
        assert!(!hunks[0].lines[1].no_eol);

        let GitFileDiff::Text { hunks, added, .. } = diff_of_new_file(b"one\ntwo") else {
            panic!("expected text");
        };
        assert_eq!(added, 2);
        assert!(hunks[0].lines[1].no_eol);

        let GitFileDiff::Text { hunks, added, .. } = diff_of_new_file(b"") else {
            panic!("expected text");
        };
        assert_eq!(added, 0);
        assert!(hunks.is_empty());
    }

    #[test]
    fn looks_binary_only_checks_first_8000_bytes() {
        let mut content = vec![b'a'; 8000];
        content.push(0);
        assert!(!looks_binary(&content));
        assert!(looks_binary(b"abc\0def"));
    }
}
