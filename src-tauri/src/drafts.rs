// 输入框草稿的持久化（userData/drafts.json）：切任务、重启应用都不丢字。只存文字，图片不存（太大）。
// key 是任务 id 或 `new:<projectId>`；渲染进程传来的都当不可信，限长限量。
// 写盘串行化（和 Electron 版 draft-handlers.ts 的 writing 链一致）：读-改-写不会交错，一次失败不连累后面的写入。
use std::collections::BTreeMap;
use std::path::PathBuf;

use parking_lot::Mutex;
use serde_json::Value;

const MAX_DRAFTS: usize = 300;
const MAX_KEY_CHARS: usize = 220;
const MAX_CHARS: usize = 200_000;

pub struct DraftStore {
    file: PathBuf,
    /// 串行化"读 → 改 → 写"：没有它，两个输入框同时保存会互相覆盖。
    writing: Mutex<()>,
    cache: Mutex<Option<BTreeMap<String, String>>>,
}

impl DraftStore {
    pub fn new(file: PathBuf) -> Self {
        Self {
            file,
            writing: Mutex::new(()),
            cache: Mutex::new(None),
        }
    }

    /// 只有文件不存在才是"还没有草稿"；损坏、忙、I/O 错误都抛给调用方，
    /// 免得下一次保存把原文件覆盖成空表（Electron 版同样只吞 ENOENT）。
    fn load(&self) -> Result<BTreeMap<String, String>, String> {
        let mut guard = self.cache.lock();
        if let Some(cache) = guard.as_ref() {
            return Ok(cache.clone());
        }
        let cache = match std::fs::read_to_string(&self.file) {
            Ok(text) => {
                let value: Value = serde_json::from_str(&text)
                    .map_err(|error| format!("drafts.json 不是合法 JSON: {error}"))?;
                let Value::Object(record) = value else {
                    return Err("drafts.json 不是对象".into());
                };
                record
                    .into_iter()
                    .filter_map(|(key, value)| value.as_str().map(|text| (key, text.to_string())))
                    .collect()
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
            Err(error) => return Err(format!("读取 drafts.json 失败: {error}")),
        };
        *guard = Some(cache.clone());
        Ok(cache)
    }

    fn persist(&self, drafts: &BTreeMap<String, String>) -> Result<(), String> {
        let value: Value = serde_json::to_value(drafts).map_err(|error| error.to_string())?;
        crate::settings::write_json_atomic(&self.file, &value).map_err(|error| error.to_string())
    }

    pub fn all(&self) -> Result<Value, String> {
        let drafts = self.load()?;
        Ok(serde_json::to_value(drafts).map_err(|error| error.to_string())?)
    }

    pub fn save(&self, key: &str, text: &str) -> Result<(), String> {
        if crate::commands::arg::utf16_len(key) > MAX_KEY_CHARS {
            return Err("key 过长".into());
        }
        if crate::commands::arg::utf16_len(text) > MAX_CHARS {
            return Err("text 过长".into());
        }
        let _writing = self.writing.lock();
        let mut drafts = self.load()?;
        if text.is_empty() {
            drafts.remove(key);
        } else {
            if !drafts.contains_key(key) && drafts.len() >= MAX_DRAFTS {
                return Err("too many drafts".into());
            }
            drafts.insert(key.to_string(), text.to_string());
        }
        self.persist(&drafts)?;
        *self.cache.lock() = Some(drafts);
        Ok(())
    }

    /// 任务删除/归档后去掉它的草稿；不然条目一直占着上限（Electron 版在 taskRemoved 回调里做同一件事）。
    pub fn forget(&self, key: &str) -> Result<(), String> {
        let _writing = self.writing.lock();
        let mut drafts = self.load()?;
        if drafts.remove(key).is_some() {
            self.persist(&drafts)?;
            *self.cache.lock() = Some(drafts);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_store() -> (DraftStore, PathBuf) {
        let dir = std::env::temp_dir().join(format!("omp-studio-drafts-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let store = DraftStore::new(dir.join("drafts.json"));
        (store, dir)
    }

    #[test]
    fn saves_round_trip_and_empty_text_removes() {
        let (store, dir) = temp_store();
        store.save("task-a", "hello").unwrap();
        store.save("new:chats", "world").unwrap();
        let all = store.all().unwrap();
        assert_eq!(all["task-a"], "hello");
        assert_eq!(all["new:chats"], "world");
        store.save("task-a", "").unwrap();
        assert!(store.all().unwrap().get("task-a").is_none());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn limits_key_and_text_by_utf16_units() {
        let (store, dir) = temp_store();
        assert!(store.save(&"😀".repeat(110), "x").is_ok());
        assert!(store.save(&"😀".repeat(111), "x").is_err());
        assert!(store.save("key", &"😀".repeat(100_000)).is_ok());
        assert!(store.save("key2", &"😀".repeat(100_001)).is_err());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn concurrent_saves_keep_both_drafts() {
        let (store, dir) = temp_store();
        let store = std::sync::Arc::new(store);
        let mut handles = Vec::new();
        for index in 0..8 {
            let store = std::sync::Arc::clone(&store);
            handles.push(std::thread::spawn(move || {
                store
                    .save(&format!("task-{index}"), &format!("text-{index}"))
                    .unwrap();
            }));
        }
        for handle in handles {
            handle.join().unwrap();
        }
        let all = store.all().unwrap();
        for index in 0..8 {
            assert_eq!(all[format!("task-{index}")], format!("text-{index}"));
        }
        let reopened = DraftStore::new(dir.join("drafts.json"));
        assert_eq!(reopened.all().unwrap().as_object().unwrap().len(), 8);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn corrupt_file_is_reported_and_never_overwritten() {
        let (_, dir) = temp_store();
        let file = dir.join("drafts.json");
        std::fs::write(&file, "{\"task-a\":").unwrap();
        let store = DraftStore::new(file.clone());
        assert!(store.all().is_err());
        assert!(store.save("task-b", "text").is_err());
        assert!(store.forget("task-a").is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "{\"task-a\":");
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn forget_only_drops_its_own_key() {
        let (store, dir) = temp_store();
        store.save("task-a", "a").unwrap();
        store.save("task-b", "b").unwrap();
        store.forget("task-a").unwrap();
        let all = store.all().unwrap();
        assert!(all.get("task-a").is_none());
        assert_eq!(all["task-b"], "b");
        std::fs::remove_dir_all(dir).ok();
    }
}
