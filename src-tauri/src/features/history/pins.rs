// omp 的会话置顶（`/pin`）：`<agentDir>/session-pins.json`，内容是会话 id 的数组（`[]` = 没有置顶）。
// 只读：切换置顶经 omp 的 `/pin`，删除会话也不改它（omp 自己忽略不存在的会话）。
// 文件不存在 = 没有置顶；读不了照常报错；
// 内容不是字符串数组时按"没有置顶"处理并记一条 WARN（格式不是 omp 的契约，升级后可能变，不能因此让历史列表打不开）。
use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde_json::Value;

pub fn session_pins_path(agent_dir: &Path) -> PathBuf {
    agent_dir.join("session-pins.json")
}

/// 文件文本 → 置顶的会话 id 集合；不是字符串数组时返回 None。
pub fn parse_session_pins(text: &str) -> Option<HashSet<String>> {
    let value: Value = serde_json::from_str(text).ok()?;
    let list = value.as_array()?;
    Some(
        list.iter()
            .filter_map(Value::as_str)
            .filter(|item| !item.is_empty())
            .map(str::to_owned)
            .collect(),
    )
}

pub fn read_session_pins(agent_dir: &Path) -> Result<HashSet<String>, String> {
    let file = session_pins_path(agent_dir);
    // 参考版按 UTF-8 有损解码：编码坏了只是拿不到正确的置顶 id，不能让历史列表整个失败。
    let bytes = match std::fs::read(&file) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(HashSet::new())
        }
        Err(error) => return Err(format!("reading {} failed: {error}", file.display())),
    };
    let text = String::from_utf8_lossy(&bytes);
    match parse_session_pins(&text) {
        Some(pins) => Ok(pins),
        None => {
            log::warn!(
                "session-pins.json is not an array of session ids; treating as no pins: {}",
                file.display()
            );
            Ok(HashSet::new())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_id_array_and_ignores_non_strings() {
        let pins = parse_session_pins("[\"a\",\"\",\"b\",3,null]").unwrap();
        assert_eq!(pins.len(), 2);
        assert!(pins.contains("a"));
        assert!(pins.contains("b"));
        assert!(parse_session_pins("{}").is_none());
        assert!(parse_session_pins("not json").is_none());
        assert_eq!(parse_session_pins("[]").unwrap().len(), 0);
    }

    #[test]
    fn invalid_utf8_degrades_to_no_error() {
        let dir = std::env::temp_dir().join(format!("omp-studio-pins-utf8-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(session_pins_path(&dir), b"[\"caf\xe9\"]").unwrap();
        assert!(read_session_pins(&dir).is_ok());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn missing_file_means_no_pins_and_broken_file_is_empty() {
        let dir = std::env::temp_dir().join(format!("omp-studio-pins-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(read_session_pins(&dir).unwrap().is_empty());
        std::fs::write(session_pins_path(&dir), "[\"s1\"]").unwrap();
        assert!(read_session_pins(&dir).unwrap().contains("s1"));
        std::fs::write(session_pins_path(&dir), "{\"pins\":[]}").unwrap();
        assert!(read_session_pins(&dir).unwrap().is_empty());
        std::fs::remove_dir_all(dir).ok();
    }
}
