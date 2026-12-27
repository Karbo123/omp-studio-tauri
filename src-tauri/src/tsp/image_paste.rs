// 带图片的一句话：把 studio 输入框里的 `[Image #N, …]` 拆成在 omp 输入框里依次执行的文字段 / 粘贴图片。
// 对应 Electron 版 shared/tsp/image-paste.ts 和 tasks/staged-images.ts；omp 的 `send` 会丢掉待发送图片，所以带图时用 edit + 括号粘贴 + action submit。
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use regex::Regex;
use serde_json::{json, Value};

use super::composer::{ComposerEditor, CHIP_ROLE};
use super::document::{find_node, live_surfaces, tree_nodes, TspDocument};

/// 主进程、装好的 studio、同时开着的另一个实例共用这个根目录：只删一天没动过的子目录。
pub const STAGED_IMAGES_STALE: Duration = Duration::from_secs(24 * 60 * 60);

const PROMPT_IMAGE_MIMES: [&str; 4] = ["image/png", "image/jpeg", "image/webp", "image/gif"];

#[derive(Clone, Debug, PartialEq)]
pub enum ImagePart {
    Text(String),
    Image(usize),
}

fn image_marker_regex() -> Regex {
    Regex::new(r"\[Image #([1-9]\d*)(?:,[^\]\n]*)?\]").expect("image marker")
}

/// 按占位符把文字拆成步骤；图片后面那段文字开头的一个空格去掉；没被引用的图片接在最后。
pub fn image_paste_parts(text: &str, image_count: usize) -> Vec<ImagePart> {
    let pattern = image_marker_regex();
    let mut parts = Vec::new();
    let mut referenced = vec![false; image_count];
    let push_text = |chunk: &str, parts: &mut Vec<ImagePart>| {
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

/// omp 19.6 会把带图消息写成 `<IMG path="绝对路径"/>`，路径指向这里，历史消息会一直引用它。
/// 旧版把图片放在系统临时目录；现在新任务的图片改放 userData/staged-images，这个旧根目录只用于兼容已有会话。
pub fn legacy_staged_images_root() -> PathBuf {
    std::env::temp_dir().join("omp-studio-images")
}

/// 删掉 `root` 下修改时间早于 `now` 一天以上、且不属于现有任务（`keep`）的子目录；根目录不在时什么也不做。
/// 任务自己的图片目录在任务存在期间一直保留：历史 `<IMG>` 还引用它，删除后历史图片就再也打不开。
pub fn prune_staged_images(
    root: &Path,
    now: SystemTime,
    keep: &HashSet<String>,
) -> Result<(), String> {
    let entries = match std::fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(format!("reading {} failed: {error}", root.display())),
    };
    for entry in entries {
        let entry = entry.map_err(|error| error.to_string())?;
        let path = entry.path();
        if path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| keep.contains(name))
        {
            continue;
        }
        // 另一个实例同时在清（或任务刚移除）时目录可能已经没了。
        let Ok(metadata) = std::fs::metadata(&path) else {
            continue;
        };
        let Ok(modified) = metadata.modified() else {
            continue;
        };
        let Ok(age) = now.duration_since(modified) else {
            continue;
        };
        if age <= STAGED_IMAGES_STALE {
            continue;
        }
        let result = if metadata.is_dir() {
            std::fs::remove_dir_all(&path)
        } else {
            std::fs::remove_file(&path)
        };
        match result {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(format!("removing {} failed: {error}", path.display())),
        }
    }
    Ok(())
}

/// 把旧临时目录里仍被现有任务引用的图片复制到持久目录（不删旧目录；旧会话文件里的绝对路径仍指向这里）。
pub fn migrate_staged_images(
    legacy_root: &Path,
    durable_root: &Path,
    keep: &HashSet<String>,
) -> Result<(), String> {
    for task_id in keep {
        let source = legacy_root.join(task_id);
        if !source.is_dir() {
            continue;
        }
        let destination = durable_root.join(task_id);
        std::fs::create_dir_all(&destination).map_err(|error| error.to_string())?;
        for entry in std::fs::read_dir(&source).map_err(|error| error.to_string())? {
            let entry = entry.map_err(|error| error.to_string())?;
            let file = entry.path();
            if !file.is_file() {
                continue;
            }
            let Some(name) = file.file_name() else {
                continue;
            };
            let target = destination.join(name);
            if target.exists() {
                continue;
            }
            std::fs::copy(&file, &target).map_err(|error| {
                format!(
                    "copying staged image {} to {} failed: {error}",
                    file.display(),
                    target.display()
                )
            })?;
        }
    }
    Ok(())
}

/// 任务删除时删掉它自己的图片目录（任务存在期间不能删：历史 `<IMG>` 还引用它）。
pub fn remove_staged_images(root: &Path, task_id: &str) -> Result<(), String> {
    let dir = root.join(task_id);
    match std::fs::remove_dir_all(&dir) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("removing {} failed: {error}", dir.display())),
    }
}

/// 带图片的 follow-up（`/queue`）排队时 omp 自己留着图片，但点 Edit / Esc 把文字写回它的输入框时只回文字、
/// 丢掉图片还带 `=>` 前缀（omp 19.4.8 实测）。发送时先记下原稿：图片占位统一成 `[Image #N]`，没占位的图片接在末尾，
/// images 用发出去的原始字节，回填 studio 输入框时和普通撤回消息一样走 `RestoredDraft`。
pub fn queued_follow_up_draft(text: &str, images: &[(String, String)]) -> Value {
    let pattern = image_marker_regex();
    let mut out = String::with_capacity(text.len() + images.len() * 12);
    let mut referenced = vec![false; images.len()];
    let mut cursor = 0;
    for found in pattern.captures_iter(text) {
        let Some(whole) = found.get(0) else { continue };
        let Some(index) = found
            .get(1)
            .and_then(|number| number.as_str().parse::<usize>().ok())
            .filter(|number| (1..=images.len()).contains(number))
            .map(|number| number - 1)
        else {
            continue;
        };
        out.push_str(&text[cursor..whole.start()]);
        out.push_str(&format!("[Image #{}]", index + 1));
        cursor = whole.end();
        referenced[index] = true;
    }
    out.push_str(&text[cursor..]);
    for (index, seen) in referenced.into_iter().enumerate() {
        if seen {
            continue;
        }
        let marker = format!("[Image #{}]", index + 1);
        if out.is_empty() {
            out = marker;
        } else {
            if !out.chars().last().is_some_and(char::is_whitespace) {
                out.push(' ');
            }
            out.push_str(&marker);
        }
    }
    let images: Vec<Value> = images
        .iter()
        .map(|(mime, data)| json!({ "mimeType": mime, "data": data }))
        .collect();
    json!({ "text": out, "images": images })
}

/// 比较 omp 退回输入框的 follow-up 文字和原来发送的文字：去掉图片占位、前导 `=>` / `→`，空白归一。
pub fn follow_up_image_key(text: &str) -> String {
    let without = image_marker_regex().replace_all(text, "");
    let trimmed = without.trim();
    let trimmed = trimmed
        .strip_prefix("=>")
        .or_else(|| trimmed.strip_prefix("→"))
        .unwrap_or(trimmed)
        .trim();
    trimmed.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// omp 把 follow-up 排队消息退回它的输入框时会加 `=> `（或 `-> ` / `→ `）标记；
/// 这只是 omp 自己的语法前缀，不进入 studio 草稿和用户视野。只在恢复到输入框时调用，
/// 而且要求标记后是空白（避免误删用户正文里本来以 `=>foo` 开头的文字）。
pub fn strip_queue_edit_prefix(text: &str) -> String {
    for marker in ["=>", "->", "→"] {
        let Some(rest) = text.strip_prefix(marker) else {
            continue;
        };
        if rest.is_empty() {
            return String::new();
        }
        if rest.chars().next().is_some_and(char::is_whitespace) {
            return rest.trim_start().to_string();
        }
    }
    text.to_string()
}

/// omp 输入框里的文字连同挂着的图片：点排队消息的 Edit / Esc 退回排队消息时，omp 把文字放回输入框、
/// 图片重新挂成 `omp.composer.chip`。文字里 omp 的图片占位（`image.p.alt`）换成 `[Image #k]`，
/// 找不到占位的图片接在末尾；blob 不在文档里的取不回，占位原样留着。
pub fn editor_draft(doc: &TspDocument, text: &str) -> Value {
    struct Chip {
        n: u64,
        alt: String,
        mime: String,
        data: String,
    }
    let mut chips: Vec<Chip> = Vec::new();
    let alt_number = Regex::new(r"#(\d+)$").ok();
    for surface in live_surfaces(doc) {
        if !surface.nodes.contains_key("dock") {
            continue;
        }
        for node in tree_nodes(surface, &surface.id) {
            if node.role() != Some(CHIP_ROLE) {
                continue;
            }
            let Some(image) = find_node(surface, &node.id, |child| child.k == "image") else {
                continue;
            };
            let alt = image.p.get("alt").and_then(Value::as_str);
            let blob = image
                .p
                .get("blob")
                .and_then(Value::as_str)
                .and_then(|sha| doc.blob(sha));
            let Some(blob) = blob else {
                continue;
            };
            let Some(mime) = blob.mime.as_deref() else {
                continue;
            };
            if !PROMPT_IMAGE_MIMES.contains(&mime) {
                continue;
            }
            let Some(alt) = alt else {
                continue;
            };
            let Some(n) = alt_number
                .as_ref()
                .and_then(|pattern| pattern.captures(alt))
                .and_then(|caps| caps.get(1))
                .and_then(|number| number.as_str().parse::<u64>().ok())
            else {
                continue;
            };
            chips.push(Chip {
                n,
                alt: alt.to_string(),
                mime: mime.to_string(),
                data: blob.data.clone(),
            });
        }
    }
    if chips.is_empty() {
        return json!({ "text": text });
    }
    chips.sort_by_key(|chip| chip.n);
    let mut out = text.to_string();
    let mut images = Vec::with_capacity(chips.len());
    for (index, chip) in chips.into_iter().enumerate() {
        let marker = format!("[Image #{}]", index + 1);
        // `#1` 不能吃掉 `#12` 的前半截（Rust regex 没有 look-ahead，手动扫）。
        let (next, replaced) = replace_chip(&out, &chip.alt, &marker);
        out = if replaced {
            next
        } else {
            format!("{} {}", out.trim_end(), marker)
                .trim_start()
                .to_string()
        };
        images.push(json!({ "mimeType": chip.mime, "data": chip.data }));
    }
    json!({ "text": out, "images": images })
}

/// 把输入框里的图片 chip（`chip.alt`）换成按顺序排好的 `[Image #N]`；`alt` 后面紧跟数字时不算（`#1` 不匹配 `#12`）。
fn replace_chip(text: &str, alt: &str, marker: &str) -> (String, bool) {
    if alt.is_empty() {
        return (text.to_string(), false);
    }
    let mut result = String::with_capacity(text.len());
    let mut rest = text;
    let mut found = false;
    while let Some(index) = rest.find(alt) {
        let end = index + alt.len();
        result.push_str(&rest[..index]);
        if rest[end..]
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_digit())
        {
            result.push_str(alt);
        } else {
            result.push_str(marker);
            found = true;
        }
        rest = &rest[end..];
    }
    result.push_str(rest);
    (result, found)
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
            vec![
                ImagePart::Text("no markers".into()),
                ImagePart::Image(0),
                ImagePart::Image(1)
            ]
        );
    }

    #[test]
    fn restores_queued_follow_up_image_draft_and_match_key() {
        let images = vec![("image/png".to_string(), "AAAA".to_string())];
        let draft = queued_follow_up_draft("look [Image #1, 1x1] now", &images);
        assert_eq!(draft["text"], "look [Image #1] now");
        assert_eq!(draft["images"][0]["mimeType"], "image/png");
        assert_eq!(draft["images"][0]["data"], "AAAA");
        // 直接 API 发的文字没占位：图片接在末尾，和 editor_draft 一样。
        let plain = queued_follow_up_draft("just text", &images);
        assert_eq!(plain["text"], "just text [Image #1]");
        assert_eq!(follow_up_image_key("=>  look\n[Image #1] now "), "look now");
        assert_eq!(follow_up_image_key("箭头 => 文字"), "箭头 => 文字");
        assert_eq!(strip_queue_edit_prefix("=> 为什么 如题"), "为什么 如题");
        assert_eq!(strip_queue_edit_prefix("=>  look"), "look");
        assert_eq!(strip_queue_edit_prefix("-> next"), "next");
        assert_eq!(strip_queue_edit_prefix("→ 箭头"), "箭头");
        assert_eq!(strip_queue_edit_prefix("箭头 => 文字"), "箭头 => 文字");
        assert_eq!(strip_queue_edit_prefix("=>foo"), "=>foo");
        assert_eq!(strip_queue_edit_prefix("=>"), "");
    }

    #[test]
    fn staged_image_maintenance_keeps_task_images_and_migrates_legacy() {
        let base =
            std::env::temp_dir().join(format!("omp-studio-staged-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let legacy = base.join("legacy");
        let durable = base.join("durable");
        std::fs::create_dir_all(legacy.join("keep")).unwrap();
        std::fs::create_dir_all(legacy.join("drop")).unwrap();
        std::fs::write(legacy.join("keep/shot.webp"), b"image").unwrap();
        std::fs::write(legacy.join("drop/old.webp"), b"old").unwrap();
        let keep: HashSet<String> = ["keep".to_string()].into_iter().collect();

        migrate_staged_images(&legacy, &durable, &keep).unwrap();
        assert_eq!(
            std::fs::read(durable.join("keep/shot.webp")).unwrap(),
            b"image"
        );

        let future = SystemTime::now() + Duration::from_secs(10 * 24 * 60 * 60);
        prune_staged_images(&legacy, future, &keep).unwrap();
        assert!(legacy.join("keep/shot.webp").is_file());
        assert!(!legacy.join("drop").exists());
        prune_staged_images(&durable, future, &keep).unwrap();
        assert!(durable.join("keep/shot.webp").is_file());

        remove_staged_images(&durable, "keep").unwrap();
        assert!(!durable.join("keep").exists());
        remove_staged_images(&durable, "keep").unwrap();
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn restores_editor_text_with_attached_images() {
        use crate::tsp::document::DocMessage;
        let mut doc = TspDocument::new();
        doc.apply(&DocMessage::Open(
            serde_json::json!({ "id": "s:1", "mode": "inline", "title": "omp", "role": "omp.session" }),
        ));
        doc.apply(&DocMessage::Frame(serde_json::json!({
            "sf": "s:1", "s": 1,
            "ops": [["add", "dock", "s:1", null, {
                "id": "dock", "k": "col", "p": {},
                "c": [{
                    "id": "dock/chip", "k": "col", "p": { "role": "omp.composer.chip" },
                    "c": [{ "id": "dock/chip/img", "k": "image", "p": { "alt": "#1", "blob": "AB" } }]
                }]
            }]]
        })));
        doc.apply(&DocMessage::Blob {
            id: "ab".into(),
            mime: Some("image/png".into()),
            data: "AAAA".into(),
        });
        let draft = editor_draft(&doc, "look ");
        assert_eq!(draft["text"], "look [Image #1]");
        assert_eq!(draft["images"][0]["mimeType"], "image/png");
        assert_eq!(draft["images"][0]["data"], "AAAA");
        assert_eq!(editor_draft(&doc, "none")["text"], "none [Image #1]");
    }
}
