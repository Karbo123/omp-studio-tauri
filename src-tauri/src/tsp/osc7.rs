// OSC 7：omp 在启动和 `/move`、`/wt` 换了会话目录之后发 `ESC ] 7 ; file://<主机名><pathToFileURL(cwd).pathname> BEL`。
// URI → 本机路径；认不出为 None。和 Electron 版 src/shared/tsp/osc7.ts 一致。
use percent_encoding::percent_decode_str;

pub fn cwd_from_file_uri(uri: &str, windows: bool) -> Option<String> {
    let rest = uri.strip_prefix("file://")?;
    let slash = rest.find('/')?;
    let host = &rest[..slash];
    let pathname = percent_decode_str(&rest[slash..])
        .decode_utf8()
        .ok()?
        .into_owned();
    if !windows {
        return Some(pathname);
    }
    let bytes = pathname.as_bytes();
    if bytes.len() >= 3 && bytes[0] == b'/' && bytes[1].is_ascii_alphabetic() && bytes[2] == b':' {
        return Some(pathname[1..].replace('/', "\\"));
    }
    let rooted = pathname.replace('/', "\\");
    if host.is_empty() || host.eq_ignore_ascii_case("localhost") {
        Some(rooted)
    } else {
        Some(format!("\\\\{host}{rooted}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_drive_path() {
        assert_eq!(
            cwd_from_file_uri(
                "file://DESKTOP-X/C:/Users/me/omp%20work/%E7%9B%AE%E5%BD%95",
                true
            )
            .as_deref(),
            Some("C:\\Users\\me\\omp work\\目录")
        );
    }

    #[test]
    fn unix_path() {
        assert_eq!(
            cwd_from_file_uri("file://host/home/me/a%20b", false).as_deref(),
            Some("/home/me/a b")
        );
    }

    #[test]
    fn rejects_garbage() {
        assert_eq!(cwd_from_file_uri("http://x/y", true), None);
        assert_eq!(cwd_from_file_uri("file://nope", true), None);
    }
}
