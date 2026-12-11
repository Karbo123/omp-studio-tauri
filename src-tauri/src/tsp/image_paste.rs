// 带图片的一句话：把 studio 输入框里的 `[Image #N, …]` 拆成在 omp 输入框里依次执行的文字段 / 粘贴图片。
// 对应 Electron 版 shared/tsp/image-paste.ts；omp 的 `send` 会丢掉待发送图片，所以带图时用 edit + 括号粘贴 + action submit。
use regex::Regex;
use serde_json::{json, Value};

use super::composer::ComposerEditor;

#[derive(Clone, Debug, PartialEq)]
pub enum ImagePart {
    Text(String),
    Image(usize),
}

/// 按占位符把文字拆成步骤；图片后面那段文字开头的一个空格去掉；没被引用的图片接在最后。
pub fn image_paste_parts(text: &str, image_count: usize) -> Vec<ImagePart> {
    let pattern = Regex::new(r"\[Image #([1-9]\d*)(?:,[^\]\n]*)?\]").expect("image marker");
    let mut parts = Vec::new();
    let mut referenced = vec![false; image_count];
    let mut push_text = |chunk: &str, parts: &mut Vec<ImagePart>| {
        let chunk = if matches!(parts.last(), Some(ImagePart::Image(_))) && chunk.starts_with(' ') {
            &chunk[1..]
        } else {
            chunk
        };
        if !chunk.is_empty() {
            parts.push(ImagePart::Text(chunk.to_string()));
        }
    };
    let mut cursor = 0;
    for found in pattern.captures_iter(text) {
        let Some(whole) = found.get(0) else { continue };
        let index = found
            .get(1)
            .and_then(|number| number.as_str().parse::<usize>().ok())
            .map(|number| number.saturating_sub(1))
            .unwrap_or(usize::MAX);
        if index >= image_count {
            continue;
        }
        push_text(&text[cursor..whole.start()], &mut parts);
        parts.push(ImagePart::Image(index));
        referenced[index] = true;
        cursor = whole.end();
    }
    push_text(&text[cursor..], &mut parts);
    for (index, seen) in referenced.into_iter().enumerate() {
        if !seen {
            parts.push(ImagePart::Image(index));
        }
    }
    parts
}

/// 在 omp 输入框末尾追加文字；长度用 UTF-16 单位，和 omp 的 JS 端一致。
pub fn append_editor_event(editor: &ComposerEditor, text: &str) -> Value {
    let len = editor.text.encode_utf16().count();
    json!({
        "ev": "edit", "sf": editor.sf, "id": editor.id,
        "from": len, "to": len, "text": text,
        "cursor": len + text.encode_utf16().count(), "len": len,
    })
}

/// 往 pty 写括号粘贴：路径带引号、正斜杠。
pub fn image_paste_keys(file: &str) -> String {
    format!("\x1b[200~\"{}\"\x1b[201~", file.replace('\\', "/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_markers_and_unreferenced_images() {
        assert_eq!(
            image_paste_parts("look [Image #2, 10x10] and [Image #1, 1x1] tail", 2),
            vec![
                ImagePart::Text("look ".into()),
                ImagePart::Image(1),
                ImagePart::Text("and ".into()),
                ImagePart::Image(0),
                ImagePart::Text("tail".into()),
            ]
        );
        assert_eq!(
            image_paste_parts("no markers", 2),
            vec![ImagePart::Text("no markers".into()), ImagePart::Image(0), ImagePart::Image(1)]
        );
    }
}
