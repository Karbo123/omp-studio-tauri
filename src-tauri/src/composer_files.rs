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
        let mut registry = self.paths.lock().unwrap_or_else(|poison| poison.into_inner());
        for candidate in candidates.iter().take(PROMPT_MAX_FILES) {
            let path = Path::new(candidate);
            let valid = path.is_absolute()
                && !candidate.contains('"')
                && std::fs::metadata(path).map(|meta| meta.is_file()).unwrap_or(false);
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
        let registry = self.paths.lock().unwrap_or_else(|poison| poison.into_inner());
        let mut paths = Vec::new();
        for id in ids {
            let file = registry
                .get(id)
                .ok_or_else(|| "the attached file is no longer available".to_string())?;
            if !std::fs::metadata(file).map(|meta| meta.is_file()).unwrap_or(false) {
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

/// 从磁盘读 JSON（暂时没用到时给后续会话文件读取用）。
pub fn read_json(path: &Path) -> Option<Value> {
    read_json_file(path)
}
