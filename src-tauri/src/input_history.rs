// 输入历史的落盘（userData/input-history.json）：按项目分开，每个项目最多 200 条，只存文字。
// 规则和 shared/input-history.ts 的 pushEntry 一致：空的、太长的、和上一条相同的不记。
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;

use serde_json::Value;

pub const MAX_HISTORY: usize = 200;
pub const MAX_HISTORY_CHARS: usize = 20_000;
const MAX_PROJECTS: usize = 200;

pub struct InputHistoryStore {
    file: PathBuf,
    cache: Mutex<Option<BTreeMap<String, Vec<String>>>>,
}

impl InputHistoryStore {
    pub fn new(file: PathBuf) -> Self {
        Self {
            file,
            cache: Mutex::new(None),
        }
    }

    fn load(&self) -> Result<BTreeMap<String, Vec<String>>, String> {
        let mut guard = self
            .cache
            .lock()
            .map_err(|_| "history lock poisoned".to_string())?;
        if let Some(cache) = guard.as_ref() {
            return Ok(cache.clone());
        }
        let cache = match std::fs::read_to_string(&self.file) {
            Ok(text) => match serde_json::from_str::<Value>(&text) {
                Ok(Value::Object(record)) => record
                    .into_iter()
                    .filter_map(|(project, list)| {
                        let list = list.as_array()?;
                        if !list.iter().all(Value::is_string) {
                            return None;
                        }
                        let entries: Vec<String> = list
                            .iter()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect();
                        Some((project, entries))
                    })
                    .collect(),
                _ => BTreeMap::new(),
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
            Err(error) => return Err(format!("读取 input-history.json 失败: {error}")),
        };
        *guard = Some(cache.clone());
        Ok(cache)
    }

    pub fn get(&self, project_id: &str) -> Result<Vec<String>, String> {
        Ok(self.load()?.get(project_id).cloned().unwrap_or_default())
    }

    pub fn record(&self, project_id: &str, text: &str) -> Result<(), String> {
        let trimmed = text.trim();
        if trimmed.is_empty() || trimmed.chars().count() > MAX_HISTORY_CHARS {
            return Ok(());
        }
        let mut projects = self.load()?;
        let before = projects.get(project_id).cloned().unwrap_or_default();
        if before.last().map(String::as_str) == Some(trimmed) {
            return Ok(());
        }
        let mut after = before;
        after.push(trimmed.to_string());
        if after.len() > MAX_HISTORY {
            after.drain(0..after.len() - MAX_HISTORY);
        }
        // 对象的插入顺序 = 最近发过消息的在最后：删掉再插到末尾。
        projects.remove(project_id);
        projects.insert(project_id.to_string(), after);
        while projects.len() > MAX_PROJECTS {
            if let Some(first) = projects.keys().next().cloned() {
                projects.remove(&first);
            }
        }
        let value: Value = serde_json::to_value(&projects).map_err(|error| error.to_string())?;
        crate::settings::write_json_atomic(&self.file, &value)
            .map_err(|error| error.to_string())?;
        if let Ok(mut guard) = self.cache.lock() {
            *guard = Some(projects);
        }
        Ok(())
    }
}
