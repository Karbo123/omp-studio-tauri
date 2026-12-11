// `/dirs`、`/add-dir`、`/remove-dir` 的输出解析。格式不是 omp 的公开契约，按 Electron 版 shared/omp-output/dirs.ts 的实测原文移植。
#[derive(Clone, Debug, PartialEq)]
pub enum DirsNotice {
    Added(String),
    Removed(String),
    Usage(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum DirsRejection {
    Missing,
    Already,
    NotMember,
    Usage,
}

#[derive(Clone, Debug, PartialEq)]
pub enum DirsOutput {
    Dirs {
        cwd: String,
        dirs: Vec<String>,
        notice: Option<DirsNotice>,
    },
    Rejected {
        reason: DirsRejection,
        path: String,
        message: String,
    },
    Unparsed {
        text: String,
    },
}

const HEADER: &str = "Workspace directories:";
const CWD_SUFFIX: &str = " (working directory)";

pub fn parse_dirs_output(raw: &str) -> DirsOutput {
    let text = raw.replace("\r\n", "\n").trim().to_string();
    for (prefix, reason) in [
        ("Directory does not exist: ", DirsRejection::Missing),
        ("Already in the workspace: ", DirsRejection::Already),
        ("Not a workspace directory: ", DirsRejection::NotMember),
        ("Usage: ", DirsRejection::Usage),
    ] {
        if text.starts_with(prefix) && !text.contains('\n') {
            return DirsOutput::Rejected {
                reason,
                path: text[prefix.len()..].to_string(),
                message: text,
            };
        }
    }
    let lines: Vec<&str> = text.split('\n').collect();
    let Some(header_at) = lines.iter().position(|line| *line == HEADER) else {
        return DirsOutput::Unparsed {
            text: raw.to_string(),
        };
    };
    let entries = &lines[header_at + 1..];
    if entries.is_empty()
        || !entries
            .iter()
            .all(|entry| entry.starts_with("  ") && !entry.trim().is_empty())
    {
        return DirsOutput::Unparsed {
            text: raw.to_string(),
        };
    }
    let entries: Vec<&str> = entries.iter().map(|entry| &entry[2..]).collect();
    let Some((first, rest)) = entries.split_first() else {
        return DirsOutput::Unparsed {
            text: raw.to_string(),
        };
    };
    let Some(cwd) = first.strip_suffix(CWD_SUFFIX) else {
        return DirsOutput::Unparsed {
            text: raw.to_string(),
        };
    };
    let before = lines[..header_at].join("\n");
    let notice = if before.is_empty() {
        None
    } else if let Some(path) = before
        .strip_prefix("Added ")
        .and_then(|text| text.strip_suffix('.'))
    {
        Some(DirsNotice::Added(path.to_string()))
    } else if let Some(path) = before
        .strip_prefix("Removed ")
        .and_then(|text| text.strip_suffix('.'))
    {
        Some(DirsNotice::Removed(path.to_string()))
    } else if before.starts_with("Usage: ") {
        Some(DirsNotice::Usage(before))
    } else {
        return DirsOutput::Unparsed {
            text: raw.to_string(),
        };
    };
    DirsOutput::Dirs {
        cwd: cwd.to_string(),
        dirs: rest.iter().map(|dir| dir.to_string()).collect(),
        notice,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_dirs_list() {
        let output = "Workspace directories:\n  C:\\work\\app (working directory)\n  C:\\shared\n";
        assert_eq!(
            parse_dirs_output(output),
            DirsOutput::Dirs {
                cwd: "C:\\work\\app".into(),
                dirs: vec!["C:\\shared".into()],
                notice: None,
            }
        );
    }

    #[test]
    fn parses_added_and_removed() {
        let added = "Added C:\\shared.\nWorkspace directories:\n  C:\\work\\app (working directory)\n  C:\\shared";
        assert!(matches!(
            parse_dirs_output(added),
            DirsOutput::Dirs { dirs, notice: Some(DirsNotice::Added(path)), .. }
                if dirs == vec!["C:\\shared"] && path == "C:\\shared"
        ));
        let removed =
            "Removed C:\\shared.\nWorkspace directories:\n  C:\\work\\app (working directory)";
        assert!(matches!(
            parse_dirs_output(removed),
            DirsOutput::Dirs { dirs, notice: Some(DirsNotice::Removed(_)), .. } if dirs.is_empty()
        ));
    }

    #[test]
    fn rejects_and_unparsed() {
        assert!(matches!(
            parse_dirs_output("Directory does not exist: C:\\nope"),
            DirsOutput::Rejected {
                reason: DirsRejection::Missing,
                ..
            }
        ));
        assert!(matches!(
            parse_dirs_output("Already in the workspace: C:\\work"),
            DirsOutput::Rejected {
                reason: DirsRejection::Already,
                ..
            }
        ));
        assert!(matches!(
            parse_dirs_output("Not a workspace directory: C:\\x"),
            DirsOutput::Rejected {
                reason: DirsRejection::NotMember,
                ..
            }
        ));
        assert!(matches!(
            parse_dirs_output("Usage: /add-dir <path>"),
            DirsOutput::Rejected {
                reason: DirsRejection::Usage,
                ..
            }
        ));
        assert!(matches!(
            parse_dirs_output("something else"),
            DirsOutput::Unparsed { .. }
        ));
    }

    #[test]
    fn rejects_malformed_list() {
        assert!(matches!(
            parse_dirs_output("Workspace directories:\nC:\\work (working directory)"),
            DirsOutput::Unparsed { .. }
        ));
        assert!(matches!(
            parse_dirs_output("Workspace directories:\n  C:\\work"),
            DirsOutput::Unparsed { .. }
        ));
    }
}
