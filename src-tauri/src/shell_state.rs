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
        let mut seen = std::collections::HashSet::new();
        for key in keys.iter().filter_map(Value::as_str) {
            if key.is_empty() || key.len() > 4096 || !seen.insert(key.to_owned()) {
                shell.folder_order.clear();
                break;
            }
            shell.folder_order.push(key.to_owned());
        }
        if shell.folder_order.len() > 500 {
            shell.folder_order.clear();
        }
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
