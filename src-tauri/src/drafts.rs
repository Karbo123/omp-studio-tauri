// 输入框草稿的持久化（userData/drafts.json）：切任务、重启应用都不丢字。只存文字，图片不存（太大）。
// key 是任务 id 或 `new:<projectId>`；渲染进程传来的都当不可信，限长限量。
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;

use serde_json::Value;

const MAX_DRAFTS: usize = 300;
const MAX_KEY_CHARS: usize = 220;
const MAX_CHARS: usize = 200_000;

pub struct DraftStore {
    file: PathBuf,
    cache: Mutex<Option<BTreeMap<String, String>>>,
}

impl DraftStore {
    pub fn new(file: PathBuf) -> Self {
        Self {
            file,
            cache: Mutex::new(None),
        }
    }

    fn load(&self) -> Result<BTreeMap<String, String>, String> {
        let mut guard = self
            .cache
            .lock()
            .map_err(|_| "drafts lock poisoned".to_string())?;
        if let Some(cache) = guard.as_ref() {
            return Ok(cache.clone());
        }
        let cache = match std::fs::read_to_string(&self.file) {
            Ok(text) => match serde_json::from_str::<Value>(&text) {
                Ok(Value::Object(record)) => record
                    .into_iter()
                    .filter_map(|(key, value)| value.as_str().map(|text| (key, text.to_string())))
                    .collect(),
                _ => BTreeMap::new(),
            },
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
        if key.chars().count() > MAX_KEY_CHARS {
            return Err("key 过长".into());
        }
        if text.chars().count() > MAX_CHARS {
            return Err("text 过长".into());
        }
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
        if let Ok(mut guard) = self.cache.lock() {
            *guard = Some(drafts);
        }
        Ok(())
    }

    /// 任务删除/归档后去掉它的草稿；不然条目一直占着上限。
    pub fn forget(&self, key: &str) -> Result<(), String> {
        let mut drafts = self.load()?;
        if drafts.remove(key).is_some() {
            self.persist(&drafts)?;
            if let Ok(mut guard) = self.cache.lock() {
                *guard = Some(drafts);
            }
        }
        Ok(())
    }
}
