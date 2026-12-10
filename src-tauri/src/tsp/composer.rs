// 从 TSP 文档读 omp 输入框卡片（dock 里 role `omp.editor`）上的状态：模型名、思考强度、上下文用量、费用。
// 纯函数，任务运行时每次文档变化时调用。规则来自 Electron 版 src/shared/tsp/composer-state.ts（omp 18.12.3 录制）。
use regex::Regex;
use serde_json::Value;

use super::document::{find_node, live_surfaces, plain_text, DocNode, TspDocument};

pub const COMPOSER_ROLE: &str = "omp.editor";
const MODEL_ROLE: &str = "omp.composer.model";
const EFFORT_ROLE: &str = "omp.composer.model.effort";
const CONTEXT_ROLE: &str = "omp.composer.context";
const USAGE_ROLE: &str = "omp.composer.usage";
const FAST_ICON: char = '\u{F0E7}';

#[derive(Clone, Debug, PartialEq)]
pub struct ContextInfo {
    pub percent: f64,
    pub tokens: Option<u64>,
    pub context_window: Option<u64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ComposerInfo {
    pub model_name: Option<String>,
    pub effort: Option<String>,
    pub context: Option<ContextInfo>,
    pub cost: Option<f64>,
    pub subagent_cost: Option<f64>,
    pub fast: bool,
}

fn model_name_parts(node: &DocNode) -> (String, bool) {
    let Some(spans) = node.p.get("spans").and_then(Value::as_array) else {
        return (plain_text(node).trim().to_string(), false);
    };
    let mut name = String::new();
    let mut fast = false;
    for span in spans {
        let Some(text) = span.get("t").and_then(Value::as_str) else {
            continue;
        };
        let style = span.get("s").and_then(Value::as_str).unwrap_or_default();
        if style.split_whitespace().any(|word| word == "icon") {
            if text.contains(FAST_ICON) {
                fast = true;
            }
        } else {
            name.push_str(text);
        }
    }
    (name.trim().to_string(), fast)
}

pub fn parse_token_count(text: &str) -> Option<u64> {
    let re = Regex::new(r"(?i)^\s*([\d.,]+)\s*([kmb])?\s*$").ok()?;
    let caps = re.captures(text)?;
    let value: f64 = caps.get(1)?.as_str().replace(',', "").parse().ok()?;
    if !value.is_finite() {
        return None;
    }
    let scale = match caps.get(2).map(|m| m.as_str().to_ascii_lowercase()).as_deref() {
        Some("k") => 1e3,
        Some("m") => 1e6,
        Some("b") => 1e9,
        _ => 1.0,
    };
    Some((value * scale).round() as u64)
}

fn parse_context(props: &serde_json::Map<String, Value>) -> Option<ContextInfo> {
    let value = props.get("value").and_then(Value::as_f64)?;
    if !value.is_finite() {
        return None;
    }
    let title = props.get("title").and_then(Value::as_str).unwrap_or_default();
    let re = Regex::new(r"(?i)([\d.,]+\s*[kmb]?)\s+of\s+([\d.,]+\s*[kmb]?)\s+tokens").ok()?;
    let (tokens, context_window) = match re.captures(title) {
        Some(caps) => (
            caps.get(1).and_then(|m| parse_token_count(m.as_str())),
            caps.get(2).and_then(|m| parse_token_count(m.as_str())),
        ),
        None => (None, None),
    };
    let total = props
        .get("total")
        .and_then(Value::as_str)
        .and_then(parse_token_count);
    Some(ContextInfo {
        percent: (value * 100.0).clamp(0.0, 100.0),
        tokens,
        context_window: context_window.or(total),
    })
}

fn strip_cost_noise(text: &str) -> String {
    let brackets = Regex::new(r"\[[^\]]*\]").expect("static regex");
    let credits = Regex::new(r"(?i)[\d,]*\d\.\d+\+?\s*cr\b").expect("static regex");
    credits.replace_all(&brackets.replace_all(text, ""), "").to_string()
}

fn parse_cost(text: &str) -> Option<f64> {
    let own = strip_cost_noise(text);
    let re = Regex::new(r"(?:^|[\s$S])([\d,]*\d\.\d+)").expect("static regex");
    if let Some(caps) = re.captures(&own) {
        let value: f64 = caps.get(1)?.as_str().replace(',', "").parse().ok()?;
        return value.is_finite().then_some(value);
    }
    if own.contains("(sub)") || own != text {
        Some(0.0)
    } else {
        None
    }
}

fn parse_subagent_cost(text: &str) -> f64 {
    let re = Regex::new(r"\(\+([\d,]*\d(?:\.\d+)?)\)").expect("static regex");
    re.captures(text)
        .and_then(|caps| caps.get(1))
        .and_then(|m| m.as_str().replace(',', "").parse::<f64>().ok())
        .filter(|value| value.is_finite())
        .unwrap_or(0.0)
}

/// 输入框卡片上的状态；composer 当前不在文档里（还没出现、被提问/审批替换）时为 None。
pub fn derive_composer_info(doc: &TspDocument) -> Option<ComposerInfo> {
    let (surface, card) = live_surfaces(doc).into_iter().find_map(|surface| {
        if !surface.nodes.contains_key("dock") {
            return None;
        }
        find_node(surface, "dock", |node| node.role() == Some(COMPOSER_ROLE))
            .map(|card| (surface, card))
    })?;
    let model_node = find_node(surface, &card.id, |node| node.role() == Some(MODEL_ROLE));
    let name_node = model_node.and_then(|model| {
        find_node(surface, &model.id, |node| node.k == "text" && node.id != model.id)
    });
    let effort = find_node(surface, &card.id, |node| node.role() == Some(EFFORT_ROLE))
        .and_then(|node| node.p.get("level"))
        .and_then(Value::as_str)
        .map(ToString::to_string);
    let context = find_node(surface, &card.id, |node| node.role() == Some(CONTEXT_ROLE))
        .and_then(|node| parse_context(&node.p));
    let usage = find_node(surface, &card.id, |node| node.role() == Some(USAGE_ROLE))
        .map(|node| {
            let text = plain_text(node);
            if !text.is_empty() {
                text
            } else {
                node.p
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string()
            }
        });
    let (name, fast) = name_node
        .map(model_name_parts)
        .unwrap_or((String::new(), false));
    let cost = usage.as_deref().and_then(parse_cost);
    Some(ComposerInfo {
        model_name: (!name.is_empty()).then_some(name),
        effort,
        context,
        cost,
        subagent_cost: usage.as_deref().map(parse_subagent_cost),
        fast,
    })
}

/// omp 的状态栏去掉了 "Claude " 前缀；目录里是 "Claude Opus 5.5"，卡片上是 "Opus 5.5"。
pub fn shown_name_matches(catalog: &str, shown: &str) -> bool {
    catalog == shown || catalog.strip_prefix("Claude ").is_some_and(|rest| rest == shown)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_token_counts() {
        assert_eq!(parse_token_count("8.7K"), Some(8700));
        assert_eq!(parse_token_count("1M"), Some(1_000_000));
        assert_eq!(parse_token_count("1,234"), Some(1234));
        assert_eq!(parse_token_count("x"), None);
    }

    #[test]
    fn parses_cost_and_subagent() {
        assert_eq!(parse_cost("$0.00 (+0.02) ↓"), Some(0.0));
        assert_eq!(parse_cost("$1.25 (+0.02)"), Some(1.25));
        assert_eq!(parse_cost("(sub)"), Some(0.0));
        assert_eq!(parse_subagent_cost("$0.00 (+0.02) ↓"), 0.02);
        assert_eq!(parse_subagent_cost("$0.00"), 0.0);
    }

    #[test]
    fn parses_context_title() {
        let mut props = serde_json::Map::new();
        props.insert("value".into(), serde_json::json!(0.01));
        props.insert("title".into(), serde_json::json!("Context 1% used\n8.7K of 1M tokens\nAuto-compact at 90%"));
        let context = parse_context(&props).expect("context");
        assert_eq!(context.percent, 1.0);
        assert_eq!(context.tokens, Some(8700));
        assert_eq!(context.context_window, Some(1_000_000));
    }

    #[test]
    fn matches_claude_display_names() {
        assert!(shown_name_matches("DeepSeek V4.1 Flash", "DeepSeek V4.1 Flash"));
        assert!(shown_name_matches("Claude Opus 5.5", "Opus 5.5"));
        assert!(!shown_name_matches("Claude Opus 5.5", "Opus"));
    }
}
