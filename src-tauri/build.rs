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
    tauri_build::build()
}
