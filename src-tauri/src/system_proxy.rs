// 应用自己联网用的代理：设置里的显式代理优先；空着跟随 Windows 的系统代理（Internet Settings）。
// 参考版把 `mode: "system"` 交给 Chromium，这里在 Rust 侧读注册表后显式传给 ureq / curl。
// AutoConfigURL（PAC）由 WinHTTP 按目标 URL 执行；macOS / Linux 暂不读系统代理。

/// 显式设置优先；否则按目标 URL 解析系统代理（含 ProxyOverride 绕过）。
pub fn resolve(explicit: Option<&str>, url: &str) -> Option<String> {
    if let Some(explicit) = explicit {
        let explicit = explicit.trim();
        if !explicit.is_empty() {
            return Some(explicit.to_string());
        }
    }
    #[cfg(windows)]
    {
        proxy_for(url)
    }
    #[cfg(not(windows))]
    {
        let _ = url;
        None
    }
}

#[cfg(windows)]
pub fn proxy_for(url: &str) -> Option<String> {
    let (https, host) = split_url(url)?;
    if is_loopback(&host) {
        return None;
    }
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;
    let key = RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Internet Settings")
        .ok()?;
    // PAC 优先：AutoConfigURL 存在时由 WinHTTP 执行脚本，ProxyEnable / ProxyServer 可能是空的。
    if let Ok(script) = key.get_value::<String, _>("AutoConfigURL") {
        if !script.trim().is_empty() {
            match pac_proxy_for(script.trim(), url) {
                Ok(proxy) => return proxy,
                Err(error) => log::debug!("PAC proxy resolution failed: {error}"),
            }
        }
    }
    let enabled: u32 = key.get_value("ProxyEnable").unwrap_or(0);
    if enabled == 0 {
        return None;
    }
    let server: String = key.get_value("ProxyServer").ok()?;
    let overrides: String = key.get_value("ProxyOverride").unwrap_or_default();
    if bypassed(&host, &overrides) {
        return None;
    }
    pick_server(&server, https).map(|server| with_scheme(&server))
}

/// 用 WinHTTP 执行 PAC（`AutoConfigURL`），返回该 URL 应走的代理；PAC 返回 DIRECT 时是 None。
/// 脚本加载或执行失败返回 Err，调用方回退到静态 `ProxyServer`。
#[cfg(windows)]
fn pac_proxy_for(script_url: &str, target_url: &str) -> Result<Option<String>, String> {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{GlobalFree, HGLOBAL};
    use windows::Win32::Networking::WinHttp::{
        WinHttpCloseHandle, WinHttpGetProxyForUrl, WinHttpOpen, WINHTTP_ACCESS_TYPE_NO_PROXY,
        WINHTTP_AUTOPROXY_CONFIG_URL, WINHTTP_AUTOPROXY_OPTIONS, WINHTTP_PROXY_INFO,
    };

    let script = wide(script_url);
    let target = wide(target_url);
    unsafe {
        let session = WinHttpOpen(
            PCWSTR::null(),
            WINHTTP_ACCESS_TYPE_NO_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        );
        if session.is_null() {
            return Err("WinHttpOpen failed".into());
        }
        let mut script_copy = script.clone();
        let mut options = WINHTTP_AUTOPROXY_OPTIONS {
            dwFlags: WINHTTP_AUTOPROXY_CONFIG_URL,
            lpszAutoConfigUrl: PCWSTR(script_copy.as_mut_ptr()),
            ..Default::default()
        };
        let mut info = WINHTTP_PROXY_INFO::default();
        let result =
            WinHttpGetProxyForUrl(session, PCWSTR(target.as_ptr()), &mut options, &mut info);
        let outcome = match result {
            Ok(()) => {
                let proxy = if info.lpszProxy.is_null() {
                    None
                } else {
                    info.lpszProxy
                        .to_string()
                        .ok()
                        .map(|value| value.trim().to_string())
                        .filter(|value| !value.is_empty())
                        .map(|value| with_scheme(&value))
                };
                Ok(proxy)
            }
            Err(error) => Err(error.to_string()),
        };
        if !info.lpszProxy.is_null() {
            let _ = GlobalFree(Some(HGLOBAL(info.lpszProxy.0 as _)));
        }
        if !info.lpszProxyBypass.is_null() {
            let _ = GlobalFree(Some(HGLOBAL(info.lpszProxyBypass.0 as _)));
        }
        let _ = WinHttpCloseHandle(session);
        outcome
    }
}

#[cfg(windows)]
fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

fn split_url(url: &str) -> Option<(bool, String)> {
    let (scheme, rest) = url.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let authority = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    let host = if let Some(rest) = authority.strip_prefix('[') {
        rest.split(']').next()?.to_string()
    } else {
        authority.split(':').next()?.to_string()
    };
    if host.is_empty() {
        return None;
    }
    Some((
        scheme.eq_ignore_ascii_case("https"),
        host.to_ascii_lowercase(),
    ))
}

fn is_loopback(host: &str) -> bool {
    if host == "localhost" || host == "::1" {
        return true;
    }
    host.parse::<std::net::Ipv4Addr>()
        .map(|address| address.is_loopback())
        .unwrap_or(false)
}

/// `ProxyServer` 是 `host:port` 或 `http=host:port;https=host:port;...`。
fn pick_server(server: &str, https: bool) -> Option<String> {
    let server = server.trim();
    if server.is_empty() {
        return None;
    }
    if !server.contains('=') {
        return Some(server.to_string());
    }
    let mut http = None;
    let mut https_value = None;
    let mut other = None;
    for part in server.split(';') {
        let Some((scheme, value)) = part.split_once('=') else {
            continue;
        };
        let value = value.trim();
        if value.is_empty() {
            continue;
        }
        match scheme.trim().to_ascii_lowercase().as_str() {
            "http" => http = Some(value.to_string()),
            "https" => https_value = Some(value.to_string()),
            "socks" | "socks5" => other = Some(value.to_string()),
            _ => {}
        }
    }
    if https {
        https_value.or(http).or(other)
    } else {
        http.or(https_value).or(other)
    }
}

fn with_scheme(value: &str) -> String {
    if value.contains("://") {
        value.to_string()
    } else {
        format!("http://{value}")
    }
}

/// Windows 的 `ProxyOverride`：`*` 全部绕过、`<local>` 无点主机、`*.example.com` 后缀、
/// `10.*` 这类单星号通配、其余精确匹配；`localhost` / 回环始终绕过。
fn bypassed(host: &str, overrides: &str) -> bool {
    let host = host.trim_matches(['[', ']']).to_ascii_lowercase();
    if host.is_empty() || is_loopback(&host) {
        return true;
    }
    for raw in overrides.split(';') {
        let mut pattern = raw.trim().to_ascii_lowercase();
        if pattern.is_empty() {
            continue;
        }
        if pattern == "*" {
            return true;
        }
        if pattern == "<local>" {
            if !host.contains('.') {
                return true;
            }
            continue;
        }
        // 覆盖项可以带端口；这里只比较主机名。
        if let Some((without_port, port)) = pattern.rsplit_once(':') {
            if !pattern.starts_with('[') && port.chars().all(|ch| ch.is_ascii_digit()) {
                pattern = without_port.to_string();
            }
        }
        if pattern.starts_with("*.") {
            if host.ends_with(&pattern[1..]) {
                return true;
            }
            continue;
        }
        if let Some((prefix, suffix)) = pattern.split_once('*') {
            if pattern.matches('*').count() == 1
                && host.len() >= prefix.len() + suffix.len()
                && host.starts_with(prefix)
                && host.ends_with(suffix)
            {
                return true;
            }
            continue;
        }
        if host == pattern {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_proxy_server_and_target() {
        assert_eq!(
            pick_server("http=10.0.0.2:8080;https=10.0.0.2:8443", true).as_deref(),
            Some("10.0.0.2:8443")
        );
        assert_eq!(
            pick_server("http=10.0.0.2:8080;https=10.0.0.2:8443", false).as_deref(),
            Some("10.0.0.2:8080")
        );
        assert_eq!(
            pick_server("127.0.0.1:7890", true).as_deref(),
            Some("127.0.0.1:7890")
        );
        assert_eq!(pick_server("  ", true), None);
        assert_eq!(with_scheme("127.0.0.1:7890"), "http://127.0.0.1:7890");
        assert_eq!(
            with_scheme("socks5://127.0.0.1:1080"),
            "socks5://127.0.0.1:1080"
        );
        assert_eq!(
            split_url("https://api.github.com/repos/x/y"),
            Some((true, "api.github.com".into()))
        );
        assert_eq!(
            split_url("http://user:pass@127.0.0.1:3000/v1"),
            Some((false, "127.0.0.1".into()))
        );
        assert_eq!(split_url("http://[::1]:3000/"), Some((false, "::1".into())));
    }

    #[test]
    fn bypasses_local_and_override_hosts() {
        assert!(bypassed("localhost", ""));
        assert!(bypassed("127.0.0.1", ""));
        assert!(bypassed("10.1.2.3", "10.*"));
        assert!(bypassed("foo.local", "*.local"));
        assert!(bypassed("intranet", "<local>"));
        assert!(bypassed("example.com", "example.com;foo"));
        assert!(bypassed("anything.example", "*"));
        assert!(!bypassed("example.com", "foo;*.local;10.*"));
        assert!(!bypassed("cdn.example.com", "example.com"));
        assert!(!bypassed("10.1.2.3", "10.2.*"));
    }

    #[test]
    fn resolve_prefers_the_explicit_setting() {
        assert_eq!(
            resolve(Some(" http://127.0.0.1:7891 "), "https://x.test"),
            Some("http://127.0.0.1:7891".into())
        );
        assert_eq!(resolve(Some("  "), "http://127.0.0.1:3000"), None);
    }

    #[cfg(windows)]
    #[test]
    fn evaluates_a_local_pac_script() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let body = r#"function FindProxyForURL(url, host) {
  if (host === "direct.test") return "DIRECT";
  return "PROXY 127.0.0.1:7890";
}"#;
        let listener = TcpListener::bind("127.0.0.1:0").expect("pac listener");
        let address = listener.local_addr().expect("pac address");
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("pac request");
            let mut request = [0u8; 1024];
            let _ = stream.read(&mut request);
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/x-ns-proxy-autoconfig\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            stream.write_all(response.as_bytes()).ok();
        });
        let script = format!("http://{address}/proxy.pac");
        assert_eq!(
            pac_proxy_for(&script, "https://example.test/api").expect("pac"),
            Some("http://127.0.0.1:7890".into())
        );
        assert_eq!(
            pac_proxy_for(&script, "https://direct.test/api").expect("pac"),
            None
        );
        server.join().ok();
    }
}
