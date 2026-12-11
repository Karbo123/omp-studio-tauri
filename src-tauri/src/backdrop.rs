// 主区自选背景图：复制进 userData/backdrops（按内容 sha256 命名），设置里只记文件名。
// 扩展名不可信，按文件头确认真是对应格式。
use std::path::Path;

use serde_json::Value;
use sha2::{Digest, Sha256};
use tauri::AppHandle;

use crate::events::emit_settings;
use crate::state::AppState;

const MAX_BYTES: u64 = 20 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
enum ImageFormat {
    Png,
    Jpg,
    Webp,
    Gif,
    Avif,
}

impl ImageFormat {
    fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpg => "jpg",
            Self::Webp => "webp",
            Self::Gif => "gif",
            Self::Avif => "avif",
        }
    }

    fn from_extension(ext: &str) -> Option<Self> {
        match ext.to_ascii_lowercase().as_str() {
            "png" => Some(Self::Png),
            "jpg" | "jpeg" => Some(Self::Jpg),
            "webp" => Some(Self::Webp),
            "gif" => Some(Self::Gif),
            "avif" => Some(Self::Avif),
            _ => None,
        }
    }

    fn has_signature(self, bytes: &[u8]) -> bool {
        let ascii = |start: usize, end: usize| -> String {
            bytes
                .get(start..end)
                .map(|slice| slice.iter().map(|byte| *byte as char).collect())
                .unwrap_or_default()
        };
        match self {
            Self::Png => bytes.starts_with(&[0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
            Self::Jpg => bytes.starts_with(&[0xff, 0xd8, 0xff]),
            Self::Gif => ascii(0, 6) == "GIF87a" || ascii(0, 6) == "GIF89a",
            Self::Webp => ascii(0, 4) == "RIFF" && ascii(8, 12) == "WEBP",
            Self::Avif => {
                if ascii(4, 8) != "ftyp" {
                    return false;
                }
                let box_end = bytes
                    .get(0..4)
                    .map(|head| u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as usize)
                    .unwrap_or(0)
                    .min(bytes.len());
                let mut brands = vec![ascii(8, 12)];
                let mut at = 16;
                while at + 4 <= box_end {
                    brands.push(ascii(at, at + 4));
                    at += 4;
                }
                brands
                    .iter()
                    .any(|brand| brand == "avif" || brand == "avis")
            }
        }
    }
}

pub fn import(app: &AppHandle, state: &AppState, source: &Path) -> Result<Value, String> {
    let extension = source
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default();
    let format = ImageFormat::from_extension(extension).ok_or_else(|| {
        format!(
            "backdrop file is not a supported image type: {}",
            source.display()
        )
    })?;
    let metadata = std::fs::metadata(source).map_err(|error| error.to_string())?;
    if metadata.len() > MAX_BYTES {
        return Err(format!(
            "backdrop image is too large (over {} MB)",
            MAX_BYTES / 1024 / 1024
        ));
    }
    let bytes = std::fs::read(source).map_err(|error| error.to_string())?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(format!(
            "backdrop image is too large (over {} MB)",
            MAX_BYTES / 1024 / 1024
        ));
    }
    if !format.has_signature(&bytes) {
        return Err(format!(
            "backdrop file is not a valid {} image: {}",
            format.extension(),
            source.display()
        ));
    }
    let digest = Sha256::digest(&bytes);
    let name = format!("{}.{}", hex(&digest), format.extension());
    let dir = state.paths.user_data.join("backdrops");
    std::fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
    let file = dir.join(&name);
    let temp = file.with_extension(format!("{}.tmp", format.extension()));
    std::fs::write(&temp, &bytes).map_err(|error| error.to_string())?;
    if let Err(error) = std::fs::rename(&temp, &file) {
        let _ = std::fs::remove_file(&temp);
        return Err(error.to_string());
    }
    let previous = state.settings.get().custom_backdrop;
    let next = state.settings.update_fields(|settings| {
        settings.custom_backdrop = Some(name.clone());
        settings.backdrop = "custom".into();
    });
    if let Some(previous) = previous {
        if previous != name && crate::settings::is_backdrop_file(&previous) {
            let _ = std::fs::remove_file(dir.join(previous));
        }
    }
    emit_settings(app, &next);
    Ok(Value::Bool(true))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
