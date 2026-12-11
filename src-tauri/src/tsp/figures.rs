// ```svg 围栏的切分和签名：omp 在 TSP 里只发栅格化 PNG，源码要从会话文件的助手消息里按同一签名找回。
#[derive(Clone, Debug, PartialEq)]
pub struct FigureSplit {
    pub segments: Vec<String>,
    pub svgs: Vec<String>,
}

fn fence(line: &str) -> Option<(String, String)> {
    let trimmed = line.trim_start_matches(' ');
    let indent = line.len() - trimmed.len();
    if indent > 3 {
        return None;
    }
    let marker_char = trimmed.chars().next()?;
    if marker_char != '`' && marker_char != '~' {
        return None;
    }
    let marker_len = trimmed.chars().take_while(|ch| *ch == marker_char).count();
    if marker_len < 3 {
        return None;
    }
    let rest = &trimmed[marker_len..];
    if marker_char == '`' && rest.contains('`') {
        return None;
    }
    let info = rest.trim().split_whitespace().next().unwrap_or_default();
    Some((trimmed[..marker_len].to_string(), info.to_string()))
}

pub fn split_svg_fences(text: &str) -> FigureSplit {
    let lines: Vec<&str> = text.split('\n').collect();
    let mut segments = Vec::new();
    let mut svgs = Vec::new();
    let mut current: Vec<&str> = Vec::new();
    let mut open: Option<(String, bool, usize, Vec<&str>)> = None;
    for (index, line) in lines.iter().enumerate() {
        let line = line.strip_suffix('\r').unwrap_or(line);
        let parsed = fence(line);
        match &mut open {
            None => {
                if let Some((marker, info)) = parsed {
                    let svg = info.eq_ignore_ascii_case("svg");
                    open = Some((marker, svg, index, Vec::new()));
                    if !svg {
                        current.push(line);
                    }
                } else {
                    current.push(line);
                }
            }
            Some((marker, svg, start, body)) => {
                let closes = parsed.as_ref().is_some_and(|(close, info)| {
                    info.is_empty()
                        && close.chars().next() == marker.chars().next()
                        && close.len() >= marker.len()
                });
                if !closes {
                    if *svg {
                        body.push(line);
                    } else {
                        current.push(line);
                    }
                    continue;
                }
                if *svg {
                    segments.push(current.join("\n").trim().to_string());
                    svgs.push(body.join("\n"));
                    current.clear();
                } else {
                    current.push(line);
                }
                let _ = start;
                open = None;
            }
        }
    }
    if let Some((_, true, start, _)) = open {
        current.extend(lines[start..].iter().copied());
    }
    segments.push(current.join("\n").trim().to_string());
    FigureSplit { segments, svgs }
}

pub fn figure_signature(segments: &[String]) -> String {
    let mut kept = segments.to_vec();
    while kept.last().is_some_and(|segment| segment.is_empty()) {
        kept.pop();
    }
    kept.join("\u{0}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_svg_fences() {
        let split = split_svg_fences("before\n```svg\n<svg/>\n```\nafter");
        assert_eq!(split.segments, vec!["before", "after"]);
        assert_eq!(split.svgs, vec!["<svg/>"]);
        assert_eq!(figure_signature(&split.segments), "before\u{0}after");
        let literal = split_svg_fences("```md\n```svg\nx\n```\n```");
        assert_eq!(literal.svgs.len(), 0);
    }
}
