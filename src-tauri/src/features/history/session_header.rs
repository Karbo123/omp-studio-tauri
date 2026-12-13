// 会话文件头（`{"type":"session",...}`，在 256 字节标题槽之后）里会话信息对话框要的字段：版本、时间、cwd、标题、父会话、
// 额外工作区目录（对应 Electron 版 src/main/session-info/session-header.ts）。只读文件前缀。
// 不是会话文件（头缺 id 或 cwd）时返回 None，界面就只显示任务自己的信息。
use std::path::Path;

use serde_json::{Map, Value};

use super::index::read_prefix;

/// 标题槽 256 字节 + 头；头里带 additionalDirectories 也远不到这个长度。
const PREFIX_BYTES: usize = 32 * 1024;

#[derive(Clone, Debug)]
pub struct SessionHeader {
    pub id: String,
    pub version: Option<f64>,
    pub timestamp: Option<String>,
    pub cwd: String,
    pub title: Option<String>,
    pub parent_session: Option<String>,
    pub additional_directories: Vec<String>,
}

fn non_empty_string(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

/// 文件前缀文本 → 头信息；找不到合法的 `session` 行返回 None。
pub fn parse_session_header(text: &str) -> Option<SessionHeader> {
    for line in text.split('\n') {
        if line.trim().is_empty() {
            continue;
        }
        let Ok(entry) = serde_json::from_str::<Value>(line) else {
            return None;
        };
        let entry: &Map<String, Value> = entry.as_object()?;
        match entry.get("type").and_then(Value::as_str) {
            Some("title") => continue,
            Some("session") => {}
            _ => return None,
        }
        let id = non_empty_string(entry.get("id"))?;
        let cwd = non_empty_string(entry.get("cwd"))?;
        return Some(SessionHeader {
            id,
            version: entry.get("version").and_then(Value::as_f64),
            timestamp: non_empty_string(entry.get("timestamp")),
            cwd,
            title: non_empty_string(entry.get("title")),
            parent_session: non_empty_string(entry.get("parentSession")),
            additional_directories: entry
                .get("additionalDirectories")
                .and_then(Value::as_array)
                .map(|dirs| {
                    dirs.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default(),
        });
    }
    None
}

/// 读会话文件头；文件不存在（第一条回复之前还没落盘）或不是会话文件返回 None。
pub fn read_session_header(file: &Path) -> Result<Option<SessionHeader>, String> {
    let Some(metadata) = std::fs::metadata(file).ok() else {
        return Ok(None);
    };
    let (text, truncated) = read_prefix(file, metadata.len(), PREFIX_BYTES)?;
    if truncated {
        // 前缀被截断时最后一行可能不完整：只解析最后一个完整换行之前的内容。
        // 没有完整行就返回 None；不要按 len()-1 切字节，末尾多字节字符会让切片 panic。
        match text.rfind('\n') {
            Some(cut) => Ok(parse_session_header(&text[..cut])),
            None => Ok(None),
        }
    } else {
        Ok(parse_session_header(&text))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINEAR: &str = include_str!("../../../../fixtures/omp-session/linear.jsonl");

    #[test]
    fn truncated_without_a_complete_line_returns_none() {
        let dir = std::env::temp_dir().join(format!("omp-studio-header-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("session.jsonl");
        // 超过 32 KiB、没有换行，且截断点落在多字节字符中间。
        let mut data = vec![b'{'];
        for _ in 0..(PREFIX_BYTES / 3 + 8) {
            data.extend_from_slice("界".as_bytes());
        }
        std::fs::write(&file, &data).unwrap();
        assert!(read_session_header(&file).unwrap().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fixture_header_has_id_cwd_and_version() {
        let header = parse_session_header(LINEAR).unwrap();
        assert_eq!(header.id, "01a15fac-0518-70e8-83a4-c77fcf32657b");
        assert_eq!(header.cwd, "C:/work/project");
        assert_eq!(header.version, Some(3.0));
        assert_eq!(
            header.timestamp.as_deref(),
            Some("2026-10-21T18:14:31.448Z")
        );
        assert_eq!(header.title, None);
        assert_eq!(header.parent_session, None);
        assert!(header.additional_directories.is_empty());
    }

    #[test]
    fn header_fields_are_optional_and_broken_lines_reject_the_file() {
        let text = "{\"type\":\"title\",\"title\":\"x\"}\n{\"type\":\"session\",\"id\":\"s\",\"cwd\":\"C:/x\",\"version\":3,\"title\":\"t\",\"parentSession\":\"p\",\"additionalDirectories\":[\"D:/a\",3]}\n";
        let header = parse_session_header(text).unwrap();
        assert_eq!(header.title.as_deref(), Some("t"));
        assert_eq!(header.parent_session.as_deref(), Some("p"));
        assert_eq!(header.additional_directories, vec!["D:/a".to_string()]);
        assert!(parse_session_header("{\"type\":\"session\"}\n").is_none());
        assert!(parse_session_header("{\"type\":\"session\",\"id\":\"s\"}\n").is_none());
        assert!(parse_session_header("not json\n").is_none());
        assert!(parse_session_header("{\"type\":\"message\"}\n").is_none());
    }

    #[test]
    fn truncated_prefix_drops_the_partial_last_line() {
        let text = "{\"type\":\"title\",\"title\":\"\"}\n{\"type\":\"session\",\"id\":\"s\",\"cwd\":\"C:/x\"}\n{\"type\":\"mess";
        let cut = text.rfind('\n').unwrap();
        let header = parse_session_header(&text[..cut]).unwrap();
        assert_eq!(header.id, "s");
    }
}
