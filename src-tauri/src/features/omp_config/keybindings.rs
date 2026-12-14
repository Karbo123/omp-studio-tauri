// 读 omp 的用户键位文件（只读，不写、不迁移）：`<agent 目录>/keybindings.yml`，其次 `.yaml`，再其次旧的 `.json`。
// 解析不了的文件按"没有覆盖"处理。默认键位加用户覆盖，去掉 studio 占用的键。
use std::path::Path;

use serde::Serialize;
use serde_json::Value;

use crate::state::AppState;

use super::agent_dir;

#[derive(Clone, Debug, Serialize)]
pub struct OmpKeybinding {
    pub action: String,
    pub chords: Vec<String>,
}

struct ActionDef {
    action: &'static str,
    legacy: &'static str,
    defaults: &'static [&'static str],
}

const ACTIONS: [ActionDef; 9] = [
    ActionDef {
        action: "app.thinking.cycle",
        legacy: "cycleThinkingLevel",
        defaults: &["shift+tab"],
    },
    ActionDef {
        action: "app.thinking.toggle",
        legacy: "toggleThinking",
        defaults: &["ctrl+t"],
    },
    ActionDef {
        action: "app.model.cycleForward",
        legacy: "cycleModelForward",
        defaults: &["ctrl+p"],
    },
    ActionDef {
        action: "app.model.cycleBackward",
        legacy: "cycleModelBackward",
        defaults: &["shift+ctrl+p"],
    },
    ActionDef {
        action: "app.model.selectTemporary",
        legacy: "selectModelTemporary",
        defaults: &["alt+p"],
    },
    ActionDef {
        action: "app.plan.toggle",
        legacy: "togglePlanMode",
        defaults: &["alt+shift+p"],
    },
    ActionDef {
        action: "app.history.search",
        legacy: "historySearch",
        defaults: &["ctrl+r"],
    },
    ActionDef {
        action: "app.retry",
        legacy: "retry",
        defaults: &["f5", "alt+r"],
    },
    ActionDef {
        action: "app.message.dequeue",
        legacy: "dequeue",
        defaults: &["alt+up", "shift+up"],
    },
];

/// studio 自己占用（或属于输入框的文字编辑 / 窗口）的键，永远不转发。
const STUDIO_RESERVED: [&str; 64] = [
    "ctrl+n",
    "ctrl+shift+n",
    "ctrl+shift+o",
    "ctrl+shift+d",
    "ctrl+shift+e",
    "ctrl+shift+r",
    "ctrl+k",
    "ctrl+f",
    "ctrl+,",
    "ctrl+b",
    "ctrl+j",
    "ctrl+l",
    "ctrl+`",
    "ctrl+tab",
    "ctrl+shift+tab",
    "ctrl+shift+{",
    "ctrl+shift+}",
    "ctrl+shift+f",
    "ctrl+shift+up",
    "ctrl+shift+down",
    "ctrl+1",
    "ctrl+2",
    "ctrl+3",
    "ctrl+4",
    "ctrl+5",
    "ctrl+6",
    "ctrl+7",
    "ctrl+8",
    "ctrl+9",
    "f6",
    "shift+f6",
    "alt+left",
    "alt+right",
    "ctrl+o",
    "ctrl+enter",
    "ctrl+shift+c",
    "ctrl+alt+c",
    "alt+m",
    "alt+t",
    "alt+e",
    "alt+shift+m",
    "alt+shift+t",
    "alt+shift+e",
    "ctrl+a",
    "ctrl+c",
    "ctrl+x",
    "ctrl+v",
    "ctrl+z",
    "ctrl+y",
    "ctrl+shift+z",
    "ctrl+shift+v",
    "ctrl+d",
    "ctrl+w",
    "ctrl+q",
    "ctrl+backspace",
    "ctrl+delete",
    "ctrl+left",
    "ctrl+right",
    "ctrl+up",
    "ctrl+down",
    "ctrl+home",
    "ctrl+end",
    "ctrl+shift+left",
    "ctrl+shift+right",
];

fn is_reserved(chord: &str) -> bool {
    STUDIO_RESERVED.contains(&chord)
}

fn is_forwardable(chord: &str) -> bool {
    let parts: Vec<&str> = chord.split('+').collect();
    if parts.contains(&"ctrl") || parts.contains(&"alt") {
        return true;
    }
    if chord == "shift+tab" {
        return true;
    }
    let last = parts.last().copied().unwrap_or("");
    let mut chars = last.chars();
    if chars.next() != Some('f') {
        return false;
    }
    let digits: String = chars.collect();
    !digits.is_empty() && digits.len() <= 2 && digits.chars().all(|ch| ch.is_ascii_digit())
}

fn normalize_key(raw: &str) -> String {
    let lower = raw.to_lowercase();
    match lower.as_str() {
        "arrowup" | "↑" => "up".into(),
        "arrowdown" | "↓" => "down".into(),
        "arrowleft" | "←" => "left".into(),
        "arrowright" | "→" => "right".into(),
        "esc" => "escape".into(),
        "return" => "enter".into(),
        " " | "␣" => "space".into(),
        "del" => "delete".into(),
        "⇥" => "tab".into(),
        "⏎" => "enter".into(),
        "⌫" => "backspace".into(),
        "⌦" => "delete".into(),
        "⇞" => "pageup".into(),
        "⇟" => "pagedown".into(),
        "↖" => "home".into(),
        "↘" => "end".into(),
        _ => lower,
    }
}

fn modifier_glyph(ch: char) -> Option<&'static str> {
    match ch {
        '⌃' => Some("ctrl"),
        '⌥' => Some("alt"),
        '⇧' => Some("shift"),
        '⌘' => Some("meta"),
        _ => None,
    }
}

fn modifier_word(word: &str) -> Option<&'static str> {
    match word.to_ascii_lowercase().as_str() {
        "ctrl" | "control" => Some("ctrl"),
        "alt" | "option" | "opt" => Some("alt"),
        "shift" => Some("shift"),
        "meta" | "cmd" | "command" | "super" | "win" => Some("meta"),
        _ => None,
    }
}

/// `kbd` 节点的 keys（["alt","up"]、["F5"]、["⌥P"]、["Ctrl+Enter"]）→ 规范写法。
pub fn chord_from_kbd(keys: &[String]) -> Option<String> {
    if keys.is_empty() {
        return None;
    }
    let mut ctrl = false;
    let mut alt = false;
    let mut shift = false;
    let mut meta = false;
    let mut key = String::new();
    for item in keys {
        if item.is_empty() {
            return None;
        }
        let tokens: Vec<&str> = if item.chars().count() > 1 && item.contains('+') {
            item.split('+').collect()
        } else {
            vec![item.as_str()]
        };
        for token in tokens {
            let mut rest = token.trim();
            if rest.is_empty() {
                return None;
            }
            while rest.chars().count() > 1 {
                let first = rest.chars().next().expect("first char");
                let Some(modifier) = modifier_glyph(first) else {
                    break;
                };
                match modifier {
                    "ctrl" => ctrl = true,
                    "alt" => alt = true,
                    "shift" => shift = true,
                    _ => meta = true,
                }
                rest = &rest[first.len_utf8()..];
            }
            if let Some(modifier) = modifier_glyph(rest.chars().next().unwrap_or('\0')) {
                match modifier {
                    "ctrl" => ctrl = true,
                    "alt" => alt = true,
                    "shift" => shift = true,
                    _ => meta = true,
                }
            } else if let Some(modifier) = modifier_word(rest) {
                match modifier {
                    "ctrl" => ctrl = true,
                    "alt" => alt = true,
                    "shift" => shift = true,
                    _ => meta = true,
                }
            } else if key.is_empty() {
                key = normalize_key(rest);
            } else {
                return None;
            }
        }
    }
    if meta || key.is_empty() {
        return None;
    }
    let mut parts = Vec::new();
    if ctrl {
        parts.push("ctrl");
    }
    if alt {
        parts.push("alt");
    }
    if shift {
        parts.push("shift");
    }
    parts.push(&key);
    Some(parts.join("+"))
}

fn valid_keys(value: Option<&Value>) -> Option<Vec<String>> {
    match value? {
        Value::String(text) => Some(vec![text.clone()]),
        Value::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(item.as_str()?.to_string());
            }
            Some(out)
        }
        _ => None,
    }
}

/// 默认键位加用户覆盖，算出转发给 omp 的键。`user` 是 keybindings 文件解析后的值（None = 没有文件）。
pub fn resolve_omp_keybindings(user: Option<&Value>) -> Vec<OmpKeybinding> {
    let record = user.and_then(Value::as_object);
    let mut out = Vec::new();
    for def in ACTIONS.iter() {
        let overridden = record
            .and_then(|map| valid_keys(map.get(def.action)))
            .or_else(|| record.and_then(|map| valid_keys(map.get(def.legacy))));
        let keys: Vec<String> = match overridden {
            Some(keys) => keys,
            None => def.defaults.iter().map(|key| (*key).to_string()).collect(),
        };
        let mut chords: Vec<String> = Vec::new();
        for key in keys {
            let Some(chord) = chord_from_kbd(&[key]) else {
                continue;
            };
            if is_forwardable(&chord) && !is_reserved(&chord) && !chords.contains(&chord) {
                chords.push(chord);
            }
        }
        if !chords.is_empty() {
            out.push(OmpKeybinding {
                action: def.action.to_string(),
                chords,
            });
        }
    }
    out
}

const FILE_NAMES: [&str; 3] = ["keybindings.yml", "keybindings.yaml", "keybindings.json"];

fn read_user_keybindings(agent_dir: &Path) -> Option<Value> {
    for name in FILE_NAMES {
        let file = agent_dir.join(name);
        let text = match std::fs::read_to_string(&file) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                log::warn!("reading the omp keybindings file failed ({name}): {error}");
                return None;
            }
        };
        match serde_yaml::from_str::<Value>(&text) {
            Ok(value) => return Some(value),
            Err(error) => {
                log::warn!("parsing the omp keybindings file failed ({name}): {error}");
                return None;
            }
        }
    }
    None
}

pub fn read_omp_keybindings(agent_dir: &Path) -> Vec<OmpKeybinding> {
    resolve_omp_keybindings(read_user_keybindings(agent_dir).as_ref())
}

/// 某个 omp 动作实际绑定的键（不做“可转发”过滤）：主进程自己往 omp 的伪终端写键时用
/// （例如操作排队消息时发 `app.message.dequeue`；用户把它改成 Shift+Up 或别的键也要跟着用）。
fn resolve_action_chords(user: Option<&Value>, action: &str) -> Vec<String> {
    let Some(def) = ACTIONS.iter().find(|def| def.action == action) else {
        return Vec::new();
    };
    let record = user.and_then(Value::as_object);
    let overridden = record
        .and_then(|map| valid_keys(map.get(def.action)))
        .or_else(|| record.and_then(|map| valid_keys(map.get(def.legacy))));
    let keys: Vec<String> = match overridden {
        Some(keys) => keys,
        None => def.defaults.iter().map(|key| (*key).to_string()).collect(),
    };
    let mut chords = Vec::new();
    for key in keys {
        let Some(chord) = chord_from_kbd(&[key]) else {
            continue;
        };
        if !chords.contains(&chord) {
            chords.push(chord);
        }
    }
    chords
}

/// 规范写法 `ctrl+alt+shift+键` → 写进伪终端的字节序列（和渲染进程 `keys.ts` 的 `encodeKey` 对齐，用于主进程内部发送键）。
pub fn encode_chord_keys(chord: &str) -> Option<String> {
    let parts: Vec<&str> = chord.split('+').collect();
    if parts.is_empty() {
        return None;
    }
    let key = *parts.last()?;
    let mut ctrl = false;
    let mut alt = false;
    let mut shift = false;
    for part in &parts[..parts.len() - 1] {
        match *part {
            "ctrl" => ctrl = true,
            "alt" => alt = true,
            "shift" => shift = true,
            _ => return None,
        }
    }
    let modifier =
        1 + (if shift { 1 } else { 0 }) + (if alt { 2 } else { 0 }) + (if ctrl { 4 } else { 0 });
    let has_modifier = modifier != 1;
    let esc = '\x1b';
    let cursor = match key {
        "up" => Some('A'),
        "down" => Some('B'),
        "right" => Some('C'),
        "left" => Some('D'),
        "home" => Some('H'),
        "end" => Some('F'),
        _ => None,
    };
    if let Some(final_byte) = cursor {
        return Some(if has_modifier {
            format!("{esc}[1;{modifier}{final_byte}")
        } else {
            format!("{esc}[{final_byte}")
        });
    }
    let tilde = match key {
        "insert" => Some(2),
        "delete" => Some(3),
        "pageup" => Some(5),
        "pagedown" => Some(6),
        "f5" => Some(15),
        "f6" => Some(17),
        "f7" => Some(18),
        "f8" => Some(19),
        "f9" => Some(20),
        "f10" => Some(21),
        "f11" => Some(23),
        "f12" => Some(24),
        _ => None,
    };
    if let Some(code) = tilde {
        return Some(if has_modifier {
            format!("{esc}[{code};{modifier}~")
        } else {
            format!("{esc}[{code}~")
        });
    }
    let ss3 = match key {
        "f1" => Some('P'),
        "f2" => Some('Q'),
        "f3" => Some('R'),
        "f4" => Some('S'),
        _ => None,
    };
    if let Some(final_byte) = ss3 {
        return Some(if has_modifier {
            format!("{esc}[1;{modifier}{final_byte}")
        } else {
            format!("{esc}O{final_byte}")
        });
    }
    let csi_u = |code: u32, mods: i32| format!("{esc}[{code};{mods}u");
    match key {
        "enter" => {
            if !ctrl && !shift {
                Some(if alt { format!("{esc}\r") } else { "\r".into() })
            } else {
                Some(csi_u(13, modifier))
            }
        }
        "escape" => Some(if alt {
            format!("{esc}{esc}")
        } else {
            esc.to_string()
        }),
        "tab" => {
            if !ctrl && !alt {
                Some(if shift {
                    format!("{esc}[Z")
                } else {
                    "\t".into()
                })
            } else {
                Some(csi_u(9, modifier))
            }
        }
        "backspace" => Some(if ctrl && alt {
            format!("{esc}\x08")
        } else if ctrl {
            "\x08".into()
        } else if alt {
            format!("{esc}\x7f")
        } else {
            "\x7f".into()
        }),
        "space" => {
            if ctrl {
                Some(if alt { format!("{esc}\0") } else { "\0".into() })
            } else if alt {
                Some(format!("{esc} "))
            } else {
                Some(" ".into())
            }
        }
        _ => {
            let mut chars = key.chars();
            let ch = chars.next()?;
            if chars.next().is_some() {
                return None;
            }
            let base = if shift && ch.is_ascii_lowercase() {
                ch.to_ascii_uppercase()
            } else {
                ch
            };
            if ctrl {
                if base.is_ascii_alphabetic() {
                    let code = base.to_ascii_lowercase() as u32;
                    if shift {
                        return Some(csi_u(code, modifier));
                    }
                    let control = char::from_u32(code - 96)?;
                    return Some(if alt {
                        format!("{esc}{control}")
                    } else {
                        control.to_string()
                    });
                }
                if !shift {
                    if let Some(control) = match base {
                        '@' => Some('\0'),
                        '[' => Some('\x1b'),
                        '\\' => Some('\x1c'),
                        ']' => Some('\x1d'),
                        '^' => Some('\x1e'),
                        '_' | '/' => Some('\x1f'),
                        '?' => Some('\x7f'),
                        '2' => Some('\0'),
                        '3' => Some('\x1b'),
                        '4' => Some('\x1c'),
                        '5' => Some('\x1d'),
                        '6' => Some('\x1e'),
                        '7' => Some('\x1f'),
                        '8' => Some('\x7f'),
                        _ => None,
                    } {
                        return Some(if alt {
                            format!("{esc}{control}")
                        } else {
                            control.to_string()
                        });
                    }
                }
                return Some(csi_u(base as u32, modifier));
            }
            if alt {
                return Some(format!("{esc}{base}"));
            }
            Some(base.to_string())
        }
    }
}

/// 主进程往 omp 发某个动作的键序列：读用户的 keybindings 覆盖（没有文件用默认键），换算成伪终端字节。
pub fn read_action_key_sequences(agent_dir: &Path, action: &str) -> Vec<String> {
    let user = read_user_keybindings(agent_dir);
    let chords = resolve_action_chords(user.as_ref(), action);
    let mut sequences = Vec::new();
    for chord in chords {
        if let Some(keys) = encode_chord_keys(&chord) {
            if !sequences.contains(&keys) {
                sequences.push(keys);
            }
        }
    }
    sequences
}

/// 给任务运行时用：按当前 `AppState` 的 agent 目录算键序列。
pub fn action_key_sequences(state: &AppState, action: &str) -> Vec<String> {
    read_action_key_sequences(&agent_dir(state), action)
}

pub fn handle_get(state: &AppState) -> Result<Value, String> {
    let bindings = read_omp_keybindings(&agent_dir(state));
    serde_json::to_value(bindings).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn chords_of(bindings: &[OmpKeybinding], action: &str) -> Vec<String> {
        bindings
            .iter()
            .find(|binding| binding.action == action)
            .map(|binding| binding.chords.clone())
            .unwrap_or_default()
    }

    #[test]
    fn resolves_defaults_and_drops_unforwardable() {
        let bindings = resolve_omp_keybindings(None);
        assert_eq!(
            chords_of(&bindings, "app.thinking.cycle"),
            vec!["shift+tab"]
        );
        assert_eq!(chords_of(&bindings, "app.retry"), vec!["f5", "alt+r"]);
        // shift+up 不带 Ctrl / Alt，输入框里要用，不转发。
        assert_eq!(chords_of(&bindings, "app.message.dequeue"), vec!["alt+up"]);
    }

    #[test]
    fn user_overrides_replace_whole_action() {
        let user = json!({"app.thinking.cycle": ["ctrl+alt+t"], "app.retry": []});
        let bindings = resolve_omp_keybindings(Some(&user));
        assert_eq!(
            chords_of(&bindings, "app.thinking.cycle"),
            vec!["ctrl+alt+t"]
        );
        assert!(chords_of(&bindings, "app.retry").is_empty());
    }

    #[test]
    fn legacy_names_and_invalid_shapes() {
        let user = json!({"cycleThinkingLevel": "ctrl+alt+g", "app.thinking.toggle": 3});
        let bindings = resolve_omp_keybindings(Some(&user));
        assert_eq!(
            chords_of(&bindings, "app.thinking.cycle"),
            vec!["ctrl+alt+g"]
        );
        assert_eq!(chords_of(&bindings, "app.thinking.toggle"), vec!["ctrl+t"]);
    }

    #[test]
    fn new_name_wins_over_legacy() {
        let user = json!({"app.thinking.cycle": "ctrl+alt+g", "cycleThinkingLevel": "ctrl+alt+h"});
        let bindings = resolve_omp_keybindings(Some(&user));
        assert_eq!(
            chords_of(&bindings, "app.thinking.cycle"),
            vec!["ctrl+alt+g"]
        );
    }

    #[test]
    fn parses_kbd_forms() {
        assert_eq!(
            chord_from_kbd(&["Ctrl+Enter".into()]),
            Some("ctrl+enter".into())
        );
        assert_eq!(chord_from_kbd(&["⌥⇧P".into()]), Some("alt+shift+p".into()));
        assert_eq!(
            chord_from_kbd(&["Alt".into(), "Up".into()]),
            Some("alt+up".into())
        );
        assert_eq!(chord_from_kbd(&["F5".into()]), Some("f5".into()));
        assert_eq!(chord_from_kbd(&["Cmd+P".into()]), None);
        assert_eq!(chord_from_kbd(&[]), None);
    }

    #[test]
    fn reserved_keys_are_never_forwarded() {
        let user = json!({"app.model.cycleForward": "ctrl+shift+o"});
        let bindings = resolve_omp_keybindings(Some(&user));
        assert!(chords_of(&bindings, "app.model.cycleForward").is_empty());
    }

    #[test]
    fn action_chords_keep_non_forwardable_overrides() {
        assert_eq!(
            resolve_action_chords(None, "app.message.dequeue"),
            vec!["alt+up", "shift+up"]
        );
        let user = json!({"app.message.dequeue": ["shift+up"]});
        assert_eq!(
            resolve_action_chords(Some(&user), "app.message.dequeue"),
            vec!["shift+up"]
        );
        let disabled = json!({"app.message.dequeue": []});
        assert!(resolve_action_chords(Some(&disabled), "app.message.dequeue").is_empty());
    }

    #[test]
    fn encodes_chords_to_terminal_sequences() {
        assert_eq!(encode_chord_keys("alt+up").as_deref(), Some("\x1b[1;3A"));
        assert_eq!(encode_chord_keys("shift+up").as_deref(), Some("\x1b[1;2A"));
        assert_eq!(
            encode_chord_keys("ctrl+alt+up").as_deref(),
            Some("\x1b[1;7A")
        );
        assert_eq!(encode_chord_keys("up").as_deref(), Some("\x1b[A"));
        assert_eq!(encode_chord_keys("alt+r").as_deref(), Some("\x1br"));
        assert_eq!(encode_chord_keys("shift+tab").as_deref(), Some("\x1b[Z"));
        assert_eq!(encode_chord_keys("f5").as_deref(), Some("\x1b[15~"));
        assert_eq!(
            encode_chord_keys("ctrl+shift+a").as_deref(),
            Some("\x1b[97;6u")
        );
        assert_eq!(encode_chord_keys("meta+up"), None);
    }
}
