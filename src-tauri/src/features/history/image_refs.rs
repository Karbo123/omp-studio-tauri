// omp 19.6 的会话文件把用户消息里的图片写成 `<IMG id="1" size="WxH" path="绝对路径"/>`。
// 纯文字出口（会话树预览、项目会话图、侧栏标题、会话索引）不能把这段 HTML 原样给界面看：
// 这里把标签换成 `#1`；压缩前历史和分叉输入框仍保留原文，由渲染层画成图片芯片 / 找回图片附件。

/// 扫描普通文本里的 omp 图片标签，替换成 `#N`（保留其余字符）。标签不完整或缺 id 时原样保留。
pub fn normalize_image_refs(text: &str) -> String {
    if !text.contains('<') {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('<') {
        out.push_str(&rest[..at]);
        let tail = &rest[at..];
        match parse_img_tag(tail) {
            Some((consumed, replacement)) => {
                out.push_str(&replacement);
                rest = &tail[consumed..];
            }
            None => {
                out.push('<');
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// `tail` 以 `<IMG` / `<img` 开头：返回（消耗的字节数，`#id`）。只看标签内部，路径里的 `>` 按标签结束处理。
fn parse_img_tag(tail: &str) -> Option<(usize, String)> {
    let bytes = tail.as_bytes();
    if bytes.len() < 5 || bytes[0] != b'<' {
        return None;
    }
    if !bytes[1..4].eq_ignore_ascii_case(b"img") {
        return None;
    }
    let next = tail[4..].chars().next()?;
    if !(next.is_whitespace() || next == '/' || next == '>') {
        return None;
    }
    let close = tail.find('>')?;
    if close > 4096 || tail[..close].contains('\n') {
        return None;
    }
    let inner = &tail[4..close];
    let mut rest = inner;
    let mut id: Option<String> = None;
    while !rest.is_empty() {
        // trim_start_matches 吃掉空白和自闭合 `/`；属性之间只有空白。
        rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == '/');
        if rest.is_empty() {
            break;
        }
        let name_end = rest
            .find(|c: char| c.is_whitespace() || c == '=' || c == '/')
            .unwrap_or(rest.len());
        if name_end == 0 {
            // 不是合法的属性名（例如单独的 =）：跳过这个字符，保证能结束。
            rest = &rest[1..];
            continue;
        }
        let name = &rest[..name_end];
        rest = &rest[name_end..];
        rest = rest.trim_start();
        if !rest.starts_with('=') {
            // 没有值的属性（例如 HTML 布尔属性）：继续下一个属性。
            continue;
        }
        rest = rest[1..].trim_start();
        let Some(quote) = rest.chars().next().filter(|c| *c == '"' || *c == '\'') else {
            // 未加引号的值：读到空白为止。
            let end = rest.find(|c: char| c.is_whitespace()).unwrap_or(rest.len());
            if name.eq_ignore_ascii_case("id") {
                id = Some(rest[..end].to_string());
            }
            rest = &rest[end..];
            continue;
        };
        rest = &rest[1..];
        let end = rest.find(quote)?;
        let value = &rest[..end];
        if name.eq_ignore_ascii_case("id") {
            id = Some(value.to_string());
        }
        rest = &rest[end + 1..];
    }
    let id = id?;
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    Some((close + 1, format!("#{id}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replaces_omp_image_tags_with_number() {
        let text = "<IMG id=\"1\" size=\"989x256\" path=\"C:/tmp/a.webp\"/> 如图所示 <IMG id=\"2\" size=\"10x20\" path='D:/b.png'/>";
        assert_eq!(normalize_image_refs(text), "#1 如图所示 #2");
    }

    #[test]
    fn keeps_literal_html_and_missing_ids() {
        assert_eq!(normalize_image_refs("普通 <b>粗体</b>"), "普通 <b>粗体</b>");
        assert_eq!(
            normalize_image_refs("<IMG size=\"1x1\" path=\"C:/a.png\"/>"),
            "<IMG size=\"1x1\" path=\"C:/a.png\"/>"
        );
        assert_eq!(normalize_image_refs("没有标签"), "没有标签");
    }

    #[test]
    fn handles_attributes_in_other_orders() {
        assert_eq!(
            normalize_image_refs("前 <img path=\"C:/x.png\" ID=\"7\" size=\"3x4\"> 后"),
            "前 #7 后"
        );
    }
}
