// omp agent 目录的 `.env`（omp 启动时读进进程环境）：自定义 provider 的 `apiKey: 变量名` 引用的 key 写在这里。
// 只改一个变量的那一行（新增追加到末尾，删除删掉它的行），注释、空行、别的变量、`export` 前缀、CRLF、BOM 原样；
// 改完重新解析核对别的变量一个没变、这个变量就是要写的值，对不上（比如原来是跨行的引号值）就不写。
use std::path::{Path, PathBuf};
use std::time::Duration;

use indexmap::IndexMap;

use crate::state::AppState;

pub fn env_file_path(agent_dir: &Path) -> PathBuf {
    agent_dir.join(".env")
}

/// `.env` 的原文；不存在时 None。
pub fn read_env_text(agent_dir: &Path) -> Result<Option<String>, String> {
    match std::fs::read_to_string(env_file_path(agent_dir)) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.to_string()),
    }
}

fn strip_bom(text: &str) -> &str {
    text.strip_prefix('\u{feff}').unwrap_or(text)
}

/// `.env` 解析出的变量（和 omp 用的 dotenv 语法一致：`export`、单双引号、反引号、跨行引号值、行内注释）。
#[derive(Clone, Debug, Default)]
pub struct EnvValues {
    values: IndexMap<String, String>,
}

impl EnvValues {
    pub fn parse(text: Option<&str>) -> Self {
        let mut values = IndexMap::new();
        let Some(text) = text else {
            return Self { values };
        };
        let source = strip_bom(text);
        let chars: Vec<char> = source.chars().collect();
        let mut index = 0usize;
        let len = chars.len();
        while index < len {
            while index < len && chars[index].is_whitespace() {
                index += 1;
            }
            if index >= len {
                break;
            }
            if chars[index] == '#' {
                while index < len && chars[index] != '\n' {
                    index += 1;
                }
                continue;
            }
            if index + 6 <= len
                && chars[index..index + 6] == ['e', 'x', 'p', 'o', 'r', 't']
                && chars
                    .get(index + 6)
                    .map(|ch| ch.is_whitespace())
                    .unwrap_or(false)
            {
                index += 6;
                while index < len && (chars[index] == ' ' || chars[index] == '\t') {
                    index += 1;
                }
            }
            let key_start = index;
            while index < len && (chars[index].is_ascii_alphanumeric() || chars[index] == '_') {
                index += 1;
            }
            if index == key_start
                || !(chars[key_start].is_ascii_alphabetic() || chars[key_start] == '_')
            {
                while index < len && chars[index] != '\n' {
                    index += 1;
                }
                continue;
            }
            let key: String = chars[key_start..index].iter().copied().collect();
            while index < len && (chars[index] == ' ' || chars[index] == '\t') {
                index += 1;
            }
            if index >= len || chars[index] != '=' {
                while index < len && chars[index] != '\n' {
                    index += 1;
                }
                continue;
            }
            index += 1;
            while index < len && (chars[index] == ' ' || chars[index] == '\t') {
                index += 1;
            }
            let mut value = String::new();
            if index < len && matches!(chars[index], '"' | '\'' | '`') {
                let quote = chars[index];
                index += 1;
                while index < len {
                    let ch = chars[index];
                    if ch == '\\' && quote != '\'' {
                        index += 1;
                        if index < len {
                            let escaped = chars[index];
                            value.push(match escaped {
                                'n' => '\n',
                                'r' => '\r',
                                't' => '\t',
                                other => other,
                            });
                            index += 1;
                        }
                        continue;
                    }
                    if ch == quote {
                        index += 1;
                        break;
                    }
                    value.push(ch);
                    index += 1;
                }
            } else {
                while index < len && chars[index] != '\n' && chars[index] != '\r' {
                    value.push(chars[index]);
                    index += 1;
                }
                if let Some(cut) = value.find(" #").or_else(|| value.find("\t#")) {
                    value.truncate(cut);
                }
                value = value.trim().to_string();
            }
            values.insert(key, value);
        }
        Self { values }
    }

    pub fn get(&self, name: &str) -> Option<&str> {
        self.values.get(name).map(String::as_str)
    }

    pub fn values(&self) -> &IndexMap<String, String> {
        &self.values
    }

    /// 变量名的值从哪来：进程里非空的变量优先，其次 `.env`；空值不算设置。
    pub fn source(&self, name: &str) -> &'static str {
        if std::env::var(name)
            .map(|value| !value.is_empty())
            .unwrap_or(false)
        {
            return "system";
        }
        match self.get(name) {
            Some(value) if !value.is_empty() => "env-file",
            _ => "missing",
        }
    }
}

/// 一个变量名设在哪（只回答位置，不回值）。
pub fn env_source(text: Option<&str>, name: &str) -> &'static str {
    EnvValues::parse(text).source(name)
}

fn line_matches(line: &str, name: &str) -> bool {
    let mut rest = line.trim_start();
    if let Some(after) = rest.strip_prefix("export") {
        if after.starts_with(|ch: char| ch.is_whitespace()) {
            rest = after.trim_start();
        }
    }
    let Some(after) = rest.strip_prefix(name) else {
        return false;
    };
    let after = after.trim_start_matches([' ', '\t']);
    after.starts_with('=')
}

/// 这一行的值以引号开头、同一行里没有收尾的引号：值跨到后面几行，只改这一行会留下半截。
fn opens_multiline(line: &str) -> bool {
    let Some(equals) = line.find('=') else {
        return false;
    };
    let rest = line[equals + 1..].trim_start();
    let Some(quote) = rest.chars().next() else {
        return false;
    };
    if !matches!(quote, '"' | '\'' | '`') {
        return false;
    }
    !rest[quote.len_utf8()..].contains(quote)
}

/// 每一行开头是否处在一个跨行引号值里。
fn multiline_starts(lines: &[&str]) -> Vec<bool> {
    let mut out = Vec::with_capacity(lines.len());
    let mut quote: Option<char> = None;
    for line in lines {
        out.push(quote.is_some());
        let chars: Vec<char> = line.chars().collect();
        let mut index = 0usize;
        if quote.is_none() {
            // 只在 `=` 后面的第一个非空字符是引号时才认为开始跨行值。
            let Some(equals) = line.find('=') else {
                continue;
            };
            index = equals + 1;
            while index < chars.len() && (chars[index] == ' ' || chars[index] == '\t') {
                index += 1;
            }
            if index >= chars.len() || !matches!(chars[index], '"' | '\'' | '`') {
                continue;
            }
            quote = Some(chars[index]);
            index += 1;
        } else {
            // 已经在跨行值里：从行首继续找收尾引号。
            index = 0;
        }
        let active = quote.expect("quote");
        while index < chars.len() {
            let ch = chars[index];
            if ch == '\\' && active != '\'' {
                index += 2;
                continue;
            }
            if ch == active {
                quote = None;
                break;
            }
            index += 1;
        }
    }
    out
}

fn same_except(
    before: &IndexMap<String, String>,
    after: &IndexMap<String, String>,
    name: &str,
) -> bool {
    let mut keys: Vec<&String> = before.keys().chain(after.keys()).collect();
    keys.sort();
    keys.dedup();
    keys.into_iter()
        .filter(|key| key.as_str() != name)
        .all(|key| before.get(key) == after.get(key))
}

fn quote_double(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

fn candidates(value: &str) -> Vec<String> {
    let mut out = vec![value.to_string(), quote_double(value)];
    if !value.contains('\'') && !value.contains('\\') {
        out.push(format!("'{value}'"));
    }
    out
}

fn parsed_map(text: &str) -> IndexMap<String, String> {
    EnvValues::parse(Some(text)).values
}

/// 把 `name` 设成 `value`：已有的行就地改（保留 `export`），有多行只留第一行；没有就追加到末尾。
pub fn set_env_line(text: Option<&str>, name: &str, value: &str) -> Result<String, ()> {
    let original = text.unwrap_or("");
    let bom = original.starts_with('\u{feff}');
    let source = strip_bom(original);
    let eol = if source.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let before = parsed_map(source);
    let raw_lines: Vec<&str> = if source.is_empty() {
        Vec::new()
    } else {
        source
            .split('\n')
            .map(|line| line.strip_suffix('\r').unwrap_or(line))
            .collect()
    };
    let starts = multiline_starts(&raw_lines);
    for (index, line) in raw_lines.iter().enumerate() {
        if line_matches(line, name) && (starts[index] || opens_multiline(line)) {
            return Err(());
        }
    }
    let first = raw_lines.iter().position(|line| line_matches(line, name));
    for candidate in candidates(value) {
        let next: Vec<String> = match first {
            None => {
                let ends_with_eol = raw_lines
                    .last()
                    .map(|line| line.is_empty())
                    .unwrap_or(false);
                let body = if ends_with_eol {
                    &raw_lines[..raw_lines.len() - 1]
                } else {
                    &raw_lines[..]
                };
                let mut lines: Vec<String> = body.iter().map(|line| (*line).to_string()).collect();
                lines.push(format!("{name}={candidate}"));
                lines.push(String::new());
                lines
            }
            Some(first) => {
                let prefix = if raw_lines[first].trim_start().starts_with("export") {
                    "export "
                } else {
                    ""
                };
                let mut lines = Vec::with_capacity(raw_lines.len());
                for (index, line) in raw_lines.iter().enumerate() {
                    if index == first {
                        lines.push(format!("{prefix}{name}={candidate}"));
                    } else if !line_matches(line, name) {
                        lines.push((*line).to_string());
                    }
                }
                lines
            }
        };
        let out = next.join(eol);
        let after = parsed_map(&out);
        if after.get(name).map(String::as_str) == Some(value) && same_except(&before, &after, name)
        {
            return Ok(if bom { format!("\u{feff}{out}") } else { out });
        }
    }
    Err(())
}

/// 删掉 `name` 的所有行。
pub fn remove_env_line(text: &str, name: &str) -> Result<String, ()> {
    let bom = text.starts_with('\u{feff}');
    let source = strip_bom(text);
    let eol = if source.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let before = parsed_map(source);
    let raw_lines: Vec<&str> = source
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .collect();
    let starts = multiline_starts(&raw_lines);
    for (index, line) in raw_lines.iter().enumerate() {
        if line_matches(line, name) && (starts[index] || opens_multiline(line)) {
            return Err(());
        }
    }
    let out = raw_lines
        .iter()
        .filter(|line| !line_matches(line, name))
        .copied()
        .collect::<Vec<&str>>()
        .join(eol);
    let after = parsed_map(&out);
    if after.contains_key(name) || !same_except(&before, &after, name) {
        return Err(());
    }
    Ok(if bom { format!("\u{feff}{out}") } else { out })
}

/// 设置页能填 API key 的 provider → omp 认的 key 环境变量（按 omp 查找的先后排；和 shared/provider-keys.ts 一致）。
static KEY_ENV_TABLE: &[(&str, &[&str])] = &[
    ("anthropic", &["ANTHROPIC_API_KEY"]),
    ("openai", &["OPENAI_API_KEY"]),
    ("google", &["GEMINI_API_KEY"]),
    ("groq", &["GROQ_API_KEY"]),
    ("cerebras", &["CEREBRAS_API_KEY"]),
    ("fireworks", &["FIREWORKS_API_KEY"]),
    ("together", &["TOGETHER_API_KEY"]),
    ("huggingface", &["HUGGINGFACE_HUB_TOKEN", "HF_TOKEN"]),
    ("synthetic", &["SYNTHETIC_API_KEY"]),
    ("nvidia", &["NVIDIA_API_KEY"]),
    ("nanogpt", &["NANO_GPT_API_KEY"]),
    ("novita", &["NOVITA_API_KEY"]),
    ("venice", &["VENICE_API_KEY"]),
    ("litellm", &["LITELLM_API_KEY"]),
    ("xiaomi", &["XIAOMI_API_KEY"]),
    ("moonshot", &["MOONSHOT_API_KEY", "KIMI_API_KEY"]),
    ("stepfun", &["STEPFUN_API_KEY"]),
    ("xai", &["XAI_API_KEY"]),
    ("openrouter", &["OPENROUTER_API_KEY"]),
    ("mistral", &["MISTRAL_API_KEY"]),
    ("zai", &["ZAI_API_KEY"]),
    ("zhipu-coding-plan", &["ZHIPU_API_KEY"]),
    ("minimax", &["MINIMAX_API_KEY"]),
    ("minimax-code", &["MINIMAX_CODE_API_KEY"]),
    ("minimax-code-cn", &["MINIMAX_CODE_CN_API_KEY"]),
    ("opencode-go", &["OPENCODE_API_KEY"]),
    ("opencode-zen", &["OPENCODE_API_KEY"]),
    ("qianfan", &["QIANFAN_API_KEY"]),
    ("qwen-portal", &["QWEN_PORTAL_API_KEY"]),
    ("zenmux", &["ZENMUX_API_KEY"]),
    (
        "vercel-ai-gateway",
        &["AI_GATEWAY_API_KEY", "VERCEL_AI_GATEWAY_API_KEY"],
    ),
    ("deepinfra", &["DEEPINFRA_API_KEY"]),
    ("deepseek", &["DEEPSEEK_API_KEY"]),
    ("siliconflow", &["SILICONFLOW_API_KEY"]),
    ("siliconflow-cn", &["SILICONFLOW_CN_API_KEY"]),
    ("kilo", &["KILO_API_KEY"]),
    ("ollama-cloud", &["OLLAMA_CLOUD_API_KEY"]),
    ("cline-pass", &["CLINE_API_KEY"]),
    ("baseten", &["BASETEN_API_KEY"]),
    ("sambanova", &["SAMBANOVA_API_KEY"]),
    ("alibaba-coding-plan", &["ALIBABA_CODING_PLAN_API_KEY"]),
    ("alibaba-token-plan", &["ALIBABA_TOKEN_PLAN_API_KEY"]),
    ("tavily", &["TAVILY_API_KEY"]),
    ("exa", &["EXA_API_KEY"]),
    ("kagi", &["KAGI_API_KEY"]),
    ("parallel", &["PARALLEL_API_KEY"]),
];

/// 登录就是粘贴 API key 的 provider（和 shared/provider-login.ts 的 apiKeyLogin 一致）。
static API_KEY_LOGIN: &[&str] = &[
    "zai",
    "xai",
    "aiand",
    "abliteration",
    "zhipu-coding-plan",
    "umans",
    "qwen-portal",
    "sakana",
    "sambanova",
    "minimax-code",
    "minimax-code-cn",
    "xiaomi",
    "xiaomi-token-plan-sgp",
    "xiaomi-token-plan-ams",
    "xiaomi-token-plan-cn",
    "firepass",
    "cline-pass",
    "commandcode",
    "charm-hyper",
    "deepseek",
    "stepfun",
    "meta",
    "moonshot",
    "cerebras",
    "baseten",
    "helmcode",
    "fireworks",
    "together",
    "nvidia",
    "novita",
    "deepinfra",
    "huggingface",
    "qianfan",
    "venice",
    "siliconflow",
    "siliconflow-cn",
    "synthetic",
    "nanogpt",
    "wafer-serverless",
    "coreweave",
    "vercel-ai-gateway",
    "cloudflare-ai-gateway",
    "cloudflare-workers-ai",
    "litellm",
    "zenmux",
    "opencode-zen",
    "opencode-go",
    "yolo-auto",
    "tavily",
    "kagi",
    "exa",
    "parallel",
    "typesafe",
    "ollama",
    "ollama-cloud",
    "llama.cpp",
    "vllm",
    "gmi-cloud",
    "singularityapi-dev",
    "singularityapi-tech",
    "coralbricks",
    "google",
    "arkanecloud",
    "refuseless",
    "chutes",
    "bifrost",
    "liquid",
    "nace",
    "modular",
    "scaleway",
    "verda",
];

fn key_env_names(provider_id: &str) -> &'static [&'static str] {
    KEY_ENV_TABLE
        .iter()
        .find(|(id, _)| *id == provider_id)
        .map(|(_, names)| *names)
        .unwrap_or(&[])
}

/// 设置页能填 API key：omp 认它的 key 环境变量，或者它在 omp 里的登录就是粘贴 API key。
pub fn accepts_api_key(provider_id: &str) -> bool {
    !key_env_names(provider_id).is_empty() || API_KEY_LOGIN.contains(&provider_id)
}

/// omp 按先后取第一个设了的变量（系统或 `.env` 都算）；一个都没设时回主名（missing）。
pub fn provider_key_env(provider_id: &str, text: Option<&str>) -> Option<(String, &'static str)> {
    let names = key_env_names(provider_id);
    let first = *names.first()?;
    for name in names {
        let source = env_source(text, name);
        if source != "missing" {
            return Some(((*name).to_string(), source));
        }
    }
    Some((first.to_string(), "missing"))
}

/// 用户贴进来的 key：去掉首尾空白；空的、带控制字符（换行、NUL）的拒绝。
pub fn clean_api_key(raw: &str) -> Result<String, String> {
    let value = raw.trim();
    if value.is_empty() {
        return Err("the API key is empty".into());
    }
    if value.chars().any(|ch| ch <= '\u{1f}' || ch == '\u{7f}') {
        return Err(
            "the API key contains control characters (such as a line break or NUL); paste it again"
                .into(),
        );
    }
    Ok(value.to_string())
}

/// 经 `omp auth import -` 存进 omp 自己的凭据库；key 走 stdin，不进命令行，报错里的 key 先换掉。
pub fn import_api_key(
    omp_path: &str,
    cwd: &Path,
    provider_id: &str,
    key: &str,
) -> Result<(), String> {
    let input = serde_json::to_vec(&serde_json::json!({
        "version": 1,
        "credentials": [{ "provider": provider_id, "credential": { "type": "api_key", "key": key } }],
    }))
    .map_err(|error| error.to_string())?;
    let mut spec = crate::process::CommandSpec::new(
        omp_path,
        vec!["auth".into(), "import".into(), "-".into()],
    );
    let cwd_text = cwd.to_string_lossy().into_owned();
    spec.cwd = Some(&cwd_text);
    spec.env = super::standard_env();
    spec.input = Some(input);
    spec.timeout = Duration::from_secs(30);
    let output = crate::process::run(spec)?;
    if output.code == 0 {
        return Ok(());
    }
    let stderr = output.stderr_text();
    let lines: Vec<&str> = stderr.trim().split(['\r', '\n']).collect();
    let tail = lines[lines.len().saturating_sub(3)..].join(" | ");
    let tail: String = tail
        .chars()
        .rev()
        .take(400)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let tail = tail.replace(key, "***");
    Err(if tail.is_empty() {
        format!("omp auth import exited with code {}", output.code)
    } else {
        format!("omp auth import exited with code {}: {tail}", output.code)
    })
}

/// saveApiKey 的核心：能写 `.env` 那一行（变量已经在 `.env` 里）就原子改写它并留 `.env.bak`；
/// 否则经 `omp auth import` 存凭据库。畸形/跨行的 `.env` 行退回 importApiKey。
pub fn save_api_key(state: &AppState, provider_id: &str, key: &str) -> Result<(), String> {
    if !accepts_api_key(provider_id) {
        return Err(format!("provider {provider_id} does not take an API key"));
    }
    // 和自定义 provider 的 models.yml / .env 写入串行，避免读-改-写交错丢掉一行。
    let _guard = super::models_file::write_queue().lock();
    let value = clean_api_key(key)?;
    let agent_dir = super::agent_dir(state);
    let text = read_env_text(&agent_dir)?;
    let mut wrote_env = false;
    if let Some((name, source)) = provider_key_env(provider_id, text.as_deref()) {
        if source == "env-file" {
            match set_env_line(text.as_deref(), &name, &value) {
                Ok(next) => {
                    let file = env_file_path(&agent_dir);
                    let backup = PathBuf::from(format!("{}.bak", file.display()));
                    if file.is_file() {
                        std::fs::copy(&file, &backup).map_err(|error| error.to_string())?;
                    }
                    crate::settings::write_text_atomic(&file, &next)
                        .map_err(|error| error.to_string())?;
                    log::info!("provider key: .env set {name}");
                    wrote_env = true;
                }
                Err(()) => {
                    log::warn!(
                        "the {name} line in .env can't be rewritten safely; storing the key in omp's credential store instead"
                    );
                }
            }
        }
    }
    if !wrote_env {
        let ready = super::omp_ready(state)?;
        let cwd = super::service_cwd(state)?;
        import_api_key(&ready.path, &cwd, provider_id, &value)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_dotenv_forms() {
        let values = EnvValues::parse(Some(
            "# comment\nexport A=1\nB = \"two words\"\nC='single'\nD=unquoted # trailing\nE=`back`\nF=\"line1\nline2\"\n",
        ));
        assert_eq!(values.get("A"), Some("1"));
        assert_eq!(values.get("B"), Some("two words"));
        assert_eq!(values.get("C"), Some("single"));
        assert_eq!(values.get("D"), Some("unquoted"));
        assert_eq!(values.get("E"), Some("back"));
        assert_eq!(values.get("F"), Some("line1\nline2"));
    }

    #[test]
    fn sets_and_preserves_other_lines() {
        let text = "# keep\nA=1\nB=two\n";
        let next = set_env_line(Some(text), "A", "new value").expect("set");
        assert!(next.starts_with("# keep\n"));
        assert!(next.contains("B=two\n"));
        let values = EnvValues::parse(Some(&next));
        assert_eq!(values.get("A"), Some("new value"));
        assert_eq!(values.get("B"), Some("two"));
    }

    #[test]
    fn appends_missing_variable_and_keeps_export() {
        let next = set_env_line(Some("export A=1\r\nB=2\r\n"), "A", "x").expect("set");
        assert!(next.contains("export A=x\r\n"));
        let next = set_env_line(Some("A=1\r\n"), "C", "3").expect("append");
        assert_eq!(next, "A=1\r\nC=3\r\n");
    }

    #[test]
    fn refuses_multiline_values() {
        let text = "A=\"one\ntwo\"\nB=1\n";
        assert!(set_env_line(Some(text), "A", "x").is_err());
        assert!(remove_env_line(text, "A").is_err());
    }

    #[test]
    fn removes_only_the_variable() {
        let next = remove_env_line("A=1\nB=2\nA=3\n", "A").expect("remove");
        assert_eq!(next, "B=2\n");
        assert_eq!(EnvValues::parse(Some(&next)).get("B"), Some("2"));
    }

    #[test]
    fn validates_api_key_providers_and_keys() {
        assert!(accepts_api_key("deepseek"));
        // 只在应用内终端里登录的 provider 不收 API key。
        assert!(!accepts_api_key("github-copilot"));
        // 登录就是粘贴 key、但没有 key 环境变量的 provider。
        assert!(accepts_api_key("abliteration"));
        assert_eq!(clean_api_key("  sk-test  ").unwrap(), "sk-test");
        assert!(clean_api_key("a\nb").is_err());
        assert!(clean_api_key("   ").is_err());
    }
}
