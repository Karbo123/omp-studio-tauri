// 应用自己的目录：和 Electron 版共用同一套 userData（%APPDATA%\omp-studio），设置、任务表、窗口状态因此可以互相接上。
// omp 的 agent 目录（~/.omp）只读为主，写入例外见 docs/architecture/omp-boundaries.md。
use std::path::PathBuf;

#[derive(Clone, Debug)]
pub struct Paths {
    /// 应用自己的数据目录：settings.json、tasks.json、window-state.json、logs/。
    pub user_data: PathBuf,
    pub home: PathBuf,
    /// omp 的 agent 目录（默认 ~/.omp；PI_CODING_AGENT_DIR 可覆盖，测试隔离用）。
    pub omp_agent_dir: PathBuf,
    /// 没有项目时直接发送所用的目录。
    pub chats_dir: PathBuf,
    pub logs_dir: PathBuf,
}

impl Paths {
    pub fn resolve() -> Self {
        let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
        let user_data = match std::env::var_os("STUDIO_USER_DATA") {
            Some(dir) => PathBuf::from(dir),
            None => dirs::data_dir()
                .unwrap_or_else(|| home.clone())
                .join("omp-studio"),
        };
        // 测试隔离时 chats 放进 userData，不碰真实用户目录（和 Electron 版 chats-dir.ts 一致）。
        let chats_dir = if std::env::var_os("STUDIO_USER_DATA").is_some() {
            user_data.join("chats")
        } else {
            home.join("omp-studio").join("chats")
        };
        let omp_agent_dir = match std::env::var_os("PI_CODING_AGENT_DIR") {
            Some(dir) if !dir.is_empty() => PathBuf::from(dir),
            _ => {
                let config = std::env::var("PI_CONFIG_DIR")
                    .ok()
                    .filter(|value| !value.is_empty())
                    .unwrap_or_else(|| ".omp".into());
                home.join(config).join("agent")
            }
        };
        let logs_dir = user_data.join("logs");
        Self {
            user_data,
            home,
            omp_agent_dir,
            chats_dir,
            logs_dir,
        }
    }

    pub fn settings_file(&self) -> PathBuf {
        self.user_data.join("settings.json")
    }

    pub fn window_state_file(&self) -> PathBuf {
        self.user_data.join("window-state.json")
    }

    pub fn tasks_file(&self) -> PathBuf {
        self.user_data.join("tasks.json")
    }

    pub fn sidebar_organize_file(&self) -> PathBuf {
        self.user_data.join("sidebar-organize.json")
    }

    /// 带图 prompt 的图片目录根：会话文件里的 `<IMG path>` 会一直引用这里的绝对路径，不能放系统临时目录。
    pub fn staged_images_dir(&self) -> PathBuf {
        self.user_data.join("staged-images")
    }
}
