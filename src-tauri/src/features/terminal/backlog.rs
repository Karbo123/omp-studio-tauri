// 终端输出的有界回放缓冲：面板隐藏或渲染进程重载后重新打开时，用它还原屏幕。
// 和 Electron 版 src/main/terminal/backlog.ts 对齐：只留最近 cap 个字符；超过 2 倍上限才裁剪，
// 读取时再收紧到上限；裁剪点后移到下一个换行开头，避免把转义序列从中间切开后在屏幕上留下乱码。
const LINE_START_SEARCH: usize = 2048;

pub struct Backlog {
    cap: usize,
    text: String,
    chars: usize,
}

impl Backlog {
    pub fn new(cap: usize) -> Self {
        Self {
            cap,
            text: String::new(),
            chars: 0,
        }
    }

    pub fn append(&mut self, data: &str) {
        if data.is_empty() {
            return;
        }
        self.text.push_str(data);
        self.chars += data.chars().count();
        if self.chars > self.cap * 2 {
            let trimmed = self.trimmed();
            self.chars = trimmed.chars().count();
            self.text = trimmed;
        }
    }

    pub fn snapshot(&self) -> String {
        if self.chars > self.cap {
            self.trimmed()
        } else {
            self.text.clone()
        }
    }

    fn trimmed(&self) -> String {
        let start_char = self.chars.saturating_sub(self.cap);
        let start_byte = self
            .text
            .char_indices()
            .nth(start_char)
            .map(|(index, _)| index)
            .unwrap_or(self.text.len());
        let tail = &self.text[start_byte..];
        match tail.find('\n') {
            // 找不到换行：至少别从代理对中间切开（Rust 的 char 边界天然不会切开）。
            Some(newline) if tail[..newline].chars().count() < LINE_START_SEARCH => {
                tail[newline + 1..].to_owned()
            }
            _ => tail.to_owned(),
        }
    }
}

/// pty 给的是字节流，事件里要的是字符串。UTF-8 序列可能跨两次 read 被切开：不完整的尾巴留到下一段，
/// 非法字节按 U+FFFD 处理（和 Node 的 StringDecoder 行为一致）。
pub struct Utf8Stream {
    pending: Vec<u8>,
}

impl Utf8Stream {
    pub fn new() -> Self {
        Self {
            pending: Vec::new(),
        }
    }

    pub fn push(&mut self, bytes: &[u8]) -> String {
        self.pending.extend_from_slice(bytes);
        let mut out = String::new();
        loop {
            let (valid, error_len) = match std::str::from_utf8(&self.pending) {
                Ok(text) => {
                    out.push_str(text);
                    self.pending.clear();
                    return out;
                }
                Err(error) => (error.valid_up_to(), error.error_len()),
            };
            if valid > 0 {
                // valid_up_to 之前一定是合法 UTF-8。
                out.push_str(std::str::from_utf8(&self.pending[..valid]).unwrap_or_default());
            }
            match error_len {
                Some(length) => {
                    out.push('\u{FFFD}');
                    self.pending.drain(..valid + length);
                }
                None => {
                    self.pending.drain(..valid);
                    return out;
                }
            }
        }
    }

    /// 读线程结束时调用：残留的不完整序列按 U+FFFD 收尾，不丢最后一段输出。
    pub fn finish(&mut self) -> String {
        if self.pending.is_empty() {
            return String::new();
        }
        let text = String::from_utf8_lossy(&self.pending).into_owned();
        self.pending.clear();
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_keeps_only_the_tail() {
        let mut backlog = Backlog::new(10);
        backlog.append("0123456789");
        assert_eq!(backlog.snapshot(), "0123456789");
        backlog.append("abc");
        assert_eq!(backlog.snapshot(), "3456789abc");
    }

    #[test]
    fn trimming_starts_after_a_newline() {
        let mut backlog = Backlog::new(10);
        backlog.append("0123456789\nabcdef");
        assert_eq!(backlog.snapshot(), "abcdef");
    }

    #[test]
    fn append_trims_only_past_twice_the_cap() {
        let mut backlog = Backlog::new(4);
        backlog.append("abcdefgh");
        assert_eq!(backlog.snapshot(), "efgh");
        backlog.append("i");
        assert_eq!(backlog.snapshot(), "fghi");
    }

    #[test]
    fn trimming_keeps_char_boundaries() {
        let mut backlog = Backlog::new(3);
        backlog.append("汉字测试");
        assert_eq!(backlog.snapshot(), "字测试");
    }

    #[test]
    fn utf8_stream_keeps_sequences_split_across_reads() {
        let mut stream = Utf8Stream::new();
        let bytes = "汉".as_bytes();
        assert_eq!(stream.push(&bytes[..1]), "");
        assert_eq!(stream.push(&bytes[1..]), "汉");
    }

    #[test]
    fn utf8_stream_replaces_invalid_bytes() {
        let mut stream = Utf8Stream::new();
        assert_eq!(stream.push(&[0xff, b'a']), "\u{FFFD}a");
    }

    #[test]
    fn utf8_stream_finishes_a_partial_sequence() {
        let mut stream = Utf8Stream::new();
        let bytes = "汉".as_bytes();
        assert_eq!(stream.push(&bytes[..2]), "");
        assert_eq!(stream.finish(), "\u{FFFD}");
        assert_eq!(stream.finish(), "");
    }
}
