// shell：命令处理在各自的功能模块里；这里只做分发，返回 None 表示不是本功能的命令。
use serde_json::Value;
use tauri::AppHandle;

use crate::state::AppState;

pub fn dispatch(
    _app: &AppHandle,
    _state: &AppState,
    _name: &str,
    _args: &[Value],
) -> Option<Result<Value, String>> {
    None
}
