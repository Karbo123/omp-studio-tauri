// 输入框工具行的启动缓存（对应 Electron 版 src/main/service/startup-cache.ts）。
// userData/startup-cache.json：模型目录 / 默认模型、按项目的模型默认值、订阅标记、审批模式、
// `omp --version` 结果、按目录的斜杠命令。文件版本不符或损坏就当没有；写入串行、原子。
use std::path::PathBuf;
use std::sync::OnceLock;

use parking_lot::Mutex;
use serde_json::{json, Map, Value};

// 3: model_option 开始接受 omp CLI 的 thinking 数组；旧目录里的 thinkingEfforts 是 null，必须作废。
const FORMAT_VERSION: u64 = 3;
const MAX_SLASH_DIRS: usize = 16;

pub(crate) struct StartupCache {
    file: PathBuf,
    inner: Mutex<Inner>,
    /// 串行化落盘：写的是轮到时的最新内容。
    writing: Mutex<()>,
}

#[derive(Default)]
struct Inner {
    data: Map<String, Value>,
    /// 可执行文件路径 → { size, mtimeMs, version }。
    omp_versions: Map<String, Value>,
    /// 目录键 → { stamp, commands }；Vec 的顺序就是最近使用的顺序（最旧在前）。
    slash: Vec<(String, Value)>,
    /// "models" / "defaultModel" → 读到时的输入指纹。
    catalog_stamps: Map<String, Value>,
    /// forget_catalog 每次加一：作废之前开始、之后才返回的现读结果不落盘。
    generation: u64,
    loaded: bool,
}

impl StartupCache {
    pub(crate) fn new(file: PathBuf) -> Self {
        Self {
            file,
            inner: Mutex::new(Inner::default()),
            writing: Mutex::new(()),
        }
    }

    fn ensure_loaded(&self, inner: &mut Inner) {
        if inner.loaded {
            return;
        }
        inner.loaded = true;
        let Ok(text) = std::fs::read_to_string(&self.file) else {
            return;
        };
        let Ok(value) = serde_json::from_str::<Value>(&text) else {
            return;
        };
        if value.get("version").and_then(Value::as_u64) != Some(FORMAT_VERSION) {
            return;
        }
        let Some(mut object) = value.as_object().cloned() else {
            return;
        };
        object.remove("version");
        inner.catalog_stamps = object
            .remove("catalogStamps")
            .and_then(|value| value.as_object().cloned())
            .unwrap_or_default();
        inner.omp_versions = object
            .remove("ompVersions")
            .and_then(|value| value.as_object().cloned())
            .unwrap_or_default();
        inner.slash = object
            .remove("slashCommands")
            .and_then(|value| value.as_object().cloned())
            .map(|entries| entries.into_iter().collect())
            .unwrap_or_default();
        inner.data = object;
    }

    fn payload(inner: &Inner) -> Value {
        let mut object = inner.data.clone();
        object.insert("version".into(), json!(FORMAT_VERSION));
        object.insert(
            "ompVersions".into(),
            Value::Object(inner.omp_versions.clone()),
        );
        object.insert(
            "slashCommands".into(),
            Value::Object(inner.slash.iter().cloned().collect()),
        );
        object.insert(
            "catalogStamps".into(),
            Value::Object(inner.catalog_stamps.clone()),
        );
        Value::Object(object)
    }

    fn save(&self, payload: Value) {
        let _writing = self.writing.lock();
        if let Err(error) = crate::settings::write_json_atomic(&self.file, &payload) {
            log::warn!("writing the startup cache failed: {error}");
        }
    }

    fn update(&self, key: &str, value: Value) {
        let mut inner = self.inner.lock();
        self.ensure_loaded(&mut inner);
        if inner.data.get(key) == Some(&value) {
            return;
        }
        inner.data.insert(key.to_string(), value);
        let payload = Self::payload(&inner);
        drop(inner);
        self.save(payload);
    }

    fn snapshot(&self) -> Value {
        let mut inner = self.inner.lock();
        self.ensure_loaded(&mut inner);
        Value::Object(inner.data.clone())
    }

    fn fresh_models(&self, stamp: &str) -> Option<Value> {
        let mut inner = self.inner.lock();
        self.ensure_loaded(&mut inner);
        if inner.catalog_stamps.get("models").and_then(Value::as_str) != Some(stamp) {
            return None;
        }
        inner
            .data
            .get("models")
            .and_then(Value::as_array)
            .filter(|models| !models.is_empty())
            .map(|_| inner.data["models"].clone())
    }

    /// 上次缓存的模型目录，不看输入指纹：活的目录还没读到时显示用的回退（参考版 `startupCache().models()`）。
    fn cached_models(&self) -> Option<Vec<Value>> {
        let mut inner = self.inner.lock();
        self.ensure_loaded(&mut inner);
        inner.data.get("models").and_then(Value::as_array).cloned()
    }

    /// 外层 None = 指纹不匹配要现读；Some(None) = 当时 omp 没有可用模型；Some(Some(v)) = 有值。
    fn fresh_default_model(&self, stamp: &str) -> Option<Option<Value>> {
        let mut inner = self.inner.lock();
        self.ensure_loaded(&mut inner);
        if inner
            .catalog_stamps
            .get("defaultModel")
            .and_then(Value::as_str)
            != Some(stamp)
        {
            return None;
        }
        Some(
            inner
                .data
                .get("defaultModel")
                .filter(|value| !value.is_null())
                .cloned(),
        )
    }

    fn catalog_generation(&self) -> u64 {
        let mut inner = self.inner.lock();
        self.ensure_loaded(&mut inner);
        inner.generation
    }

    fn set_catalog(&self, key: &str, value: Value, stamp: &str, generation: u64) {
        let mut inner = self.inner.lock();
        self.ensure_loaded(&mut inner);
        if generation != inner.generation {
            return;
        }
        if key == "models" {
            let same = inner.data.get("models") == Some(&value);
            if !same {
                // 目录变了：默认模型也可能变，作废它的指纹（值留着给首屏显示）。
                inner.catalog_stamps.remove("defaultModel");
            }
        }
        if inner.data.get(key) == Some(&value)
            && inner.catalog_stamps.get(key).and_then(Value::as_str) == Some(stamp)
        {
            return;
        }
        inner.data.insert(key.to_string(), value);
        inner.catalog_stamps.insert(key.to_string(), json!(stamp));
        let payload = Self::payload(&inner);
        drop(inner);
        self.save(payload);
    }

    fn forget_catalog(&self) {
        let mut inner = self.inner.lock();
        self.ensure_loaded(&mut inner);
        inner.generation += 1;
        if inner.catalog_stamps.is_empty() {
            return;
        }
        inner.catalog_stamps.clear();
        let payload = Self::payload(&inner);
        drop(inner);
        self.save(payload);
    }

    fn set_model_defaults(&self, project: Option<&str>, value: &Value) {
        let key = project.unwrap_or("global");
        let mut inner = self.inner.lock();
        self.ensure_loaded(&mut inner);
        let mut map = inner
            .data
            .get("modelDefaults")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        if map.get(key) == Some(value) {
            return;
        }
        map.insert(key.to_string(), value.clone());
        inner
            .data
            .insert("modelDefaults".into(), Value::Object(map));
        let payload = Self::payload(&inner);
        drop(inner);
        self.save(payload);
    }

    fn set_subscription(&self, provider: &str, subscribed: bool) {
        let mut inner = self.inner.lock();
        self.ensure_loaded(&mut inner);
        let mut map = inner
            .data
            .get("subscriptions")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        if map.get(provider) == Some(&json!(subscribed)) {
            return;
        }
        map.insert(provider.to_string(), json!(subscribed));
        inner
            .data
            .insert("subscriptions".into(), Value::Object(map));
        let payload = Self::payload(&inner);
        drop(inner);
        self.save(payload);
    }

    fn slash_commands(&self, key: &str, stamp: &str) -> Option<Value> {
        let mut inner = self.inner.lock();
        self.ensure_loaded(&mut inner);
        inner
            .slash
            .iter()
            .find(|(cached, entry)| {
                cached == key && entry.get("stamp").and_then(Value::as_str) == Some(stamp)
            })
            .map(|(_, entry)| entry.get("commands").cloned().unwrap_or_else(|| json!([])))
    }

    fn set_slash_commands(&self, key: &str, stamp: &str, commands: &Value) {
        let mut inner = self.inner.lock();
        self.ensure_loaded(&mut inner);
        let entry = json!({ "stamp": stamp, "commands": commands });
        if let Some(index) = inner.slash.iter().position(|(cached, _)| cached == key) {
            if inner.slash[index].1 == entry {
                return;
            }
            inner.slash.remove(index);
        }
        inner.slash.push((key.to_string(), entry));
        while inner.slash.len() > MAX_SLASH_DIRS {
            inner.slash.remove(0);
        }
        let payload = Self::payload(&inner);
        drop(inner);
        self.save(payload);
    }

    fn omp_version(&self, path: &str, size: u64, mtime_ms: i64) -> Option<String> {
        let mut inner = self.inner.lock();
        self.ensure_loaded(&mut inner);
        let entry = inner.omp_versions.get(path)?;
        if entry.get("size").and_then(Value::as_u64) != Some(size) {
            return None;
        }
        if entry.get("mtimeMs").and_then(Value::as_i64) != Some(mtime_ms) {
            return None;
        }
        entry
            .get("version")
            .and_then(Value::as_str)
            .map(str::to_string)
    }

    fn set_omp_version(&self, path: &str, size: u64, mtime_ms: i64, version: &str) {
        if self.omp_version(path, size, mtime_ms).as_deref() == Some(version) {
            return;
        }
        let mut inner = self.inner.lock();
        self.ensure_loaded(&mut inner);
        inner.omp_versions.insert(
            path.to_string(),
            json!({ "size": size, "mtimeMs": mtime_ms, "version": version }),
        );
        let payload = Self::payload(&inner);
        drop(inner);
        self.save(payload);
    }
}

static CACHE: OnceLock<StartupCache> = OnceLock::new();

/// 应用启动时调一次；单元测试/没有初始化时所有读写都是空操作。
pub fn init(file: PathBuf) {
    let _ = CACHE.set(StartupCache::new(file));
}

pub fn snapshot() -> Value {
    CACHE
        .get()
        .map(|cache| cache.snapshot())
        .unwrap_or_else(|| json!({}))
}

pub fn set_model_defaults(project: Option<&str>, value: &Value) {
    if let Some(cache) = CACHE.get() {
        cache.set_model_defaults(project, value);
    }
}

pub fn set_subscription(provider: &str, subscribed: bool) {
    if let Some(cache) = CACHE.get() {
        cache.set_subscription(provider, subscribed);
    }
}

pub fn set_approval_mode(value: &Value) {
    if let Some(cache) = CACHE.get() {
        cache.update("approvalMode", value.clone());
    }
}

pub fn set_models(value: &Value, stamp: &str, generation: u64) {
    if let Some(cache) = CACHE.get() {
        cache.set_catalog("models", value.clone(), stamp, generation);
    }
}

pub fn set_default_model(value: &Value, stamp: &str, generation: u64) {
    if let Some(cache) = CACHE.get() {
        cache.set_catalog("defaultModel", value.clone(), stamp, generation);
    }
}

pub fn fresh_models(stamp: &str) -> Option<Value> {
    CACHE.get().and_then(|cache| cache.fresh_models(stamp))
}

/// 上次缓存的模型目录（不看指纹）：任务刚起来、活目录还没读到时认模型用。
pub fn cached_models() -> Vec<Value> {
    CACHE
        .get()
        .and_then(|cache| cache.cached_models())
        .unwrap_or_default()
}

pub fn fresh_default_model(stamp: &str) -> Option<Option<Value>> {
    CACHE
        .get()
        .and_then(|cache| cache.fresh_default_model(stamp))
}

pub fn catalog_generation() -> u64 {
    CACHE
        .get()
        .map(|cache| cache.catalog_generation())
        .unwrap_or_default()
}

pub fn slash_commands(key: &str, stamp: &str) -> Option<Value> {
    CACHE
        .get()
        .and_then(|cache| cache.slash_commands(key, stamp))
}

pub fn set_slash_commands(key: &str, stamp: &str, commands: &Value) {
    if let Some(cache) = CACHE.get() {
        cache.set_slash_commands(key, stamp, commands);
    }
}

pub fn omp_version(path: &str, size: u64, mtime_ms: i64) -> Option<String> {
    CACHE
        .get()
        .and_then(|cache| cache.omp_version(path, size, mtime_ms))
}

pub fn set_omp_version(path: &str, size: u64, mtime_ms: i64, version: &str) {
    if let Some(cache) = CACHE.get() {
        cache.set_omp_version(path, size, mtime_ms, version);
    }
}

/// 模型目录 / 默认模型的缓存作废（登录、退出、改 key、改模型配置后）：
/// 值留着给首屏显示，指纹清掉，下一次读一定现读；作废前开始的读结果不落盘。
pub fn forget_catalog() {
    if let Some(cache) = CACHE.get() {
        cache.forget_catalog();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_cache() -> (StartupCache, PathBuf) {
        let dir = std::env::temp_dir().join(format!("omp-startup-cache-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        (StartupCache::new(dir.join("startup-cache.json")), dir)
    }

    #[test]
    fn persists_snapshot_values() {
        let (cache, dir) = temp_cache();
        cache.set_model_defaults(Some("p1"), &json!({ "model": "m" }));
        cache.set_model_defaults(None, &json!({ "model": "g" }));
        cache.set_subscription("provider", true);
        cache.update("approvalMode", json!("ask"));
        cache.update(
            "models",
            json!([{ "key": { "provider": "a", "modelId": "b" } }]),
        );
        let reopened = StartupCache::new(dir.join("startup-cache.json"));
        let snapshot = reopened.snapshot();
        assert_eq!(snapshot["modelDefaults"]["p1"]["model"], "m");
        assert_eq!(snapshot["modelDefaults"]["global"]["model"], "g");
        assert_eq!(snapshot["subscriptions"]["provider"], true);
        assert_eq!(snapshot["approvalMode"], "ask");
        assert!(snapshot["models"].is_array());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn slash_entries_are_stamped_and_capped() {
        let (cache, dir) = temp_cache();
        cache.set_slash_commands("k", "s1", &json!([{ "name": "x" }]));
        assert!(cache.slash_commands("k", "s1").is_some());
        assert!(cache.slash_commands("k", "s2").is_none());
        for index in 0..(MAX_SLASH_DIRS + 4) {
            cache.set_slash_commands(&format!("d{index}"), "s", &json!([{ "name": "y" }]));
        }
        let reopened = StartupCache::new(dir.join("startup-cache.json"));
        let snapshot = reopened.snapshot();
        assert!(snapshot.get("slashCommands").is_none());
        assert!(reopened.slash_commands("k", "s1").is_none());
        assert!(reopened
            .slash_commands(&format!("d{}", MAX_SLASH_DIRS + 3), "s")
            .is_some());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn catalog_stamps_gate_fresh_reads_and_invalidate() {
        let (cache, dir) = temp_cache();
        assert!(cache.fresh_models("s1").is_none());
        assert!(cache.fresh_default_model("s1").is_none());
        let generation = cache.catalog_generation();
        cache.set_catalog("models", json!([{ "id": "m" }]), "s1", generation);
        cache.set_catalog("defaultModel", json!({ "key": "m" }), "s1", generation);
        let cached = Some(vec![json!({ "id": "m" })]);
        assert_eq!(cache.cached_models(), cached);
        assert!(cache.fresh_models("s1").is_some());
        assert!(cache.fresh_models("s2").is_none());
        assert_eq!(
            cache.fresh_default_model("s1").flatten(),
            Some(json!({ "key": "m" }))
        );
        cache.forget_catalog();
        assert!(cache.fresh_models("s1").is_none());
        assert!(cache.fresh_default_model("s1").is_none());
        // 指纹丢了值还留着：known_models 的显示回退不看指纹。
        assert_eq!(cache.cached_models(), cached);
        // 作废前开始的读（旧 generation）不再写
        let stale = cache.catalog_generation().wrapping_sub(1);
        cache.set_catalog("models", json!([{ "id": "late" }]), "s1", stale);
        assert!(cache.fresh_models("s1").is_none());
        assert_eq!(cache.cached_models(), cached);
        let reopened = StartupCache::new(dir.join("startup-cache.json"));
        assert!(reopened.fresh_models("s1").is_none());
        assert_eq!(reopened.cached_models(), cached);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn omp_versions_match_size_and_mtime() {
        let (cache, dir) = temp_cache();
        cache.set_omp_version("C:/omp.exe", 10, 20, "1.2.3");
        assert_eq!(
            cache.omp_version("C:/omp.exe", 10, 20).as_deref(),
            Some("1.2.3")
        );
        assert!(cache.omp_version("C:/omp.exe", 11, 20).is_none());
        assert!(cache.omp_version("C:/omp.exe", 10, 21).is_none());
        let reopened = StartupCache::new(dir.join("startup-cache.json"));
        assert_eq!(
            reopened.omp_version("C:/omp.exe", 10, 20).as_deref(),
            Some("1.2.3")
        );
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn wrong_version_is_ignored() {
        let (_, dir) = temp_cache();
        let file = dir.join("startup-cache.json");
        std::fs::write(
            &file,
            json!({ "version": 1, "approvalMode": "ask" }).to_string(),
        )
        .unwrap();
        let cache = StartupCache::new(file);
        assert!(cache.snapshot().get("approvalMode").is_none());
        std::fs::remove_dir_all(dir).ok();
    }
}
