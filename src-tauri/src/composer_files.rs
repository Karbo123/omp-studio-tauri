// 输入框文件附件登记：路径不可信，也不给渲染进程；拖入 / 粘贴拿到的路径在这里校验并换成不透明的 id，
// 渲染进程只拿 id + 名字 + 大小；发送时凭 id 换回路径。
use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;

use serde_json::{json, Value};

use crate::settings::read_json_file;

pub const PROMPT_MAX_FILES: usize = 20;
const MAX_REGISTERED: usize = 500;

#[derive(Default)]
pub struct ComposerFileRegistry {
    paths: Mutex<HashMap<String, String>>,
}

impl ComposerFileRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// 绝对路径、不含 `"`（会破坏 @"…" 提及）、确实是普通文件才登记；其余原样返回。
    pub fn register(&self, candidates: &[String]) -> (Vec<Value>, Vec<String>) {
        let mut files = Vec::new();
        let mut rest = Vec::new();
        let mut registry = self
            .paths
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        for candidate in candidates.iter().take(PROMPT_MAX_FILES) {
            let path = Path::new(candidate);
            let valid = path.is_absolute()
                && !candidate.contains('"')
                && std::fs::metadata(path)
                    .map(|meta| meta.is_file())
                    .unwrap_or(false);
            if !valid {
                rest.push(candidate.clone());
                continue;
            }
            let id = uuid::Uuid::new_v4().to_string();
            registry.insert(id.clone(), candidate.clone());
            if registry.len() > MAX_REGISTERED {
                if let Some(first) = registry.keys().next().cloned() {
                    registry.remove(&first);
                }
            }
            files.push(json!({
                "id": id,
                "name": path.file_name().and_then(|name| name.to_str()).unwrap_or_default(),
                "size": std::fs::metadata(path).map(|meta| meta.len()).unwrap_or(0),
            }));
        }
        (files, rest)
    }

    /// id → 路径；没登记过的 id、已经不存在的文件报错（发送失败，草稿会放回去）。
    pub fn resolve(&self, ids: &[String]) -> Result<Vec<String>, String> {
        let registry = self
            .paths
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let mut paths = Vec::new();
        for id in ids {
            let file = registry
                .get(id)
                .ok_or_else(|| "the attached file is no longer available".to_string())?;
            if !std::fs::metadata(file)
                .map(|meta| meta.is_file())
                .unwrap_or(false)
            {
                let name = Path::new(file)
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or_default();
                return Err(format!("the attached file is gone: {name}"));
            }
            paths.push(file.clone());
        }
        Ok(paths)
    }
}

/// 把文字里的 `\u{E000}file:N\u{E001}` 换成 omp 的 `@"路径"` 提及；编号超出 paths 时原样保留。
pub fn fill_file_slots(text: &str, paths: &[String]) -> String {
    const OPEN: &str = "\u{E000}file:";
    const CLOSE: char = '\u{E001}';
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find(OPEN) {
        out.push_str(&rest[..start]);
        let after = &rest[start + OPEN.len()..];
        let Some(end) = after.find(CLOSE) else {
            out.push_str(&rest[start..]);
            return out;
        };
        let number = after[..end].parse::<usize>().ok();
        // N 从 1 起；`file:0` 不能映射到 paths[0]。
        if let Some(file) = number
            .and_then(|n| n.checked_sub(1))
            .and_then(|n| paths.get(n))
        {
            out.push_str("@\"");
            out.push_str(&file.replace('\\', "/"));
            out.push('"');
        } else {
            out.push_str(&rest[start..start + OPEN.len() + end + CLOSE.len_utf8()]);
        }
        rest = &after[end + CLOSE.len_utf8()..];
    }
    out.push_str(rest);
    out
}

/// 从磁盘读 JSON（暂时没用到时给后续会话文件读取用）。
pub fn read_json(path: &Path) -> Option<Value> {
    read_json_file(path)
}

#[cfg(test)]
mod tests {
    use super::fill_file_slots;

    #[test]
    fn fills_file_slots_and_keeps_unknown_numbers() {
        let paths = vec!["C:\\work\\a.ts".to_string(), "D:\\x y\\b.ts".to_string()];
        assert_eq!(
            fill_file_slots(
                "see \u{E000}file:1\u{E001} and \u{E000}file:2\u{E001}, \u{E000}file:9\u{E001}",
                &paths
            ),
            "see @\"C:/work/a.ts\" and @\"D:/x y/b.ts\", \u{E000}file:9\u{E001}"
        );
        // N 从 1 起：0 不是第一项，占位符原样留着。
        assert_eq!(
            fill_file_slots("\u{E000}file:0\u{E001}", &paths),
            "\u{E000}file:0\u{E001}"
        );
    }
}
