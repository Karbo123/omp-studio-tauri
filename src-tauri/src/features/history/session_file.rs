// 会话文件（JSONL）的整份读取：现在只剩需要保留整段文本再重写的操作（会话图删除 / 压缩派生）用它；
// 会话树、压缩前历史、按模型用量和 TSP 附加内容都已改为逐行流式读，不受这个整份上限影响。
// 整份读取保留防御上限 MAX_SESSION_FILE_BYTES（256MB），避免一次分配过多内存。
use std::path::Path;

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
