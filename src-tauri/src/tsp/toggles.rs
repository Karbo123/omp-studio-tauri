// 会话开关（/skillful /extended-context /computer /advisor /browser /prewalk、/fast /slow）的 omp 回话文字解析。
// 回话在 TSP 里是 toast（18.x）还是 notice 行（19.x）由 command_reply.rs 统一读，这里只认文字。
// 文字格式不是 omp 的公开契约；认不出的文字返回 None，调用方原样显示。
use std::sync::LazyLock;

use regex::Regex;

#[derive(Clone, Debug, PartialEq)]
pub enum ToggleObservation {
    OnOff { name: &'static str, on: bool },
    Browser(String),
    Prewalk(String),
}

static SKILL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^Skill listing:? (enabled|disabled|on|off)\b").unwrap());
static EXTENDED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^Extended context (?:is )?(enabled|disabled|on|off)\b").unwrap()
});
static COMPUTER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^Computer use:? (enabled|disabled|on|off)\b").unwrap());
static ADVISOR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^Advisor (?:is |setting )?(enabled|disabled|on|off)\b").unwrap()
});
static FAST: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^Fast mode (?:is )?(enabled|disabled|on|off)\b").unwrap());
static SLOW: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^Slow mode (?:is )?(enabled|disabled|on|off)\b").unwrap());
static BROWSER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^Browser mode: (visible|headless)\b").unwrap());
static PREWALK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?is)^prewalk:\s*(.+)$").unwrap());

fn is_on(word: &str) -> bool {
    matches!(word.to_ascii_lowercase().as_str(), "enabled" | "on")
}

pub fn parse_toggle_toast(text: &str) -> Option<ToggleObservation> {
    let text = text.trim();
    for (name, pattern) in [
        ("skillful", &*SKILL),
        ("extendedContext", &*EXTENDED),
        ("computer", &*COMPUTER),
        ("advisor", &*ADVISOR),
        ("fast", &*FAST),
        ("slow", &*SLOW),
    ] {
        if let Some(captures) = pattern.captures(text) {
            return Some(ToggleObservation::OnOff {
                name,
                on: is_on(&captures[1]),
            });
        }
    }
    if let Some(captures) = BROWSER.captures(text) {
        return Some(ToggleObservation::Browser(captures[1].to_ascii_lowercase()));
    }
    PREWALK
        .captures(text)
        .map(|captures| ToggleObservation::Prewalk(captures[1].trim().to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on(name: &'static str, value: bool) -> ToggleObservation {
        ToggleObservation::OnOff { name, on: value }
    }

    #[test]
    fn parses_known_forms() {
        assert_eq!(
            parse_toggle_toast("Skill listing disabled for this session."),
            Some(on("skillful", false))
        );
        assert_eq!(
            parse_toggle_toast(
                "Skill listing: on (session override; default from the skillful setting)."
            ),
            Some(on("skillful", true))
        );
        assert_eq!(
            parse_toggle_toast("Extended context enabled."),
            Some(on("extendedContext", true))
        );
        assert_eq!(
            parse_toggle_toast("Extended context is off."),
            Some(on("extendedContext", false))
        );
        assert_eq!(
            parse_toggle_toast("Computer use: disabled · prelude: inactive · configured: …"),
            Some(on("computer", false))
        );
        assert_eq!(
            parse_toggle_toast("Advisor is disabled."),
            Some(on("advisor", false))
        );
        assert_eq!(
            parse_toggle_toast(
                "Advisor setting enabled, but no model is assigned to the advisor role."
            ),
            Some(on("advisor", true))
        );
        assert_eq!(
            parse_toggle_toast("Fast mode is off."),
            Some(on("fast", false))
        );
        assert_eq!(
            parse_toggle_toast("Slow mode on: …"),
            Some(on("slow", true))
        );
        assert_eq!(
            parse_toggle_toast("Browser mode: headless"),
            Some(ToggleObservation::Browser("headless".into()))
        );
        assert_eq!(
            parse_toggle_toast("prewalk: Prewalk: target already matches"),
            Some(ToggleObservation::Prewalk(
                "Prewalk: target already matches".into()
            ))
        );
    }

    #[test]
    fn ignores_non_status_text() {
        assert_eq!(
            parse_toggle_toast("Usage: /browser [headless|visible]"),
            None
        );
        assert_eq!(
            parse_toggle_toast(
                "priority: The current model has no service-tier control for /fast to toggle."
            ),
            None
        );
        assert_eq!(parse_toggle_toast("Session-only model: x"), None);
    }
}
