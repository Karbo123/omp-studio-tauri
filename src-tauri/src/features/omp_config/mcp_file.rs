// 编辑 MCP 服务器：直接改 omp 自己的 MCP 配置文件（用户级 agent 目录 `mcp.json`、项目 `.omp/mcp.json`）里的 `mcpServers.<name>`。
// 规则：只改表单管的字段；这一项里别的字段、别的服务器、键的顺序、缩进、换行风格、BOM、末尾换行原样；
// 解析不了的 JSON 不写；有整数样的键时不写；原子写、写前留 `.bak`、同进程内串行；token 只进不出。
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::state::AppState;

use super::{agent_dir, arg_array, arg_one_of, arg_record, arg_string, project_path};

/// 保序的 JSON 树（serde_json 的 Map 默认按 key 排序，写回会打乱键序）。
#[derive(Clone, Debug)]
enum J {
    Null,
    Bool(bool),
    Number(serde_json::Number),
    String(String),
    Array(Vec<J>),
    Object(Vec<(String, J)>),
}

impl Serialize for J {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        match self {
            J::Null => serializer.serialize_unit(),
            J::Bool(value) => serializer.serialize_bool(*value),
            J::Number(value) => value.serialize(serializer),
            J::String(value) => serializer.serialize_str(value),
            J::Array(items) => {
                use serde::ser::SerializeSeq;
                let mut seq = serializer.serialize_seq(Some(items.len()))?;
                for item in items {
                    seq.serialize_element(item)?;
                }
                seq.end()
            }
            J::Object(entries) => {
                use serde::ser::SerializeMap;
                let mut map = serializer.serialize_map(Some(entries.len()))?;
                for (key, value) in entries {
                    map.serialize_entry(key, value)?;
                }
                map.end()
            }
        }
    }
}

impl<'de> Deserialize<'de> for J {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = J;

            fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
                formatter.write_str("any JSON value")
            }

            fn visit_bool<E>(self, value: bool) -> Result<J, E> {
                Ok(J::Bool(value))
            }

            fn visit_i64<E>(self, value: i64) -> Result<J, E> {
                Ok(J::Number(serde_json::Number::from(value)))
            }

            fn visit_u64<E>(self, value: u64) -> Result<J, E> {
                Ok(J::Number(serde_json::Number::from(value)))
            }

            fn visit_f64<E>(self, value: f64) -> Result<J, E>
            where
                E: serde::de::Error,
            {
                Ok(serde_json::Number::from_f64(value)
                    .map(J::Number)
                    .unwrap_or(J::Null))
            }

            fn visit_str<E>(self, value: &str) -> Result<J, E> {
                Ok(J::String(value.to_string()))
            }

            fn visit_string<E>(self, value: String) -> Result<J, E> {
                Ok(J::String(value))
            }

            fn visit_none<E>(self) -> Result<J, E> {
                Ok(J::Null)
            }

            fn visit_unit<E>(self) -> Result<J, E> {
                Ok(J::Null)
            }

            fn visit_some<D>(self, deserializer: D) -> Result<J, D::Error>
            where
                D: serde::Deserializer<'de>,
            {
                J::deserialize(deserializer)
            }

            fn visit_seq<A>(self, mut seq: A) -> Result<J, A::Error>
            where
                A: serde::de::SeqAccess<'de>,
            {
                let mut items = Vec::new();
                while let Some(item) = seq.next_element::<J>()? {
                    items.push(item);
                }
                Ok(J::Array(items))
            }

            fn visit_map<A>(self, mut map: A) -> Result<J, A::Error>
            where
                A: serde::de::MapAccess<'de>,
            {
                let mut entries = Vec::new();
                while let Some((key, value)) = map.next_entry::<String, J>()? {
                    entries.push((key, value));
                }
                Ok(J::Object(entries))
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

impl J {
    fn as_object(&self) -> Option<&[(String, J)]> {
        match self {
            J::Object(entries) => Some(entries),
            _ => None,
        }
    }

    fn as_object_mut(&mut self) -> Option<&mut Vec<(String, J)>> {
        match self {
            J::Object(entries) => Some(entries),
            _ => None,
        }
    }

    fn as_str(&self) -> Option<&str> {
        match self {
            J::String(text) => Some(text),
            _ => None,
        }
    }

    fn is_object(&self) -> bool {
        matches!(self, J::Object(_))
    }
}

fn object_get<'a>(entries: &'a [(String, J)], key: &str) -> Option<&'a J> {
    entries
        .iter()
        .find(|(name, _)| name.as_str() == key)
        .map(|(_, value)| value)
}

fn object_get_mut<'a>(entries: &'a mut Vec<(String, J)>, key: &str) -> Option<&'a mut J> {
    entries
        .iter_mut()
        .find(|(name, _)| name.as_str() == key)
        .map(|(_, value)| value)
}

fn object_contains(entries: &[(String, J)], key: &str) -> bool {
    entries.iter().any(|(name, _)| name.as_str() == key)
}

fn object_insert(entries: &mut Vec<(String, J)>, key: String, value: J) {
    if let Some((_, current)) = entries
        .iter_mut()
        .find(|(name, _)| name.as_str() == key.as_str())
    {
        *current = value;
    } else {
        entries.push((key, value));
    }
}

fn object_remove(entries: &mut Vec<(String, J)>, key: &str) -> Option<J> {
    let index = entries.iter().position(|(name, _)| name.as_str() == key)?;
    Some(entries.remove(index).1)
}

fn index_key(key: &str) -> bool {
    if key.is_empty() || !key.chars().all(|ch| ch.is_ascii_digit()) {
        return false;
    }
    key == "0" || !key.starts_with('0')
}

fn reorders_keys(value: &J) -> bool {
    match value {
        J::Array(items) => items.iter().any(reorders_keys),
        J::Object(entries) => {
            (entries.len() > 1 && entries.iter().any(|(key, _)| index_key(key)))
                || entries.iter().any(|(_, value)| reorders_keys(value))
        }
        _ => false,
    }
}

struct Document {
    root: J,
    bom: bool,
    eol: &'static str,
    indent: String,
    final_newline: bool,
    body: String,
}

fn parse_document(raw: &str) -> Option<Document> {
    let bom = raw.starts_with('\u{feff}');
    let body = raw.strip_prefix('\u{feff}').unwrap_or(raw).to_string();
    let root: J = serde_json::from_str(&body).ok()?;
    if !root.is_object() {
        return None;
    }
    let eol = if body.contains("\r\n") { "\r\n" } else { "\n" };
    let mut indent = String::new();
    let lines: Vec<&str> = body.split('\n').collect();
    for line in &lines {
        let line = line.strip_suffix('\r').unwrap_or(line);
        let trimmed = line.trim_start_matches([' ', '\t']);
        if !trimmed.is_empty() && trimmed.len() < line.len() {
            indent = line[..line.len() - trimmed.len()].to_string();
            break;
        }
    }
    if indent.is_empty() && lines.len() > 1 {
        indent = "  ".into();
    }
    let final_newline = body.ends_with('\n');
    Some(Document {
        root,
        bom,
        eol,
        indent,
        final_newline,
        body,
    })
}

fn render(doc: &Document) -> String {
    let mut text = if doc.indent.is_empty() {
        serde_json::to_string(&doc.root).unwrap_or_default()
    } else {
        let mut buffer = Vec::new();
        let formatter = serde_json::ser::PrettyFormatter::with_indent(doc.indent.as_bytes());
        let mut serializer = serde_json::Serializer::with_formatter(&mut buffer, formatter);
        if doc.root.serialize(&mut serializer).is_err() {
            return doc.body.clone();
        }
        String::from_utf8_lossy(&buffer).into_owned()
    };
    if doc.eol == "\r\n" {
        text = text.replace('\n', "\r\n");
    }
    if doc.final_newline {
        text.push_str(doc.eol);
    }
    if doc.bom {
        format!("\u{feff}{text}")
    } else {
        text
    }
}

fn fail(code: &str) -> Value {
    json!({ "ok": false, "code": code })
}

fn find_entry<'a>(root: &'a J, name: &str) -> Option<&'a J> {
    let servers = object_get(root.as_object()?, "mcpServers")?;
    object_get(servers.as_object()?, name)
}

fn put_entry(root: &mut J, name: &str, entry: J) {
    if let Some(servers) = root
        .as_object_mut()
        .and_then(|entries| object_get_mut(entries, "mcpServers"))
        .and_then(J::as_object_mut)
    {
        object_insert(servers, name.to_string(), entry);
    }
}

fn authorization_key(headers: &[(String, J)]) -> Option<String> {
    headers
        .iter()
        .find(|(key, _)| key.to_ascii_lowercase() == "authorization")
        .map(|(key, _)| key.clone())
}

fn transport_of(entry: &[(String, J)]) -> Option<&'static str> {
    match object_get(entry, "type") {
        None => Some(if matches!(object_get(entry, "url"), Some(J::String(_))) {
            "http"
        } else {
            "stdio"
        }),
        Some(J::String(text)) if text.as_str() == "stdio" => Some("stdio"),
        Some(J::String(text)) if text.as_str() == "http" => Some("http"),
        Some(J::String(text)) if text.as_str() == "sse" => Some("sse"),
        _ => None,
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerFile {
    pub name: String,
    pub scope: String,
    pub transport: String,
    pub command: String,
    pub args: Vec<String>,
    pub url: String,
    pub token: String,
}

fn describe(name: &str, scope: &str, entry: &J) -> Result<McpServerFile, &'static str> {
    let Some(entry) = entry.as_object() else {
        return Err("unsupported");
    };
    let Some(transport) = transport_of(entry) else {
        return Err("unsupported");
    };
    if transport == "stdio" {
        let Some(command) = object_get(entry, "command").and_then(J::as_str) else {
            return Err("unsupported");
        };
        let args = match object_get(entry, "args") {
            None | Some(J::Null) => Vec::new(),
            Some(J::Array(items)) => {
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    let Some(text) = item.as_str() else {
                        return Err("unsupported");
                    };
                    if text.contains('\r') || text.contains('\n') {
                        return Err("unsupported");
                    }
                    out.push(text.to_string());
                }
                out
            }
            _ => return Err("unsupported"),
        };
        return Ok(McpServerFile {
            name: name.to_string(),
            scope: scope.to_string(),
            transport: transport.to_string(),
            command: command.to_string(),
            args,
            url: String::new(),
            token: "none".into(),
        });
    }
    let Some(url) = object_get(entry, "url").and_then(J::as_str) else {
        return Err("unsupported");
    };
    let headers = match object_get(entry, "headers") {
        None | Some(J::Null) => None,
        Some(J::Object(entries)) => Some(entries),
        _ => return Err("unsupported"),
    };
    let mut token = "none";
    if let Some(headers) = headers {
        if let Some(key) = authorization_key(headers) {
            if object_get(headers, &key).and_then(J::as_str).is_none() {
                return Err("unsupported");
            }
            token = "set";
        }
    }
    Ok(McpServerFile {
        name: name.to_string(),
        scope: scope.to_string(),
        transport: transport.to_string(),
        command: String::new(),
        args: Vec::new(),
        url: url.to_string(),
        token: token.to_string(),
    })
}

fn load(file: &Path, name: &str) -> Result<(Document, J), &'static str> {
    let raw = match std::fs::read_to_string(file) {
        Ok(raw) => raw,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Err("not-found"),
        // 权限、损坏的 UTF-8、I/O 错误都不是"文件不存在"：给一个稳定的独立错误码，别让调用方当成缺文件。
        Err(_) => return Err("read-failed"),
    };
    let doc = parse_document(&raw).ok_or("bad-json")?;
    if reorders_keys(&doc.root) {
        return Err("key-order");
    }
    let entry = find_entry(&doc.root, name).cloned().ok_or("not-found")?;
    Ok((doc, entry))
}

pub fn read_mcp_server(file: &Path, name: &str, scope: &str) -> Value {
    match load(file, name) {
        Ok((_, entry)) => match describe(name, scope, &entry) {
            Ok(value) => json!({ "ok": true, "value": value }),
            Err(code) => fail(code),
        },
        Err(code) => fail(code),
    }
}

#[derive(Clone, Debug)]
pub enum McpTokenInput {
    Keep,
    Set(String),
    None,
}

#[derive(Clone, Debug)]
pub struct McpEditInput {
    pub name: String,
    pub scope: String,
    pub transport: String,
    pub command: String,
    pub args: Vec<String>,
    pub url: String,
    pub token: McpTokenInput,
}

fn apply_stdio(entry: &mut Vec<(String, J)>, input: &McpEditInput) {
    object_insert(entry, "command".into(), J::String(input.command.clone()));
    if object_contains(entry, "args") || !input.args.is_empty() {
        object_insert(
            entry,
            "args".into(),
            J::Array(input.args.iter().cloned().map(J::String).collect()),
        );
    }
}

fn apply_remote(entry: &mut Vec<(String, J)>, input: &McpEditInput) {
    object_insert(entry, "url".into(), J::String(input.url.clone()));
    let current_type = object_get(entry, "type")
        .and_then(J::as_str)
        .map(str::to_string);
    if current_type.as_deref() != Some(input.transport.as_str())
        && !(current_type.is_none() && input.transport == "http")
    {
        object_insert(entry, "type".into(), J::String(input.transport.clone()));
    }
    if matches!(input.token, McpTokenInput::Keep) {
        return;
    }
    let mut headers = match object_get(entry, "headers") {
        Some(J::Object(entries)) => entries.clone(),
        _ => Vec::new(),
    };
    let key = authorization_key(&headers);
    match &input.token {
        McpTokenInput::Set(token) => {
            object_insert(
                &mut headers,
                key.unwrap_or_else(|| "Authorization".into()),
                J::String(format!("Bearer {token}")),
            );
            object_insert(entry, "headers".into(), J::Object(headers));
        }
        McpTokenInput::None => {
            if let Some(key) = key {
                let _ = object_remove(&mut headers, &key);
                if headers.is_empty() {
                    let _ = object_remove(entry, "headers");
                } else {
                    object_insert(entry, "headers".into(), J::Object(headers));
                }
            }
        }
        McpTokenInput::Keep => {}
    }
}

fn write_queue() -> &'static Mutex<()> {
    static QUEUE: OnceLock<Mutex<()>> = OnceLock::new();
    QUEUE.get_or_init(|| Mutex::new(()))
}

fn backup_path(file: &Path) -> PathBuf {
    let mut name = file
        .file_name()
        .map(|name| name.to_os_string())
        .unwrap_or_default();
    name.push(".bak");
    file.with_file_name(name)
}

pub fn save_mcp_server(file: &Path, input: &McpEditInput) -> Result<Value, String> {
    let _guard = write_queue().lock();
    let (mut doc, mut entry) = match load(file, &input.name) {
        Ok(loaded) => loaded,
        Err(code) => return Ok(fail(code)),
    };
    let current = match describe(&input.name, &input.scope, &entry) {
        Ok(current) => current,
        Err(code) => return Ok(fail(code)),
    };
    if (current.transport == "stdio") != (input.transport == "stdio") {
        return Ok(fail("kind-mismatch"));
    }
    {
        let Some(map) = entry.as_object_mut() else {
            return Ok(fail("unsupported"));
        };
        if input.transport == "stdio" {
            apply_stdio(map, input);
        } else {
            apply_remote(map, input);
        }
    }
    put_entry(&mut doc.root, &input.name, entry);
    let text = render(&doc);
    let original = if doc.bom {
        format!("\u{feff}{}", doc.body)
    } else {
        doc.body.clone()
    };
    if text == original {
        return Ok(json!({ "ok": true, "value": Value::Null }));
    }
    let _ = std::fs::copy(file, backup_path(file));
    crate::settings::write_text_atomic(file, &text)
        .map_err(|error| format!("writing {} failed: {error}", file.display()))?;
    log::info!(
        "mcp {} {}: edited {}",
        input.scope,
        input.name,
        input.transport
    );
    Ok(json!({ "ok": true, "value": Value::Null }))
}

pub fn mcp_file_path(
    scope: &str,
    agent: &Path,
    project_dir: Option<&str>,
) -> Result<PathBuf, String> {
    if scope == "user" {
        return Ok(agent.join("mcp.json"));
    }
    let project_dir =
        project_dir.ok_or_else(|| "project scope needs a project directory".to_string())?;
    Ok(Path::new(project_dir).join(".omp").join("mcp.json"))
}

pub fn is_manageable_mcp_name(name: &str) -> bool {
    if name.is_empty() || name.len() > 100 {
        return false;
    }
    let mut chars = name.chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphanumeric() => {}
        _ => return false,
    }
    chars.all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
}

fn parse_name(value: &Value) -> Result<String, String> {
    let name = arg_string(value, "name", 100, false)?;
    if !is_manageable_mcp_name(&name) {
        return Err("name 含不支持的字符".into());
    }
    Ok(name)
}

fn parse_token(value: &Value) -> Result<McpTokenInput, String> {
    let record = arg_record(value, "token")?;
    let kind = arg_one_of(
        record.get("kind").unwrap_or(&Value::Null),
        "token.kind",
        &["keep", "set", "none"],
    )?;
    if kind != "set" {
        return Ok(if kind == "none" {
            McpTokenInput::None
        } else {
            McpTokenInput::Keep
        });
    }
    let token = arg_string(
        record.get("value").unwrap_or(&Value::Null),
        "token.value",
        4096,
        false,
    )?;
    if token != token.trim() || token.chars().any(|ch| ch.is_control()) {
        return Err("token 含空白或控制字符".into());
    }
    Ok(McpTokenInput::Set(token))
}

pub fn parse_mcp_input(value: &Value) -> Result<McpEditInput, String> {
    let input = arg_record(value, "input")?;
    let transport = arg_one_of(
        input.get("transport").unwrap_or(&Value::Null),
        "transport",
        &["stdio", "http", "sse"],
    )?;
    let args = arg_array(input.get("args").unwrap_or(&Value::Null), "args")?;
    if args.len() > 64 {
        return Err("args 必须是数组".into());
    }
    let mut parsed_args = Vec::with_capacity(args.len());
    for arg in args {
        let text = arg_string(arg, "args", 4096, true)?;
        if text.contains('\r') || text.contains('\n') {
            return Err("args 不能含换行".into());
        }
        parsed_args.push(text);
    }
    let command = arg_string(
        input.get("command").unwrap_or(&Value::Null),
        "command",
        4096,
        true,
    )?
    .trim()
    .to_string();
    let url = arg_string(input.get("url").unwrap_or(&Value::Null), "url", 4096, true)?
        .trim()
        .to_string();
    if (transport == "stdio" && command.is_empty()) || (transport != "stdio" && url.is_empty()) {
        return Err("缺少命令或 URL".into());
    }
    Ok(McpEditInput {
        name: parse_name(input.get("name").unwrap_or(&Value::Null))?,
        scope: arg_one_of(
            input.get("scope").unwrap_or(&Value::Null),
            "scope",
            &["user", "project"],
        )?,
        transport,
        command,
        args: parsed_args,
        url,
        token: parse_token(input.get("token").unwrap_or(&Value::Null))?,
    })
}

fn file_for(state: &AppState, scope: &str, project_id: &Value) -> Result<PathBuf, String> {
    if scope == "user" {
        return mcp_file_path("user", &agent_dir(state), None);
    }
    let Some(project) = project_path(state, project_id)? else {
        return Err("项目范围的服务器需要 projectId".into());
    };
    mcp_file_path("project", &agent_dir(state), Some(&project))
}

pub fn handle_get(state: &AppState, args: &[Value]) -> Result<Value, String> {
    let name = parse_name(args.first().unwrap_or(&Value::Null))?;
    let scope = arg_one_of(
        args.get(1).unwrap_or(&Value::Null),
        "scope",
        &["user", "project"],
    )?;
    let file = file_for(state, &scope, args.get(2).unwrap_or(&Value::Null))?;
    Ok(read_mcp_server(&file, &name, &scope))
}

static SAVE_LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

pub fn handle_save(state: &AppState, args: &[Value]) -> Result<Value, String> {
    let _guard = SAVE_LOCK.lock();
    let input = parse_mcp_input(args.first().unwrap_or(&Value::Null))?;
    let file = file_for(state, &input.scope, args.get(1).unwrap_or(&Value::Null))?;
    save_mcp_server(&file, &input)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_file(name: &str, text: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("omp-mcp-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(name);
        std::fs::write(&file, text).unwrap();
        file
    }

    #[test]
    fn reads_stdio_and_remote_entries() {
        let text = r#"{
  "$schema": "x",
  "mcpServers": {
    "s": {"type": "stdio", "command": "npx", "args": ["-y", "server"]},
    "r": {"type": "http", "url": "https://x/mcp", "headers": {"Authorization": "Bearer secret"}}
  }
}"#;
        let file = temp_file("mcp.json", text);
        let outcome = read_mcp_server(&file, "s", "user");
        assert_eq!(outcome["ok"], json!(true));
        assert_eq!(outcome["value"]["command"], json!("npx"));
        assert_eq!(outcome["value"]["args"], json!(["-y", "server"]));
        let outcome = read_mcp_server(&file, "r", "user");
        assert_eq!(outcome["value"]["token"], json!("set"));
        assert!(!outcome.to_string().contains("secret"));
        let _ = std::fs::remove_dir_all(file.parent().unwrap());
    }

    #[test]
    fn saves_without_touching_other_keys() {
        let text = "{\n  \"$schema\": \"x\",\n  \"mcpServers\": {\n    \"a\": {\"type\": \"stdio\", \"command\": \"old\", \"args\": [\"1\"]},\n    \"b\": {\"type\": \"http\", \"url\": \"https://b\"}\n  },\n  \"other\": 1\n}\n";
        let file = temp_file("mcp.json", text);
        let input = McpEditInput {
            name: "a".into(),
            scope: "user".into(),
            transport: "stdio".into(),
            command: "new".into(),
            args: vec!["2".into()],
            url: String::new(),
            token: McpTokenInput::Keep,
        };
        let outcome = save_mcp_server(&file, &input).unwrap();
        assert_eq!(outcome["ok"], json!(true));
        let written = std::fs::read_to_string(&file).unwrap();
        assert!(written.contains("\"$schema\": \"x\""));
        assert!(written.contains("\"other\": 1"));
        assert!(written.contains("\"command\": \"new\""));
        assert!(written.ends_with("}\n"));
        assert!(file.with_file_name("mcp.json.bak").is_file());
        let _ = std::fs::remove_dir_all(file.parent().unwrap());
    }

    #[test]
    fn remote_token_set_and_remove() {
        let text = "{\n  \"mcpServers\": {\n    \"r\": {\"type\": \"http\", \"url\": \"https://x\", \"headers\": {\"X\": \"1\"}}\n  }\n}";
        let file = temp_file("mcp.json", text);
        let input = McpEditInput {
            name: "r".into(),
            scope: "user".into(),
            transport: "http".into(),
            command: String::new(),
            args: Vec::new(),
            url: "https://y".into(),
            token: McpTokenInput::Set("tok".into()),
        };
        assert_eq!(save_mcp_server(&file, &input).unwrap()["ok"], json!(true));
        let outcome = read_mcp_server(&file, "r", "user");
        assert_eq!(outcome["value"]["url"], json!("https://y"));
        assert_eq!(outcome["value"]["token"], json!("set"));
        let written = std::fs::read_to_string(&file).unwrap();
        assert!(written.contains("Bearer tok"));
        assert!(written.contains("\"X\": \"1\""));
        let input = McpEditInput {
            token: McpTokenInput::None,
            ..input
        };
        assert_eq!(save_mcp_server(&file, &input).unwrap()["ok"], json!(true));
        let written = std::fs::read_to_string(&file).unwrap();
        assert!(!written.contains("Bearer tok"));
        assert!(written.contains("\"X\": \"1\""));
        let _ = std::fs::remove_dir_all(file.parent().unwrap());
    }

    #[test]
    fn rejects_integer_like_keys_and_bad_json() {
        let file = temp_file(
            "mcp.json",
            "{\"mcpServers\":{\"a\":{\"command\":\"x\"}},\"1\":{}}",
        );
        assert_eq!(
            read_mcp_server(&file, "a", "user")["code"],
            json!("key-order")
        );
        let file = temp_file("bad.json", "not json");
        assert_eq!(
            read_mcp_server(&file, "a", "user")["code"],
            json!("bad-json")
        );
    }

    #[test]
    fn refuses_kind_mismatch() {
        let file = temp_file("mcp.json", "{\"mcpServers\":{\"a\":{\"command\":\"x\"}}}");
        let input = McpEditInput {
            name: "a".into(),
            scope: "user".into(),
            transport: "http".into(),
            command: String::new(),
            args: Vec::new(),
            url: "https://x".into(),
            token: McpTokenInput::Keep,
        };
        assert_eq!(
            save_mcp_server(&file, &input).unwrap()["code"],
            json!("kind-mismatch")
        );
    }

    #[test]
    fn preserves_crlf_and_bom() {
        let text =
            "\u{feff}{\r\n  \"mcpServers\": {\r\n    \"a\": {\"command\": \"x\"}\r\n  }\r\n}\r\n";
        let file = temp_file("mcp.json", text);
        let input = McpEditInput {
            name: "a".into(),
            scope: "user".into(),
            transport: "stdio".into(),
            command: "y".into(),
            args: Vec::new(),
            url: String::new(),
            token: McpTokenInput::Keep,
        };
        assert_eq!(save_mcp_server(&file, &input).unwrap()["ok"], json!(true));
        let written = std::fs::read_to_string(&file).unwrap();
        assert!(written.starts_with('\u{feff}'));
        assert!(written.contains("\r\n"));
        assert!(!written.contains("\"args\""));
    }

    #[test]
    fn distinguishes_missing_from_unreadable() {
        let missing =
            std::env::temp_dir().join(format!("omp-mcp-missing-{}", uuid::Uuid::new_v4()));
        assert_eq!(
            read_mcp_server(&missing, "a", "user")["code"],
            json!("not-found")
        );
        // 无效 UTF-8：文件存在但读不出来，不能当成 not-found。
        let file = std::env::temp_dir().join(format!("omp-mcp-bytes-{}", uuid::Uuid::new_v4()));
        std::fs::write(&file, [0xff, 0xfe, 0x00]).unwrap();
        assert_eq!(
            read_mcp_server(&file, "a", "user")["code"],
            json!("read-failed")
        );
        let input = McpEditInput {
            name: "a".into(),
            scope: "user".into(),
            transport: "stdio".into(),
            command: "x".into(),
            args: Vec::new(),
            url: String::new(),
            token: McpTokenInput::Keep,
        };
        assert_eq!(
            save_mcp_server(&file, &input).unwrap()["code"],
            json!("read-failed")
        );
        assert_eq!(std::fs::read(&file).unwrap(), vec![0xff, 0xfe, 0x00]);
        let _ = std::fs::remove_file(&file);
    }

    #[test]
    fn validates_names() {
        assert!(is_manageable_mcp_name("ok-name"));
        assert!(!is_manageable_mcp_name("bad name"));
        assert!(!is_manageable_mcp_name(""));
    }
}
