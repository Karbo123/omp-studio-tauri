// 内嵌资源包的运行时解包器；打包端在 build.rs 里按同一格式生成（先排序再 zstd 压缩）。
use std::path::{Component, Path};

pub struct PackedFile {
    pub path: String,
    pub bytes: Vec<u8>,
}

const MAGIC: &[u8; 4] = b"OMPK";
const VERSION: u32 = 1;
const MAX_FILES: u32 = 50_000;

fn read_u32(raw: &[u8], pos: &mut usize, label: &str) -> Result<u32, String> {
    let end = pos
        .checked_add(4)
        .ok_or_else(|| format!("{label} is truncated"))?;
    let slice = raw
        .get(*pos..end)
        .ok_or_else(|| format!("{label} is truncated"))?;
    *pos = end;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_u64(raw: &[u8], pos: &mut usize, label: &str) -> Result<u64, String> {
    let end = pos
        .checked_add(8)
        .ok_or_else(|| format!("{label} is truncated"))?;
    let slice = raw
        .get(*pos..end)
        .ok_or_else(|| format!("{label} is truncated"))?;
    *pos = end;
    Ok(u64::from_le_bytes([
        slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
    ]))
}

fn valid_relative_path(path: &str) -> bool {
    if path.is_empty() || path.contains('\\') || path.contains(':') {
        return false;
    }
    Path::new(path)
        .components()
        .all(|component| matches!(component, Component::Normal(_)))
}

/// 解压并校验内嵌资源包；调用方拿到的文件路径已按 `/` 分隔。
pub fn unpack(compressed: &[u8], label: &str) -> Result<Vec<PackedFile>, String> {
    let raw = zstd::stream::decode_all(compressed)
        .map_err(|error| format!("decompressing {label} failed: {error}"))?;
    let mut pos = 4usize;
    let magic = raw
        .get(0..4)
        .ok_or_else(|| format!("{label} is truncated"))?;
    if magic != MAGIC {
        return Err(format!("{label} has an unknown archive header"));
    }
    let version = read_u32(&raw, &mut pos, label)?;
    if version != VERSION {
        return Err(format!(
            "{label} uses unsupported archive version {version}"
        ));
    }
    let count = read_u32(&raw, &mut pos, label)?;
    if count > MAX_FILES {
        return Err(format!("{label} has too many entries ({count})"));
    }
    let mut files = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let path_len = read_u32(&raw, &mut pos, label)? as usize;
        let data_len_u64 = read_u64(&raw, &mut pos, label)?;
        let data_len =
            usize::try_from(data_len_u64).map_err(|_| format!("{label} has an oversized entry"))?;
        let path_end = pos
            .checked_add(path_len)
            .ok_or_else(|| format!("{label} is truncated"))?;
        let path_bytes = raw
            .get(pos..path_end)
            .ok_or_else(|| format!("{label} is truncated"))?;
        pos = path_end;
        let path = std::str::from_utf8(path_bytes)
            .map_err(|_| format!("{label} contains a non-UTF-8 path"))?
            .to_string();
        if !valid_relative_path(&path) {
            return Err(format!("{label} contains an invalid path: {path}"));
        }
        let data_end = pos
            .checked_add(data_len)
            .ok_or_else(|| format!("{label} is truncated"))?;
        let bytes = raw
            .get(pos..data_end)
            .ok_or_else(|| format!("{label} is truncated"))?
            .to_vec();
        pos = data_end;
        files.push(PackedFile { path, bytes });
    }
    if pos != raw.len() {
        return Err(format!("{label} contains trailing data"));
    }
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encoded(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut raw = Vec::new();
        raw.extend_from_slice(MAGIC);
        raw.extend_from_slice(&VERSION.to_le_bytes());
        raw.extend_from_slice(&(files.len() as u32).to_le_bytes());
        for (path, bytes) in files {
            raw.extend_from_slice(&(path.len() as u32).to_le_bytes());
            raw.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
            raw.extend_from_slice(path.as_bytes());
            raw.extend_from_slice(bytes);
        }
        zstd::encode_all(raw.as_slice(), 1).unwrap()
    }

    #[test]
    fn unpacks_entries_and_rejects_bad_paths_or_data() {
        let packed = encoded(&[("a/b.txt", b"one"), ("c.bin", b"\x00\x01")]);
        let files = unpack(&packed, "test").expect("unpack");
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].path, "a/b.txt");
        assert_eq!(files[0].bytes, b"one");
        assert_eq!(files[1].bytes, b"\x00\x01");

        let bad_path = encoded(&[("../escape", b"x")]);
        assert!(unpack(&bad_path, "test").is_err());
        let empty = encoded(&[("", b"x")]);
        assert!(unpack(&empty, "test").is_err());
        let mut truncated = packed.clone();
        truncated.truncate(truncated.len() - 2);
        assert!(unpack(&truncated, "test").is_err());
    }
}
