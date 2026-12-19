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
const MAX_DOCUMENTS: usize = 64;
pub const PREVIEW_IMAGE_MAX_BYTES: u64 = 20 * 1024 * 1024;
pub const PREVIEW_PDF_MAX_BYTES: u64 = 100 * 1024 * 1024;

/// 允许跨源读取 PDF 字节的应用页面来源（打包后的 Tauri 源和 Vite 开发服务器）。
const PDF_CORS_ORIGINS: [&str; 5] = [
    "http://tauri.localhost",
    "https://tauri.localhost",
    "tauri://localhost",
    "http://localhost:1420",
    "http://127.0.0.1:1420",
];

struct ImageEntry {
    token: String,
    file: PathBuf,
    mime: String,
}

struct DocumentEntry {
    token: String,
    file: PathBuf,
}

#[derive(Default)]
pub struct PreviewRegistry {
    images: Mutex<VecDeque<ImageEntry>>,
    documents: Mutex<VecDeque<DocumentEntry>>,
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

    /// 登记一份内置 PDF 阅读器要读的文件；返回随机 token。只存路径，读取时现读现关，不锁文件。
    pub fn register_pdf(&self, file: PathBuf) -> String {
        let token = Uuid::new_v4().to_string();
        let mut documents = self.documents.lock();
        documents.push_back(DocumentEntry {
            token: token.clone(),
            file,
        });
        while documents.len() > MAX_DOCUMENTS {
            documents.pop_front();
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
        self.documents.lock().clear();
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

    fn document(&self, token: &str) -> Option<PathBuf> {
        let documents = self.documents.lock();
        let entry = documents.iter().find(|entry| entry.token == token)?;
        let file = entry.file.clone();
        drop(documents);
        // 和图片一样，取的时候再核对：路径没变、仍是普通文件、不超上限。
        let real = std::fs::canonicalize(&file).ok()?;
        if real != file {
            return None;
        }
        let info = std::fs::metadata(&file).ok()?;
        if !info.is_file() || info.len() > PREVIEW_PDF_MAX_BYTES {
            return None;
        }
        Some(file)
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

fn pdf_cors_origin(request: &Request<Vec<u8>>) -> Option<String> {
    request
        .headers()
        .get("origin")
        .and_then(|value| value.to_str().ok())
        .filter(|origin| PDF_CORS_ORIGINS.contains(origin))
        .map(str::to_owned)
}

pub fn preview_response(state: &AppState, request: &Request<Vec<u8>>) -> Response<Vec<u8>> {
    if request.method() == "OPTIONS" {
        let Some(token) = token_from(request.uri(), "studio-preview") else {
            return not_found();
        };
        if state.previews.document(&token).is_none() {
            return not_found();
        }
        let mut builder = Response::builder()
            .status(StatusCode::NO_CONTENT)
            .header("access-control-allow-methods", "GET, OPTIONS")
            .header("access-control-allow-headers", "range, if-range");
        if let Some(origin) = pdf_cors_origin(request) {
            builder = builder
                .header("access-control-allow-origin", origin)
                .header("vary", "Origin");
        }
        return builder.body(Vec::new()).unwrap_or_else(|_| not_found());
    }
    if request.method() != "GET" {
        return not_found();
    }
    let Some(token) = token_from(request.uri(), "studio-preview") else {
        return not_found();
    };
    if let Some(html) = state.previews.pages.lock().get(&token).cloned() {
        return text_response(&html, "text/html; charset=utf-8", Some(&preview_csp()));
    }
    if let Some(file) = state.previews.document(&token) {
        let Ok(bytes) = std::fs::read(&file) else {
            return not_found();
        };
        let mut builder = Response::builder()
            .status(StatusCode::OK)
            .header("content-type", "application/pdf")
            .header("content-length", bytes.len().to_string())
            .header("content-security-policy", "default-src 'none'")
            .header("x-content-type-options", "nosniff")
            .header("cache-control", "no-store");
        if let Some(origin) = pdf_cors_origin(request) {
            builder = builder
                .header("access-control-allow-origin", origin)
                .header("vary", "Origin");
        }
        return builder.body(bytes).unwrap_or_else(|_| not_found());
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registered_pdf_is_served_until_released() {
        let file = std::env::temp_dir().join(format!("omp-pdf-{}.pdf", Uuid::new_v4()));
        std::fs::write(&file, b"%PDF-1.4\n").unwrap();
        let canonical = std::fs::canonicalize(&file).unwrap();
        let registry = PreviewRegistry::new();
        let token = registry.register_pdf(canonical.clone());
        assert_eq!(registry.document(&token), Some(canonical));
        assert!(registry.document("missing").is_none());
        std::fs::remove_file(&file).unwrap();
        assert!(registry.document(&token).is_none());
        registry.release_all();
        assert!(registry.document(&token).is_none());
    }
}
