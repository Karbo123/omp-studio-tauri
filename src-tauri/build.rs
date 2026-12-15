fn main() {
    // 关于对话框复制运行环境时用：把编译用的 rustc 版本烧进二进制，运行时不用起子进程。
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
    let version = std::process::Command::new(rustc)
        .arg("--version")
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .map(|text| text.trim().to_string())
        .unwrap_or_else(|| "rustc".to_string());
    println!("cargo:rustc-env=RUSTC_VERSION={version}");
    pack_resources();
    tauri_build::build()
}

/// 把随 exe 发布的资源目录打成确定性的 zstd 包，运行时由 resource_pack 解压。
/// 只读资源目录，不修改仓库里的文件；按目标平台过滤用不到的原生预编译产物。
fn pack_resources() {
    let manifest_dir =
        std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let out_dir = std::path::PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();

    let plugin_dir = manifest_dir.join("resources/omp-dynamic-workflows");
    pack_tree(
        &plugin_dir,
        &out_dir.join("omp-dynamic-workflows.pack.zst"),
        |relative| keep_plugin_file(relative, &target_os),
    );

    let accounts_dir = manifest_dir.join("resources/studio-accounts");
    pack_tree(
        &accounts_dir,
        &out_dir.join("studio-accounts.pack.zst"),
        |relative| !relative.ends_with(".d.mts") && !relative.ends_with(".d.ts"),
    );
}

fn collect_files(dir: &std::path::Path, prefix: &str, out: &mut Vec<(String, std::path::PathBuf)>) {
    println!("cargo:rerun-if-changed={}", dir.display());
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .unwrap_or_else(|error| panic!("reading {} failed: {error}", dir.display()))
        .map(|entry| entry.expect("resource directory entry"))
        .collect();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let file_type = entry.file_type().expect("resource entry type");
        let name = entry.file_name().to_string_lossy().to_string();
        let relative = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        if file_type.is_symlink() {
            panic!(
                "resource tree must not contain symlinks: {}",
                entry.path().display()
            );
        }
        if file_type.is_dir() {
            collect_files(&entry.path(), &relative, out);
        } else if file_type.is_file() {
            println!("cargo:rerun-if-changed={}", entry.path().display());
            out.push((relative, entry.path()));
        }
    }
}

fn pack_tree(root: &std::path::Path, output: &std::path::Path, keep: impl Fn(&str) -> bool) {
    let mut entries = Vec::new();
    collect_files(root, "", &mut entries);
    entries.retain(|(relative, _)| keep(relative));
    entries.sort_by(|a, b| a.0.cmp(&b.0));

    let mut raw = Vec::new();
    raw.extend_from_slice(b"OMPK");
    raw.extend_from_slice(&1u32.to_le_bytes());
    raw.extend_from_slice(&(entries.len() as u32).to_le_bytes());
    for (relative, path) in entries {
        let bytes = std::fs::read(&path)
            .unwrap_or_else(|error| panic!("reading {} failed: {error}", path.display()));
        raw.extend_from_slice(&(relative.len() as u32).to_le_bytes());
        raw.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
        raw.extend_from_slice(relative.as_bytes());
        raw.extend_from_slice(&bytes);
    }
    let compressed = zstd::encode_all(raw.as_slice(), 19)
        .unwrap_or_else(|error| panic!("compressing {} failed: {error}", root.display()));
    if let Some(parent) = output.parent() {
        std::fs::create_dir_all(parent).expect("create OUT_DIR");
    }
    std::fs::write(output, compressed)
        .unwrap_or_else(|error| panic!("writing {} failed: {error}", output.display()));
}

fn keep_plugin_file(relative: &str, target_os: &str) -> bool {
    let lower = relative.to_ascii_lowercase();
    const NATIVE_PREFIX: &str = "node_modules/pi-tui-legacy/native/";
    if let Some(rest) = lower.strip_prefix(NATIVE_PREFIX) {
        let platform = rest.split('/').next().unwrap_or_default();
        let supported_os = match platform {
            "linux" => Some("linux"),
            "darwin" => Some("macos"),
            "win32" => Some("windows"),
            _ => None,
        };
        if let Some(supported) = supported_os {
            if supported != target_os {
                return false;
            }
        }
    }
    if lower.starts_with("node_modules/") || lower.contains("/node_modules/") {
        let file = lower.rsplit('/').next().unwrap_or_default();
        if file.starts_with("readme") || file.starts_with("changelog") || file.ends_with(".map") {
            return false;
        }
    }
    !matches!(
        lower.as_str(),
        "readme.md" | "readme.en.md" | "changelog.md" | "changelog.en.md"
    )
}
