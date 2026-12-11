// 模型的实测速度：agent 目录的 agent.db `model_perf`（omp 每轮记下的输出 token、生成耗时、首字延迟），只读。
// 没有 SQLite 依赖：这里实现一个只读的最小 SQLite 读取器（表 B-tree + WAL），只够查一张小表。
use std::collections::HashSet;
use std::path::Path;

use serde_json::{json, Map, Value};

const MAGIC: &[u8; 16] = b"SQLite format 3\0";

struct Db {
    raw: Vec<u8>,
    page_size: usize,
    usable: usize,
}

impl Db {
    fn open(file: &Path) -> Result<Self, String> {
        let mut raw = std::fs::read(file).map_err(|error| error.to_string())?;
        if raw.len() < 100 || raw.get(0..16) != Some(&MAGIC[..]) {
            return Err("agent.db is not a SQLite database".into());
        }
        let mut page_size = u16::from_be_bytes([raw[16], raw[17]]) as usize;
        if page_size == 1 {
            page_size = 65_536;
        }
        if !(512..=65_536).contains(&page_size) || !page_size.is_power_of_two() {
            return Err("agent.db has an invalid page size".into());
        }
        let reserved = raw[20] as usize;
        if reserved >= page_size {
            return Err("agent.db has an invalid reserved size".into());
        }
        let usable = page_size - reserved;
        // WAL：omp 一直在写，最新的行通常还在 -wal 里。
        let wal_file = format!("{}-wal", file.to_string_lossy());
        if let Ok(wal) = std::fs::read(&wal_file) {
            apply_wal(&mut raw, &wal, page_size);
        }
        Ok(Self {
            raw,
            page_size,
            usable,
        })
    }

    fn page(&self, number: u32) -> Option<&[u8]> {
        if number == 0 {
            return None;
        }
        let start = (number as usize - 1).checked_mul(self.page_size)?;
        self.raw.get(start..start + self.page_size)
    }

    fn table_rows(&self, table: &str, wanted: &[&str]) -> Result<Vec<Vec<Value>>, String> {
        let master = self.scan_table(1)?;
        let mut root = None;
        let mut columns: Vec<String> = Vec::new();
        for row in &master {
            let kind = row.first().and_then(Value::as_str).unwrap_or("");
            let name = row.get(1).and_then(Value::as_str).unwrap_or("");
            if kind == "table" && name == table {
                root = row.get(3).and_then(Value::as_i64).map(|value| value as u32);
                if let Some(sql) = row.get(4).and_then(Value::as_str) {
                    columns = parse_columns(sql);
                }
                break;
            }
        }
        let Some(root) = root else {
            return Ok(Vec::new());
        };
        let rows = self.scan_table(root)?;
        if columns.is_empty() {
            return Ok(rows);
        }
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            let mut ordered = Vec::with_capacity(wanted.len());
            for name in wanted {
                let index = columns.iter().position(|column| column == name);
                ordered.push(
                    index
                        .and_then(|index| row.get(index).cloned())
                        .unwrap_or(Value::Null),
                );
            }
            out.push(ordered);
        }
        Ok(out)
    }

    fn scan_table(&self, root: u32) -> Result<Vec<Vec<Value>>, String> {
        let mut out = Vec::new();
        let mut stack = vec![root];
        let mut guard = 0usize;
        while let Some(number) = stack.pop() {
            guard += 1;
            if guard > 100_000 {
                return Err("agent.db has too many pages".into());
            }
            let page = self
                .page(number)
                .ok_or_else(|| "agent.db is truncated".to_string())?;
            let offset = if number == 1 { 100 } else { 0 };
            if offset + 8 > page.len() {
                return Err("agent.db page is truncated".into());
            }
            let kind = page[offset];
            let cells = u16::from_be_bytes([page[offset + 3], page[offset + 4]]) as usize;
            let pointer_start = offset + if kind == 5 { 12 } else { 8 };
            if pointer_start + cells * 2 > page.len() {
                return Err("agent.db cell pointer array is truncated".into());
            }
            match kind {
                13 => {
                    for index in 0..cells {
                        let at = pointer_start + index * 2;
                        let cell = u16::from_be_bytes([page[at], page[at + 1]]) as usize;
                        if let Some(payload) = self.leaf_payload(page, cell)? {
                            if let Some(row) = decode_record(&payload) {
                                out.push(row);
                            }
                        }
                    }
                }
                5 => {
                    let mut children = Vec::new();
                    for index in 0..cells {
                        let at = pointer_start + index * 2;
                        let cell = u16::from_be_bytes([page[at], page[at + 1]]) as usize;
                        if cell + 4 > page.len() {
                            return Err("agent.db interior cell is truncated".into());
                        }
                        children.push(u32::from_be_bytes([
                            page[cell],
                            page[cell + 1],
                            page[cell + 2],
                            page[cell + 3],
                        ]));
                    }
                    let right_at = offset + 8;
                    if right_at + 4 > page.len() {
                        return Err("agent.db interior page is truncated".into());
                    }
                    let right = u32::from_be_bytes([
                        page[right_at],
                        page[right_at + 1],
                        page[right_at + 2],
                        page[right_at + 3],
                    ]);
                    // 栈是后进先出：反过来压，保证从左到右。
                    stack.push(right);
                    for child in children.into_iter().rev() {
                        stack.push(child);
                    }
                }
                _ => {
                    return Err(format!(
                        "agent.db has an unexpected b-tree page type {kind}"
                    ))
                }
            }
        }
        Ok(out)
    }

    fn leaf_payload(&self, page: &[u8], cell: usize) -> Result<Option<Vec<u8>>, String> {
        let mut pos = cell;
        let Some(payload_len) = read_varint(page, &mut pos) else {
            return Err("agent.db cell is truncated".into());
        };
        let payload_len = payload_len as usize;
        if payload_len > 64 * 1024 * 1024 {
            return Err("agent.db cell payload is too large".into());
        }
        if read_varint(page, &mut pos).is_none() {
            return Err("agent.db cell has no rowid".into());
        }
        let local = local_payload_size(payload_len, self.usable);
        if pos + local > page.len() {
            return Err("agent.db cell payload is truncated".into());
        }
        let mut payload = Vec::with_capacity(payload_len);
        payload.extend_from_slice(&page[pos..pos + local]);
        if payload_len > local {
            if pos + local + 4 > page.len() {
                return Err("agent.db cell overflow pointer is truncated".into());
            }
            let mut next = u32::from_be_bytes([
                page[pos + local],
                page[pos + local + 1],
                page[pos + local + 2],
                page[pos + local + 3],
            ]);
            let mut guard = 0usize;
            while payload.len() < payload_len && next != 0 {
                guard += 1;
                if guard > 1000 {
                    return Err("agent.db overflow chain is too long".into());
                }
                let overflow = self
                    .page(next)
                    .ok_or_else(|| "agent.db overflow page is missing".to_string())?;
                if overflow.len() < 4 {
                    return Err("agent.db overflow page is truncated".into());
                }
                let take = (payload_len - payload.len()).min(self.usable - 4);
                if 4 + take > overflow.len() {
                    return Err("agent.db overflow page is truncated".into());
                }
                payload.extend_from_slice(&overflow[4..4 + take]);
                next = u32::from_be_bytes([overflow[0], overflow[1], overflow[2], overflow[3]]);
            }
        }
        Ok(Some(payload))
    }
}

fn apply_wal(raw: &mut Vec<u8>, wal: &[u8], page_size: usize) {
    if wal.len() < 32 {
        return;
    }
    let magic = u32::from_be_bytes([wal[0], wal[1], wal[2], wal[3]]);
    if magic != 0x377f_0682 && magic != 0x377f_0683 {
        return;
    }
    let wal_page_size = u32::from_be_bytes([wal[8], wal[9], wal[10], wal[11]]) as usize;
    if wal_page_size != page_size {
        return;
    }
    let salt1 = u32::from_be_bytes([wal[16], wal[17], wal[18], wal[19]]);
    let salt2 = u32::from_be_bytes([wal[20], wal[21], wal[22], wal[23]]);
    let mut frames: Vec<(u32, usize, bool)> = Vec::new();
    let mut offset = 32usize;
    while offset + 24 + wal_page_size <= wal.len() {
        let page_no = u32::from_be_bytes([
            wal[offset],
            wal[offset + 1],
            wal[offset + 2],
            wal[offset + 3],
        ]);
        let db_size = u32::from_be_bytes([
            wal[offset + 4],
            wal[offset + 5],
            wal[offset + 6],
            wal[offset + 7],
        ]);
        let frame_salt1 = u32::from_be_bytes([
            wal[offset + 8],
            wal[offset + 9],
            wal[offset + 10],
            wal[offset + 11],
        ]);
        let frame_salt2 = u32::from_be_bytes([
            wal[offset + 12],
            wal[offset + 13],
            wal[offset + 14],
            wal[offset + 15],
        ]);
        if frame_salt1 != salt1 || frame_salt2 != salt2 {
            break;
        }
        frames.push((page_no, offset + 24, db_size != 0));
        offset += 24 + wal_page_size;
    }
    let Some(last_commit) = frames.iter().rposition(|(_, _, commit)| *commit) else {
        return;
    };
    for (page_no, data_at, _) in frames.into_iter().take(last_commit + 1) {
        if page_no == 0 {
            continue;
        }
        let start = (page_no as usize - 1) * wal_page_size;
        if start + wal_page_size > raw.len() {
            raw.resize(start + wal_page_size, 0);
        }
        raw[start..start + wal_page_size].copy_from_slice(&wal[data_at..data_at + wal_page_size]);
    }
}

fn read_varint(data: &[u8], pos: &mut usize) -> Option<u64> {
    let mut value = 0u64;
    for index in 0..9 {
        let byte = *data.get(*pos)?;
        *pos += 1;
        if index == 8 {
            value = (value << 8) | byte as u64;
            return Some(value);
        }
        value = (value << 7) | (byte & 0x7f) as u64;
        if byte & 0x80 == 0 {
            return Some(value);
        }
    }
    None
}

fn local_payload_size(payload_len: usize, usable: usize) -> usize {
    let max_local = usable.saturating_sub(35);
    if payload_len <= max_local {
        return payload_len;
    }
    let min_local = ((usable - 12) * 32 / 255).saturating_sub(23);
    let k = min_local + (payload_len - min_local) % (usable - 4);
    if k <= max_local {
        k
    } else {
        max_local
    }
}

fn read_signed_be(bytes: &[u8]) -> i64 {
    let mut value: i64 = if bytes.first().map(|byte| byte & 0x80 != 0).unwrap_or(false) {
        -1
    } else {
        0
    };
    for byte in bytes {
        value = (value << 8) | *byte as i64;
    }
    value
}

fn decode_record(payload: &[u8]) -> Option<Vec<Value>> {
    let mut pos = 0usize;
    let header_len = read_varint(payload, &mut pos)? as usize;
    if header_len > payload.len() {
        return None;
    }
    let mut serials = Vec::new();
    while pos < header_len {
        serials.push(read_varint(payload, &mut pos)?);
    }
    let mut body = header_len;
    let mut out = Vec::new();
    for serial in serials {
        match serial {
            0 => out.push(Value::Null),
            1..=6 => {
                let size = [0usize, 1, 2, 3, 4, 6, 8][serial as usize];
                let bytes = payload.get(body..body + size)?;
                out.push(json!(read_signed_be(bytes)));
                body += size;
            }
            7 => {
                let bytes = payload.get(body..body + 8)?;
                let value = f64::from_be_bytes([
                    bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
                ]);
                out.push(json!(value));
                body += 8;
            }
            8 => out.push(json!(0)),
            9 => out.push(json!(1)),
            10 | 11 => return None,
            value if value >= 13 && value % 2 == 1 => {
                let size = ((value - 13) / 2) as usize;
                let bytes = payload.get(body..body + size)?;
                out.push(Value::String(String::from_utf8_lossy(bytes).into_owned()));
                body += size;
            }
            value => {
                let size = ((value - 12) / 2) as usize;
                payload.get(body..body + size)?;
                out.push(Value::Null);
                body += size;
            }
        }
    }
    Some(out)
}

/// 从 CREATE TABLE 的 SQL 里取列名（按记录里的顺序）；表级约束跳过。
fn parse_columns(sql: &str) -> Vec<String> {
    let Some(start) = sql.find('(') else {
        return Vec::new();
    };
    let Some(end) = sql.rfind(')') else {
        return Vec::new();
    };
    if end <= start {
        return Vec::new();
    }
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    for ch in sql[start + 1..end].chars() {
        if let Some(active) = quote {
            current.push(ch);
            if ch == active {
                quote = None;
            }
            continue;
        }
        match ch {
            '\'' | '"' | '`' => {
                quote = Some(ch);
                current.push(ch);
            }
            '(' => {
                depth += 1;
                current.push(ch);
            }
            ')' => {
                depth = depth.saturating_sub(1);
                current.push(ch);
            }
            ',' if depth == 0 => {
                parts.push(std::mem::take(&mut current));
            }
            _ => current.push(ch),
        }
    }
    if !current.trim().is_empty() {
        parts.push(current);
    }
    parts
        .into_iter()
        .filter_map(|part| {
            let trimmed = part.trim();
            let lower = trimmed.to_ascii_lowercase();
            if lower.starts_with("primary ")
                || lower.starts_with("unique")
                || lower.starts_with("check")
                || lower.starts_with("foreign")
                || lower.starts_with("constraint")
            {
                return None;
            }
            let name = trimmed.split_whitespace().next()?;
            let name = name.trim_matches(|ch| matches!(ch, '"' | '`' | '\'' | '[' | ']'));
            if name.is_empty() {
                None
            } else {
                Some(name.to_string())
            }
        })
        .collect()
}

/// 请求的、有采样的模型的实测速度，键 `provider/modelId`；库不存在时为空。
pub fn read_model_perf(agent_dir: &Path, keys: &[Value]) -> Result<Value, String> {
    let mut wanted = HashSet::new();
    for key in keys {
        let Some(record) = key.as_object() else {
            continue;
        };
        let (Some(provider), Some(model_id)) = (
            record.get("provider").and_then(Value::as_str),
            record.get("modelId").and_then(Value::as_str),
        ) else {
            continue;
        };
        wanted.insert(format!("{provider}/{model_id}"));
    }
    let file = agent_dir.join("agent.db");
    if !file.exists() {
        return Ok(json!({}));
    }
    let db = Db::open(&file)?;
    let rows = db.table_rows(
        "model_perf",
        &[
            "model_key",
            "samples",
            "output_tokens",
            "gen_ms",
            "ttft_samples",
            "ttft_ms",
        ],
    )?;
    let mut out = Map::new();
    for row in rows {
        let Some(model_key) = row.first().and_then(Value::as_str) else {
            continue;
        };
        if !wanted.contains(model_key) {
            continue;
        }
        let samples = row.get(1).and_then(Value::as_f64).unwrap_or(0.0);
        if samples <= 0.0 {
            continue;
        }
        let output_tokens = row.get(2).and_then(Value::as_f64).unwrap_or(0.0);
        let gen_ms = row.get(3).and_then(Value::as_f64).unwrap_or(0.0);
        let ttft_samples = row.get(4).and_then(Value::as_f64).unwrap_or(0.0);
        let ttft_ms = row.get(5).and_then(Value::as_f64).unwrap_or(0.0);
        out.insert(
            model_key.to_string(),
            json!({
                "tokensPerSecond": if gen_ms > 0.0 { Value::from(output_tokens / gen_ms * 1000.0) } else { Value::Null },
                "ttftMs": if ttft_samples > 0.0 { Value::from(ttft_ms / ttft_samples) } else { Value::Null },
                "samples": samples.round() as i64,
            }),
        );
    }
    Ok(Value::Object(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn varints_round_trip() {
        let mut pos = 0;
        assert_eq!(read_varint(&[0x7f], &mut pos), Some(127));
        let mut pos = 0;
        assert_eq!(read_varint(&[0x81, 0x00], &mut pos), Some(128));
        let mut pos = 0;
        assert_eq!(read_varint(&[0x82, 0x21], &mut pos), Some(289));
    }

    #[test]
    fn local_payload_follows_sqlite_rules() {
        assert_eq!(local_payload_size(10, 4096), 10);
        assert_eq!(local_payload_size(5000, 4096), 908);
        assert!(local_payload_size(5000, 4096) <= 4096 - 35);
    }

    #[test]
    fn decodes_record_values() {
        // header 4 bytes: header length, serial 0 (null), serial 1 (int8), serial 17 (text "hi")
        let payload = [4u8, 0, 1, 17, 42, b'h', b'i'];
        let row = decode_record(&payload).expect("record");
        assert_eq!(row, vec![Value::Null, json!(42), json!("hi")]);
    }

    #[test]
    fn parses_create_table_columns() {
        let columns = parse_columns(
            "CREATE TABLE model_perf (model_key TEXT PRIMARY KEY, samples INTEGER, output_tokens INTEGER, gen_ms REAL, ttft_samples INTEGER, ttft_ms REAL, UNIQUE(model_key))",
        );
        assert_eq!(
            columns,
            vec![
                "model_key",
                "samples",
                "output_tokens",
                "gen_ms",
                "ttft_samples",
                "ttft_ms"
            ]
        );
    }
}
