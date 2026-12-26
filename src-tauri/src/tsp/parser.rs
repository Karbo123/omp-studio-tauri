// pty 输出的增量解析：omp 的输出里夹着 TSP 的 APC 串、OSC（会话文件、标题、当前目录、程序状态）和 DA1 查询，其余 ANSI 全部丢弃。
// 数据可以在任意字节处断开（pty 的块边界不管转义序列），所以解析器是一个按字节推进的状态机，状态跨 write() 保留。
// 和 Electron 版 src/main/tsp/stream.ts 逐条对齐。
use std::collections::HashMap;

use base64::Engine;

use super::run_status::{parse_run_status, RunStatusMessage};

const ESC: u8 = 0x1b;
const BEL: u8 = 0x07;
const BACKSLASH: u8 = 0x5c;
const LEFT_BRACKET: u8 = 0x5b;
const RIGHT_BRACKET: u8 = 0x5d;
const UNDERSCORE: u8 = 0x5f;

/// 规范：一个 APC 串最长 262 144 字节，之后 Tern 丢弃；omp 自己按 hello 的 apc（65 536）分块。留一倍余量。
const MAX_APC_BYTES: usize = 512 * 1024;
/// OSC（标题、当前目录、程序状态、SetUserVar）远小于这个值；超过的一律是垃圾。
const MAX_OSC_BYTES: usize = 256 * 1024;
/// 分块拼接后的上限（规范：一条分块消息拼起来最多 24 MiB）。
const MAX_JOINED_BYTES: usize = 24 * 1024 * 1024;
/// CSI 的参数和中间字节最多这么长，超过按损坏处理（防止永不结束的序列吞掉整条流）。
const MAX_CSI_BYTES: usize = 64;

#[derive(Clone, Debug)]
pub enum TspStreamEvent {
    Tsp {
        verb: String,
        params: HashMap<String, String>,
        body: String,
    },
    ChunkDropped {
        verb: String,
        chunk: String,
        reason: &'static str,
    },
    UserVar {
        name: String,
        value: String,
    },
    Title {
        title: String,
    },
    Cwd {
        uri: String,
    },
    RunStatus(RunStatusMessage),
    Da1,
    /// 光标位置查询（DSR `CSI 6 n`）：ConPTY 启动和 omp 自己的 `queryCursor()` 都会发，宿主必须回 `CSI r;c R`。
    CursorPositionQuery,
    Text(String),
}

#[derive(Default)]
struct StringState {
    kind: StringKind,
    chunks: Vec<Vec<u8>>,
    length: usize,
    pending_esc: bool,
    overflow: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum StringKind {
    #[default]
    Apc,
    Osc,
    Skip,
}

enum State {
    Ground,
    Esc,
    Csi(Vec<u8>),
    String(StringState),
}

struct ChunkSequence {
    verb: String,
    chunk: String,
    params: HashMap<String, String>,
    length: usize,
    bytes: Vec<u8>,
}

/// 增量 UTF-8 解码：文字可能在一个字符中间断开，跨 write() 保留尾部字节。
#[derive(Default)]
struct Utf8Stream {
    pending: Vec<u8>,
}

impl Utf8Stream {
    fn push(&mut self, bytes: &[u8]) -> String {
        let mut data = std::mem::take(&mut self.pending);
        data.extend_from_slice(bytes);
        let mut text = String::new();
        let mut index = 0;
        while index < data.len() {
            match std::str::from_utf8(&data[index..]) {
                Ok(valid) => {
                    text.push_str(valid);
                    index = data.len();
                }
                Err(error) => {
                    let valid_end = index + error.valid_up_to();
                    if let Ok(valid) = std::str::from_utf8(&data[index..valid_end]) {
                        text.push_str(valid);
                    }
                    match error.error_len() {
                        Some(length) => {
                            text.push('\u{FFFD}');
                            index = valid_end + length;
                        }
                        None => {
                            self.pending.extend_from_slice(&data[valid_end..]);
                            break;
                        }
                    }
                }
            }
        }
        text
    }
}

pub struct TspStreamParser {
    emit: Box<dyn FnMut(TspStreamEvent) + Send>,
    state: State,
    text_decoder: Utf8Stream,
    sequence: Option<ChunkSequence>,
}

impl TspStreamParser {
    pub fn new(emit: impl FnMut(TspStreamEvent) + Send + 'static) -> Self {
        Self {
            emit: Box::new(emit),
            state: State::Ground,
            text_decoder: Utf8Stream::default(),
            sequence: None,
        }
    }

    fn emit(&mut self, event: TspStreamEvent) {
        (self.emit)(event);
    }

    pub fn write(&mut self, bytes: &[u8]) {
        let mut text_start: Option<usize> = None;
        let mut index = 0;
        while index < bytes.len() {
            let byte = bytes[index];
            let state = std::mem::replace(&mut self.state, State::Ground);
            match state {
                State::Ground => {
                    if byte == ESC {
                        if let Some(start) = text_start.take() {
                            self.text(&bytes[start..index]);
                        }
                        self.state = State::Esc;
                    } else if byte >= 0x20 || byte == 0x0a || byte == 0x0d || byte == 0x09 {
                        if text_start.is_none() {
                            text_start = Some(index);
                        }
                    } else if let Some(start) = text_start.take() {
                        self.text(&bytes[start..index]);
                    }
                }
                State::Esc => self.escape(byte),
                State::Csi(mut params) => {
                    if byte == ESC {
                        self.state = State::Esc;
                    } else if (0x40..=0x7e).contains(&byte) {
                        let was_da1 = byte == 0x63
                            && (params.is_empty() || (params.len() == 1 && params[0] == 0x30));
                        let was_cursor_query =
                            byte == 0x6e && params.len() == 1 && params[0] == 0x36;
                        self.state = State::Ground;
                        if was_da1 {
                            self.emit(TspStreamEvent::Da1);
                        } else if was_cursor_query {
                            self.emit(TspStreamEvent::CursorPositionQuery);
                        }
                    } else if byte < 0x20 || byte > 0x3f {
                        self.state = State::Ground;
                    } else if params.len() < MAX_CSI_BYTES {
                        params.push(byte);
                        self.state = State::Csi(params);
                    } else {
                        self.state = State::Ground;
                    }
                }
                State::String(mut string) => {
                    if string.pending_esc {
                        string.pending_esc = false;
                        if byte == BACKSLASH {
                            self.end_string(string);
                        } else {
                            self.state = State::Esc;
                            self.escape(byte);
                        }
                    } else if byte == ESC {
                        string.pending_esc = true;
                        self.state = State::String(string);
                    } else if byte == BEL {
                        self.end_string(string);
                    } else {
                        append(
                            &mut string.chunks,
                            &mut string.length,
                            &mut string.overflow,
                            string.kind,
                            byte,
                        );
                        self.state = State::String(string);
                    }
                }
            }
            index += 1;
        }
        if let Some(start) = text_start {
            if matches!(self.state, State::Ground) {
                self.text(&bytes[start..]);
            }
        }
    }

    fn text(&mut self, bytes: &[u8]) {
        let text = self.text_decoder.push(bytes);
        if !text.is_empty() {
            self.emit(TspStreamEvent::Text(text));
        }
    }

    fn escape(&mut self, byte: u8) {
        match byte {
            LEFT_BRACKET => self.state = State::Csi(Vec::new()),
            RIGHT_BRACKET => {
                self.state = State::String(StringState {
                    kind: StringKind::Osc,
                    ..Default::default()
                })
            }
            UNDERSCORE => {
                self.state = State::String(StringState {
                    kind: StringKind::Apc,
                    ..Default::default()
                })
            }
            0x50 | 0x58 | 0x5e => {
                self.state = State::String(StringState {
                    kind: StringKind::Skip,
                    ..Default::default()
                })
            }
            ESC => self.state = State::Esc,
            _ => self.state = State::Ground,
        }
    }

    fn end_string(&mut self, state: StringState) {
        if state.kind == StringKind::Skip {
            return;
        }
        if state.overflow {
            if state.kind == StringKind::Apc {
                self.interrupt("interrupted");
            }
            return;
        }
        let content: Vec<u8> = state.chunks.concat();
        match state.kind {
            StringKind::Apc => self.apc(&content),
            StringKind::Osc => self.osc(&String::from_utf8_lossy(&content)),
            StringKind::Skip => {}
        }
    }

    fn apc(&mut self, content: &[u8]) {
        if content.len() < 5 || &content[0..4] != b"tsp;" {
            return;
        }
        self.tsp_message(&content[4..]);
    }

    /// OSC 1337 SetUserVar 的 base64：omp 通常写标准带填充的，但 Node 的 Buffer.from 更宽松。
    /// 去掉空白、补齐填充、把 URL-safe 字母表换回标准；解不出来算无效（不要当成"清空"）。
    fn decode_user_var(value: &str) -> Option<String> {
        let normalized: String = value
            .chars()
            .filter(|ch| !ch.is_ascii_whitespace())
            .map(|ch| match ch {
                '-' => '+',
                '_' => '/',
                other => other,
            })
            .collect();
        if normalized.is_empty() {
            return Some(String::new());
        }
        let padded = match normalized.len() % 4 {
            0 => normalized,
            2 => format!("{normalized}=="),
            3 => format!("{normalized}="),
            _ => return None,
        };
        base64::engine::general_purpose::STANDARD
            .decode(padded.as_bytes())
            .ok()
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
    }

    fn tsp_message(&mut self, content: &[u8]) {
        let verb = String::from_utf8_lossy(&content[0..1]).into_owned();
        let mut params = HashMap::new();
        if content.len() == 1 {
            self.message(verb, params, &[]);
            return;
        }
        if content[1] != b';' {
            return;
        }
        let mut pos = 2;
        while let Some(offset) = content[pos..].iter().position(|byte| *byte == b';') {
            let semi = pos + offset;
            let segment = latin1(&content[pos..semi]);
            match parse_param(&segment) {
                Some((key, value)) => {
                    params.insert(key, value);
                    pos = semi + 1;
                }
                None => break,
            }
        }
        self.message(verb, params, &content[pos..]);
    }

    fn message(&mut self, verb: String, params: HashMap<String, String>, body: &[u8]) {
        let Some(chunk_id) = params.get("c").cloned() else {
            self.interrupt("interrupted");
            self.deliver(verb, params, body);
            return;
        };
        let more = params.get("m").map(String::as_str) == Some("1");
        if let Some(sequence) = &self.sequence {
            if sequence.chunk != chunk_id || sequence.verb != verb {
                self.interrupt("interrupted");
            }
        }
        if self.sequence.is_none() {
            let mut rest = params.clone();
            rest.remove("c");
            rest.remove("m");
            self.sequence = Some(ChunkSequence {
                verb: verb.clone(),
                chunk: chunk_id.clone(),
                params: rest,
                length: 0,
                bytes: Vec::new(),
            });
        }
        let sequence = self.sequence.as_mut().expect("sequence just created");
        sequence.length += body.len();
        if sequence.length > MAX_JOINED_BYTES {
            self.interrupt("over-limit");
            return;
        }
        sequence.bytes.extend_from_slice(body);
        if more {
            return;
        }
        let sequence = self.sequence.take().expect("sequence exists");
        self.deliver(sequence.verb, sequence.params, &sequence.bytes);
    }

    fn interrupt(&mut self, reason: &'static str) {
        let Some(sequence) = self.sequence.take() else {
            return;
        };
        self.emit(TspStreamEvent::ChunkDropped {
            verb: sequence.verb,
            chunk: sequence.chunk,
            reason,
        });
    }

    fn deliver(&mut self, verb: String, params: HashMap<String, String>, body: &[u8]) {
        self.emit(TspStreamEvent::Tsp {
            verb,
            params,
            body: String::from_utf8_lossy(body).into_owned(),
        });
    }

    fn osc(&mut self, text: &str) {
        let (code, rest) = match text.split_once(';') {
            Some((code, rest)) => (code, rest),
            None => (text, ""),
        };
        match code {
            "0" | "2" => self.emit(TspStreamEvent::Title {
                title: rest.to_string(),
            }),
            "7" => self.emit(TspStreamEvent::Cwd {
                uri: rest.to_string(),
            }),
            "7501" => {
                if let Some(status) = parse_run_status(rest) {
                    self.emit(TspStreamEvent::RunStatus(status));
                }
            }
            "1337" => {
                // `SetUserVar=<name>=<base64>`；不带 `=` 的 `SetUserVar=<name>` 是清空。
                if let Some(value) = rest.strip_prefix("SetUserVar=") {
                    let (name, encoded) = match value.split_once('=') {
                        Some((name, encoded)) => (name, Some(encoded)),
                        None => (value, None),
                    };
                    if name.is_empty() {
                        return;
                    }
                    let decoded = match encoded {
                        Some(value) => match Self::decode_user_var(value) {
                            Some(text) => text,
                            None => {
                                log::debug!("tsp parser: SetUserVar {name} is not valid base64");
                                return;
                            }
                        },
                        None => String::new(),
                    };
                    self.emit(TspStreamEvent::UserVar {
                        name: name.to_string(),
                        value: decoded,
                    });
                }
            }
            _ => {}
        }
    }
}

fn append(
    chunks: &mut Vec<Vec<u8>>,
    length: &mut usize,
    overflow: &mut bool,
    kind: StringKind,
    byte: u8,
) {
    if *overflow || kind == StringKind::Skip {
        return;
    }
    let limit = if kind == StringKind::Apc {
        MAX_APC_BYTES
    } else {
        MAX_OSC_BYTES
    };
    if *length + 1 > limit {
        *overflow = true;
        chunks.clear();
        return;
    }
    if chunks.last().map(|chunk| chunk.len()) == Some(4096) {
        chunks.push(Vec::with_capacity(4096));
    }
    if chunks.is_empty() {
        chunks.push(Vec::with_capacity(4096));
    }
    chunks.last_mut().expect("chunk exists").push(byte);
    *length += 1;
}

fn parse_param(segment: &str) -> Option<(String, String)> {
    let (key, value) = segment.split_once('=')?;
    if key.is_empty()
        || !key
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
    {
        return None;
    }
    if !value
        .bytes()
        .all(|byte| (0x21..=0x3a).contains(&byte) || (0x3c..=0x7e).contains(&byte))
    {
        return None;
    }
    Some((key.to_string(), value.to_string()))
}

fn latin1(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| *byte as char).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(bytes: &[u8]) -> Vec<TspStreamEvent> {
        let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = std::sync::Arc::clone(&events);
        let mut parser = TspStreamParser::new(move |event| {
            sink.lock().unwrap().push(event);
        });
        parser.write(bytes);
        let taken = events.lock().unwrap().drain(..).collect();
        taken
    }

    #[test]
    fn parses_tsp_message() {
        let events = parse(b"\x1b_tsp;q;{\"q\":\"hello\",\"v\":[1]}\x1b\\");
        assert_eq!(events.len(), 1);
        match &events[0] {
            TspStreamEvent::Tsp { verb, body, .. } => {
                assert_eq!(verb, "q");
                assert_eq!(body, "{\"q\":\"hello\",\"v\":[1]}");
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn splits_across_writes() {
        let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = std::sync::Arc::clone(&events);
        let mut parser = TspStreamParser::new(move |event| {
            sink.lock().unwrap().push(event);
        });
        parser.write(b"\x1b_tsp;o;{\"id\":\"s:1\",");
        parser.write(b"\"mode\":\"inline\"}\x1b\\");
        let events = events.lock().unwrap();
        assert_eq!(events.len(), 1);
    }

    #[test]
    fn parses_osc_title_and_user_var() {
        let events = parse(b"\x1b]0;omp\x1b\\\x1b]1337;SetUserVar=omp_session_file=QzpcYQ==\x1b\\");
        assert!(matches!(&events[0], TspStreamEvent::Title { title } if title == "omp"));
        match &events[1] {
            TspStreamEvent::UserVar { name, value } => {
                assert_eq!(name, "omp_session_file");
                assert_eq!(value, "C:\\a");
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn joins_chunked_messages() {
        let events = parse(
            b"\x1b_tsp;f;c=abc;m=1;{\"sf\":\"s:1\",\x1b\\\x1b_tsp;f;c=abc;m=0;\"s\":1}\x1b\\",
        );
        assert_eq!(events.len(), 1);
        match &events[0] {
            TspStreamEvent::Tsp { verb, body, .. } => {
                assert_eq!(verb, "f");
                assert_eq!(body, "{\"sf\":\"s:1\",\"s\":1}");
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn da1_and_text() {
        let events = parse(b"hello\x1b[c");
        assert!(matches!(&events[0], TspStreamEvent::Text(text) if text == "hello"));
        assert!(matches!(&events[1], TspStreamEvent::Da1));
    }

    #[test]
    fn cursor_position_query_is_distinct_from_da1() {
        let events = parse(b"\x1b[6n\x1b[c");
        assert!(matches!(&events[0], TspStreamEvent::CursorPositionQuery));
        assert!(matches!(&events[1], TspStreamEvent::Da1));
    }
}
