// 内置 magpie 账号插件的 omp 扩展：随应用打包，启动时写进 <agent 目录>/extensions/studio-accounts/。
// omp 每个进程（studio 起的、终端里的、omp commit 等子命令）都会自动加载；部署失败只记日志，不影响任务。
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use include_dir::{include_dir, Dir};

static ASSETS: Dir<'static> = include_dir!("$CARGO_MANIFEST_DIR/resources/studio-accounts");

const EXTENSION_DIR: &str = "studio-accounts";
const INDEX_FILE: &str = "index.js";
const INDEX_SOURCE: &str = "export { default } from \"./studio-accounts.mjs\";\n";
const MANIFEST_FILE: &str = ".studio-files.json";

fn collect_files<'a>(dir: &'a Dir<'a>, out: &mut Vec<&'a include_dir::File<'a>>) {
    for file in dir.files() {
        out.push(file);
    }
    for child in dir.dirs() {
        collect_files(child, out);
    }
}

pub fn deploy(agent_dir: &Path) -> Result<PathBuf, String> {
    let dir = agent_dir.join("extensions").join(EXTENSION_DIR);
    std::fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
    let mut wanted = BTreeSet::new();
    let mut files = Vec::new();
    collect_files(&ASSETS, &mut files);
    for file in files {
        let relative = file.path().to_string_lossy().replace('\\', "/");
        if relative.ends_with(".d.mts") || relative.ends_with(".d.ts") {
            continue;
        }
        let target = dir.join(&relative);
        let content = String::from_utf8_lossy(file.contents());
        if std::fs::read_to_string(&target).ok().as_deref() != Some(content.as_ref()) {
            crate::settings::write_text_atomic(&target, &content)
                .map_err(|error| error.to_string())?;
        }
        wanted.insert(relative);
    }
    let index = dir.join(INDEX_FILE);
    if std::fs::read_to_string(&index).ok().as_deref() != Some(INDEX_SOURCE) {
        crate::settings::write_text_atomic(&index, INDEX_SOURCE)
            .map_err(|error| error.to_string())?;
    }
    wanted.insert(INDEX_FILE.into());

    let manifest_file = dir.join(MANIFEST_FILE);
    let previous = std::fs::read_to_string(&manifest_file).unwrap_or_default();
    let previous: Vec<String> = serde_json::from_str(&previous).unwrap_or_default();
    for name in previous {
        if name.is_empty()
            || name.contains("..")
            || Path::new(&name).is_absolute()
            || wanted.contains(&name)
        {
            continue;
        }
        let target = dir.join(&name);
        if target.starts_with(&dir) {
            let _ = std::fs::remove_file(target);
        }
    }
    let manifest = serde_json::to_string(&wanted.iter().collect::<Vec<_>>())
        .map_err(|error| error.to_string())?;
    if std::fs::read_to_string(&manifest_file).ok().as_deref() != Some(manifest.as_str()) {
        crate::settings::write_text_atomic(&manifest_file, &manifest)
            .map_err(|error| error.to_string())?;
    }
    Ok(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deploys_the_extension_and_removes_stale_files() {
        let dir =
            std::env::temp_dir().join(format!("studio-accounts-test-{}", uuid::Uuid::new_v4()));
        let agent = dir.join("agent");
        let target = deploy(&agent).expect("deploy");
        assert!(target.join("index.js").is_file());
        assert!(target.join("studio-accounts.mjs").is_file());
        assert!(target.join("vendor/zed/index.mjs").is_file());
        assert!(target.join("tavily-keys.mjs").is_file());
        std::fs::write(target.join("stale.js"), "old").unwrap();
        std::fs::write(target.join(MANIFEST_FILE), r#"["stale.js"]"#).unwrap();
        deploy(&agent).expect("redeploy");
        assert!(!target.join("stale.js").exists());
        let _ = std::fs::remove_dir_all(dir);
    }
}
