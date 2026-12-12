// 输入历史的落盘（userData/input-history.json）：按项目分开，每个项目最多 200 条，只存文字。
// 规则和 shared/input-history.ts 的 pushEntry 一致：空的、太长的、和上一条相同的不记。
// 写盘串行化（和 Electron 版 input-history-store.ts 的 #writing 链一致），坏文件报错而不是当空表覆盖。
use std::collections::BTreeMap;
use std::path::PathBuf;

use parking_lot::Mutex;
use serde_json::Value;

pub const MAX_HISTORY: usize = 200;
pub const MAX_HISTORY_CHARS: usize = 20_000;
const MAX_PROJECTS: usize = 200;

pub struct InputHistoryStore {
    file: PathBuf,
    /// 串行化"读 → 改 → 写"：两个任务同时记一条时不会丢掉其中一个。
    writing: Mutex<()>,
    cache: Mutex<Option<BTreeMap<String, Vec<String>>>>,
}

impl InputHistoryStore {
    pub fn new(file: PathBuf) -> Self {
        Self {
            file,
            writing: Mutex::new(()),
            cache: Mutex::new(None),
        }
    }

    /// 只有文件不存在才是"还没有历史"；其它错误（忙、JSON 损坏…）抛给调用方，免得下一次保存把原文件覆盖成空的。
    fn load(&self) -> Result<BTreeMap<String, Vec<String>>, String> {
        let mut guard = self.cache.lock();
        if let Some(cache) = guard.as_ref() {
            return Ok(cache.clone());
        }
        let cache = match std::fs::read_to_string(&self.file) {
            Ok(text) => {
                let value: Value = serde_json::from_str(&text)
                    .map_err(|error| format!("input-history.json 不是合法 JSON: {error}"))?;
                let Value::Object(record) = value else {
                    return Err("input-history.json 不是对象".into());
                };
                record
                    .into_iter()
                    .filter_map(|(project, list)| {
                        let list = list.as_array()?;
                        if !list.iter().all(Value::is_string) {
                            return None;
                        }
                        // 老文件可能超过上限：载入时只留最近的 MAX_HISTORY 条（Electron 版同样 slice）。
                        let entries: Vec<String> = list
                            .iter()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect();
                        Some((
                            project,
                            entries[entries.len().saturating_sub(MAX_HISTORY)..].to_vec(),
                        ))
                    })
                    .collect()
            }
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
        // 参考版 IPC 的 parseString：空串和超长是错误（渲染层要能提示），不是静默丢弃。
        if text.is_empty() {
            return Err("text 不能为空".into());
        }
        if text.encode_utf16().count() > MAX_HISTORY_CHARS {
            return Err(format!("text 超过 {MAX_HISTORY_CHARS} 个字符"));
        }
        let trimmed = text.trim();
        if trimmed.is_empty() || trimmed.encode_utf16().count() > MAX_HISTORY_CHARS {
            return Ok(());
        }
        let _writing = self.writing.lock();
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
        *self.cache.lock() = Some(projects);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_store() -> (InputHistoryStore, PathBuf) {
        let dir = std::env::temp_dir().join(format!("omp-studio-history-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let store = InputHistoryStore::new(dir.join("input-history.json"));
        (store, dir)
    }

    #[test]
    fn records_dedupe_last_and_skip_blank() {
        let (store, dir) = temp_store();
        store.record("p", "  one  ").unwrap();
        store.record("p", "one").unwrap();
        store.record("p", "   ").unwrap();
        store.record("p", "two").unwrap();
        store.record("p", "one").unwrap();
        assert_eq!(store.get("p").unwrap(), vec!["one", "two", "one"]);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn rejects_empty_and_over_long_text() {
        let (store, dir) = temp_store();
        assert!(store.record("p", "").is_err());
        assert!(store
            .record("p", &"字".repeat(MAX_HISTORY_CHARS + 1))
            .is_err());
        store.record("p", &"字".repeat(MAX_HISTORY_CHARS)).unwrap();
        assert_eq!(store.get("p").unwrap().len(), 1);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn concurrent_records_keep_both_projects() {
        let (store, dir) = temp_store();
        let store = std::sync::Arc::new(store);
        let mut handles = Vec::new();
        for index in 0..6 {
            let store = std::sync::Arc::clone(&store);
            handles.push(std::thread::spawn(move || {
                store.record(&format!("project-{index}"), "hello").unwrap();
            }));
        }
        for handle in handles {
            handle.join().unwrap();
        }
        let reopened = InputHistoryStore::new(dir.join("input-history.json"));
        for index in 0..6 {
            assert_eq!(
                reopened.get(&format!("project-{index}")).unwrap(),
                vec!["hello"]
            );
        }
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn corrupt_file_is_reported_and_never_overwritten() {
        let (_, dir) = temp_store();
        let file = dir.join("input-history.json");
        std::fs::write(&file, "[]").unwrap();
        let store = InputHistoryStore::new(file.clone());
        assert!(store.get("p").is_err());
        assert!(store.record("p", "text").is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "[]");
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn load_trims_oversized_project_lists() {
        let (_, dir) = temp_store();
        let file = dir.join("input-history.json");
        let entries: Vec<String> = (0..(MAX_HISTORY + 25)).map(|i| i.to_string()).collect();
        std::fs::write(&file, serde_json::json!({ "p": entries }).to_string()).unwrap();
        let store = InputHistoryStore::new(file);
        let loaded = store.get("p").unwrap();
        assert_eq!(loaded.len(), MAX_HISTORY);
        assert_eq!(loaded.first().unwrap(), "25");
        std::fs::remove_dir_all(dir).ok();
    }
}
