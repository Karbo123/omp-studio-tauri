// 应用级状态：路径、设置、外壳状态、omp 状态。命令层只通过这里读写。
use std::sync::Arc;
use std::sync::OnceLock;

use parking_lot::{Mutex, RwLock};
use serde_json::{json, Value};

use crate::composer_files::ComposerFileRegistry;
use crate::drafts::DraftStore;
use crate::features::sidebar_organize::SidebarOrganizeStore;
use crate::input_history::InputHistoryStore;
use crate::paths::Paths;
use crate::pet::PetService;
use crate::previews::PreviewRegistry;
use crate::settings::SettingsStore;
use crate::shell_state::ShellStore;

pub struct AppState {
    pub paths: Paths,
    pub settings: SettingsStore,
    pub shell: Mutex<ShellStore>,
    /// 侧栏整理元数据（语义文件夹归属 + 会话标签）。
    pub organize: Mutex<SidebarOrganizeStore>,
    pub drafts: DraftStore,
    pub input_history: InputHistoryStore,
    pub composer_files: ComposerFileRegistry,
    pub previews: PreviewRegistry,
    /// 桌面宠物的 pet.json（成长、位置、魂、花费）。
    pub pet: PetService,
    /// 每个任务最近一次导出的 HTML（路径由主进程选并记住）。
    pub exports: Mutex<std::collections::HashMap<String, String>>,
    pub omp: Arc<RwLock<Value>>,
    pub app_version: String,
    pub is_packaged: bool,
    /// 正在退出：新的任务进程不再启动（和 Electron 版的 assertCanStart 一致）。
    pub shutting_down: Arc<std::sync::atomic::AtomicBool>,
    pub pool: OnceLock<Arc<crate::tasks::pool::TaskPool>>,
    /// omp 服务进程（按需启动，请求串行）。
    pub service: crate::service::ServiceClient,
    pub login: Mutex<Option<crate::login::LoginSession>>,
    pub terminal_login: Mutex<Option<std::sync::Arc<crate::terminal_login::TerminalLogin>>>,
    pub mcp_reauth: Mutex<Option<std::sync::Arc<crate::mcp_reauth::McpReauth>>>,
    /// 提示词优化的取消标志，按输入框目标键。
    pub enhance_cancels:
        Mutex<std::collections::HashMap<String, std::sync::Arc<std::sync::atomic::AtomicBool>>>,
    /// 取消正在下载的自管 omp。
    pub omp_install_cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// 应用自身的更新状态和已下载的安装包。
    pub update_state: Mutex<Value>,
    /// 已下载并通过签名校验的安装包；版本与字节必须一起持有，避免把旧包当成新版本安装。
    pub pending_update: Mutex<Option<PendingUpdate>>,
    pub update_busy: std::sync::atomic::AtomicBool,
}

/// 已下载的更新包。
pub struct PendingUpdate {
    pub version: String,
    pub bytes: Vec<u8>,
}

impl AppState {
    pub fn new(paths: Paths, app_version: String, is_packaged: bool) -> Self {
        crate::startup_cache::init(paths.user_data.join("startup-cache.json"));
        crate::features::history::index::init_store(
            paths.user_data.join("session-index.json"),
            app_version.clone(),
        );
        let settings = SettingsStore::load(paths.settings_file());
        let shell = ShellStore::load(paths.window_state_file());
        let organize = SidebarOrganizeStore::load(paths.sidebar_organize_file());
        let drafts = DraftStore::new(paths.user_data.join("drafts.json"));
        let input_history = InputHistoryStore::new(paths.user_data.join("input-history.json"));
        let composer_files = ComposerFileRegistry::new();
        let previews = PreviewRegistry::new();
        let pet = PetService::load(paths.user_data.join("pet.json"));
        let update_state = crate::features::update::initial(&app_version, is_packaged);
        Self {
            paths,
            settings,
            shell: Mutex::new(shell),
            organize: Mutex::new(organize),
            drafts,
            input_history,
            composer_files,
            previews,
            pet,
            exports: Mutex::new(std::collections::HashMap::new()),
            omp: Arc::new(RwLock::new(json!({ "state": "discovering" }))),
            app_version,
            is_packaged,
            shutting_down: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            pool: OnceLock::new(),
            service: crate::service::ServiceClient::new(),
            login: Mutex::new(None),
            terminal_login: Mutex::new(None),
            mcp_reauth: Mutex::new(None),
            enhance_cancels: Mutex::new(std::collections::HashMap::new()),
            omp_install_cancel: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            update_state: Mutex::new(update_state),
            pending_update: Mutex::new(None),
            update_busy: std::sync::atomic::AtomicBool::new(false),
        }
    }

    pub fn locale(&self) -> String {
        let settings = self.settings.get();
        if settings.locale != "system" {
            return settings.locale;
        }
        // 和 Electron 版 resolveLocale 一致：系统语言以 zh 开头就是中文（Electron 的 app.getLocale 是 Windows 用户区域设置）。
        if system_locale().to_ascii_lowercase().starts_with("zh") {
            "zh-CN".into()
        } else {
            "en".into()
        }
    }

    pub fn glass_supported(&self) -> bool {
        #[cfg(windows)]
        {
            windows_build() >= Some(22621)
        }
        #[cfg(not(windows))]
        {
            false
        }
    }
}

/// 系统界面语言：Windows 读用户区域设置（GET_USER_DEFAULT_LOCALE_NAME），其他系统用 LANG / LC_ALL。
fn system_locale() -> String {
    #[cfg(windows)]
    {
        use windows::Win32::Globalization::GetUserDefaultLocaleName;
        // LOCALE_NAME_MAX_LENGTH（含结尾的 NUL）。
        let mut buffer = [0u16; 85];
        let length = unsafe { GetUserDefaultLocaleName(&mut buffer) };
        if length > 1 {
            let text = String::from_utf16_lossy(&buffer[..length as usize - 1]);
            if !text.is_empty() {
                return text;
            }
        }
    }
    std::env::var("LANG")
        .or_else(|_| std::env::var("LC_ALL"))
        .unwrap_or_default()
}

#[cfg(windows)]
fn windows_build() -> Option<u32> {
    // 注册表里的 CurrentBuildNumber 就是 os.release() 的第三段；读一次记住（glass_supported 每次命令都会问）。
    static BUILD: std::sync::LazyLock<Option<u32>> = std::sync::LazyLock::new(|| {
        use winreg::enums::HKEY_LOCAL_MACHINE;
        let key = winreg::RegKey::predef(HKEY_LOCAL_MACHINE)
            .open_subkey("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion")
            .ok()?;
        let text: String = key.get_value("CurrentBuildNumber").ok()?;
        text.trim().parse().ok()
    });
    *BUILD
}
