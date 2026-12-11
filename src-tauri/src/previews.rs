// 文件预览的自定义协议：
// - studio-preview：文件预览里的位图和网页（网页在独立源上，响应头 CSP 允许内联脚本但禁止联网）。
// - app：自选背景图（userData/backdrops/<sha256>.<ext>）。
// Tauri 在 Windows 上把自定义协议映射成 http://<scheme>.localhost/...，其它平台是 <scheme>://localhost/...；
// 这里两种地址都认，也认 Electron 版的 <scheme>://<token>/。
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;

use parking_lot::Mutex;
use tauri::http::{Request, Response, StatusCode};
use tauri::Manager;
use uuid::Uuid;

use crate::settings::is_backdrop_file;
use crate::state::AppState;

const MAX_IMAGES: usize = 256;
pub const PREVIEW_IMAGE_MAX_BYTES: u64 = 20 * 1024 * 1024;

struct ImageEntry {
    token: String,
    file: PathBuf,
    mime: String,
}

#[derive(Default)]
pub struct PreviewRegistry {
    images: Mutex<VecDeque<ImageEntry>>,
    pages: Mutex<HashMap<String, String>>,
}

impl PreviewRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register_image(&self, file: PathBuf, mime: String) -> String {
        let token = Uuid::new_v4().to_string();
        let mut images = self.images.lock();
        images.push_back(ImageEntry {
            token: token.clone(),
            file,
            mime,
        });
        while images.len() > MAX_IMAGES {
            images.pop_front();
        }
        token
    }

    pub fn register_page(&self, html: String) -> String {
        let token = Uuid::new_v4().to_string();
        self.pages.lock().insert(token.clone(), html);
        token
    }

    pub fn release_page(&self, token: &str) {
        self.pages.lock().remove(token);
    }

    pub fn release_all(&self) {
        self.images.lock().clear();
        self.pages.lock().clear();
    }

    fn image(&self, token: &str) -> Option<(PathBuf, String)> {
        let images = self.images.lock();
        let entry = images.iter().find(|entry| entry.token == token)?;
        let file = entry.file.clone();
        let mime = entry.mime.clone();
        drop(images);
        // 取图时再核对一次：实际路径没变、仍是普通文件、不超上限。
        let real = std::fs::canonicalize(&file).ok()?;
        if real != file {
            return None;
        }
        let info = std::fs::metadata(&file).ok()?;
        if !info.is_file() || info.len() > PREVIEW_IMAGE_MAX_BYTES {
            return None;
        }
        Some((file, mime))
    }
}

fn not_found() -> Response<Vec<u8>> {
    Response::builder()
        .status(StatusCode::NOT_FOUND)
        .header("content-type", "text/plain")
        .body(b"Not found".to_vec())
        .expect("static response")
}

fn text_response(body: &str, content_type: &str, csp: Option<&str>) -> Response<Vec<u8>> {
    let mut builder = Response::builder()
        .status(StatusCode::OK)
        .header("content-type", content_type)
        .header("x-content-type-options", "nosniff");
    if let Some(csp) = csp {
        builder = builder.header("content-security-policy", csp);
    }
    builder
        .body(body.as_bytes().to_vec())
        .expect("static response")
}

/// 从 URI 取 token：Windows 的 http://<scheme>.localhost/<token>/、其它平台的 <scheme>://localhost/<token>/，
/// 以及 Electron 版的 <scheme>://<token>/。和 Electron 版一样只认 `<token>/` 这一层：子路径一律不认。
fn token_from(uri: &tauri::http::Uri, scheme: &str) -> Option<String> {
    let host = uri.host()?;
    let windows_host = format!("{scheme}.localhost");
    let path = uri.path();
    if host == windows_host || host == "localhost" {
        let segments: Vec<&str> = path
            .split('/')
            .filter(|segment| !segment.is_empty())
            .collect();
        if segments.len() == 1 {
            Some(segments[0].to_string())
        } else {
            None
        }
    } else if path == "/" || path.is_empty() {
        Some(host.to_string())
    } else {
        None
    }
}

fn path_from(uri: &tauri::http::Uri, scheme: &str) -> Option<String> {
    let host = uri.host()?;
    let windows_host = format!("{scheme}.localhost");
    if host == windows_host || host == "localhost" {
        Some(uri.path().to_string())
    } else {
        None
    }
}

/// 预览网页的 CSP：页面自己的 <meta> 只能再收紧。frame-ancestors 只放应用页面（开发服务器和打包后的 Tauri 源）。
fn preview_csp() -> String {
    [
        "default-src 'none'",
        "script-src 'unsafe-inline' 'unsafe-eval'",
        "style-src 'unsafe-inline'",
        "img-src data: blob:",
        "font-src data:",
        "media-src data: blob:",
        "connect-src 'none'",
        "form-action 'none'",
        "base-uri 'none'",
        "frame-ancestors http://localhost:1420 http://tauri.localhost tauri://localhost",
    ]
    .join("; ")
}

pub fn preview_response(state: &AppState, request: &Request<Vec<u8>>) -> Response<Vec<u8>> {
    if request.method() != "GET" {
        return not_found();
    }
    let Some(token) = token_from(request.uri(), "studio-preview") else {
        return not_found();
    };
    if let Some(html) = state.previews.pages.lock().get(&token).cloned() {
        return text_response(&html, "text/html; charset=utf-8", Some(&preview_csp()));
    }
    match state.previews.image(&token) {
        Some((file, mime)) => match std::fs::read(&file) {
            Ok(bytes) => Response::builder()
                .status(StatusCode::OK)
                .header("content-type", mime)
                .header("content-security-policy", "default-src 'none'")
                .header("x-content-type-options", "nosniff")
                .header("cache-control", "no-store")
                .body(bytes)
                .unwrap_or_else(|_| not_found()),
            Err(_) => not_found(),
        },
        None => not_found(),
    }
}

pub fn app_response(state: &AppState, request: &Request<Vec<u8>>) -> Response<Vec<u8>> {
    if request.method() != "GET" {
        return not_found();
    }
    let Some(path) = path_from(request.uri(), "app") else {
        return not_found();
    };
    let Some(name) = path.strip_prefix("/@backdrop/") else {
        return not_found();
    };
    if !is_backdrop_file(name) {
        return not_found();
    }
    let file = state.paths.user_data.join("backdrops").join(name);
    match std::fs::read(&file) {
        Ok(bytes) => {
            let mime = match file
                .extension()
                .and_then(|ext| ext.to_str())
                .unwrap_or_default()
            {
                "png" => "image/png",
                "jpg" | "jpeg" => "image/jpeg",
                "webp" => "image/webp",
                "gif" => "image/gif",
                "avif" => "image/avif",
                _ => "application/octet-stream",
            };
            Response::builder()
                .status(StatusCode::OK)
                .header("content-type", mime)
                .header("x-content-type-options", "nosniff")
                .header("cache-control", "no-store")
                .body(bytes)
                .unwrap_or_else(|_| not_found())
        }
        Err(_) => not_found(),
    }
}

/// 协议注册用：把请求转给注册表（AppState 由 Tauri 管理）。
pub fn handle_preview(
    ctx: tauri::UriSchemeContext<'_, tauri::Wry>,
    request: Request<Vec<u8>>,
) -> Response<Vec<u8>> {
    let state = ctx.app_handle().state::<AppState>();
    preview_response(&state, &request)
}

pub fn handle_app(
    ctx: tauri::UriSchemeContext<'_, tauri::Wry>,
    request: Request<Vec<u8>>,
) -> Response<Vec<u8>> {
    let state = ctx.app_handle().state::<AppState>();
    app_response(&state, &request)
}
