// omp 的会话置顶（`/pin`）：`<agentDir>/session-pins.json`，内容是会话 id 的数组（`[]` = 没有置顶）。
// 切换置顶一律经 omp 的 `/pin`；唯一的直接写入是删掉会话时清掉它的置顶（remove_session_pin）。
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
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(HashSet::new()),
        Err(error) => return Err(format!("reading {} failed: {error}", file.display())),
    };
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

/// 删除会话时清掉它的置顶。文件不存在、内容不是字符串数组时什么也不做（和读取一样按没有置顶处理）。
pub fn remove_session_pin(agent_dir: &Path, session_id: &str) -> Result<(), String> {
    let file = session_pins_path(agent_dir);
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(format!("reading {} failed: {error}", file.display())),
    };
    let mut value: Value = match serde_json::from_str(&text) {
        Ok(value) => value,
        Err(_) => {
            log::warn!(
                "session-pins.json is not valid JSON; leaving it untouched: {}",
                file.display()
            );
            return Ok(());
        }
    };
    let Some(list) = value.as_array_mut() else {
        log::warn!(
            "session-pins.json is not an array of session ids; leaving it untouched: {}",
            file.display()
        );
        return Ok(());
    };
    let before = list.len();
    list.retain(|item| item.as_str() != Some(session_id));
    if list.len() == before {
        return Ok(());
    }
    let text = serde_json::to_string(&value).map_err(|error| error.to_string())?;
    crate::settings::write_text_atomic(&file, &text)
        .map_err(|error| format!("writing {} failed: {error}", file.display()))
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
