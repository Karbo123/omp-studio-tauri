// 一次性探针：验证 portable-pty（系统 ConPTY）能不能把 omp 的 TSP APC 原样送出来。
// 跑法：cargo run --example tsp_probe
use std::io::{Read, Write};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use portable_pty::{native_pty_system, CommandBuilder, PtySize};

fn main() -> anyhow::Result<()> {
    let agent_dir = std::env::temp_dir().join("omp-studio-tauri-probe-agent");
    std::fs::create_dir_all(&agent_dir)?;
    let cwd = std::env::temp_dir().join("omp-studio-tauri-probe-cwd");
    std::fs::create_dir_all(&cwd)?;

    let pty_system = native_pty_system();
    let pair = pty_system.openpty(PtySize {
        rows: 40,
        cols: 120,
        pixel_width: 0,
        pixel_height: 0,
    })?;

    let mut command = CommandBuilder::new("C:\\Users\\Karbo\\AppData\\Local\\omp\\omp.exe");
    command.cwd(cwd.to_string_lossy().to_string());
    command.env("TERM_PROGRAM", "tern");
    command.env("TERM_PROGRAM_VERSION", "0.1.0");
    command.env("TERM", "xterm-256color");
    command.env("COLORTERM", "truecolor");
    command.env(
        "PI_CODING_AGENT_DIR",
        agent_dir.to_string_lossy().to_string(),
    );

    let mut child = pair.slave.spawn_command(command)?;
    drop(pair.slave);
    let mut reader = pair.master.try_clone_reader()?;
    let mut writer = pair.master.take_writer()?;
    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    std::thread::spawn(move || {
        let mut buf = [0u8; 8192];
        loop {
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if tx.send(buf[..n].to_vec()).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    });

    let started = Instant::now();
    let mut hello_seen = false;
    let mut total = 0usize;
    while started.elapsed() < Duration::from_secs(25) {
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(chunk) => {
                total += chunk.len();
                let text = String::from_utf8_lossy(&chunk);
                let visible: String = text
                    .chars()
                    .map(|c| if c.is_control() { '.' } else { c })
                    .collect();
                println!("[{}] {visible}", chunk.len());
                if text.contains("tsp;q") && !hello_seen {
                    hello_seen = true;
                    println!("--- hello query seen, replying ---");
                    let reply = r#"{"r":"hello","v":1,"term":"omp-studio","ver":"0.1.0","kinds":["col","row","card","section","rule","spacer","text","md","code","diff","ansi","math","image","media","web","kv","table","tree","badge","kbd","icon","spinner","shimmer","elapsed","progress","rate","list","item","tabs","editor","input","button","buttons","menu","doc","status","seg","overlay","toast","rows","picker","prefs","tool","checklist","agent","chart","meter","effort","shell"],"features":["blobs","settle","adopt","dock","reduce-motion","scroll"],"apc":65536,"credits":2,"cols":120,"dark":true,"reduceMotion":false,"hour12":false}"#;
                    writer.write_all(format!("\x1b_tsp;r;{reply}\x1b\\").as_bytes())?;
                    writer.flush()?;
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    println!("hello_seen={hello_seen} total_bytes={total}");
    let _ = child.kill();
    let _ = child.wait();
    Ok(())
}
