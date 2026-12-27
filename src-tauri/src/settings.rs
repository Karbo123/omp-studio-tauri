// 设置存储：userData/settings.json。启动时读一次，之后以内存为准：每次修改立即生效、推送 settings 事件；
// 写盘在后台串行做（原子写），退出前等它写完。字段校验和 Electron 版 settings-store.ts 一致：坏字段回落到默认值。
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};

use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const FONT_SIZE_STEPS: [i32; 11] = [12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22];
pub const DEFAULT_FONT_SIZE: i32 = 15;

pub const THEME_NAMES: [&str; 18] = [
    "light",
    "dark",
    "whale-dark",
    "whale-light",
    "sakura",
    "night-sakura",
    "leek",
    "synthwave",
    "matrix",
    "dracula",
    "tokyo-night",
    "catppuccin-latte",
    "catppuccin-mocha",
    "nord",
    "rose-pine",
    "celadon",
    "ink",
    "vermilion",
];

pub const PROMPT_ENHANCE_STYLES: [&str; 5] = ["polish", "spec", "debug", "concise", "custom"];
pub const PROMPT_ENHANCE_CUSTOM_MAX_CHARS: usize = 1_000;

/// 命名主题是不是深色（`system` 交给窗口/系统判断，调用方处理）。和渲染进程的主题定义一致：
/// light、whale-light、sakura、catppuccin-latte、celadon、ink 是浅色，其余命名主题都是深色。
pub fn theme_is_dark(theme: &str) -> bool {
    !matches!(
        theme,
        "light" | "whale-light" | "sakura" | "catppuccin-latte" | "celadon" | "ink"
    )
}

/// 设置里的主题 + 系统当前是否深色 → 实际深色。主题变化时把它推给正在跑的 TSP 会话（theme 事件）。
pub fn resolved_dark(theme: &str, system_dark: bool) -> bool {
    if theme == "system" {
        system_dark
    } else {
        theme_is_dark(theme)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptEnhanceSettings {
    pub style: String,
    pub custom_instruction: String,
    pub include_history: bool,
    pub include_git: bool,
}

impl Default for PromptEnhanceSettings {
    fn default() -> Self {
        Self {
            style: "polish".into(),
            custom_instruction: String::new(),
            include_history: true,
            include_git: false,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StudioSettings {
    pub locale: String,
    pub theme: String,
    pub backdrop: String,
    pub backdrop_strength: String,
    pub custom_backdrop: Option<String>,
    pub glass: bool,
    pub reduce_motion: bool,
    pub enter_while_running: String,
    pub sound_on_done: bool,
    pub copy_on_select: bool,
    pub tool_heads_only: bool,
    pub group_tool_calls: bool,
    pub show_pre_compaction_history: bool,
    /// 内嵌的 omp-dynamic-workflows 插件：打开后自动安装/启用，关闭后隐藏入口并停用插件。
    /// 首次启动默认关闭，用户明确打开才写 ~/.omp/plugins。
    pub dynamic_workflow_enabled: bool,
    pub terminal_shell: Option<String>,
    pub proxy: Option<String>,
    pub font_size: i32,
    /// 对话区字号：None = 跟随界面字号。
    pub chat_font_size: Option<i32>,
    /// 输入框字号：None = 跟随对话区字号。
    pub composer_font_size: Option<i32>,
    pub yolo_confirmed: bool,
    pub pet_enabled: bool,
    pub pet_talk: bool,
    pub prompt_enhance: PromptEnhanceSettings,
}

impl Default for StudioSettings {
    fn default() -> Self {
        Self {
            locale: "system".into(),
            theme: "system".into(),
            backdrop: "theme".into(),
            backdrop_strength: "medium".into(),
            custom_backdrop: None,
            glass: false,
            reduce_motion: false,
            enter_while_running: "steer".into(),
            sound_on_done: false,
            copy_on_select: true,
            tool_heads_only: false,
            group_tool_calls: true,
            show_pre_compaction_history: true,
            // 内置插件默认启用（owner request，2026-12-27）；只有显式保存为 false 才关闭。
            dynamic_workflow_enabled: true,
            terminal_shell: None,
            proxy: None,
            font_size: DEFAULT_FONT_SIZE,
            chat_font_size: None,
            composer_font_size: None,
            yolo_confirmed: false,
            pet_enabled: true,
            pet_talk: true,
            prompt_enhance: PromptEnhanceSettings::default(),
        }
    }
}

pub struct SettingsStore {
    value: Arc<RwLock<StudioSettings>>,
    file: std::path::PathBuf,
    saving: Arc<Mutex<SaveState>>,
}

#[derive(Default)]
struct SaveState {
    running: bool,
    dirty: bool,
}

impl SettingsStore {
    pub fn load(file: std::path::PathBuf) -> Self {
        let value = match fs::read_to_string(&file) {
            Ok(text) => match serde_json::from_str::<Value>(&text) {
                Ok(raw) => sanitize(&raw),
                Err(error) => {
                    log::error!("{} 不是合法 JSON，按默认值处理: {error}", file.display());
                    StudioSettings::default()
                }
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => StudioSettings::default(),
            Err(error) => {
                log::error!("读取 {} 失败: {error}", file.display());
                StudioSettings::default()
            }
        };
        Self {
            value: Arc::new(RwLock::new(value)),
            file,
            saving: Arc::new(Mutex::new(SaveState::default())),
        }
    }

    pub fn get(&self) -> StudioSettings {
        self.value.read().clone()
    }

    /// 设置里的代理（已经过 normalize）；空 = 跟随系统代理。
    pub fn proxy(&self) -> Option<String> {
        self.value.read().proxy.clone()
    }

    /// 以内存为准立即生效，然后异步写盘；写盘排队期间再改，只写最后一次的值。
    pub fn update(&self, next: StudioSettings) {
        *self.value.write() = next.clone();
        self.save_async();
    }

    pub fn update_fields(&self, patch: impl FnOnce(&mut StudioSettings)) -> StudioSettings {
        let next = {
            let mut guard = self.value.write();
            patch(&mut guard);
            guard.clone()
        };
        self.save_async();
        next
    }

    fn save_async(&self) {
        // 一次只排一个写盘任务；任务每次开始写时读最新值，写完发现又改了就再写一次。
        let mut state = self
            .saving
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if state.running {
            state.dirty = true;
            return;
        }
        state.running = true;
        drop(state);
        let file = self.file.clone();
        let saving = Arc::clone(&self.saving);
        let value = Arc::clone(&self.value);
        std::thread::spawn(move || loop {
            let snapshot = value.read().clone();
            if let Err(error) = write_json_atomic(&file, &snapshot) {
                log::error!("保存 settings.json 失败: {error}");
            }
            let mut state = saving.lock().unwrap_or_else(|poison| poison.into_inner());
            if !state.dirty {
                state.running = false;
                break;
            }
            state.dirty = false;
        });
    }

    /// 退出前等排着的写盘完成（最多等 timeout）。没有写盘在跑时立即返回。
    pub fn flush(&self, timeout: std::time::Duration) {
        let deadline = std::time::Instant::now() + timeout;
        loop {
            let running = self
                .saving
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .running;
            if !running || std::time::Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
}

/// 先写临时文件再改名；Windows 上 rename 覆盖刚被读过的文件可能短暂失败（杀软 / 索引），有限次重试。
pub fn write_json_atomic(file: &Path, value: &impl Serialize) -> std::io::Result<()> {
    let text = serde_json::to_string_pretty(value)?;
    write_text_atomic(file, &text)
}

pub fn write_text_atomic(file: &Path, text: &str) -> std::io::Result<()> {
    if let Some(parent) = file.parent() {
        fs::create_dir_all(parent)?;
    }
    let temp = file.with_extension(format!(
        "{}.tmp",
        file.extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or("json")
    ));
    fs::write(&temp, text)?;
    let mut last_error = None;
    for attempt in 1..=8u64 {
        match fs::rename(&temp, file) {
            Ok(()) => return Ok(()),
            Err(error) => {
                // 只重试占用 / 权限类错误；ErrorKind::Other 会把磁盘错误也拖成 8 次无谓重试。
                let transient = matches!(error.raw_os_error(), Some(5 | 13 | 16 | 32 | 33))
                    || error.kind() == std::io::ErrorKind::PermissionDenied;
                if !transient {
                    let _ = fs::remove_file(&temp);
                    return Err(error);
                }
                last_error = Some(error);
                if attempt < 8 {
                    std::thread::sleep(std::time::Duration::from_millis(25 * attempt));
                }
            }
        }
    }
    let _ = fs::remove_file(&temp);
    Err(last_error.unwrap_or_else(|| std::io::Error::other("rename failed")))
}

pub fn read_json_file(file: &Path) -> Option<Value> {
    let text = match fs::read_to_string(file) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
        Err(error) => {
            log::error!("读取 {} 失败: {error}", file.display());
            return None;
        }
    };
    match serde_json::from_str(&text) {
        Ok(value) => Some(value),
        Err(error) => {
            log::error!("{} 不是合法 JSON，按默认值处理: {error}", file.display());
            None
        }
    }
}

fn as_record(value: &Value) -> Option<&serde_json::Map<String, Value>> {
    value.as_object()
}

fn field_bool(raw: Option<&Value>, fallback: bool) -> bool {
    raw.and_then(Value::as_bool).unwrap_or(fallback)
}

fn field_string(raw: Option<&Value>, fallback: &str) -> String {
    raw.and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| fallback.to_owned())
}

fn field_one_of(raw: Option<&Value>, allowed: &[&str], fallback: &str) -> String {
    raw.and_then(Value::as_str)
        .filter(|value| allowed.contains(value))
        .map(str::to_owned)
        .unwrap_or_else(|| fallback.to_owned())
}

fn field_theme(raw: Option<&Value>) -> String {
    let value = raw.and_then(Value::as_str);
    if value == Some("system") {
        return "system".into();
    }
    field_one_of(raw, &THEME_NAMES, "system")
}

fn field_backdrop_file(raw: Option<&Value>) -> Option<String> {
    let value = raw?.as_str()?;
    if is_backdrop_file(value) {
        Some(value.to_owned())
    } else {
        None
    }
}

pub fn is_backdrop_file(name: &str) -> bool {
    let Some((hash, ext)) = name.rsplit_once('.') else {
        return false;
    };
    hash.len() == 64
        && hash
            .chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        && matches!(ext, "png" | "jpg" | "jpeg" | "webp" | "gif" | "avif")
}

fn field_terminal_shell(raw: Option<&Value>) -> Option<String> {
    let value = raw?.as_str()?;
    if value.len() <= 1024 && Path::new(value).is_absolute() {
        Some(value.to_owned())
    } else {
        None
    }
}

fn field_proxy(raw: Option<&Value>) -> Option<String> {
    let value = raw?.as_str()?;
    normalize_proxy_url(value)
}

/// 和 shared/proxy.ts 一致：只认 http / https / socks5，不带账号密码、路径和参数。
pub fn normalize_proxy_url(text: &str) -> Option<String> {
    let trimmed = text.trim();
    let url = url::Url::parse(trimmed).ok()?;
    if !matches!(url.scheme(), "http" | "https" | "socks5") {
        return None;
    }
    if url.host_str().is_none() || !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    if url.path() != "/" && !url.path().is_empty() {
        return None;
    }
    if url.query().is_some() || url.fragment().is_some() {
        return None;
    }
    let mut out = format!("{}://{}", url.scheme(), url.host_str()?);
    if let Some(port) = url.port() {
        out.push(':');
        out.push_str(&port.to_string());
    }
    Some(out)
}

fn field_font_size(raw: Option<&Value>) -> i32 {
    raw.and_then(Value::as_i64)
        .map(|value| value as i32)
        .filter(|value| FONT_SIZE_STEPS.contains(value))
        .unwrap_or(DEFAULT_FONT_SIZE)
}

/// 对话区、输入框字号：null / 缺失 / 非法值 = 跟随上一级。
fn field_follow_font_size(raw: Option<&Value>) -> Option<i32> {
    raw.and_then(Value::as_i64)
        .map(|value| value as i32)
        .filter(|value| FONT_SIZE_STEPS.contains(value))
}

fn sanitize_prompt_enhance(raw: Option<&Value>) -> PromptEnhanceSettings {
    let Some(record) = raw.and_then(as_record) else {
        return PromptEnhanceSettings::default();
    };
    let defaults = PromptEnhanceSettings::default();
    let style = field_one_of(record.get("style"), &PROMPT_ENHANCE_STYLES, &defaults.style);
    let custom_instruction = record
        .get("customInstruction")
        .and_then(Value::as_str)
        .map(|value| {
            value
                .chars()
                .take(PROMPT_ENHANCE_CUSTOM_MAX_CHARS)
                .collect()
        })
        .unwrap_or(defaults.custom_instruction);
    PromptEnhanceSettings {
        style,
        custom_instruction,
        include_history: field_bool(record.get("includeHistory"), defaults.include_history),
        include_git: field_bool(record.get("includeGit"), defaults.include_git),
    }
}

/// 逐字段校验，坏的字段回落到默认值（文件可能被手改，或来自别的版本）。
pub fn sanitize(raw: &Value) -> StudioSettings {
    let Some(record) = as_record(raw) else {
        return StudioSettings::default();
    };
    let defaults = StudioSettings::default();
    StudioSettings {
        locale: field_one_of(
            record.get("locale"),
            &["system", "zh-CN", "en"],
            &defaults.locale,
        ),
        theme: field_theme(record.get("theme")),
        backdrop: field_one_of(
            record.get("backdrop"),
            &["theme", "custom", "none"],
            &defaults.backdrop,
        ),
        backdrop_strength: field_one_of(
            record.get("backdropStrength"),
            &["low", "medium", "high"],
            &defaults.backdrop_strength,
        ),
        custom_backdrop: field_backdrop_file(record.get("customBackdrop")),
        glass: field_bool(record.get("glass"), defaults.glass),
        reduce_motion: field_bool(record.get("reduceMotion"), defaults.reduce_motion),
        enter_while_running: field_one_of(
            record.get("enterWhileRunning"),
            &["steer", "followUp"],
            &defaults.enter_while_running,
        ),
        sound_on_done: field_bool(record.get("soundOnDone"), defaults.sound_on_done),
        copy_on_select: field_bool(record.get("copyOnSelect"), defaults.copy_on_select),
        tool_heads_only: field_bool(record.get("toolHeadsOnly"), defaults.tool_heads_only),
        group_tool_calls: field_bool(record.get("groupToolCalls"), defaults.group_tool_calls),
        show_pre_compaction_history: field_bool(
            record.get("showPreCompactionHistory"),
            defaults.show_pre_compaction_history,
        ),
        dynamic_workflow_enabled: field_bool(
            record.get("dynamicWorkflowEnabled"),
            defaults.dynamic_workflow_enabled,
        ),
        terminal_shell: field_terminal_shell(record.get("terminalShell")),
        proxy: field_proxy(record.get("proxy")),
        font_size: field_font_size(record.get("fontSize")),
        chat_font_size: field_follow_font_size(record.get("chatFontSize")),
        composer_font_size: field_follow_font_size(record.get("composerFontSize")),
        yolo_confirmed: field_bool(record.get("yoloConfirmed"), defaults.yolo_confirmed),
        pet_enabled: field_bool(record.get("petEnabled"), defaults.pet_enabled),
        pet_talk: field_bool(record.get("petTalk"), defaults.pet_talk),
        prompt_enhance: sanitize_prompt_enhance(record.get("promptEnhance")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn defaults_round_trip() {
        let settings = sanitize(&json!({}));
        assert_eq!(settings.font_size, DEFAULT_FONT_SIZE);
        assert_eq!(settings.chat_font_size, None);
        assert_eq!(settings.composer_font_size, None);
        assert_eq!(settings.theme, "system");
        assert!(settings.copy_on_select);
        assert!(settings.dynamic_workflow_enabled);
        assert_eq!(settings.prompt_enhance.style, "polish");
    }

    #[test]
    fn bad_fields_fall_back() {
        let settings = sanitize(&json!({
            "theme": "no-such-theme",
            "fontSize": 99,
            "chatFontSize": 99,
            "composerFontSize": "big",
            "terminalShell": "relative/path",
            "proxy": "http://user:pass@host:1/",
            "promptEnhance": { "style": "wat", "customInstruction": "x".repeat(2000) }
        }));
        assert_eq!(settings.theme, "system");
        assert_eq!(settings.font_size, DEFAULT_FONT_SIZE);
        assert_eq!(settings.chat_font_size, None);
        assert_eq!(settings.composer_font_size, None);
        assert_eq!(settings.terminal_shell, None);
        assert_eq!(settings.proxy, None);
        assert_eq!(settings.dynamic_workflow_enabled, true);
        assert_eq!(settings.prompt_enhance.style, "polish");
        assert_eq!(
            settings.prompt_enhance.custom_instruction.chars().count(),
            1000
        );
    }

    #[test]
    fn dynamic_workflow_explicit_false_is_kept() {
        let settings = sanitize(&json!({ "dynamicWorkflowEnabled": false }));
        assert!(!settings.dynamic_workflow_enabled);
        let missing = sanitize(&json!({ "dynamicWorkflowEnabled": "bad" }));
        assert!(missing.dynamic_workflow_enabled);
    }

    #[test]
    fn follow_font_sizes_accept_steps_and_null() {
        let settings = sanitize(&json!({ "chatFontSize": 18, "composerFontSize": null }));
        assert_eq!(settings.chat_font_size, Some(18));
        assert_eq!(settings.composer_font_size, None);
        let settings = sanitize(&json!({ "chatFontSize": null, "composerFontSize": 12 }));
        assert_eq!(settings.chat_font_size, None);
        assert_eq!(settings.composer_font_size, Some(12));
    }

    #[test]
    fn proxy_normalization() {
        assert_eq!(
            normalize_proxy_url(" http://127.0.0.1:7890 "),
            Some("http://127.0.0.1:7890".into())
        );
        assert_eq!(
            normalize_proxy_url("socks5://localhost"),
            Some("socks5://localhost".into())
        );
        assert_eq!(normalize_proxy_url("http://host/path"), None);
        assert_eq!(normalize_proxy_url("ftp://host"), None);
    }
}
