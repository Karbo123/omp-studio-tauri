// 会话文件（JSONL）的整份读取：会话信息、按模型用量、会话树共用。只读，不写 ~/.omp。
// 会话文件动辄几十上百 MB：调用方按需整份读，统一上限 MAX_SESSION_FILE_BYTES（和 Electron 版一致）。
use std::path::Path;

use serde_json::{Map, Value};

/// 会话文件超过这个大小就不读了（所有读会话文件的地方同一个上限）。
pub const MAX_SESSION_FILE_BYTES: u64 = 256 * 1024 * 1024;

/// 读整份会话文件；文件不存在返回 None（新会话第一条回复之后才落盘）。超过上限报错。
pub fn read_session_text(file: &Path) -> Result<Option<String>, String> {
    let metadata = match std::fs::metadata(file) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("reading {} failed: {error}", file.display())),
    };
    if metadata.len() > MAX_SESSION_FILE_BYTES {
        return Err(format!(
            "session file is too large to read ({} bytes)",
            metadata.len()
        ));
    }
    let bytes = std::fs::read(file)
        .map_err(|error| format!("reading {} failed: {error}", file.display()))?;
    Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
}

/// 整段文本按行喂给消费者：跳过空行和不是 JSON 对象/坏掉的行（写到一半的最后一行也在这里被跳过）。
pub fn feed_session_text(text: &str, mut consumer: impl FnMut(&Map<String, Value>)) {
    for line in text.split('\n') {
        if line.trim().is_empty() {
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if let Some(entry) = value.as_object() {
            consumer(entry);
        }
    }
}
