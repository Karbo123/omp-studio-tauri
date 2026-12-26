// 一键拉取：GET 第三方地址的模型列表；以及公开模型目录 models.dev 的能力查询。
// 只在主进程里发（渲染进程的 CSP 不允许连外网，key 也不应该出现在渲染进程的网络层）。key 不进日志、不进错误。
// 没有 HTTP 依赖：经 curl 的 stdin 配置发请求（key 不在命令行里）。
use std::collections::BTreeSet;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use indexmap::IndexMap;
use parking_lot::Mutex;
use serde::Serialize;
use serde_json::{json, Map, Value};

use crate::state::AppState;

use super::env_file::{read_env_text, EnvValues};
use super::models_file::{
    is_fetchable_api, is_valid_env_name, normalize_base_url, parse_key, read_provider_key, KeyKind,
};
use super::{agent_dir, arg_array, arg_record, arg_string, require_success};

const FETCH_TIMEOUT_MS: u64 = 15_000;
const MAX_BODY_BYTES: usize = 8 * 1024 * 1024;
const MAX_MODELS: usize = 2000;
const CATALOG_URL: &str = "https://models.dev/api.json";
const CATALOG_TIMEOUT_MS: u64 = 20_000;
const MAX_CATALOG_BYTES: usize = 64 * 1024 * 1024;

pub fn models_url(base_url: &str, api: &str) -> String {
    if api == "anthropic-messages" {
        return format!("{}/v1/models", base_url.trim_end_matches("/v1"));
    }
    if api == "google-generative-ai" {
        return format!("{base_url}/models?pageSize=1000");
    }
    format!("{base_url}/models")
}

/// omp 的 apiKey 规则：先当环境变量名，变量没设或为空时才把字面量当 key。
pub fn resolve_key_token(raw: &str, env: &IndexMap<String, String>) -> Option<String> {
    if raw.starts_with('!') {
        return None;
    }
    if is_valid_env_name(raw) {
        if let Some(value) = env.get(raw) {
            if !value.is_empty() {
                return Some(value.clone());
            }
        }
    }
    Some(raw.to_string())
}

/// `.env` 的值 + 进程环境（进程里非空的优先）。
pub fn merged_env(text: Option<&str>) -> IndexMap<String, String> {
    let mut values = IndexMap::new();
    for (key, value) in EnvValues::parse(text).values() {
        values.insert(key.clone(), value.clone());
    }
    for (key, value) in std::env::vars() {
        if !value.is_empty() {
            values.insert(key, value);
        }
    }
    values
}

fn gemini_entry(entry: &Map<String, Value>) -> Option<(Value, Value)> {
    if let Some(methods) = entry
        .get("supportedGenerationMethods")
        .and_then(Value::as_array)
    {
        if !methods
            .iter()
            .any(|method| method.as_str() == Some("generateContent"))
        {
            return None;
        }
    }
    let id = match entry.get("name").and_then(Value::as_str) {
        Some(name) => Value::String(name.strip_prefix("models/").unwrap_or(name).to_string()),
        None => entry.get("name").cloned().unwrap_or(Value::Null),
    };
    Some((id, entry.get("displayName").cloned().unwrap_or(Value::Null)))
}

fn listed_as_image(entry: &Map<String, Value>) -> Option<bool> {
    if let Some(endpoints) = entry
        .get("supported_endpoint_types")
        .and_then(Value::as_array)
    {
        if endpoints
            .iter()
            .any(|endpoint| endpoint.as_str() == Some("image-generation"))
        {
            return Some(true);
        }
    }
    let mut outputs = BTreeSet::new();
    let architecture_output = entry
        .get("architecture")
        .and_then(Value::as_object)
        .and_then(|architecture| architecture.get("output_modalities"));
    for value in [
        entry.get("output"),
        entry.get("output_modalities"),
        architecture_output,
    ] {
        let Some(items) = value.and_then(Value::as_array) else {
            continue;
        };
        for modality in items {
            if let Some(text) = modality.as_str() {
                outputs.insert(text.to_ascii_lowercase());
            }
        }
    }
    if outputs.is_empty() {
        None
    } else {
        Some(outputs.len() == 1 && outputs.contains("image"))
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FetchedModel {
    pub id: String,
    pub name: Option<String>,
    pub image_model: Option<bool>,
}

fn parse_models(body: &Value, api: &str) -> Option<Vec<FetchedModel>> {
    let record = body.as_object()?;
    let list = match record.get("data") {
        Some(Value::Array(items)) => items,
        _ => record.get("models")?.as_array()?,
    };
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for item in list {
        let Some(entry) = item.as_object() else {
            continue;
        };
        let fields = if api == "google-generative-ai" {
            match gemini_entry(entry) {
                Some(fields) => fields,
                None => continue,
            }
        } else {
            (
                entry.get("id").cloned().unwrap_or(Value::Null),
                entry.get("display_name").cloned().unwrap_or(Value::Null),
            )
        };
        let (id, display) = fields;
        let Some(id) = id.as_str() else {
            continue;
        };
        if id.is_empty() || id.len() > 200 || !seen.insert(id.to_string()) {
            continue;
        }
        out.push(FetchedModel {
            id: id.to_string(),
            name: display
                .as_str()
                .filter(|text| !text.is_empty())
                .map(str::to_string),
            image_model: listed_as_image(entry),
        });
        if out.len() >= MAX_MODELS {
            break;
        }
    }
    Some(out)
}

enum HttpError {
    Timeout,
    Network,
}

struct HttpResponse {
    status: u16,
    body: Vec<u8>,
}

fn curl_program() -> &'static str {
    if cfg!(windows) {
        "curl.exe"
    } else {
        "curl"
    }
}

fn curl_escape(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

fn http_get(
    url: &str,
    headers: &[(String, String)],
    timeout_ms: u64,
    proxy: Option<&str>,
) -> Result<HttpResponse, HttpError> {
    let mut config = String::new();
    config.push_str(&format!("url = \"{}\"\n", curl_escape(url)));
    for (name, value) in headers {
        config.push_str(&format!(
            "header = \"{}: {}\"\n",
            curl_escape(name),
            curl_escape(value)
        ));
    }
    config.push_str(&format!("max-time = {}\n", timeout_ms / 1000));
    config.push_str("silent\nshow-error\n");
    let base_args: Vec<String> = vec![
        "-sS".into(),
        "-K".into(),
        "-".into(),
        "-w".into(),
        "\n__OMP_STUDIO_STATUS__%{http_code}".into(),
    ];
    let explicit = proxy.is_some_and(|proxy| !proxy.trim().is_empty());
    // 设置里的显式代理（issue #30）优先；空着用 Windows 系统代理。curl 自己认 http/https/socks5。
    let resolved = crate::system_proxy::resolve(proxy, url);
    let run = |proxy: Option<&str>| -> Result<crate::process::CommandOutput, HttpError> {
        let mut args = base_args.clone();
        if let Some(proxy) = proxy {
            args.push("--proxy".into());
            args.push(proxy.to_string());
        }
        let mut spec = crate::process::CommandSpec::new(curl_program(), args);
        spec.env = super::standard_env();
        spec.input = Some(config.clone().into_bytes());
        spec.timeout = Duration::from_millis(timeout_ms + 5000);
        let output = crate::process::run(spec).map_err(|error| {
            if error.contains("timed out") {
                HttpError::Timeout
            } else {
                HttpError::Network
            }
        })?;
        if output.code != 0 {
            return Err(if output.code == 28 {
                HttpError::Timeout
            } else {
                HttpError::Network
            });
        }
        Ok(output)
    };
    let mut output = run(resolved.as_deref());
    // 系统代理不通时退回直连；用户显式设置的代理不绕过。
    if output.is_err() && !explicit && resolved.is_some() {
        log::info!("model request: the system proxy failed, retrying directly");
        output = run(None);
    }
    let output = output?;
    let sentinel = b"\n__OMP_STUDIO_STATUS__";
    let Some(position) = output
        .stdout
        .windows(sentinel.len())
        .rposition(|window| window == sentinel)
    else {
        return Err(HttpError::Network);
    };
    let status_text = String::from_utf8_lossy(&output.stdout[position + sentinel.len()..]);
    let status = status_text
        .trim()
        .parse::<u16>()
        .map_err(|_| HttpError::Network)?;
    Ok(HttpResponse {
        status,
        body: output.stdout[..position].to_vec(),
    })
}

fn failure(code: &str, status: Option<u16>) -> Value {
    match status {
        Some(status) => json!({ "ok": false, "code": code, "status": status }),
        None => json!({ "ok": false, "code": code }),
    }
}

pub fn fetch_model_list(
    base_url: &str,
    api: &str,
    token: Option<&str>,
    proxy: Option<&str>,
) -> Value {
    let Some(base_url) = normalize_base_url(base_url) else {
        return failure("invalid-url", None);
    };
    if !is_fetchable_api(api) {
        return failure("unsupported", None);
    }
    let mut headers = vec![("accept".to_string(), "application/json".to_string())];
    if let Some(token) = token {
        match api {
            "anthropic-messages" => {
                headers.push(("x-api-key".into(), token.to_string()));
                headers.push(("anthropic-version".into(), "2023-06-01".into()));
            }
            "google-generative-ai" => headers.push(("x-goog-api-key".into(), token.to_string())),
            _ => headers.push(("authorization".into(), format!("Bearer {token}"))),
        }
    }
    let response = match http_get(
        &models_url(&base_url, api),
        &headers,
        FETCH_TIMEOUT_MS,
        proxy,
    ) {
        Ok(response) => response,
        Err(HttpError::Timeout) => return failure("timeout", None),
        Err(HttpError::Network) => return failure("network", None),
    };
    if response.status == 401
        || response.status == 403
        || (response.status == 400 && api == "google-generative-ai")
    {
        return failure("unauthorized", Some(response.status));
    }
    if response.status == 404 {
        return failure("not-found", Some(404));
    }
    if !(200..=299).contains(&response.status) {
        return failure("http", Some(response.status));
    }
    if response.body.len() > MAX_BODY_BYTES {
        return failure("format", None);
    }
    let body: Value = match serde_json::from_slice(&response.body) {
        Ok(body) => body,
        Err(_) => return failure("format", None),
    };
    match parse_models(&body, api) {
        Some(models) => json!({ "ok": true, "models": models }),
        None => failure("format", None),
    }
}

#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ModelCapabilities {
    pub reasoning: bool,
    pub images: bool,
    pub context_window: Option<i64>,
    pub outputs_image: bool,
    pub image_only: bool,
}

fn catalog_key(id: &str) -> String {
    id.rsplit('/').next().unwrap_or(id).to_ascii_lowercase()
}

fn entry_caps(model: &Map<String, Value>) -> ModelCapabilities {
    let modalities = model.get("modalities").and_then(Value::as_object);
    let input = modalities
        .and_then(|value| value.get("input"))
        .and_then(Value::as_array);
    let output: Vec<String> = match modalities
        .and_then(|value| value.get("output"))
        .and_then(Value::as_array)
    {
        Some(items) => items
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect(),
        None => vec!["text".into()],
    };
    let context_window = model
        .get("limit")
        .and_then(Value::as_object)
        .and_then(|limit| limit.get("context"))
        .and_then(Value::as_i64)
        .filter(|value| *value > 0);
    let outputs_image = output.iter().any(|modality| modality == "image");
    ModelCapabilities {
        reasoning: model
            .get("reasoning")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        images: input
            .map(|items| items.iter().any(|item| item.as_str() == Some("image")))
            .unwrap_or(false),
        context_window,
        outputs_image,
        image_only: outputs_image
            && (!output.iter().any(|modality| modality == "text")
                || (model.get("type").and_then(Value::as_str) == Some("image")
                    && context_window.is_none())),
    }
}

fn most_common(values: &[i64]) -> Option<i64> {
    let mut counts: IndexMap<i64, usize> = IndexMap::new();
    for value in values {
        *counts.entry(*value).or_insert(0) += 1;
    }
    let mut best: Option<i64> = None;
    let mut best_count = 0usize;
    for (value, count) in counts {
        if count > best_count
            || (count == best_count && best.map(|current| value > current).unwrap_or(true))
        {
            best = Some(value);
            best_count = count;
        }
    }
    best
}

struct CatalogEntry {
    provider: String,
    vendor: Option<String>,
    caps: ModelCapabilities,
}

fn merge(entries: &[CatalogEntry]) -> ModelCapabilities {
    let mut vendor_counts: IndexMap<String, usize> = IndexMap::new();
    for entry in entries {
        if let Some(vendor) = &entry.vendor {
            *vendor_counts.entry(vendor.clone()).or_insert(0) += 1;
        }
    }
    let mut ranked: Vec<(String, usize)> = vendor_counts.into_iter().collect();
    ranked.sort_by(|a, b| b.1.cmp(&a.1));
    for (vendor, _) in ranked {
        if let Some(own) = entries.iter().find(|entry| entry.provider == vendor) {
            return own.caps.clone();
        }
    }
    let half = entries.len() as f64 / 2.0;
    let contexts: Vec<i64> = entries
        .iter()
        .filter_map(|entry| entry.caps.context_window)
        .collect();
    let supported = |flag: fn(&ModelCapabilities) -> bool| {
        entries.iter().filter(|entry| flag(&entry.caps)).count() as f64 >= half
    };
    ModelCapabilities {
        reasoning: supported(|caps| caps.reasoning),
        images: supported(|caps| caps.images),
        context_window: most_common(&contexts),
        outputs_image: supported(|caps| caps.outputs_image),
        image_only: supported(|caps| caps.image_only),
    }
}

/// models.dev 的 `{ <provider>: { models: { <id>: {...} } } }` → 模型 id（catalogKey）→ 能力。
pub fn summarize_catalog(body: &Value) -> IndexMap<String, ModelCapabilities> {
    let mut grouped: IndexMap<String, Vec<CatalogEntry>> = IndexMap::new();
    let Some(providers) = body.as_object() else {
        return IndexMap::new();
    };
    for (provider, value) in providers {
        let Some(models) = value
            .as_object()
            .and_then(|entry| entry.get("models"))
            .and_then(Value::as_object)
        else {
            continue;
        };
        for (id, model) in models {
            let Some(model) = model.as_object() else {
                continue;
            };
            let slash = id.rfind('/');
            let entry = CatalogEntry {
                provider: provider.to_ascii_lowercase(),
                vendor: slash
                    .filter(|index| *index > 0)
                    .map(|index| id[..index].to_ascii_lowercase()),
                caps: entry_caps(model),
            };
            grouped.entry(catalog_key(id)).or_default().push(entry);
        }
    }
    grouped
        .into_iter()
        .map(|(key, entries)| (key, merge(&entries)))
        .collect()
}

fn catalog() -> &'static Mutex<Option<Arc<IndexMap<String, ModelCapabilities>>>> {
    static CATALOG: OnceLock<Mutex<Option<Arc<IndexMap<String, ModelCapabilities>>>>> =
        OnceLock::new();
    CATALOG.get_or_init(|| Mutex::new(None))
}

fn download_catalog(proxy: Option<&str>) -> Result<IndexMap<String, ModelCapabilities>, String> {
    let url = std::env::var("STUDIO_MODELS_DEV_URL").unwrap_or_else(|_| CATALOG_URL.to_string());
    let response = http_get(
        &url,
        &[("accept".into(), "application/json".into())],
        CATALOG_TIMEOUT_MS,
        proxy,
    )
    .map_err(|_| "models.dev catalog download failed".to_string())?;
    if !(200..=299).contains(&response.status) {
        return Err(format!("models.dev returned HTTP {}", response.status));
    }
    if response.body.len() > MAX_CATALOG_BYTES {
        return Err("models.dev catalog is too large".into());
    }
    let body: Value = serde_json::from_slice(&response.body)
        .map_err(|_| "models.dev catalog is not JSON".to_string())?;
    Ok(summarize_catalog(&body))
}

pub fn lookup_capabilities(ids: &[String], proxy: Option<&str>) -> Value {
    {
        let cache = catalog().lock();
        if let Some(table) = cache.as_ref() {
            return select_capabilities(table, ids);
        }
    }
    let table = match download_catalog(proxy) {
        Ok(table) => Arc::new(table),
        Err(error) => {
            log::warn!("models.dev catalog download failed: {error}");
            return json!({});
        }
    };
    *catalog().lock() = Some(Arc::clone(&table));
    select_capabilities(&table, ids)
}

fn select_capabilities(table: &IndexMap<String, ModelCapabilities>, ids: &[String]) -> Value {
    let mut out = Map::new();
    for id in ids {
        if let Some(caps) = table.get(&catalog_key(id)) {
            out.insert(id.clone(), json!(caps));
        }
    }
    Value::Object(out)
}

fn parse_env_key(key: &super::models_file::KeyInput) -> Result<Option<String>, Value> {
    match key.kind {
        KeyKind::Keep => Ok(None),
        KeyKind::None => Ok(None),
        KeyKind::Literal => {
            let value = key.value.clone().unwrap_or_default();
            if value.trim().is_empty() || value.chars().any(|ch| ch.is_control()) {
                return Err(failure("invalid-key", None));
            }
            Ok(Some(value))
        }
        KeyKind::Env => {
            if let Some(value) = &key.value {
                if !value.is_empty() {
                    if value.chars().any(|ch| ch.is_control()) {
                        return Err(failure("invalid-key", None));
                    }
                    return Ok(Some(value.clone()));
                }
            }
            Ok(key.name.clone())
        }
    }
}

/// fetchProviderModels(request)。
pub fn handle_fetch(state: &AppState, args: &[Value]) -> Result<Value, String> {
    let record = arg_record(args.first().unwrap_or(&Value::Null), "request")?;
    let base_url = arg_string(
        record.get("baseUrl").unwrap_or(&Value::Null),
        "baseUrl",
        4096,
        true,
    )?;
    let api = arg_string(record.get("api").unwrap_or(&Value::Null), "api", 100, true)?;
    let key = parse_key(record.get("key").unwrap_or(&Value::Null))?;
    let provider_id = match record.get("providerId") {
        None => None,
        Some(value) => Some(arg_string(value, "providerId", 200, false)?),
    };
    let env_text = read_env_text(&agent_dir(state))?;
    let mut raw: Option<String> = None;
    match key.kind {
        KeyKind::Keep => {
            if let Some(provider_id) = &provider_id {
                raw = read_provider_key(&agent_dir(state), provider_id)?;
            }
        }
        _ => match parse_env_key(&key) {
            Ok(value) => raw = value,
            Err(outcome) => return Ok(outcome),
        },
    }
    if matches!(key.kind, KeyKind::Literal | KeyKind::Env) && raw.is_none() {
        return Ok(failure("invalid-key", None));
    }
    let token = match raw {
        None => None,
        Some(raw) => {
            let env = merged_env(env_text.as_deref());
            match resolve_key_token(&raw, &env) {
                Some(token) => Some(token),
                None => return Ok(failure("command-key", None)),
            }
        }
    };
    let outcome = fetch_model_list(
        &base_url,
        &api,
        token.as_deref(),
        state.settings.proxy().as_deref(),
    );
    let status = outcome
        .get("ok")
        .and_then(Value::as_bool)
        .map(|ok| {
            if ok {
                format!(
                    "ok ({})",
                    outcome
                        .get("models")
                        .and_then(Value::as_array)
                        .map(Vec::len)
                        .unwrap_or(0)
                )
            } else {
                outcome
                    .get("code")
                    .and_then(Value::as_str)
                    .unwrap_or("failed")
                    .to_string()
            }
        })
        .unwrap_or_else(|| "failed".into());
    log::info!(
        "custom provider {}: fetch models {status}",
        provider_id.as_deref().unwrap_or("(new)")
    );
    Ok(outcome)
}

pub fn handle_lookup(state: &AppState, args: &[Value]) -> Result<Value, String> {
    let ids = arg_array(args.first().unwrap_or(&Value::Null), "ids")?;
    if ids.len() > 3000 {
        return Err("ids 必须是数组".into());
    }
    let parsed: Vec<String> = ids
        .iter()
        .map(|id| arg_string(id, "id", super::models_file::LIMIT_MODEL_ID, false))
        .collect::<Result<Vec<_>, String>>()?;
    Ok(lookup_capabilities(
        &parsed,
        state.settings.proxy().as_deref(),
    ))
}

pub fn handle_refresh(state: &AppState) -> Result<Value, String> {
    let ready = super::omp_ready(state)?;
    let cwd = super::service_cwd(state)?;
    let output = super::run_omp(
        &ready.path,
        &cwd,
        vec!["models".into(), "refresh".into()],
        Duration::from_secs(120),
    )?;
    require_success("omp models refresh", &output)?;
    log::info!("omp models refresh: done");
    // 服务进程的模型注册表是启动时建的：关掉它，下次读模型列表时重新起、读到刷新后的目录。
    clear_cache();
    state.service.close_service();
    Ok(Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_model_list_urls() {
        assert_eq!(
            models_url("https://api.example.com/v1", "openai-completions"),
            "https://api.example.com/v1/models"
        );
        assert_eq!(
            models_url("https://api.anthropic.com/v1", "anthropic-messages"),
            "https://api.anthropic.com/v1/models"
        );
        assert_eq!(
            models_url(
                "https://generativelanguage.googleapis.com/v1beta",
                "google-generative-ai"
            ),
            "https://generativelanguage.googleapis.com/v1beta/models?pageSize=1000"
        );
    }

    #[test]
    fn resolves_env_keys_like_omp() {
        let mut env = IndexMap::new();
        env.insert("MY_KEY".to_string(), "secret".to_string());
        assert_eq!(resolve_key_token("MY_KEY", &env), Some("secret".into()));
        assert_eq!(resolve_key_token("literal", &env), Some("literal".into()));
        assert_eq!(resolve_key_token("!cmd", &env), None);
    }

    #[test]
    fn parses_openai_style_lists() {
        let body = json!({"data": [
            {"id": "a", "display_name": "A"},
            {"id": "a"},
            {"id": ""},
            {"id": "b", "output_modalities": ["image"]}
        ]});
        let models = parse_models(&body, "openai-completions").expect("models");
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].id, "a");
        assert_eq!(models[0].name.as_deref(), Some("A"));
        assert_eq!(models[1].id, "b");
        assert_eq!(models[1].image_model, Some(true));
    }

    #[test]
    fn parses_gemini_lists_and_skips_embeddings() {
        let body = json!({"models": [
            {"name": "models/g1", "displayName": "G1", "supportedGenerationMethods": ["generateContent"]},
            {"name": "models/embed", "supportedGenerationMethods": ["embedContent"]}
        ]});
        let models = parse_models(&body, "google-generative-ai").expect("models");
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "g1");
        assert_eq!(models[0].name.as_deref(), Some("G1"));
    }

    #[test]
    fn detects_new_api_image_models() {
        let entry = json!({"supported_endpoint_types": ["openai", "image-generation"]});
        assert_eq!(listed_as_image(entry.as_object().unwrap()), Some(true));
        let entry = json!({"output_modalities": ["image"]});
        assert_eq!(listed_as_image(entry.as_object().unwrap()), Some(true));
        let entry = json!({"output_modalities": ["text", "image"]});
        assert_eq!(listed_as_image(entry.as_object().unwrap()), Some(false));
        let entry = json!({});
        assert_eq!(listed_as_image(entry.as_object().unwrap()), None);
    }

    #[test]
    fn summarizes_catalog_with_vendor_preference() {
        let body = json!({
            "moonshotai": {"models": {"moonshotai/kimi": {"reasoning": true, "modalities": {"input": ["text", "image"], "output": ["text"]}, "limit": {"context": 200000}}}},
            "other": {"models": {"moonshotai/kimi": {"reasoning": false, "modalities": {"input": ["text"], "output": ["text"]}, "limit": {"context": 1000}}}},
            "other2": {"models": {"moonshotai/kimi": {"reasoning": false, "modalities": {"input": ["text"], "output": ["text"]}, "limit": {"context": 1000}}}}
        });
        let table = summarize_catalog(&body);
        let caps = table.get("kimi").expect("kimi");
        assert!(caps.reasoning);
        assert!(caps.images);
        assert_eq!(caps.context_window, Some(200000));
    }

    #[test]
    fn catalog_keys_use_last_segment() {
        assert_eq!(catalog_key("moonshotai/Kimi-K3"), "kimi-k3");
        assert_eq!(catalog_key("plain"), "plain");
    }

    #[test]
    fn escapes_curl_config_values() {
        assert_eq!(curl_escape("a\\b\"c"), "a\\\\b\\\"c");
    }
}

// ---------- 模型目录（omp models --json） ----------

const MODELS_CACHE_TTL: Duration = Duration::from_secs(30);

type ModelsCache = Option<(std::time::Instant, String, u64, Vec<Value>)>;
static MODELS_CACHE: OnceLock<Mutex<ModelsCache>> = OnceLock::new();

fn models_cache() -> &'static Mutex<ModelsCache> {
    MODELS_CACHE.get_or_init(|| Mutex::new(None))
}

/// 登录 / 退出 / 改 key 之后模型目录可能变了；下一次 handle_list 重新跑 `omp models`。
pub fn clear_cache() {
    *models_cache().lock() = None;
}

fn finite(value: Option<&Value>) -> Option<f64> {
    value
        .and_then(Value::as_f64)
        .filter(|number| number.is_finite())
}

/// ModelOption 的数值字段只接受正整数；omp 目录里的字符串/0/null 一律为 null。
fn positive_int(value: Option<&Value>) -> Value {
    value
        .and_then(Value::as_f64)
        .filter(|number| number.is_finite() && *number > 0.0)
        .map(|number| json!(number as i64))
        .unwrap_or(Value::Null)
}

fn model_option(model: &Value) -> Option<Value> {
    let provider = model.get("provider")?.as_str()?;
    let id = model.get("id")?.as_str()?;
    let kind = model.get("kind").and_then(Value::as_str).unwrap_or("chat");
    if kind != "chat" {
        return None;
    }
    let cost = model.get("cost").cloned().unwrap_or_else(|| json!({}));
    // omp CLI `models --json` 把 thinking 写成字符串数组；服务 wire 的 ModelInfo.thinking
    // 是 ThinkingConfig 对象（efforts 在 .efforts）。两种形状都接受，否则已有任务的
    // thinkingEfforts 会一直是 null，模型胶囊永远不显示思考强度。
    // 契约里的 thinkingEfforts 不含 off，空列表按 null。
    let thinking = model
        .get("thinking")
        .and_then(|thinking| {
            thinking
                .get("efforts")
                .and_then(Value::as_array)
                .or_else(|| thinking.as_array())
        })
        .map(|efforts| {
            efforts
                .iter()
                .filter_map(Value::as_str)
                .filter(|effort| *effort != "off")
                .map(|effort| json!(effort))
                .collect::<Vec<_>>()
        })
        .filter(|efforts| !efforts.is_empty())
        .map(Value::Array)
        .unwrap_or(Value::Null);
    Some(json!({
        "key": { "provider": provider, "modelId": id },
        "name": model.get("name").and_then(Value::as_str).unwrap_or(id),
        "contextWindow": positive_int(model.get("contextWindow")),
        "reasoning": model.get("reasoning").and_then(Value::as_bool).unwrap_or(false),
        "acceptsImages": model
            .get("input")
            .and_then(Value::as_array)
            .map(|inputs| inputs.iter().any(|input| input.as_str() == Some("image")))
            .unwrap_or(false),
        "maxTokens": positive_int(model.get("maxTokens")),
        "thinkingEfforts": thinking,
        "cost": {
            "input": finite(cost.get("input")).unwrap_or(0.0),
            "output": finite(cost.get("output")).unwrap_or(0.0),
            "cacheRead": finite(cost.get("cacheRead")).unwrap_or(0.0),
            "cacheWrite": finite(cost.get("cacheWrite")).unwrap_or(0.0),
        },
        "intelligence": finite(model.get("int").or_else(|| model.get("intelligence")))
            .map(Value::from)
            .unwrap_or(Value::Null),
        "catalogTps": finite(model.get("tps")).filter(|tps| *tps > 0.0).map(Value::from).unwrap_or(Value::Null),
    }))
}

#[cfg(test)]
mod catalog_contract_tests {
    use super::*;

    #[test]
    fn model_options_match_the_shared_contract() {
        let mapped = model_option(&json!({
            "provider": "p",
            "id": "m",
            "kind": "chat",
            "name": "M",
            "contextWindow": 200000,
            "maxTokens": "8192",
            "reasoning": true,
            "input": ["text", "image"],
            "cost": { "input": 1.5, "output": 2, "cacheRead": "x", "cacheWrite": 0.25 },
            "thinking": { "mode": "levels", "efforts": ["low", "off", "max"] },
            "int": "7",
            "tps": 42.0
        }))
        .expect("chat model");
        assert_eq!(mapped["contextWindow"], json!(200000));
        assert!(mapped["maxTokens"].is_null());
        assert_eq!(mapped["thinkingEfforts"], json!(["low", "max"]));
        assert!(mapped["intelligence"].is_null());
        assert_eq!(mapped["catalogTps"], 42.0);
        assert_eq!(mapped["cost"]["input"], 1.5);
        assert_eq!(mapped["cost"]["cacheRead"], 0.0);
        assert_eq!(mapped["acceptsImages"], true);

        let empty = model_option(&json!({
            "provider": "p",
            "id": "m",
            "contextWindow": 0,
            "maxTokens": -1,
            "thinking": { "mode": "auto" }
        }))
        .unwrap();
        assert!(empty["contextWindow"].is_null());
        assert!(empty["maxTokens"].is_null());
        assert!(empty["thinkingEfforts"].is_null());

        // omp CLI `models --json` 的实际形状：thinking 是数组，不是 { efforts } 对象。
        let cli = model_option(&json!({
            "provider": "local",
            "id": "deepseek-v4.1-flash",
            "kind": "chat",
            "reasoning": true,
            "thinking": ["low", "off", "high", "max"]
        }))
        .expect("chat model");
        assert_eq!(cli["thinkingEfforts"], json!(["low", "high", "max"]));
    }
}

/// `--json` 命令的 stdout 已经是一份完整的顶层 JSON 对象：后缀是 `}` 且整份能解析就收工。
/// 有的机器上 omp 打印完列表后不退出（issue #22），不能等进程退出。
fn is_complete_json_object(last: &[u8], all: &[u8]) -> bool {
    let tail = &last[last.len().saturating_sub(64)..];
    if !String::from_utf8_lossy(tail).trim_end().ends_with('}') {
        return false;
    }
    matches!(serde_json::from_slice::<Value>(all), Ok(Value::Object(_)))
}

/// 跑一次 `omp ... --json`：收齐顶层 JSON 对象就结束进程，不等它退出；超时/非 0 退出报 omp 的原话。
fn run_models_json(
    state: &AppState,
    args: Vec<String>,
    timeout: Duration,
    what: &str,
) -> Result<Value, String> {
    use std::process::Command;

    let ready = super::omp_ready(state)?;
    let cwd = super::service_cwd(state)?;
    crate::startup_gate::spawns_ready();
    let mut command = Command::new(&ready.path);
    command
        .args(&args)
        .current_dir(&cwd)
        .env("NO_COLOR", "1")
        .env("FORCE_COLOR", "0");
    run_json_command(command, timeout, what)
}

fn run_json_command(
    mut command: std::process::Command,
    timeout: Duration,
    what: &str,
) -> Result<Value, String> {
    use std::io::Read;
    use std::process::Stdio;
    use std::sync::mpsc;
    use std::time::Instant;

    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // 一次探测自己成组：超时 / 收齐 JSON 时能把后代的管道持有者一起收掉。
        command.process_group(0);
    }
    let program = command.get_program().to_string_lossy().into_owned();
    let mut child = command
        .spawn()
        .map_err(|error| format!("failed to start {program}: {error}"))?;
    let pid = child.id();
    #[cfg(windows)]
    let job = crate::tsp::session::assign_to_own_job(pid);
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| format!("{what} has no stdout"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| format!("{what} has no stderr"))?;
    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    std::thread::spawn(move || {
        let mut reader = stdout;
        let mut buffer = [0u8; 64 * 1024];
        loop {
            match reader.read(&mut buffer) {
                Ok(0) => {
                    let _ = tx.send(Vec::new());
                    break;
                }
                Ok(read) => {
                    if tx.send(buffer[..read].to_vec()).is_err() {
                        break;
                    }
                }
                Err(_) => {
                    let _ = tx.send(Vec::new());
                    break;
                }
            }
        }
    });
    // stderr 只按需收集，不 join：后代（如 omp 的共享 daemon）可能一直握着管道。
    let stderr_buffer = Arc::new(Mutex::new(Vec::<u8>::new()));
    let (stderr_done_tx, stderr_done_rx) = mpsc::channel::<()>();
    {
        let stderr_buffer = Arc::clone(&stderr_buffer);
        std::thread::spawn(move || {
            let mut reader = stderr;
            let mut buffer = [0u8; 4096];
            loop {
                match reader.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(read) => stderr_buffer.lock().extend_from_slice(&buffer[..read]),
                    Err(_) => break,
                }
            }
            let _ = stderr_done_tx.send(());
        });
    }
    let stop_child = |child: &mut std::process::Child| {
        #[cfg(windows)]
        if let Some(job) = job.as_ref() {
            let _ = job.terminate();
        }
        #[cfg(unix)]
        unsafe {
            libc::kill(-(pid as i32), libc::SIGKILL);
        }
        let _ = child.kill();
        #[cfg(windows)]
        if job.is_none() {
            crate::process::terminate_tree(pid);
        }
        let _ = wait_for_child(child, Duration::from_secs(1));
    };
    let deadline = Instant::now() + timeout;
    let mut collected: Vec<u8> = Vec::new();
    let mut complete = false;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            stop_child(&mut child);
            return Err(format!("{what} timed out after {:?}", timeout));
        }
        match rx.recv_timeout(remaining) {
            Ok(chunk) if chunk.is_empty() => break,
            Ok(chunk) => {
                collected.extend_from_slice(&chunk);
                if is_complete_json_object(&chunk, &collected) {
                    complete = true;
                    stop_child(&mut child);
                    break;
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                stop_child(&mut child);
                return Err(format!("{what} timed out after {:?}", timeout));
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    if complete {
        return serde_json::from_slice(&collected)
            .map_err(|error| format!("{what} returned invalid JSON: {error}"));
    }
    let remaining = deadline.saturating_duration_since(Instant::now());
    let Some(status) = wait_for_child(&mut child, remaining) else {
        stop_child(&mut child);
        return Err(format!("{what} timed out after {:?}", timeout));
    };
    // 根进程退出后给 stderr 一点收尾时间；后代仍握着管道也照样返回。
    let _ = stderr_done_rx.recv_timeout(Duration::from_millis(150));
    let stderr_text = String::from_utf8_lossy(&stderr_buffer.lock()).into_owned();
    if status.code() != Some(0) {
        let code = status.code().unwrap_or(-1);
        let tail = super::stderr_tail(&stderr_text);
        return Err(if tail.is_empty() {
            format!("{what} exited with code {code}")
        } else {
            format!("{what} exited with code {code}: {tail}")
        });
    }
    serde_json::from_slice(&collected)
        .map_err(|error| format!("{what} returned invalid JSON: {error}"))
}

fn wait_for_child(
    child: &mut std::process::Child,
    timeout: Duration,
) -> Option<std::process::ExitStatus> {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status),
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10));
            }
            _ => return None,
        }
    }
}

/// 输入框模型选择器的目录：`omp models --json`。refresh = false 时 30 秒内复用上次结果。
pub fn handle_list(state: &AppState, refresh: bool) -> Result<Value, String> {
    let stamp = super::catalog_stamp(state);
    let generation = crate::startup_cache::catalog_generation();
    if !refresh {
        // 30 秒缓存也必须绑定 stamp / generation：凭据或 models 文件变了以后，
        // 旧请求不能在失效后还把旧目录塞回内存。
        if let Some((at, cached_stamp, cached_generation, models)) = models_cache().lock().as_ref()
        {
            if at.elapsed() < MODELS_CACHE_TTL
                && cached_stamp == &stamp
                && *cached_generation == generation
            {
                return Ok(Value::Array(models.clone()));
            }
        }
        if let Some(models) = crate::startup_cache::fresh_models(&stamp) {
            return Ok(models);
        }
    }
    let value = run_models_json(
        state,
        vec!["models".into(), "--json".into()],
        Duration::from_secs(60),
        "omp models",
    )?;
    let models: Vec<Value> = value
        .get("models")
        .and_then(Value::as_array)
        .map(|models| models.iter().filter_map(model_option).collect())
        .unwrap_or_default();
    // 运行期间凭据 / models 文件变了：结果可能已经过期，不进任何缓存。
    let value = Value::Array(models.clone());
    if super::catalog_stamp(state) == stamp
        && crate::startup_cache::catalog_generation() == generation
    {
        *models_cache().lock() =
            Some((std::time::Instant::now(), stamp.clone(), generation, models));
        crate::startup_cache::set_models(&value, &stamp, generation);
    } else {
        log::info!("omp models changed while the catalog was read; not caching this result");
    }
    Ok(value)
}

/// 非对话模型（tiny / search / image / tts / stt / judge…），给设置里的角色选。
pub fn handle_runner_models(state: &AppState) -> Result<Value, String> {
    let value = run_models_json(
        state,
        vec![
            "models".into(),
            "--kind".into(),
            "all".into(),
            "--json".into(),
        ],
        Duration::from_secs(60),
        "omp models --kind all",
    )?;
    let models: Vec<Value> = value
        .get("models")
        .and_then(Value::as_array)
        .map(|models| {
            models
                .iter()
                .filter_map(|model| {
                    let kind = model.get("kind")?.as_str()?;
                    if kind == "chat" {
                        return None;
                    }
                    Some(json!({
                        "kind": kind,
                        "key": {
                            "provider": model.get("provider")?.as_str()?,
                            "modelId": model.get("id")?.as_str()?,
                        },
                        "name": model.get("name").and_then(Value::as_str).unwrap_or_default(),
                    }))
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(Value::Array(models))
}

#[cfg(test)]
mod models_json_command_tests {
    use super::*;
    use std::process::Command;
    use std::time::Instant;

    /// 复现 omp 19 有的机器上 `omp models --json` 打印完 JSON 后不退出 / 后代还占着 stderr：
    /// 收齐 JSON 后不能无界等子进程退出或 reader 线程 EOF，否则任务永远停在"启动中"。
    #[test]
    fn complete_json_returns_even_when_a_descendant_keeps_stderr_open() {
        let suffix = format!("{}-{}", std::process::id(), uuid::Uuid::new_v4());
        #[cfg(windows)]
        let (script, mut command) = {
            let script = std::env::temp_dir().join(format!("omp-models-{suffix}.cmd"));
            std::fs::write(
                &script,
                "@echo off\r\nstart \"\" /B cmd.exe /C \"ping -n 6 127.0.0.1 1>&2\"\r\necho {\"models\":[]}\r\n",
            )
            .expect("write fake omp script");
            let mut command = Command::new("cmd.exe");
            command.arg("/D").arg("/C").arg(&script);
            (script, command)
        };
        #[cfg(unix)]
        let (script, mut command) = {
            let script = std::env::temp_dir().join(format!("omp-models-{suffix}.sh"));
            std::fs::write(&script, "sleep 4 >&2 &\nprintf '%s\\n' '{\"models\":[]}'\n")
                .expect("write fake omp script");
            let mut command = Command::new("sh");
            command.arg(&script);
            (script, command)
        };

        let started = Instant::now();
        let value = run_json_command(command, Duration::from_secs(10), "omp models")
            .expect("complete JSON should parse");
        let elapsed = started.elapsed();
        let _ = std::fs::remove_file(&script);
        assert_eq!(value["models"], json!([]));
        assert!(
            elapsed < Duration::from_secs(2),
            "complete JSON waited for the descendant pipe holder: {elapsed:?}"
        );
    }
}
