// 自定义模型：直接读写 omp 的 `models.yml`（仓库所有者同意的例外，见 docs/architecture/omp-boundaries.md）。
// 规则：语义上只改 `providers.<id>` 这一层；文件在 agent 目录里，models.yml 优先于 models.yaml；只有 models.json 时不写；
// 原子写、写前留 `.bak`、同进程内串行；key 只进不出；环境变量形式的 key 顺带写 agent 目录的 `.env`。
// 注意：serde_yaml 没有文档 / 注释 API。写回时优先只替换发生变化的 provider 块，文件其余部分的注释、
// 空行和顺序保留；拼出的文本必须解析回与新文档相同的值才采用，否则整体序列化回退。
// 被编辑 provider 块内部的注释按缩进 / 键锚行搬回（没有 CST，但不会整块丢掉）。
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use indexmap::IndexMap;
use parking_lot::Mutex;
use serde::Serialize;
use serde_json::{json, Value};
use serde_yaml::{Mapping, Value as Yaml};

use crate::state::AppState;

use super::env_file::{
    env_file_path, env_source, read_env_text, remove_env_line, set_env_line, EnvValues,
};
use super::{agent_dir, arg_array, arg_bool, arg_integer, arg_one_of, arg_record, arg_string};

pub const LIMIT_PROVIDER_ID: usize = 64;
pub const LIMIT_URL: usize = 2048;
pub const LIMIT_MODEL_ID: usize = 200;
pub const LIMIT_MODEL_NAME: usize = 200;
pub const LIMIT_MODELS: usize = 500;
pub const LIMIT_KEY: usize = 4096;
pub const LIMIT_ENV_NAME: usize = 128;
pub const LIMIT_TOKENS: i64 = 100_000_000;
pub const LIMIT_DISCOVERED_OVERRIDES: usize = 2000;

const KNOWN_APIS: [&str; 9] = [
    "openai-completions",
    "openai-responses",
    "anthropic-messages",
    "google-generative-ai",
    "openai-codex-responses",
    "azure-openai-responses",
    "bedrock-converse-stream",
    "google-gemini-cli",
    "google-vertex",
];

const FETCHABLE_APIS: [&str; 4] = [
    "openai-completions",
    "openai-responses",
    "anthropic-messages",
    "google-generative-ai",
];

/// omp 内置 provider 认的 key 环境变量（自定义 provider 不再引用时也不能从 `.env` 删）。
const PROVIDER_KEY_ENVS: [&str; 48] = [
    "ANTHROPIC_API_KEY",
    "OPENAI_API_KEY",
    "GEMINI_API_KEY",
    "GROQ_API_KEY",
    "CEREBRAS_API_KEY",
    "FIREWORKS_API_KEY",
    "TOGETHER_API_KEY",
    "HUGGINGFACE_HUB_TOKEN",
    "HF_TOKEN",
    "SYNTHETIC_API_KEY",
    "NVIDIA_API_KEY",
    "NANO_GPT_API_KEY",
    "NOVITA_API_KEY",
    "VENICE_API_KEY",
    "LITELLM_API_KEY",
    "XIAOMI_API_KEY",
    "MOONSHOT_API_KEY",
    "KIMI_API_KEY",
    "STEPFUN_API_KEY",
    "XAI_API_KEY",
    "OPENROUTER_API_KEY",
    "MISTRAL_API_KEY",
    "ZAI_API_KEY",
    "ZHIPU_API_KEY",
    "MINIMAX_API_KEY",
    "MINIMAX_CODE_API_KEY",
    "MINIMAX_CODE_CN_API_KEY",
    "OPENCODE_API_KEY",
    "QIANFAN_API_KEY",
    "QWEN_PORTAL_API_KEY",
    "ZENMUX_API_KEY",
    "AI_GATEWAY_API_KEY",
    "VERCEL_AI_GATEWAY_API_KEY",
    "DEEPINFRA_API_KEY",
    "DEEPSEEK_API_KEY",
    "SILICONFLOW_API_KEY",
    "SILICONFLOW_CN_API_KEY",
    "KILO_API_KEY",
    "OLLAMA_CLOUD_API_KEY",
    "CLINE_API_KEY",
    "BASETEN_API_KEY",
    "SAMBANOVA_API_KEY",
    "ALIBABA_CODING_PLAN_API_KEY",
    "ALIBABA_TOKEN_PLAN_API_KEY",
    "TAVILY_API_KEY",
    "EXA_API_KEY",
    "KAGI_API_KEY",
    "PARALLEL_API_KEY",
];

pub fn is_provider_key_env(name: &str) -> bool {
    PROVIDER_KEY_ENVS.contains(&name)
}

pub fn default_discovery_type(api: &str) -> Option<&'static str> {
    match api {
        "openai-completions" | "openai-responses" => Some("openai-models-list"),
        "anthropic-messages" => Some("proxy"),
        _ => None,
    }
}

pub fn image_model_field(api: &str) -> Option<(&'static str, &'static str)> {
    match api {
        "openai-completions" | "openai-responses" => Some(("api", "openai-images")),
        "google-generative-ai" => Some(("kind", "image")),
        _ => None,
    }
}

pub fn is_fetchable_api(api: &str) -> bool {
    FETCHABLE_APIS.contains(&api)
}

pub fn is_known_api(api: &str) -> bool {
    KNOWN_APIS.contains(&api)
}

pub fn is_valid_provider_id(id: &str) -> bool {
    if id.is_empty() || id.len() > LIMIT_PROVIDER_ID {
        return false;
    }
    let mut chars = id.chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphanumeric() => {}
        _ => return false,
    }
    chars.all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
}

/// http/https、无用户名密码；返回规范化后的地址（去掉末尾的 `/`），不合格返回 None。
pub fn normalize_base_url(raw: &str) -> Option<String> {
    let text = raw.trim();
    if text.is_empty()
        || text.len() > LIMIT_URL
        || text.chars().any(|ch| ch.is_control())
        || text.chars().any(char::is_whitespace)
    {
        return None;
    }
    let url = url::Url::parse(text).ok()?;
    if url.scheme() != "http" && url.scheme() != "https" {
        return None;
    }
    if !url.username().is_empty()
        || url.password().is_some()
        || url.host_str().unwrap_or("").is_empty()
    {
        return None;
    }
    Some(text.trim_end_matches('/').to_string())
}

pub fn is_valid_env_name(name: &str) -> bool {
    if name.is_empty() || name.len() > LIMIT_ENV_NAME {
        return false;
    }
    let mut chars = name.chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphabetic() || first == '_' => {}
        _ => return false,
    }
    chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

pub fn is_valid_literal_key(value: &str) -> bool {
    !value.trim().is_empty()
        && value.len() <= LIMIT_KEY
        && !value.chars().any(|ch| ch.is_control())
        && !value.starts_with('!')
}

pub fn is_valid_model_id(id: &str) -> bool {
    id.trim() == id
        && !id.is_empty()
        && id.len() <= LIMIT_MODEL_ID
        && !id.chars().any(|ch| ch.is_control())
}

pub fn is_valid_model_name(name: &str) -> bool {
    name.trim() == name
        && !name.is_empty()
        && name.len() <= LIMIT_MODEL_NAME
        && !name.chars().any(|ch| ch.is_control())
}

fn valid_token_count(value: i64) -> bool {
    value > 0 && value <= LIMIT_TOKENS
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyKind {
    Keep,
    None,
    Literal,
    Env,
}

#[derive(Clone, Debug)]
pub struct KeyInput {
    pub kind: KeyKind,
    pub value: Option<String>,
    pub name: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Meta {
    pub reasoning: Option<bool>,
    pub images: Option<bool>,
    pub context_window: Option<i64>,
    pub max_tokens: Option<i64>,
}

#[derive(Clone, Debug)]
pub struct ModelInput {
    pub id: String,
    pub name: Option<String>,
    pub meta: Meta,
    pub image: Option<bool>,
}

#[derive(Clone, Debug)]
pub struct ProviderInput {
    pub id: String,
    pub base_url: String,
    pub api: String,
    pub key: KeyInput,
    pub models: Vec<ModelInput>,
    pub discovery: Option<bool>,
    pub overrides: Option<Vec<OverrideInput>>,
}

#[derive(Clone, Debug)]
pub struct OverrideInput {
    pub id: String,
    pub meta: Meta,
}

#[derive(Clone, Debug)]
pub struct OverrideProviderInput {
    pub key: Option<KeyInput>,
    pub models: Vec<OverrideInput>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum KeyState {
    None,
    Literal,
    Env { name: String, source: String },
    Command,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelInfo {
    pub id: String,
    pub name: Option<String>,
    pub reasoning: Option<bool>,
    pub images: Option<bool>,
    pub context_window: Option<i64>,
    pub max_tokens: Option<i64>,
    pub image: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OverrideInfo {
    pub id: String,
    pub reasoning: Option<bool>,
    pub images: Option<bool>,
    pub context_window: Option<i64>,
    pub max_tokens: Option<i64>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderInfo {
    pub id: String,
    pub base_url: Option<String>,
    pub api: Option<String>,
    pub key: KeyState,
    pub models: Vec<ModelInfo>,
    pub discovery: bool,
    pub overrides: Vec<OverrideInfo>,
    pub oauth_shaping: bool,
}

fn non_empty(value: Option<&Yaml>) -> Option<String> {
    value
        .and_then(Yaml::as_str)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

fn token_count_of(value: Option<&Yaml>) -> Option<i64> {
    let value = value?;
    if let Some(number) = value.as_i64() {
        return valid_token_count(number).then_some(number);
    }
    if let Some(number) = value.as_u64() {
        return (number <= LIMIT_TOKENS as u64).then_some(number as i64);
    }
    if let Some(number) = value.as_f64() {
        if number.is_finite()
            && number.fract() == 0.0
            && number >= 1.0
            && number <= LIMIT_TOKENS as f64
        {
            return Some(number as i64);
        }
    }
    None
}

fn meta_of(map: &Mapping) -> Meta {
    let reasoning = map.get("reasoning").and_then(Yaml::as_bool);
    let images = map.get("input").and_then(|value| {
        value
            .as_sequence()
            .map(|items| items.iter().any(|item| item.as_str() == Some("image")))
    });
    Meta {
        reasoning,
        images,
        context_window: token_count_of(map.get("contextWindow")),
        max_tokens: token_count_of(map.get("maxTokens")),
    }
}

fn has_meta(meta: &Meta) -> bool {
    meta.reasoning.is_some()
        || meta.images.is_some()
        || meta.context_window.is_some()
        || meta.max_tokens.is_some()
}

fn is_image_model(map: &Mapping) -> bool {
    map.get("api").and_then(Yaml::as_str) == Some("openai-images")
        || map.get("kind").and_then(Yaml::as_str) == Some("image")
}

fn model_entries(value: Option<&Yaml>) -> Vec<ModelInfo> {
    let Some(sequence) = value.and_then(Yaml::as_sequence) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in sequence {
        let Some(map) = item.as_mapping() else {
            continue;
        };
        let Some(id) = non_empty(map.get("id")) else {
            continue;
        };
        let meta = meta_of(map);
        out.push(ModelInfo {
            id,
            name: non_empty(map.get("name")),
            reasoning: meta.reasoning,
            images: meta.images,
            context_window: meta.context_window,
            max_tokens: meta.max_tokens,
            image: is_image_model(map),
        });
    }
    out
}

fn override_entries(value: Option<&Yaml>) -> Vec<OverrideInfo> {
    let Some(map) = value.and_then(Yaml::as_mapping) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (key, raw) in map {
        let Some(id) = key.as_str() else {
            continue;
        };
        let Some(entry) = raw.as_mapping() else {
            continue;
        };
        let meta = meta_of(entry);
        if !has_meta(&meta) {
            continue;
        }
        out.push(OverrideInfo {
            id: id.to_string(),
            reasoning: meta.reasoning,
            images: meta.images,
            context_window: meta.context_window,
            max_tokens: meta.max_tokens,
        });
    }
    out
}

/// 这个条目有没有模型走 `anthropic-messages`：模型自己写的 `api` 优先，没写的用 provider 这一级的。
fn sends_anthropic(map: &Mapping) -> bool {
    const ANTHROPIC: &str = "anthropic-messages";
    let provider_api = map.get("api").and_then(Yaml::as_str);
    let models = map
        .get("models")
        .and_then(Yaml::as_sequence)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let discovery = map
        .get("discovery")
        .map(|value| value.as_mapping().is_some())
        .unwrap_or(false);
    if provider_api == Some(ANTHROPIC) && (models.is_empty() || discovery) {
        return true;
    }
    models.iter().any(|model| {
        let Some(entry) = model.as_mapping() else {
            return false;
        };
        match entry.get("api") {
            Some(Yaml::Null) | None => provider_api == Some(ANTHROPIC),
            Some(api) => api.as_str() == Some(ANTHROPIC),
        }
    })
}

fn key_state_of(map: &Mapping, env: &EnvValues) -> KeyState {
    let Some(key) = map.get("apiKey").and_then(Yaml::as_str) else {
        return KeyState::None;
    };
    if key.is_empty() {
        return KeyState::None;
    }
    if key.starts_with('!') {
        return KeyState::Command;
    }
    if !is_valid_env_name(key) {
        return KeyState::Literal;
    }
    let source = env.source(key);
    let env_like = key
        .chars()
        .next()
        .map(|first| first.is_ascii_uppercase())
        .unwrap_or(false)
        && key
            .chars()
            .all(|ch| ch.is_ascii_uppercase() || ch.is_ascii_digit() || ch == '_');
    if env_like || source != "missing" {
        KeyState::Env {
            name: key.to_string(),
            source: source.to_string(),
        }
    } else {
        KeyState::Literal
    }
}

/// 从 models.yml 文本里读出 providers。文本为 null/空 = 没有任何 provider。
pub fn parse_providers(
    text: Option<&str>,
    env: &EnvValues,
) -> Result<Vec<ProviderInfo>, &'static str> {
    let Some(text) = text else {
        return Ok(Vec::new());
    };
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if text.trim().is_empty() {
        return Ok(Vec::new());
    }
    let root: Yaml = serde_yaml::from_str(text).map_err(|_| "unreadable-file")?;
    if root.is_null() {
        return Ok(Vec::new());
    }
    let Some(root) = root.as_mapping() else {
        return Err("unreadable-file");
    };
    let Some(providers) = root.get("providers") else {
        return Ok(Vec::new());
    };
    if providers.is_null() {
        return Ok(Vec::new());
    }
    let Some(providers) = providers.as_mapping() else {
        return Err("unreadable-file");
    };
    let mut out = Vec::new();
    for (key, raw) in providers {
        let Some(id) = key.as_str() else {
            continue;
        };
        let entry = raw.as_mapping();
        let empty = Mapping::new();
        let entry = entry.unwrap_or(&empty);
        out.push(ProviderInfo {
            id: id.to_string(),
            base_url: non_empty(entry.get("baseUrl")),
            api: non_empty(entry.get("api")),
            key: key_state_of(entry, env),
            models: model_entries(entry.get("models")),
            discovery: entry
                .get("discovery")
                .map(|value| value.as_mapping().is_some())
                .unwrap_or(false),
            overrides: override_entries(entry.get("modelOverrides")),
            oauth_shaping: !entry.contains_key("auth") && sends_anthropic(entry),
        });
    }
    Ok(out)
}

/// 文件里某个 provider 现有的 key 值（只给主进程内部拉取模型用，不经 IPC 返回）。
pub fn provider_key_value(text: Option<&str>, provider_id: &str) -> Option<String> {
    let text = text?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let root: Yaml = serde_yaml::from_str(text).ok()?;
    let value = root
        .as_mapping()?
        .get("providers")?
        .as_mapping()?
        .get(provider_id)?
        .as_mapping()?
        .get("apiKey")?;
    value
        .as_str()
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

fn validate_key(key: &KeyInput) -> Option<&'static str> {
    match key.kind {
        KeyKind::Literal => match key.value.as_deref() {
            Some(value) if is_valid_literal_key(value) => None,
            _ => Some("invalid-key"),
        },
        KeyKind::Env => {
            if !key.name.as_deref().map(is_valid_env_name).unwrap_or(false) {
                return Some("invalid-key");
            }
            if let Some(value) = key.value.as_deref() {
                if !value.is_empty() && !is_valid_literal_key(value) {
                    return Some("invalid-key");
                }
            }
            None
        }
        KeyKind::Keep | KeyKind::None => None,
    }
}

fn validate_input(input: &ProviderInput, mode: &str) -> Option<&'static str> {
    if !is_valid_provider_id(&input.id) {
        return Some("invalid-id");
    }
    if normalize_base_url(&input.base_url).is_none() {
        return Some("invalid-url");
    }
    if !is_known_api(&input.api) {
        return Some("invalid-api");
    }
    if let Some(code) = validate_key(&input.key) {
        return Some(code);
    }
    if input.key.kind == KeyKind::Keep && mode == "add" {
        return Some("invalid-key");
    }
    if input.models.len() > LIMIT_MODELS {
        return Some("invalid-models");
    }
    let mut seen = HashSet::new();
    for model in &input.models {
        if !is_valid_model_id(&model.id) || !seen.insert(model.id.clone()) {
            return Some("invalid-models");
        }
        if let Some(name) = &model.name {
            if !is_valid_model_name(name) {
                return Some("invalid-models");
            }
        }
    }
    None
}

fn override_map(
    models: &[OverrideInput],
    max: usize,
    taken: &HashSet<String>,
) -> Option<IndexMap<String, Meta>> {
    if models.len() > max {
        return None;
    }
    let mut wanted = IndexMap::new();
    for model in models {
        if !is_valid_model_id(&model.id)
            || wanted.contains_key(&model.id)
            || taken.contains(&model.id)
        {
            return None;
        }
        wanted.insert(model.id.clone(), model.meta.clone());
    }
    Some(wanted)
}

fn providers_map(doc: &mut Yaml) -> Result<&mut Mapping, &'static str> {
    if doc.is_null() {
        *doc = Yaml::Mapping(Mapping::new());
    }
    let Some(root) = doc.as_mapping_mut() else {
        return Err("unreadable-file");
    };
    let needs_create = match root.get("providers") {
        None => true,
        Some(value) => value.is_null(),
    };
    if needs_create {
        root.insert(
            Yaml::String("providers".into()),
            Yaml::Mapping(Mapping::new()),
        );
    }
    match root.get_mut("providers") {
        Some(Yaml::Mapping(map)) => Ok(map),
        _ => Err("unreadable-file"),
    }
}

fn insert_after(provider: &mut Mapping, after: &str, key: &str, value: Yaml) {
    let mut pairs: Vec<(Yaml, Yaml)> = provider
        .iter()
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    let position = pairs
        .iter()
        .position(|(existing, _)| existing.as_str() == Some(after));
    let pair = (Yaml::String(key.to_string()), value);
    match position {
        Some(index) => pairs.insert(index + 1, pair),
        None => pairs.push(pair),
    }
    let mut rebuilt = Mapping::new();
    for (key, value) in pairs {
        rebuilt.insert(key, value);
    }
    *provider = rebuilt;
}

fn set_auth(provider: &mut Mapping, value: &str) {
    if provider.contains_key("auth") {
        provider.insert("auth".into(), Yaml::String(value.to_string()));
        return;
    }
    insert_after(provider, "apiKey", "auth", Yaml::String(value.to_string()));
}

fn put_meta(provider: &mut Mapping, key: &str, value: Option<Yaml>) {
    match value {
        Some(value) => {
            provider.insert(key.into(), value);
        }
        None => {
            provider.remove(key);
        }
    }
}

fn apply_meta(node: &mut Mapping, meta: &Meta) {
    let current = meta_of(node);
    if meta.reasoning != current.reasoning {
        put_meta(node, "reasoning", meta.reasoning.map(Yaml::Bool));
    }
    if meta.images != current.images {
        match meta.images {
            None => {
                node.remove("input");
            }
            Some(images) => {
                let mut items = vec![Yaml::String("text".into())];
                if images {
                    items.push(Yaml::String("image".into()));
                }
                node.insert("input".into(), Yaml::Sequence(items));
            }
        }
    }
    if meta.context_window != current.context_window {
        put_meta(
            node,
            "contextWindow",
            meta.context_window.map(|value| Yaml::from(value)),
        );
    }
    if meta.max_tokens != current.max_tokens {
        put_meta(
            node,
            "maxTokens",
            meta.max_tokens.map(|value| Yaml::from(value)),
        );
    }
}

fn apply_kind(node: &mut Mapping, image: Option<bool>, api: &str) -> bool {
    let current = is_image_model(node);
    let Some(image) = image else {
        return true;
    };
    if image == current {
        return true;
    }
    if !image {
        if node.get("api").and_then(Yaml::as_str) == Some("openai-images") {
            node.remove("api");
        }
        if node.get("kind").and_then(Yaml::as_str) == Some("image") {
            node.remove("kind");
        }
        return true;
    }
    let Some((key, value)) = image_model_field(api) else {
        return false;
    };
    node.insert(key.into(), Yaml::String(value.into()));
    true
}

fn apply_models(provider: &mut Mapping, input: &ProviderInput) -> Result<(), &'static str> {
    let mut by_id: IndexMap<String, Yaml> = IndexMap::new();
    if let Some(sequence) = provider.get("models").and_then(Yaml::as_sequence) {
        for item in sequence {
            let Some(map) = item.as_mapping() else {
                continue;
            };
            let Some(id) = map.get("id").and_then(Yaml::as_str) else {
                continue;
            };
            by_id.insert(id.to_string(), item.clone());
        }
    }
    let mut next = Vec::new();
    for model in &input.models {
        let mut node = match by_id.shift_remove(&model.id) {
            Some(Yaml::Mapping(map)) => map,
            _ => Mapping::new(),
        };
        if !node.contains_key("id") {
            node.insert("id".into(), Yaml::String(model.id.clone()));
        }
        if let Some(name) = &model.name {
            node.insert("name".into(), Yaml::String(name.clone()));
        }
        if !apply_kind(&mut node, model.image, &input.api) {
            return Err("invalid-api");
        }
        apply_meta(&mut node, &model.meta);
        next.push(Yaml::Mapping(node));
    }
    if next.is_empty() {
        provider.remove("models");
    } else {
        provider.insert("models".into(), Yaml::Sequence(next));
    }
    Ok(())
}

fn apply_model_overrides(
    provider: &mut Mapping,
    wanted: &IndexMap<String, Meta>,
    prune: bool,
) -> bool {
    if wanted.is_empty() && !prune {
        return true;
    }
    if let Some(existing) = provider.get("modelOverrides") {
        if !existing.is_null() && !existing.is_mapping() {
            return false;
        }
    }
    let mut overrides = match provider.get("modelOverrides") {
        Some(Yaml::Mapping(map)) => map.clone(),
        _ => Mapping::new(),
    };
    for id in wanted.keys() {
        if let Some(value) = overrides.get(id.as_str()) {
            if !value.is_null() && !value.is_mapping() {
                return false;
            }
        }
    }
    if prune {
        let none = Meta::default();
        let mut emptied = Vec::new();
        for (key, value) in overrides.iter_mut() {
            let Some(id) = key.as_str() else {
                continue;
            };
            if wanted.contains_key(id) {
                continue;
            }
            if let Yaml::Mapping(map) = value {
                apply_meta(map, &none);
                if map.is_empty() {
                    emptied.push(key.clone());
                }
            }
        }
        for key in emptied {
            overrides.shift_remove(&key);
        }
    }
    for (id, meta) in wanted {
        let current = overrides.get(id.as_str()).and_then(|value| match value {
            Yaml::Mapping(map) => Some(map.clone()),
            _ => None,
        });
        let mut node = current.unwrap_or_default();
        apply_meta(&mut node, meta);
        if node.is_empty() {
            overrides.shift_remove(id.as_str());
        } else {
            overrides.insert(Yaml::String(id.clone()), Yaml::Mapping(node));
        }
    }
    if overrides.is_empty() {
        provider.remove("modelOverrides");
    } else {
        provider.insert("modelOverrides".into(), Yaml::Mapping(overrides));
    }
    true
}

fn render(doc: &Yaml, original: &str) -> String {
    if let Some(text) = splice_provider(doc, original) {
        return text;
    }
    let mut out = serde_yaml::to_string(doc).unwrap_or_default();
    if original.contains("\r\n") {
        out = out.replace('\n', "\r\n");
    }
    out
}

/// 只替换发生变化的 provider 块，保留文件其余部分的注释、空行和原始顺序。
/// 拼出来的文本必须能用 serde_yaml 解析回与 `doc` 相同的值，否则回退整体序列化。
fn splice_provider(doc: &Yaml, original: &str) -> Option<String> {
    if original.trim().is_empty() {
        return None;
    }
    let before: Yaml = serde_yaml::from_str(original).ok()?;
    if before == *doc {
        return Some(original.to_string());
    }
    let before_providers = providers_of(&before)?;
    let after_providers = providers_of(doc)?;
    let mut ids: Vec<String> = before_providers
        .keys()
        .chain(after_providers.keys())
        .filter_map(|key| key.as_str().map(str::to_string))
        .collect();
    ids.sort();
    ids.dedup();
    let mut changed: Option<(String, Option<Yaml>)> = None;
    for id in ids {
        let old = before_providers.get(id.as_str());
        let new = after_providers.get(id.as_str());
        if old != new {
            if changed.is_some() {
                return None;
            }
            changed = Some((id, new.cloned()));
        }
    }
    let (id, value) = changed?;
    let text = patch_provider_text(original, &id, value.as_ref())?;
    let parsed: Yaml = serde_yaml::from_str(&text).ok()?;
    (parsed == *doc).then_some(text)
}

fn providers_of(doc: &Yaml) -> Option<&Mapping> {
    doc.as_mapping()?.get("providers")?.as_mapping()
}

fn strip_eol(line: &str) -> &str {
    line.trim_end_matches(['\r', '\n'])
}

fn leading_spaces(line: &str) -> usize {
    line.len() - line.trim_start_matches(' ').len()
}

/// `  id:` / `  "id":` / `  'id':` 的键；不解析值。
fn yaml_key(line: &str) -> Option<&str> {
    let text = line.trim_start();
    let end = text.find(':')?;
    let key = text[..end].trim();
    let key = key.trim_matches(['"', '\'']);
    (!key.is_empty()).then_some(key)
}

fn serialized_provider(id: &str, value: &Yaml, indent: usize) -> Option<String> {
    let map = value.as_mapping()?;
    if map.is_empty() {
        return None;
    }
    let mut out = format!("{}{}:\n", " ".repeat(indent), id);
    for line in serde_yaml::to_string(value).ok()?.lines() {
        out.push_str(&" ".repeat(indent + 2));
        out.push_str(line);
        out.push('\n');
    }
    Some(out)
}

/// 注释锚点：同一 YAML 键；不比较缩进，因为序列化器可能把列表缩进改浅，值变了也能找回。
fn line_anchor(line: &str) -> Option<String> {
    let body = strip_eol(line);
    if body.trim().is_empty() || body.trim_start().starts_with('#') {
        return None;
    }
    let content = body.trim_start();
    yaml_key(content).map(str::to_string).or_else(|| {
        content
            .strip_prefix("- ")
            .map(|rest| format!("- {}", rest.trim()))
    })
}

/// serde_yaml 不保留注释。替换 provider 块时把原文里的整行注释和行尾注释按锚行搬回来：
/// 注释锚到下一行（没有下一行时锚到上一行），行尾注释按同一缩进层级的键匹配。
/// 匹配不到的注释统一放在块尾，至少不会丢。
fn merge_provider_comments(old_block: &str, new_block: &str) -> String {
    let old_lines: Vec<&str> = old_block.split_inclusive('\n').collect();
    let mut new_lines: Vec<String> = new_block
        .split_inclusive('\n')
        .map(str::to_string)
        .collect();
    if new_lines.is_empty() {
        return new_block.to_string();
    }
    let anchors: Vec<Option<String>> = new_lines.iter().map(|line| line_anchor(line)).collect();
    let mut comments: Vec<(usize, String)> = Vec::new();
    let mut pending: Vec<String> = Vec::new();
    for raw in old_lines.iter() {
        let body = strip_eol(raw);
        if body.trim().is_empty() {
            continue;
        }
        if body.trim_start().starts_with('#') {
            pending.push(body.to_string());
            continue;
        }
        if !pending.is_empty() {
            let anchor = line_anchor(body);
            let target = anchor.as_ref().and_then(|anchor| {
                anchors
                    .iter()
                    .position(|candidate| candidate.as_ref() == Some(anchor))
            });
            if let Some(target) = target {
                let mut at = target;
                for comment in pending.drain(..) {
                    comments.push((at, comment));
                    at += 1;
                }
            } else {
                comments.extend(pending.drain(..).map(|comment| (new_lines.len(), comment)));
            }
        }
        // 行尾注释：同一行在序列化后通常只剩值，按同一缩进层级的键找回。
        if let Some(hash) = body.find(" #") {
            let inline = body[hash..].to_string();
            let anchor = line_anchor(&body[..hash]);
            if let Some(target) = anchor.as_ref().and_then(|anchor| {
                anchors.iter().enumerate().find_map(|(index, candidate)| {
                    (candidate.as_ref() == Some(anchor) && !new_lines[index].contains(" #"))
                        .then_some(index)
                })
            }) {
                let line = &mut new_lines[target];
                let eol = if line.ends_with("\r\n") {
                    "\r\n"
                } else if line.ends_with('\n') {
                    "\n"
                } else {
                    ""
                };
                let trimmed = line.trim_end_matches(['\r', '\n']).to_string();
                *line = format!("{trimmed}{inline}{eol}");
            }
        }
    }
    if !pending.is_empty() {
        comments.extend(
            pending
                .into_iter()
                .map(|comment| (new_lines.len(), comment)),
        );
    }
    // 从后往前插，索引不受先前插入影响。
    comments.sort_by_key(|(index, _)| *index);
    for (index, comment) in comments.into_iter().rev() {
        let pos = index.min(new_lines.len());
        let eol = if new_lines
            .get(pos.saturating_sub(1))
            .is_some_and(|line| line.ends_with("\r\n"))
        {
            "\r\n"
        } else {
            "\n"
        };
        new_lines.insert(pos, format!("{comment}{eol}"));
    }
    new_lines.concat()
}

/// 在原文里替换 / 删除 / 插入一个 provider 块；只按行级缩进找块，流式写法或异常结构返回 None。
fn patch_provider_text(original: &str, id: &str, value: Option<&Yaml>) -> Option<String> {
    let lines: Vec<&str> = original.split_inclusive('\n').collect();
    let providers_line = lines
        .iter()
        .position(|line| strip_eol(line) == "providers:")?;
    let newline = if original.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };

    let mut indent = None;
    for line in lines.iter().skip(providers_line + 1) {
        let body = strip_eol(line);
        if body.trim().is_empty() {
            continue;
        }
        let spaces = leading_spaces(body);
        if spaces == 0 {
            break;
        }
        if body.trim_start().starts_with('#') {
            continue;
        }
        indent = Some(spaces);
        break;
    }
    let indent = indent.unwrap_or(2);

    let mut start = None;
    for (index, line) in lines.iter().enumerate().skip(providers_line + 1) {
        let body = strip_eol(line);
        if body.trim().is_empty() {
            continue;
        }
        let spaces = leading_spaces(body);
        if spaces == 0 {
            break;
        }
        if spaces == indent && yaml_key(body) == Some(id) {
            start = Some(index);
            break;
        }
    }

    let block_end = |start: usize| -> usize {
        let mut last = start;
        for (index, line) in lines.iter().enumerate().skip(start + 1) {
            let body = strip_eol(line);
            if body.trim().is_empty() {
                continue;
            }
            if leading_spaces(body) <= indent {
                break;
            }
            if !body.trim_start().starts_with('#') {
                last = index;
            }
        }
        last + 1
    };

    match (start, value) {
        (Some(start), Some(value)) => {
            let end = block_end(start);
            let old_block = lines[start..end].concat();
            let block =
                merge_provider_comments(&old_block, &serialized_provider(id, value, indent)?)
                    .replace('\n', newline);
            Some(format!(
                "{}{}{}",
                lines[..start].concat(),
                block,
                lines[end..].concat()
            ))
        }
        (Some(start), None) => {
            let end = block_end(start);
            Some(format!(
                "{}{}",
                lines[..start].concat(),
                lines[end..].concat()
            ))
        }
        (None, Some(value)) => {
            let mut insert_at = lines.len();
            for (index, line) in lines.iter().enumerate().skip(providers_line + 1) {
                let body = strip_eol(line);
                if body.trim().is_empty() {
                    continue;
                }
                if leading_spaces(body) == 0 {
                    insert_at = index;
                    break;
                }
            }
            let block = serialized_provider(id, value, indent)?.replace('\n', newline);
            let separator = if insert_at < lines.len() { newline } else { "" };
            Some(format!(
                "{}{}{}{}",
                lines[..insert_at].concat(),
                block,
                separator,
                lines[insert_at..].concat()
            ))
        }
        (None, None) => None,
    }
}

fn parse_document(text: Option<&str>) -> Result<Yaml, &'static str> {
    let source = text
        .map(|text| text.strip_prefix('\u{feff}').unwrap_or(text))
        .unwrap_or("");
    if source.trim().is_empty() {
        return Ok(Yaml::Null);
    }
    serde_yaml::from_str(source).map_err(|_| "unreadable-file")
}

/// 新增（add）或修改（edit）一个 provider。
pub fn apply_provider(
    text: Option<&str>,
    input: &ProviderInput,
    mode: &str,
) -> Result<String, &'static str> {
    if let Some(code) = validate_input(input, mode) {
        return Err(code);
    }
    let taken: HashSet<String> = input.models.iter().map(|model| model.id.clone()).collect();
    let overrides = match &input.overrides {
        None => IndexMap::new(),
        Some(models) => {
            override_map(models, LIMIT_DISCOVERED_OVERRIDES, &taken).ok_or("invalid-models")?
        }
    };
    let source = text
        .map(|text| text.strip_prefix('\u{feff}').unwrap_or(text))
        .unwrap_or("");
    let mut doc = parse_document(text)?;
    let providers = providers_map(&mut doc)?;
    let id_key = Yaml::String(input.id.clone());
    let existing = providers.contains_key(&id_key);
    if mode == "add" && existing {
        return Err("exists");
    }
    if mode == "edit" && !existing {
        return Err("not-found");
    }
    if !existing {
        providers.insert(id_key.clone(), Yaml::Mapping(Mapping::new()));
    }
    let provider_value = providers.get_mut(&id_key).ok_or("unreadable-file")?;
    let provider = match provider_value {
        Yaml::Mapping(map) => map,
        _ => return Err("unreadable-file"),
    };

    if input.discovery == Some(false) {
        provider.remove("discovery");
    } else if input.discovery == Some(true) && !provider.contains_key("discovery") {
        let discovery_type = default_discovery_type(&input.api).ok_or("invalid-api")?;
        let mut discovery = Mapping::new();
        discovery.insert("type".into(), Yaml::String(discovery_type.into()));
        provider.insert("discovery".into(), Yaml::Mapping(discovery));
    }
    if input.models.is_empty() && !provider.contains_key("discovery") {
        return Err("needs-model");
    }

    provider.insert(
        "baseUrl".into(),
        Yaml::String(normalize_base_url(&input.base_url).ok_or("invalid-url")?),
    );
    match input.key.kind {
        KeyKind::Literal => {
            provider.insert(
                "apiKey".into(),
                Yaml::String(input.key.value.clone().unwrap_or_default()),
            );
            if provider.get("auth").and_then(Yaml::as_str) == Some("none") {
                provider.remove("auth");
            }
        }
        KeyKind::Env => {
            provider.insert(
                "apiKey".into(),
                Yaml::String(input.key.name.clone().unwrap_or_default()),
            );
            if provider.get("auth").and_then(Yaml::as_str) == Some("none") {
                provider.remove("auth");
            }
        }
        KeyKind::None => {
            set_auth(provider, "none");
            provider.remove("apiKey");
        }
        KeyKind::Keep => {}
    }
    provider.insert("api".into(), Yaml::String(input.api.clone()));

    let listed_before: HashSet<String> = provider
        .get("models")
        .and_then(Yaml::as_sequence)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_mapping())
                .filter_map(|map| map.get("id").and_then(Yaml::as_str))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let mut overrides = overrides;
    if let Some(overrides_node) = provider.get("modelOverrides").and_then(Yaml::as_mapping) {
        for model in &input.models {
            if listed_before.contains(&model.id) {
                continue;
            }
            if overrides_node
                .get(model.id.as_str())
                .map(|value| value.is_mapping())
                .unwrap_or(false)
            {
                overrides.insert(model.id.clone(), Meta::default());
            }
        }
    }
    apply_models(provider, input)?;
    if !apply_model_overrides(provider, &overrides, false) {
        return Err("unreadable-file");
    }
    let auth = provider
        .get("auth")
        .and_then(Yaml::as_str)
        .map(str::to_string);
    if sends_anthropic(provider) {
        if auth.as_deref() != Some("none") && auth.as_deref() != Some("oauth") {
            set_auth(provider, "apiKey");
        }
    } else if auth.as_deref() == Some("apiKey") {
        provider.remove("auth");
    }
    Ok(render(&doc, source))
}

/// 删掉一个 provider；别的内容原样。
pub fn remove_provider(text: Option<&str>, id: &str) -> Result<String, &'static str> {
    if !is_valid_provider_id(id) {
        return Err("invalid-id");
    }
    let source = text
        .map(|text| text.strip_prefix('\u{feff}').unwrap_or(text))
        .unwrap_or("");
    let mut doc = parse_document(text)?;
    if doc.is_null() {
        return Err("not-found");
    }
    let Some(root) = doc.as_mapping_mut() else {
        return Err("unreadable-file");
    };
    let Some(providers) = root.get_mut("providers").and_then(Yaml::as_mapping_mut) else {
        return Err("not-found");
    };
    if providers.shift_remove(id).is_none() {
        return Err("not-found");
    }
    Ok(render(&doc, source))
}

/// 改一个只覆盖 omp 内置 provider 的条目（没有 models / discovery）。
pub fn apply_override(
    text: Option<&str>,
    id: &str,
    input: &OverrideProviderInput,
) -> Result<String, &'static str> {
    if !is_valid_provider_id(id) {
        return Err("invalid-id");
    }
    if let Some(key) = &input.key {
        if let Some(code) = validate_key(key) {
            return Err(code);
        }
    }
    let wanted =
        override_map(&input.models, LIMIT_MODELS, &HashSet::new()).ok_or("invalid-models")?;
    let source = text
        .map(|text| text.strip_prefix('\u{feff}').unwrap_or(text))
        .unwrap_or("");
    let mut doc = parse_document(text)?;
    if doc.is_null() {
        return Err("not-found");
    }
    let Some(root) = doc.as_mapping_mut() else {
        return Err("unreadable-file");
    };
    let Some(providers) = root.get_mut("providers").and_then(Yaml::as_mapping_mut) else {
        return Err("not-found");
    };
    if !providers.contains_key(id) {
        return Err("not-found");
    }
    let provider = match providers.get_mut(id) {
        Some(Yaml::Mapping(map)) => map,
        _ => return Err("unreadable-file"),
    };
    match &input.key {
        None => {
            provider.remove("apiKey");
        }
        Some(key) => match key.kind {
            KeyKind::Keep => {}
            KeyKind::Literal => {
                provider.insert(
                    "apiKey".into(),
                    Yaml::String(key.value.clone().unwrap_or_default()),
                );
                if provider.get("auth").and_then(Yaml::as_str) == Some("none") {
                    provider.remove("auth");
                }
            }
            KeyKind::Env => {
                provider.insert(
                    "apiKey".into(),
                    Yaml::String(key.name.clone().unwrap_or_default()),
                );
                if provider.get("auth").and_then(Yaml::as_str) == Some("none") {
                    provider.remove("auth");
                }
            }
            KeyKind::None => {}
        },
    }
    if !apply_model_overrides(provider, &wanted, true) {
        return Err("unreadable-file");
    }
    if provider.is_empty() {
        providers.shift_remove(id);
    }
    Ok(render(&doc, source))
}

struct Located {
    file: PathBuf,
    text: Option<String>,
    legacy_json: bool,
}

fn read_if_exists(file: &Path) -> Result<Option<String>, String> {
    match std::fs::read_to_string(file) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.to_string()),
    }
}

/// models.yml 优先于 models.yaml；都没有时落在 models.yml。
fn locate(agent_dir: &Path) -> Result<Located, String> {
    let yml = agent_dir.join("models.yml");
    if let Some(text) = read_if_exists(&yml)? {
        return Ok(Located {
            file: yml,
            text: Some(text),
            legacy_json: false,
        });
    }
    let yaml = agent_dir.join("models.yaml");
    if let Some(text) = read_if_exists(&yaml)? {
        return Ok(Located {
            file: yaml,
            text: Some(text),
            legacy_json: false,
        });
    }
    let legacy_json = read_if_exists(&agent_dir.join("models.json"))?.is_some();
    Ok(Located {
        file: yml,
        text: None,
        legacy_json,
    })
}

fn fail(code: &str) -> Value {
    json!({ "ok": false, "code": code })
}

fn ok_outcome(shadowed: Option<&str>) -> Value {
    match shadowed {
        Some(name) => json!({ "ok": true, "envShadowed": name }),
        None => json!({ "ok": true }),
    }
}

fn unused_env_name(before: Option<&ProviderInfo>, after: &[ProviderInfo]) -> Option<String> {
    let before = before?;
    let (name, source) = match &before.key {
        KeyState::Env { name, source } => (name, source),
        _ => return None,
    };
    if source != "env-file" || is_provider_key_env(name) {
        return None;
    }
    let still_used = after.iter().any(|provider| match &provider.key {
        KeyState::Env { name: other, .. } => other == name,
        _ => false,
    });
    if still_used {
        None
    } else {
        Some(name.clone())
    }
}

pub(super) fn write_queue() -> &'static Mutex<()> {
    static QUEUE: OnceLock<Mutex<()>> = OnceLock::new();
    QUEUE.get_or_init(|| Mutex::new(()))
}

fn mutate<F>(
    agent_dir: &Path,
    id: &str,
    edit: F,
    env_write: Option<(String, String)>,
) -> Result<Value, String>
where
    F: FnOnce(Option<&str>) -> Result<String, &'static str>,
{
    let _guard = write_queue().lock();
    let located = locate(agent_dir)?;
    if located.legacy_json {
        return Ok(fail("legacy-json"));
    }
    let result = match edit(located.text.as_deref()) {
        Ok(text) => text,
        Err(code) => return Ok(fail(code)),
    };
    let env_text = read_env_text(agent_dir)?;
    let mut next_env = env_text.clone();
    if let Some((name, value)) = &env_write {
        match set_env_line(next_env.as_deref(), name, value) {
            Ok(text) => next_env = Some(text),
            Err(()) => return Ok(fail("unsafe-env")),
        }
    }
    let before = parse_providers(
        located.text.as_deref(),
        &EnvValues::parse(env_text.as_deref()),
    );
    let after = parse_providers(Some(&result), &EnvValues::parse(next_env.as_deref()));
    let unused = match (&before, &after) {
        (Ok(before), Ok(after)) => {
            unused_env_name(before.iter().find(|provider| provider.id == id), after)
        }
        _ => None,
    };
    if let (Some(name), Some(text)) = (unused.as_deref(), next_env.as_deref()) {
        match remove_env_line(text, name) {
            Ok(removed) => next_env = Some(removed),
            Err(()) => log::info!(
                "custom provider {id}: left unused {name} in .env (not a single-line entry)"
            ),
        }
    }
    if next_env != env_text {
        if let Some(text) = &next_env {
            let file = env_file_path(agent_dir);
            if env_text.is_some() {
                // 备份失败必须阻止写入：覆盖掉唯一一份 .env 比这次编辑失败严重得多。
                std::fs::copy(&file, backup_path(&file))
                    .map_err(|error| format!("backing up {} failed: {error}", file.display()))?;
            }
            crate::settings::write_text_atomic(&file, text).map_err(|error| error.to_string())?;
            log::info!("custom provider {id}: .env updated");
        }
    }
    if located.text.is_some() {
        std::fs::copy(&located.file, backup_path(&located.file))
            .map_err(|error| format!("backing up {} failed: {error}", located.file.display()))?;
    }
    crate::settings::write_text_atomic(&located.file, &result)
        .map_err(|error| error.to_string())?;
    let shadowed = env_write
        .as_ref()
        .filter(|(name, _)| env_source(next_env.as_deref(), name) == "system")
        .map(|(name, _)| name.as_str());
    Ok(ok_outcome(shadowed))
}

fn backup_path(file: &Path) -> PathBuf {
    let mut name = file
        .file_name()
        .map(|name| name.to_os_string())
        .unwrap_or_default();
    name.push(".bak");
    file.with_file_name(name)
}

pub fn read_models_file(agent_dir: &Path) -> Result<Value, String> {
    let located = locate(agent_dir)?;
    let env = EnvValues::parse(read_env_text(agent_dir)?.as_deref());
    let providers = parse_providers(located.text.as_deref(), &env).map_err(|_| {
        format!(
            "models file is not readable YAML: {}",
            located
                .file
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default()
        )
    })?;
    Ok(json!({
        "path": located.file.to_string_lossy(),
        "exists": located.text.is_some(),
        "providers": providers,
    }))
}

pub fn save_custom_provider(
    agent_dir: &Path,
    input: ProviderInput,
    mode: &str,
) -> Result<Value, String> {
    let env_write = env_write_of(Some(&input.key));
    let id = input.id.clone();
    mutate(
        agent_dir,
        &id,
        |text| apply_provider(text, &input, mode),
        env_write,
    )
}

pub fn delete_custom_provider(agent_dir: &Path, id: &str) -> Result<Value, String> {
    mutate(agent_dir, id, |text| remove_provider(text, id), None)
}

pub fn save_provider_override(
    agent_dir: &Path,
    id: &str,
    input: &OverrideProviderInput,
) -> Result<Value, String> {
    let env_write = input.key.as_ref().and_then(|key| env_write_of(Some(key)));
    mutate(
        agent_dir,
        id,
        |text| apply_override(text, id, input),
        env_write,
    )
}

fn env_write_of(key: Option<&KeyInput>) -> Option<(String, String)> {
    let key = key?;
    if key.kind != KeyKind::Env {
        return None;
    }
    let name = key.name.clone()?;
    let value = key.value.clone()?;
    if value.is_empty() {
        None
    } else {
        Some((name, value))
    }
}

pub fn read_provider_key(agent_dir: &Path, provider_id: &str) -> Result<Option<String>, String> {
    let located = locate(agent_dir)?;
    Ok(provider_key_value(located.text.as_deref(), provider_id))
}

fn open_target(target: &Path) -> Result<(), String> {
    if !target.exists() {
        return Err("the omp agent directory does not exist yet".into());
    }
    open::that(target).map_err(|error| error.to_string())
}

pub fn handle_list(state: &AppState) -> Result<Value, String> {
    read_models_file(&agent_dir(state))
}

pub fn handle_save(state: &AppState, args: &[Value]) -> Result<Value, String> {
    let mode = arg_one_of(
        args.first().unwrap_or(&Value::Null),
        "mode",
        &["add", "edit"],
    )?;
    let input = parse_provider_input(args.get(1).unwrap_or(&Value::Null))?;
    let outcome = save_custom_provider(&agent_dir(state), input, &mode)?;
    log::info!("custom provider {mode}: {}", outcome_status(&outcome));
    Ok(outcome)
}

pub fn handle_delete(state: &AppState, args: &[Value]) -> Result<Value, String> {
    let provider_id = arg_string(
        args.first().unwrap_or(&Value::Null),
        "providerId",
        200,
        false,
    )?;
    let outcome = delete_custom_provider(&agent_dir(state), &provider_id)?;
    log::info!("custom provider delete: {}", outcome_status(&outcome));
    Ok(outcome)
}

pub fn handle_save_override(state: &AppState, args: &[Value]) -> Result<Value, String> {
    let provider_id = arg_string(
        args.first().unwrap_or(&Value::Null),
        "providerId",
        200,
        false,
    )?;
    let input = parse_override_input(args.get(1).unwrap_or(&Value::Null))?;
    let outcome = save_provider_override(&agent_dir(state), &provider_id, &input)?;
    log::info!("custom provider override: {}", outcome_status(&outcome));
    Ok(outcome)
}

fn outcome_status(outcome: &Value) -> String {
    if outcome.get("ok").and_then(Value::as_bool) == Some(true) {
        "saved".into()
    } else {
        outcome
            .get("code")
            .and_then(Value::as_str)
            .unwrap_or("failed")
            .to_string()
    }
}

pub fn handle_open_models(state: &AppState) -> Result<Value, String> {
    let info = read_models_file(&agent_dir(state))?;
    let path = info
        .get("path")
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .unwrap_or_default();
    let exists = info.get("exists").and_then(Value::as_bool).unwrap_or(false);
    let target = if exists {
        path
    } else {
        path.parent().map(Path::to_path_buf).unwrap_or(path)
    };
    open_target(&target)?;
    Ok(Value::Null)
}

pub fn handle_open_env(state: &AppState) -> Result<Value, String> {
    let file = env_file_path(&agent_dir(state));
    let target = if file.exists() {
        file
    } else {
        file.parent().map(Path::to_path_buf).unwrap_or(file)
    };
    open_target(&target)?;
    Ok(Value::Null)
}

pub fn handle_env_key_source(state: &AppState, args: &[Value]) -> Result<Value, String> {
    let name = arg_string(
        args.first().unwrap_or(&Value::Null),
        "name",
        LIMIT_ENV_NAME,
        true,
    )?;
    if !is_valid_env_name(&name) {
        return Ok(json!("missing"));
    }
    let text = read_env_text(&agent_dir(state))?;
    Ok(json!(env_source(text.as_deref(), &name)))
}

fn parse_meta(record: &serde_json::Map<String, Value>) -> Result<Meta, String> {
    let nullable_bool = |key: &str| -> Result<Option<bool>, String> {
        match record.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(value) => Ok(Some(arg_bool(value, &format!("model.{key}"))?)),
        }
    };
    let nullable_tokens = |key: &str| -> Result<Option<i64>, String> {
        match record.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(value) => Ok(Some(arg_integer(
                value,
                &format!("model.{key}"),
                1,
                LIMIT_TOKENS,
            )?)),
        }
    };
    Ok(Meta {
        reasoning: nullable_bool("reasoning")?,
        images: nullable_bool("images")?,
        context_window: nullable_tokens("contextWindow")?,
        max_tokens: nullable_tokens("maxTokens")?,
    })
}

fn parse_models(value: &Value, max: usize) -> Result<Vec<&serde_json::Map<String, Value>>, String> {
    let items = arg_array(value, "models")?;
    if items.len() > max {
        return Err("models 必须是数组".into());
    }
    items.iter().map(|item| arg_record(item, "model")).collect()
}

fn parse_overrides(value: &Value, max: usize) -> Result<Vec<OverrideInput>, String> {
    parse_models(value, max)?
        .into_iter()
        .map(|model| {
            Ok(OverrideInput {
                id: arg_string(
                    model.get("id").unwrap_or(&Value::Null),
                    "model.id",
                    1000,
                    true,
                )?,
                meta: parse_meta(model)?,
            })
        })
        .collect()
}

pub fn parse_key(value: &Value) -> Result<KeyInput, String> {
    let record = arg_record(value, "key")?;
    let kind = arg_one_of(
        record.get("kind").unwrap_or(&Value::Null),
        "key.kind",
        &["keep", "none", "literal", "env"],
    )?;
    match kind.as_str() {
        "literal" => Ok(KeyInput {
            kind: KeyKind::Literal,
            value: Some(arg_string(
                record.get("value").unwrap_or(&Value::Null),
                "key.value",
                4096,
                true,
            )?),
            name: None,
        }),
        "env" => {
            let name = arg_string(
                record.get("name").unwrap_or(&Value::Null),
                "key.name",
                128,
                true,
            )?;
            let value = match record.get("value") {
                None => None,
                Some(value) => Some(arg_string(value, "key.value", 4096, true)?),
            };
            Ok(KeyInput {
                kind: KeyKind::Env,
                value,
                name: Some(name),
            })
        }
        "none" => Ok(KeyInput {
            kind: KeyKind::None,
            value: None,
            name: None,
        }),
        _ => Ok(KeyInput {
            kind: KeyKind::Keep,
            value: None,
            name: None,
        }),
    }
}

pub fn parse_provider_input(value: &Value) -> Result<ProviderInput, String> {
    let record = arg_record(value, "input")?;
    let models = parse_models(record.get("models").unwrap_or(&Value::Null), 1000)?
        .into_iter()
        .map(|model| {
            Ok(ModelInput {
                id: arg_string(
                    model.get("id").unwrap_or(&Value::Null),
                    "model.id",
                    1000,
                    true,
                )?,
                name: match model.get("name") {
                    None => None,
                    Some(value) => Some(arg_string(value, "model.name", 1000, true)?),
                },
                meta: parse_meta(model)?,
                image: match model.get("image") {
                    None | Some(Value::Null) => None,
                    Some(value) => Some(arg_bool(value, "model.image")?),
                },
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    let discovery = match record.get("discovery") {
        None => None,
        Some(value) => Some(arg_bool(value, "discovery")?),
    };
    let overrides = match record.get("overrides") {
        None => None,
        Some(value) => Some(parse_overrides(value, LIMIT_DISCOVERED_OVERRIDES)?),
    };
    Ok(ProviderInput {
        id: arg_string(record.get("id").unwrap_or(&Value::Null), "id", 200, true)?,
        base_url: arg_string(
            record.get("baseUrl").unwrap_or(&Value::Null),
            "baseUrl",
            4096,
            true,
        )?,
        api: arg_string(record.get("api").unwrap_or(&Value::Null), "api", 100, true)?,
        key: parse_key(record.get("key").unwrap_or(&Value::Null))?,
        models,
        discovery,
        overrides,
    })
}

fn parse_override_key(value: &Value) -> Result<Option<KeyInput>, String> {
    if value.is_null() {
        return Ok(None);
    }
    let key = parse_key(value)?;
    if key.kind == KeyKind::None {
        return Err("key.kind must be keep, literal or env".into());
    }
    Ok(Some(key))
}

pub fn parse_override_input(value: &Value) -> Result<OverrideProviderInput, String> {
    let record = arg_record(value, "input")?;
    Ok(OverrideProviderInput {
        key: parse_override_key(record.get("key").unwrap_or(&Value::Null))?,
        models: parse_overrides(record.get("models").unwrap_or(&Value::Null), 1000)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(text: &str) -> EnvValues {
        EnvValues::parse(Some(text))
    }

    fn provider_input(id: &str) -> ProviderInput {
        ProviderInput {
            id: id.into(),
            base_url: "https://api.example.com/v1/".into(),
            api: "openai-completions".into(),
            key: KeyInput {
                kind: KeyKind::Literal,
                value: Some("sk-test".into()),
                name: None,
            },
            models: vec![ModelInput {
                id: "gpt-x".into(),
                name: Some("GPT X".into()),
                meta: Meta {
                    reasoning: Some(true),
                    images: Some(true),
                    context_window: Some(128000),
                    max_tokens: None,
                },
                image: None,
            }],
            discovery: None,
            overrides: None,
        }
    }

    #[test]
    fn validates_ids_urls_and_keys() {
        assert!(is_valid_provider_id("my-proxy"));
        assert!(!is_valid_provider_id("__proto__"));
        assert!(!is_valid_provider_id("-x"));
        assert_eq!(
            normalize_base_url("https://api.example.com/v1/"),
            Some("https://api.example.com/v1".into())
        );
        assert!(normalize_base_url("ftp://x").is_none());
        assert!(normalize_base_url("https://user:pass@x").is_none());
        assert!(is_valid_literal_key("sk-1"));
        assert!(!is_valid_literal_key("!echo hi"));
        assert!(is_valid_env_name("MY_KEY"));
        assert!(!is_valid_env_name("1KEY"));
    }

    #[test]
    fn reads_providers_without_exposing_keys() {
        let text = r#"
providers:
  my:
    baseUrl: https://x/v1
    api: openai-completions
    apiKey: sk-secret
    models:
      - id: m1
        name: M1
        reasoning: true
        input: [text, image]
        contextWindow: 1000
    modelOverrides:
      m2:
        name: keep
      m3:
        reasoning: false
"#;
        let providers = parse_providers(Some(text), &env("")).expect("providers");
        assert_eq!(providers.len(), 1);
        let provider = &providers[0];
        assert_eq!(provider.id, "my");
        assert!(matches!(provider.key, KeyState::Literal));
        assert_eq!(provider.models[0].id, "m1");
        assert_eq!(provider.models[0].reasoning, Some(true));
        assert_eq!(provider.models[0].images, Some(true));
        assert_eq!(provider.models[0].context_window, Some(1000));
        assert_eq!(provider.overrides.len(), 1);
        assert_eq!(provider.overrides[0].id, "m3");
        assert!(!provider.oauth_shaping);
        let json = serde_json::to_string(provider).unwrap();
        assert!(!json.contains("sk-secret"));
    }

    #[test]
    fn env_keys_and_command_keys() {
        let text = "providers:\n  a:\n    apiKey: MY_KEY\n  b:\n    apiKey: \"!cmd\"\n  c:\n    apiKey: MixedKey\n";
        let providers = parse_providers(Some(text), &env("MY_KEY=1")).expect("providers");
        assert!(
            matches!(&providers[0].key, KeyState::Env { name, source } if name == "MY_KEY" && source == "env-file")
        );
        assert!(matches!(&providers[1].key, KeyState::Command));
        assert!(matches!(&providers[2].key, KeyState::Literal));
    }

    #[test]
    fn adds_provider_and_preserves_other_content() {
        let original = "# comment\nproviders:\n  other:\n    baseUrl: https://o/v1\n    api: openai-completions\n    models:\n      - id: o1\n";
        let input = provider_input("mine");
        let text = apply_provider(Some(original), &input, "add").expect("apply");
        assert!(text.contains("other:"));
        let providers = parse_providers(Some(&text), &env("")).expect("parse");
        let mine = providers
            .iter()
            .find(|provider| provider.id == "mine")
            .unwrap();
        assert_eq!(mine.base_url.as_deref(), Some("https://api.example.com/v1"));
        assert_eq!(mine.models[0].id, "gpt-x");
        assert_eq!(mine.models[0].name.as_deref(), Some("GPT X"));
        assert!(matches!(mine.key, KeyState::Literal));
    }

    #[test]
    fn add_requires_model_or_discovery() {
        let mut input = provider_input("mine");
        input.models.clear();
        assert_eq!(apply_provider(None, &input, "add"), Err("needs-model"));
        input.discovery = Some(true);
        let text = apply_provider(None, &input, "add").expect("apply");
        assert!(text.contains("discovery:"));
        assert!(text.contains("openai-models-list"));
    }

    #[test]
    fn anthropic_entries_get_auth_apikey() {
        let mut input = provider_input("proxy");
        input.api = "anthropic-messages".into();
        let text = apply_provider(None, &input, "add").expect("apply");
        assert!(text.contains("auth: apiKey"));
        let providers = parse_providers(Some(&text), &env("")).expect("parse");
        assert!(!providers[0].oauth_shaping);
    }

    #[test]
    fn keeps_existing_auth_none() {
        let original = "providers:\n  p:\n    baseUrl: https://x/v1\n    api: anthropic-messages\n    auth: none\n    apiKey: sk\n    models:\n      - id: m\n";
        let mut input = provider_input("p");
        input.api = "anthropic-messages".into();
        input.key = KeyInput {
            kind: KeyKind::None,
            value: None,
            name: None,
        };
        let text = apply_provider(Some(original), &input, "edit").expect("apply");
        assert!(text.contains("auth: none"));
        assert!(!text.contains("apiKey:"));
    }

    #[test]
    fn model_meta_only_changes_differences() {
        let original = "providers:\n  p:\n    baseUrl: https://x/v1\n    api: openai-completions\n    models:\n      - id: m\n        input: [ text, image ]\n        reasoning: true\n";
        let mut input = provider_input("p");
        input.models = vec![ModelInput {
            id: "m".into(),
            name: None,
            meta: Meta {
                reasoning: Some(true),
                images: Some(true),
                context_window: Some(2000),
                max_tokens: None,
            },
            image: None,
        }];
        let text = apply_provider(Some(original), &input, "edit").expect("apply");
        assert!(text.contains("image"));
        assert!(text.contains("contextWindow: 2000"));
    }

    #[test]
    fn image_model_uses_runner_api() {
        let mut input = provider_input("p");
        input.models[0].image = Some(true);
        let text = apply_provider(None, &input, "add").expect("apply");
        assert!(text.contains("api: openai-images"));
        let providers = parse_providers(Some(&text), &env("")).expect("parse");
        assert!(providers[0].models[0].image);
        let mut back = input.clone();
        back.models[0].image = Some(false);
        let text = apply_provider(Some(&text), &back, "edit").expect("apply");
        assert!(!text.contains("openai-images"));
    }

    #[test]
    fn removes_provider_and_override_entries() {
        let text = "providers:\n  a:\n    baseUrl: https://a/v1\n  b:\n    baseUrl: https://b/v1\n";
        let text = remove_provider(Some(text), "a").expect("remove");
        assert!(!text.contains("a:"));
        assert!(text.contains("b:"));
        assert_eq!(remove_provider(Some(&text), "a"), Err("not-found"));
    }

    #[test]
    fn override_prunes_meta_and_keeps_other_keys() {
        let original = "providers:\n  anthropic:\n    modelOverrides:\n      claude:\n        name: Claude\n        reasoning: false\n        contextWindow: 100\n";
        let input = OverrideProviderInput {
            key: None,
            models: vec![OverrideInput {
                id: "claude".into(),
                meta: Meta {
                    reasoning: Some(true),
                    images: None,
                    context_window: None,
                    max_tokens: None,
                },
            }],
        };
        let text = apply_override(Some(original), "anthropic", &input).expect("apply");
        assert!(text.contains("name: Claude"));
        assert!(text.contains("reasoning: true"));
        assert!(!text.contains("contextWindow"));
    }

    #[test]
    fn legacy_json_blocks_writes() {
        let dir = std::env::temp_dir().join(format!("omp-models-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("models.json"), "{}").unwrap();
        let outcome = delete_custom_provider(&dir, "x").expect("mutate");
        assert_eq!(outcome["code"], json!("legacy-json"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn round_trips_models_yml_and_writes_bak() {
        let dir = std::env::temp_dir().join(format!("omp-models-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let input = provider_input("mine");
        let first = save_custom_provider(&dir, input, "add").expect("save");
        assert_eq!(first["ok"], json!(true));
        assert!(dir.join("models.yml").is_file());
        let info = read_models_file(&dir).expect("read");
        assert_eq!(info["exists"], json!(true));
        assert_eq!(info["providers"][0]["id"], json!("mine"));
        assert!(!info.to_string().contains("sk-test"));
        let second = save_custom_provider(&dir, provider_input("mine"), "edit").expect("edit");
        assert_eq!(second["ok"], json!(true));
        assert!(dir.join("models.yml.bak").is_file());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn keeps_comments_outside_the_edited_provider() {
        let original = "# top\nproviders:\n  a:\n    baseUrl: https://a/v1 # a\n  # keep\n  b:\n    baseUrl: https://b/v1\n# tail\n";
        let text = remove_provider(Some(original), "a").expect("remove");
        assert!(text.contains("# top"));
        assert!(text.contains("# keep"));
        assert!(text.contains("# tail"));
        assert!(text.contains("b:"));
        assert!(!text.contains("https://a/v1"));
        let parsed: Yaml = serde_yaml::from_str(&text).unwrap();
        let providers = parsed["providers"].as_mapping().unwrap();
        assert!(providers.contains_key(&Yaml::String("b".into())));
        assert!(!providers.contains_key(&Yaml::String("a".into())));
    }

    #[test]
    fn keeps_comments_when_editing_a_provider() {
        let original = "# file\nproviders:\n  # mine\n  mine:\n    baseUrl: https://a/v1\n  other:\n    baseUrl: https://b/v1\n# end\n";
        let mut input = provider_input("mine");
        input.base_url = "https://a/v2".into();
        let text = apply_provider(Some(original), &input, "edit").expect("edit");
        assert!(text.contains("# file"));
        assert!(text.contains("# mine"));
        assert!(text.contains("# end"));
        assert!(text.contains("https://a/v2"));
        assert!(text.contains("other:"));
        let parsed: Yaml = serde_yaml::from_str(&text).unwrap();
        assert_eq!(
            parsed["providers"]["mine"]["baseUrl"].as_str(),
            Some("https://a/v2")
        );
        assert!(parsed["providers"]
            .as_mapping()
            .unwrap()
            .contains_key(&Yaml::String("other".into())));
    }

    #[test]
    fn keeps_comments_inside_the_edited_provider() {
        let original = "providers:\n  mine:\n    # base comment\n    baseUrl: https://a/v1 # inline base\n    models:\n      # model comment\n      - id: m\n        name: M # inline name\n";
        let mut input = provider_input("mine");
        input.base_url = "https://a/v2".into();
        input.models[0].id = "m".into();
        input.models[0].name = Some("M2".into());
        let text = apply_provider(Some(original), &input, "edit").expect("edit");
        for comment in [
            "# base comment",
            "# inline base",
            "# model comment",
            "# inline name",
        ] {
            assert!(text.contains(comment), "missing {comment}: {text}");
        }
        let parsed: Yaml = serde_yaml::from_str(&text).unwrap();
        assert_eq!(
            parsed["providers"]["mine"]["baseUrl"].as_str(),
            Some("https://a/v2")
        );
        assert_eq!(
            parsed["providers"]["mine"]["models"][0]["name"].as_str(),
            Some("M2")
        );
    }

    #[test]
    fn keeps_comments_when_adding_a_provider() {
        let original = "# head\nproviders:\n  a:\n    baseUrl: https://a/v1\n\n# section\nmodelRoles:\n  default: a\n";
        let text = apply_provider(Some(original), &provider_input("b"), "add").expect("add");
        assert!(text.contains("# head"));
        assert!(text.contains("# section"));
        assert!(text.contains("b:"));
        let parsed: Yaml = serde_yaml::from_str(&text).unwrap();
        assert!(parsed["providers"]
            .as_mapping()
            .unwrap()
            .contains_key(&Yaml::String("b".into())));
        assert_eq!(parsed["modelRoles"]["default"].as_str(), Some("a"));
    }

    #[test]
    fn preserves_crlf_when_splicing() {
        let original = "providers:\r\n  a:\r\n    baseUrl: https://a/v1\r\n  b:\r\n    baseUrl: https://b/v1\r\n";
        let text = remove_provider(Some(original), "a").expect("remove");
        assert!(text.contains("\r\n  b:"));
        assert!(!text.contains("https://a/v1"));
        let parsed: Yaml = serde_yaml::from_str(&text).unwrap();
        assert!(parsed["providers"]
            .as_mapping()
            .unwrap()
            .contains_key(&Yaml::String("b".into())));
    }

    #[test]
    fn falls_back_for_flow_style_but_stays_valid() {
        let original = "providers: {a: {baseUrl: 'https://a/v1'}}\n";
        let text = remove_provider(Some(original), "a").expect("remove");
        let parsed: Yaml = serde_yaml::from_str(&text).unwrap();
        assert!(parsed["providers"].as_mapping().unwrap().is_empty());
    }
}
