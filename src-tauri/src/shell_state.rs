// 外壳界面状态：userData/window-state.json 的 shell 部分（窗口位置、尺寸、最大化也在同一个文件里）。
// 字段各自校验：旧文件缺字段或某一项越界，只影响那一项。
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::settings::{read_json_file, write_json_atomic};

pub const SIDEBAR_WIDTH_RANGE: (i64, i64) = (200, 360);
pub const TERMINAL_HEIGHT_RANGE: (i64, i64) = (120, 4000);
pub const CONVERSATION_WIDTH_RANGE: (f64, f64) = (10.0, 100.0);
pub const SIDEBAR_FILES_SHARE_RANGE: (i64, i64) = (15, 85);
pub const SIDEBAR_VIEWS: [&str; 4] = ["path", "semantic", "tags", "recent"];
const LEGACY_DEFAULT_SIDEBAR_WIDTH: i64 = 264;
const FOLDER_KEYS_MAX: usize = 500;
const FOLDER_KEY_MAX_BYTES: usize = 4096;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShellState {
    pub sidebar_width: i64,
    pub sidebar_collapsed: bool,
    pub terminal_height: i64,
    pub history_order: String,
    pub sidebar_view: String,
    pub sidebar_flatten: bool,
    pub conversation_width: Option<f64>,
    pub folder_order: Vec<String>,
    pub pinned_folders: Vec<String>,
    pub sidebar_files_open: bool,
    pub sidebar_files_share: Option<i64>,
    pub open_tabs: Vec<String>,
    pub active_tab: Option<String>,
    pub task_colors: Map<String, Value>,
}

impl Default for ShellState {
    fn default() -> Self {
        Self {
            sidebar_width: 240,
            sidebar_collapsed: false,
            terminal_height: 280,
            history_order: "folder".into(),
            sidebar_view: "path".into(),
            sidebar_flatten: false,
            conversation_width: None,
            folder_order: Vec::new(),
            pinned_folders: Vec::new(),
            sidebar_files_open: true,
            sidebar_files_share: None,
            open_tabs: Vec::new(),
            active_tab: None,
            task_colors: Map::new(),
        }
    }
}

pub struct ShellStore {
    value: ShellState,
    file: PathBuf,
}

impl ShellStore {
    pub fn load(file: PathBuf) -> Self {
        let value = read_json_file(&file)
            .and_then(|value| value.get("shell").cloned())
            .map(|shell| sanitize(&shell))
            .unwrap_or_default();
        Self { value, file }
    }

    pub fn get(&self) -> ShellState {
        self.value.clone()
    }

    /// 只改渲染进程负责的字段；文件里的 bounds / maximized / trayNoticeShown 原样保留。
    pub fn set(&mut self, patch: ShellState) {
        self.value = patch;
        // window-state.json 同时存窗口位置：两个模块读改写要串行。
        let _guard = crate::window_state::file_lock().lock();
        let mut file = read_json_file(&self.file).unwrap_or_else(|| json!({}));
        if let Some(record) = file.as_object_mut() {
            record.insert(
                "shell".into(),
                serde_json::to_value(&self.value).unwrap_or(Value::Null),
            );
        } else {
            file = json!({ "shell": serde_json::to_value(&self.value).unwrap_or(Value::Null) });
        }
        if let Err(error) = write_json_atomic(&self.file, &file) {
            log::error!("保存 window-state.json 失败: {error}");
        }
    }
}

fn sanitize(raw: &Value) -> ShellState {
    let mut shell = ShellState::default();
    let Some(record) = raw.as_object() else {
        return shell;
    };
    if let Some(width) = record.get("sidebarWidth").and_then(Value::as_i64) {
        if (SIDEBAR_WIDTH_RANGE.0..=SIDEBAR_WIDTH_RANGE.1).contains(&width)
            && width != LEGACY_DEFAULT_SIDEBAR_WIDTH
        {
            shell.sidebar_width = width;
        }
    }
    if let Some(collapsed) = record.get("sidebarCollapsed").and_then(Value::as_bool) {
        shell.sidebar_collapsed = collapsed;
    }
    if let Some(height) = record.get("terminalHeight").and_then(Value::as_i64) {
        if (TERMINAL_HEIGHT_RANGE.0..=TERMINAL_HEIGHT_RANGE.1).contains(&height) {
            shell.terminal_height = height;
        }
    }
    if let Some(order) = record.get("historyOrder").and_then(Value::as_str) {
        if order == "folder" || order == "chats" {
            shell.history_order = order.to_owned();
        }
    }
    if let Some(view) = record.get("sidebarView").and_then(Value::as_str) {
        if SIDEBAR_VIEWS.contains(&view) {
            shell.sidebar_view = view.to_owned();
        }
    }
    if let Some(flatten) = record.get("sidebarFlatten").and_then(Value::as_bool) {
        shell.sidebar_flatten = flatten;
    }
    if let Some(width) = record.get("conversationWidth").and_then(Value::as_f64) {
        if (CONVERSATION_WIDTH_RANGE.0..=CONVERSATION_WIDTH_RANGE.1).contains(&width) {
            shell.conversation_width = Some((width * 100.0).round() / 100.0);
        }
    }
    if let Some(keys) = record.get("folderOrder").and_then(Value::as_array) {
        shell.folder_order = sanitize_folder_keys(keys).unwrap_or_default();
    }
    if let Some(keys) = record.get("pinnedFolders").and_then(Value::as_array) {
        shell.pinned_folders = sanitize_folder_keys(keys).unwrap_or_default();
    }
    if let Some(open) = record.get("sidebarFilesOpen").and_then(Value::as_bool) {
        shell.sidebar_files_open = open;
    }
    if let Some(share) = record.get("sidebarFilesShare").and_then(Value::as_i64) {
        if (SIDEBAR_FILES_SHARE_RANGE.0..=SIDEBAR_FILES_SHARE_RANGE.1).contains(&share) {
            shell.sidebar_files_share = Some(share);
        }
    }
    if let Some(tabs) = record.get("openTabs").and_then(Value::as_array) {
        let mut seen = std::collections::HashSet::new();
        for id in tabs.iter().filter_map(Value::as_str) {
            if id.is_empty() || !seen.insert(id.to_owned()) {
                shell.open_tabs.clear();
                break;
            }
            shell.open_tabs.push(id.to_owned());
        }
        if shell.open_tabs.len() > 1000 {
            shell.open_tabs.clear();
        }
    }
    if let Some(active) = record.get("activeTab").and_then(Value::as_str) {
        shell.active_tab = Some(active.to_owned());
    }
    if let Some(colors) = record.get("taskColors").and_then(Value::as_object) {
        if colors.len() <= 1000 {
            for (id, color) in colors {
                if let Some(value) = color.as_i64() {
                    if (1..=6).contains(&value) && !id.is_empty() {
                        shell.task_colors.insert(id.clone(), json!(value));
                    }
                }
            }
        }
    }
    shell
}

/// 侧栏文件夹 key 列表（folderOrder / pinnedFolders）：非空、不超过 limits 里的长度、不重复，最多 500 个；
/// 任一项不合法就整份丢掉（回到默认空列表）。旧 window-state.json 没有 pinnedFolders 时保持空列表。
fn sanitize_folder_keys(keys: &[Value]) -> Option<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for key in keys.iter().filter_map(Value::as_str) {
        if key.is_empty() || key.len() > FOLDER_KEY_MAX_BYTES || !seen.insert(key.to_owned()) {
            return None;
        }
        out.push(key.to_owned());
    }
    if out.len() > FOLDER_KEYS_MAX {
        return None;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults() {
        let shell = sanitize(&json!({}));
        assert_eq!(shell.sidebar_width, 240);
        assert_eq!(shell.terminal_height, 280);
        assert_eq!(shell.history_order, "folder");
        assert_eq!(shell.sidebar_view, "path");
        assert!(!shell.sidebar_flatten);
        assert!(shell.folder_order.is_empty());
        assert!(shell.pinned_folders.is_empty());
    }

    #[test]
    fn pinned_folders_are_sanitized_and_old_files_still_load() {
        let shell = sanitize(&json!({
            "folderOrder": ["c:/work/app"],
            "pinnedFolders": ["c:/work/lib", "d:/notes"]
        }));
        assert_eq!(shell.folder_order, vec!["c:/work/app"]);
        assert_eq!(shell.pinned_folders, vec!["c:/work/lib", "d:/notes"]);

        // 旧 window-state.json 没有 pinnedFolders：置顶为空，文件夹顺序照旧。
        let old = sanitize(&json!({ "folderOrder": ["c:/work/app"] }));
        assert_eq!(old.folder_order, vec!["c:/work/app"]);
        assert!(old.pinned_folders.is_empty());

        // 坏的置顶整份丢掉，不影响 folderOrder。
        let duplicates = sanitize(&json!({
            "folderOrder": ["a"],
            "pinnedFolders": ["a", "a"]
        }));
        assert_eq!(duplicates.folder_order, vec!["a"]);
        assert!(duplicates.pinned_folders.is_empty());

        assert!(sanitize(&json!({ "pinnedFolders": [""] })).pinned_folders.is_empty());
        assert!(sanitize(&json!({ "pinnedFolders": ["a".repeat(FOLDER_KEY_MAX_BYTES + 1)] }))
            .pinned_folders
            .is_empty());
        let many: Vec<String> = (0..=FOLDER_KEYS_MAX).map(|index| format!("k{index}")).collect();
        assert!(sanitize(&json!({ "pinnedFolders": many })).pinned_folders.is_empty());
        assert!(sanitize(&json!({ "pinnedFolders": "c:/work/app" }))
            .pinned_folders
            .is_empty());
    }

    #[test]
    fn pinned_folders_round_trip_and_preserve_window_state() {
        let dir = std::env::temp_dir().join(format!("omp-studio-shell-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let old_file = dir.join("old-window-state.json");
        std::fs::write(
            &old_file,
            r#"{ "shell": { "folderOrder": ["c:/work/app"] }, "bounds": { "x": 1 } }"#,
        )
        .unwrap();
        let mut store = ShellStore::load(old_file.clone());
        assert_eq!(store.get().folder_order, vec!["c:/work/app"]);
        assert!(store.get().pinned_folders.is_empty());

        let mut state = store.get();
        state.pinned_folders = vec!["c:/work/lib".into()];
        store.set(state);
        let raw: Value = serde_json::from_str(&std::fs::read_to_string(&old_file).unwrap()).unwrap();
        assert_eq!(raw["shell"]["pinnedFolders"], json!(["c:/work/lib"]));
        assert_eq!(raw["bounds"], json!({ "x": 1 }));
        assert_eq!(
            ShellStore::load(old_file).get().pinned_folders,
            vec!["c:/work/lib"]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sidebar_view_and_flatten_are_sanitized() {
        let shell = sanitize(&json!({
            "sidebarView": "tags",
            "sidebarFlatten": true
        }));
        assert_eq!(shell.sidebar_view, "tags");
        assert!(shell.sidebar_flatten);

        for view in SIDEBAR_VIEWS {
            let shell = sanitize(&json!({ "sidebarView": view }));
            assert_eq!(shell.sidebar_view, view);
        }

        let shell = sanitize(&json!({
            "sidebarView": "archived",
            "sidebarFlatten": "yes"
        }));
        assert_eq!(shell.sidebar_view, "path");
        assert!(!shell.sidebar_flatten);

        let shell = sanitize(&json!({
            "sidebarView": 42,
            "sidebarFlatten": null
        }));
        assert_eq!(shell.sidebar_view, "path");
        assert!(!shell.sidebar_flatten);
    }

    #[test]
    fn legacy_sidebar_width_is_default() {
        let shell = sanitize(&json!({ "sidebarWidth": 264 }));
        assert_eq!(shell.sidebar_width, 240);
    }

    #[test]
    fn bad_fields_are_dropped() {
        let shell = sanitize(&json!({
            "sidebarWidth": 10,
            "terminalHeight": 10,
            "conversationWidth": 200,
            "folderOrder": ["a", "a"],
            "taskColors": { "t1": 9, "t2": 3 }
        }));
        assert_eq!(shell.sidebar_width, 240);
        assert_eq!(shell.terminal_height, 280);
        assert_eq!(shell.conversation_width, None);
        assert!(shell.folder_order.is_empty());
        assert_eq!(shell.task_colors.get("t2"), Some(&json!(3)));
        assert!(!shell.task_colors.contains_key("t1"));
    }
}
